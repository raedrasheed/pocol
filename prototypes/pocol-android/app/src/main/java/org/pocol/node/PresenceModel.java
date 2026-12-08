package org.pocol.node;

import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;

/** Stage 4 PR C2: what the Android location-sharing screens show and send (the Windows wallet's PresenceUi.cs logic,
 *  owner decisions C1 D1-D6 and C2 A1-A2, A8), with no Android types so that the host JVM tests check it. The engine is
 *  the authority on consent and on every security state: this asks, shows what the engine reports and sends
 *  set_presence. It shows nothing unless the engine runs a presence client (status presence.available), which no
 *  current build does: merging this changes nothing a user sees until the G3 release. */
final class PresenceModel {
    private PresenceModel() {}

    /** One line of the card: a test tag, the text and its size in sp. */
    static final class Line { final String tag, text; final int size; Line(String tag, String text, int size) { this.tag = tag; this.text = text; this.size = size; } }
    /** One button of the card: a test tag, the label, primary or not, enabled or not. */
    static final class Button { final String tag, label; final boolean primary, enabled; Button(String tag, String label, boolean primary, boolean enabled) { this.tag = tag; this.label = label; this.primary = primary; this.enabled = enabled; } }
    static final class Card { final List<Line> lines = new ArrayList<>(); final List<Button> buttons = new ArrayList<>(); final List<Line> after = new ArrayList<>(); }

    static Map<String, Object> presence(Map<String, Object> s) { return Json.obj(s, "presence"); }
    static Map<String, Object> client(Map<String, Object> s) { return Json.obj(presence(s), "client"); }
    /** The engine runs a presence client (never in current builds: no compiled anchors before G3). */
    static boolean available(Map<String, Object> s) { return Json.flag(presence(s), "available") && client(s) != null; }
    /** The disclosure version the engine asks consent for (0 when unknown). */
    static long engineVersion(Map<String, Object> s) { return Json.num(presence(s), "disclosureVersion", 0); }
    /** A switch to the miner role, or this start in it, needs an answer first (`answer`: Files2.answer, read off the
     *  main thread by the service). */
    static boolean needsAnswer(Map<String, Object> s, String answer) {
        if (!available(s) || engineVersion(s) != PresenceText.DISCLOSURE_VERSION) return false;
        return "none".equals(answer) || "renew".equals(answer);
    }
    static boolean miner(Map<String, Object> s) { return "miner".equals(Json.str(s, "appMode")); }

    /** set_presence as the engine reads it. */
    static String command(boolean on) {
        return "{\"method\":\"set_presence\",\"consent\":" + on + ",\"disclosure_version\":" + PresenceText.DISCLOSURE_VERSION + "}";
    }
    /** C1 D2: the withdrawal's outcome from the engine's `withdrawal` field, never from the English text. */
    static String outcomeText(String field) {
        switch (field) {
            case "saved": return PresenceText.s("off.saved");
            case "partly": return PresenceText.s("off.partly");
            case "unconfirmed": return PresenceText.s("off.unconfirmed");
            case "not-saved": return PresenceText.s("off.not-saved");
            default: return PresenceText.s("off.unknown");
        }
    }
    /** The wording for the answer to one set_presence (`kind` "on" or "off"), matched by request id (C2 A1). */
    static String answerText(Replies.Answer a) {
        boolean off = "off".equals(a.kind);
        if (a.restarted || a.lost || a.response == null) return off ? PresenceText.s("off.unknown") : PresenceText.s("restarted");
        Map<String, Object> r = a.response;
        Object w = r.get("withdrawal");
        if (w instanceof String) return outcomeText((String) w);
        String type = Json.str(r, "type");
        if (Json.flag(r, "superseded")) return PresenceText.s("off.superseded");
        if (type.equals("presence")) return off ? PresenceText.s("off.unknown") : PresenceText.s("on.saved");
        return off ? PresenceText.s("off.unknown") : PresenceText.s("on.failed") + Json.str(r, "message");
    }
    static String reason(Map<String, Object> c) {
        if ("failed".equals(Json.str(c, "state"))) return PresenceText.s("r.failed");
        String k = "r." + Json.str(c, "reason"); String v = PresenceText.s(k);
        return v.equals(k) ? PresenceText.s("r.other") : v;
    }
    private static final String[] DOWNLOAD_STATES = {"idle", "waiting", "downloading", "cancelled", "suspended", "restricted"};

    /** The Settings card. `answer` and `download` come from the service (read off the main thread); `importOpen` is the
     *  downloader's gate as the service last reported it. Null when the engine runs no presence client. */
    static Card card(Map<String, Object> s, String answer, String download, boolean importOpen, String outcome, String importResult) {
        if (!available(s)) return null;
        Card k = new Card();
        Map<String, Object> c = client(s), p = presence(s);
        k.lines.add(new Line("intro", PresenceText.s("intro"), 14));
        long engine = engineVersion(s); boolean versionOk = engine == PresenceText.DISCLOSURE_VERSION;
        if (!versionOk) k.lines.add(new Line("version", PresenceText.f("version", PresenceText.DISCLOSURE_VERSION, engine), 14));
        // Persisted (the engine's reading of the files), effective (the gate), and actual check-ins: three things.
        boolean savedOn = Json.flag(p, "consent");
        k.lines.add(new Line("saved", PresenceText.s("saved") + (savedOn ? PresenceText.s("saved.on") : "none".equals(answer) ? PresenceText.s("saved.none") : PresenceText.s("saved.off")), 16));
        Map<String, Object> gate = Json.obj(c, "gate");
        boolean active = "active".equals(Json.str(c, "state")) && Json.flag(gate, "activity");
        k.lines.add(new Line("effective", PresenceText.s("effective") + (active ? PresenceText.s("effective.yes") : PresenceText.s("effective.no")), 16));
        k.lines.add(new Line("reason", reason(c), 14));
        long lastOk = 0; Map<String, Object> obs = Json.obj(c, "observers");
        if (obs != null) for (Object o : obs.values()) if (o instanceof Map) lastOk = Math.max(lastOk, Json.num(Json.cast(o), "lastOk", 0));
        k.lines.add(new Line("checkin", PresenceText.s("checkin") + (lastOk > 0 ? PresenceText.s("checkin.last") + PresenceText.when(lastOk) : PresenceText.s("checkin.none")), 14));
        k.lines.add(new Line("checkin-note", PresenceText.s("checkin.note"), 13));
        Map<String, Object> cfg = Json.obj(c, "config"); String src = Json.str(cfg, "source");
        String seq = cfg != null && cfg.get("sequence") instanceof Long ? String.valueOf(cfg.get("sequence")) : "";
        long notAfter = Json.num(cfg, "notAfter", 0);
        String cfgText = src.equals("adopted") ? PresenceText.f("config.adopted", seq, PresenceText.when(notAfter))
            : src.equals("expired") ? PresenceText.f("config.expired", seq, PresenceText.when(notAfter))
            : src.equals("bootstrap") ? PresenceText.s("config.bootstrap") : PresenceText.s("config.none");
        k.lines.add(new Line("config", PresenceText.s("config") + cfgText, 14));
        if (Json.flag(cfg, "held")) k.lines.add(new Line("held", PresenceText.s("config.held"), 13));
        String dl = java.util.Arrays.asList(DOWNLOAD_STATES).contains(download) ? download : "idle";
        k.lines.add(new Line("download", PresenceText.s("download") + PresenceText.s("download." + dl), 14));
        String inc = c.get("incoming") instanceof String ? (String) c.get("incoming") : "";
        if (!inc.isEmpty()) k.lines.add(new Line("incoming", PresenceText.s("incoming." + inc), 14));
        if (Json.flag(c, "withdrawalRecorded")) k.lines.add(new Line("recorded", PresenceText.s("off.recorded"), 13));
        if (outcome != null && !outcome.isEmpty()) k.lines.add(new Line("outcome", outcome, 14));
        if (importResult != null && !importResult.isEmpty()) k.lines.add(new Line("import-result", importResult, 14));
        if (versionOk && !savedOn) k.buttons.add(new Button("on", PresenceText.s("turn-on"), true, true));
        // Turning off is always offered: never hidden.
        k.buttons.add(new Button("off", PresenceText.s("turn-off"), false, true));
        k.buttons.add(new Button("read", PresenceText.s("show"), false, true));
        k.buttons.add(new Button("import", PresenceText.s("import"), false, importOpen));
        if (!importOpen) k.after.add(new Line("import-when", PresenceText.s("import.when"), 13));
        k.after.add(new Line("never", PresenceText.s("never"), 12));
        return k;
    }

    /** The consent question's modes: "role" (switch to Wallet and miner; closing cancels the switch), "startup" (a miner
     *  after the update; Decide later), "renew" (another disclosure version), "settings" (Turn on), "read" (the
     *  disclosure only). The texts in order; the dialog adds the two equal choices and the third button. */
    static String context(String mode) {
        switch (mode) { case "role": return PresenceText.s("ask.role"); case "startup": return PresenceText.s("ask.startup"); case "renew": return PresenceText.s("ask.renew"); default: return ""; }
    }
    static String thirdButton(String mode) { return mode.equals("startup") || mode.equals("renew") ? PresenceText.s("ask.later") : PresenceText.s("ask.cancel"); }

    static String sha256(byte[] b) {
        try {
            StringBuilder o = new StringBuilder();
            for (byte x : MessageDigest.getInstance("SHA-256").digest(b)) o.append(String.format(java.util.Locale.ROOT, "%02x", x & 0xff));
            return o.toString();
        } catch (NoSuchAlgorithmException e) { throw new IllegalStateException(e); }
    }
    /** What the file claims (sequence, issuedAt, notAfter), for the review only: never trusted, labelled unverified. */
    static String claims(byte[] doc) {
        String text = PresenceCore.Files2.utf8(doc);
        Map<String, Object> d = text == null ? null : Json.object(text);
        Map<String, Object> st = Json.obj(d, "statement"); if (st == null) st = d;
        long seq = Json.num(st, "sequence", -1), iss = Json.num(st, "issuedAt", -1), na = Json.num(st, "notAfter", -1);
        if (seq >= 0 && iss >= 0 && na >= 0 && iss < 4102444800L && na < 4102444800L)
            return PresenceText.f("review.claims", seq, PresenceText.when(iss), PresenceText.when(na));
        return PresenceText.s("review.noclaims");
    }
    /** The engine's verdict on the import submitted (matched by the SHA-256 of the exact bytes, judged at or after the
     *  submission), or null while it has none. */
    static String importVerdict(Map<String, Object> s, String sha, long at) {
        if (sha == null || sha.isEmpty()) return null;
        Map<String, Object> c = client(s), mi = Json.obj(c, "manualImport");
        if (mi == null || !sha.equals(Json.str(mi, "sha256")) || Json.num(mi, "at", -1) < at) return null;
        String r = Json.str(mi, "result");
        Map<String, Object> cfg = Json.obj(c, "config");
        return r.equals("adopted") ? PresenceText.f("import.adopted", cfg != null && cfg.get("sequence") instanceof Long ? cfg.get("sequence") : "")
            : r.equals("import-held") ? PresenceText.s("import.held") : PresenceText.f("import.refused", r);
    }
    static byte[] utf8(String s) { return s.getBytes(StandardCharsets.UTF_8); }
}
