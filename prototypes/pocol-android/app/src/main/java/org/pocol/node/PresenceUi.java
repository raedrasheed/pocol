package org.pocol.node;

import android.app.AlertDialog;
import android.content.Intent;
import android.graphics.Typeface;
import android.net.Uri;
import android.view.View;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.util.Map;
import java.util.function.Consumer;

/** Stage 4 PR C2: location sharing in the Android wallet (owner decisions C1 D1-D6, C2 A1-A2, A8): the Settings card,
 *  the consent question, and the manual import review, in English and Arabic (right to left). The texts and decisions
 *  come from PresenceModel and PresenceText (host-tested); this class only builds views. The engine is the authority:
 *  this asks, shows what it reports and sends set_presence. Nothing is shown unless the engine runs a presence client
 *  (never before G3). No file or network work runs on the main thread here: the answer recorded on disk and the
 *  downloader's state come from the node service, and the import is read on a background thread. */
final class PresenceUi {
    static final int IMPORT_REQUEST = 6;
    private final MainActivity a;
    private Map<String, Object> status;
    private String answer = "none", download = "idle";
    private String outcome = "";
    // Process-wide (main thread only): an import submitted before a rotation keeps its reply and verdict (review C2).
    private static String importResult = "", importSha = ""; private static long importAt;
    private static boolean importing;
    private boolean promptShown;
    /** The answer given in the role-switch question, sent once the engine confirms the miner role. */
    private String afterMode;
    private LinearLayout card;
    /** The dialogs this screen has open, dismissed when the activity is destroyed so that their listeners always run
     *  (review C2: a rotation would otherwise drop them without a dismiss and leave an import marked in progress). */
    private final java.util.List<AlertDialog> open = new java.util.ArrayList<>();
    void dismissAll() { for (AlertDialog d : new java.util.ArrayList<>(open)) try { d.dismiss(); } catch (RuntimeException ignored) {} open.clear(); }
    PresenceUi(MainActivity a) { this.a = a; }

    private int dir() { return PresenceText.arabic() ? View.LAYOUT_DIRECTION_RTL : View.LAYOUT_DIRECTION_LTR; }

    /** Every wallet status: the card, the import verdict and the startup question. `answer` and `download` come from the
     *  service (null when it runs no downloader). */
    void onStatus(Map<String, Object> s, String answer, String download, boolean presenceAwaited) {
        status = s; if (answer != null) this.answer = answer; if (download != null) this.download = download;
        String verdict = PresenceModel.importVerdict(s, importSha, importAt);
        if (verdict != null) { importSha = ""; importResult = verdict; a.notice(verdict); }
        render();
        if (!promptShown && afterMode == null && !presenceAwaited && PresenceModel.miner(s) && PresenceModel.needsAnswer(s, this.answer)) {
            promptShown = true; String mode = "renew".equals(this.answer) ? "renew" : "startup";
            a.main().post(() -> ask(mode, choice -> { if (choice != null) send(choice.equals("on")); }));
        }
    }
    /** The engine's answer to one set_presence, by request id (C2 A1). */
    void onAnswer(Replies.Answer r) {
        outcome = PresenceModel.answerText(r);
        a.notice(outcome); render();
    }
    /** The answer to the role switch: once the engine confirms the miner role, the answer given in the question is sent. */
    /** The latest status, before any answer it carries is handled. */
    void noteStatus(Map<String, Object> s) { status = s; }
    /** set_mode was not sent or was refused: the role-switch answer is dropped. */
    void cancelAfterMode() { afterMode = null; }
    void onModeAnswer(Replies.Answer r) {
        String after = afterMode; afterMode = null;
        if (after != null && r.response != null && "mode".equals(Json.str(r.response, "type")) && status != null && PresenceModel.miner(status)) send(after.equals("on"));
    }
    /** The role switch to Wallet and miner waits for an explicit answer when one is needed (cancel or close: the role does
     *  not change). `proceed` sends set_mode. */
    AlertDialog beforeMiner(Runnable proceed) {
        if (status == null || !PresenceModel.needsAnswer(status, answer)) { proceed.run(); return null; }
        return ask("role", choice -> {
            if (choice == null) { a.notice(PresenceText.s("ask.role")); return; }
            afterMode = choice; proceed.run();
        });
    }
    /** Sends set_presence at once, never held behind another pending wallet command (C1 D4); a withdrawal also drops a
     *  pending role-switch answer. The service cancels any download before the engine hears of it. */
    void send(boolean on) {
        promptShown = true; if (!on) afterMode = null;
        a.sendPresence(PresenceModel.command(on), on ? "on" : "off");
    }

    // ---- the Settings card ---------------------------------------------------------------------------------------
    /** The card's place in Settings (hidden while the engine runs no presence client). */
    void attach(LinearLayout settings) { card = a.card(settings); card.setVisibility(View.GONE); render(); }
    void detach() { card = null; }
    void render() {
        if (card == null) return;
        card.removeAllViews();
        PresenceModel.Card k = status == null ? null : PresenceModel.card(status, answer, download, PresenceCore.Gate.of(status).open, outcome, importResult);
        if (k == null) { card.setVisibility(View.GONE); return; }
        card.setVisibility(View.VISIBLE); card.setLayoutDirection(dir());
        LinearLayout head = new LinearLayout(a); head.setGravity(android.view.Gravity.CENTER_VERTICAL);
        TextView title = a.text(PresenceText.s("title"), 20, MainActivity.INK, true); head.addView(title, new LinearLayout.LayoutParams(0, -2, 1));
        Button lang = new Button(a); lang.setText(PresenceText.s("lang")); lang.setAllCaps(false); lang.setMinHeight(a.dp(48)); lang.setTag("lang");
        lang.setContentDescription(PresenceText.arabic() ? "English" : "Arabic, العربية");
        lang.setOnClickListener(v -> { PresenceText.lang = PresenceText.arabic() ? "en" : "ar"; render(); });
        head.addView(lang); card.addView(head);
        for (PresenceModel.Line l : k.lines) line(card, l);
        for (PresenceModel.Button b : k.buttons) {
            Button v = a.button(card, b.label, b.primary, () -> click(b.tag)); v.setTag(b.tag); v.setEnabled(b.enabled);
        }
        for (PresenceModel.Line l : k.after) line(card, l);
    }
    private void line(LinearLayout p, PresenceModel.Line l) {
        TextView t = a.text(l.text, l.size, l.tag.equals("outcome") || l.tag.equals("version") ? MainActivity.INK : MainActivity.MUTED, l.tag.equals("saved") || l.tag.equals("effective"));
        t.setTag(l.tag); t.setTextAlignment(View.TEXT_ALIGNMENT_VIEW_START); p.addView(t);
    }
    private void click(String tag) {
        switch (tag) {
            case "on": ask("settings", choice -> { if (choice != null) send(choice.equals("on")); }); break;
            case "off": send(false); break;
            case "read": ask("read", null); break;
            case "import": pickImport(); break;
            default: break;
        }
    }

    // ---- the consent question ------------------------------------------------------------------------------------
    /** Explicit, nothing preselected: two equal buttons, no default, and closing never turns sharing on. `done` gets "on",
     *  "off" or null (closed, cancelled, decided later), exactly once. */
    AlertDialog ask(String mode, Consumer<String> done) {
        if (a.isFinishing() || a.isDestroyed()) { if (done != null) done.accept(null); return null; }
        LinearLayout body = a.dialogBody();
        final String[] result = {null}; final boolean[] sent = {false}; final AlertDialog[] dialog = {null};
        Runnable[] build = new Runnable[1];
        build[0] = () -> {
            body.removeAllViews(); body.setLayoutDirection(dir());
            Button lang = new Button(a); lang.setText(PresenceText.s("lang")); lang.setAllCaps(false); lang.setTag("lang"); lang.setMinHeight(a.dp(48));
            lang.setContentDescription(PresenceText.arabic() ? "English" : "Arabic, العربية");
            lang.setOnClickListener(v -> { PresenceText.lang = PresenceText.arabic() ? "en" : "ar"; build[0].run(); if (dialog[0] != null && dialog[0].getWindow() != null) dialog[0].getWindow().getDecorView().setLayoutDirection(dir()); });
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(-2, -2); lp.gravity = android.view.Gravity.END; body.addView(lang, lp);
            TextView title = a.text(PresenceText.s(mode.equals("read") ? "title" : "ask.title"), 22, MainActivity.INK, true); title.setTag("title"); body.addView(title);
            String context = PresenceModel.context(mode); if (!context.isEmpty()) { TextView c = a.text(context, 14, MainActivity.INK, false); c.setTag("context"); body.addView(c); }
            for (String para : PresenceText.disclosure()) { TextView t = a.text(para, 14, MainActivity.MUTED, false); t.setTag("disclosure"); t.setTextAlignment(View.TEXT_ALIGNMENT_VIEW_START); body.addView(t); }
            if (mode.equals("read")) { a.button(body, PresenceText.s("ask.cancel"), false, () -> dialog[0].dismiss()).setTag("close"); return; }
            TextView none = a.text(PresenceText.s("ask.none"), 13, MainActivity.INK, false); none.setTag("none"); body.addView(none);
            // Two equal choices (same style, same size, neither first in focus), then the third way out.
            for (String[] c : new String[][]{{"on", "ask.share"}, {"off", "ask.dont"}}) {
                Button b = a.button(body, PresenceText.s(c[1]), false, () -> { result[0] = c[0]; dialog[0].dismiss(); }); b.setTag(c[0]);
            }
            a.button(body, PresenceModel.thirdButton(mode), false, () -> dialog[0].dismiss()).setTag("later");
        };
        build[0].run();
        dialog[0] = new AlertDialog.Builder(a).setView(a.scrollBody(body)).setCancelable(true).create();
        dialog[0].setOnDismissListener(d -> { open.remove(dialog[0]); if (!sent[0]) { sent[0] = true; if (done != null) done.accept(result[0]); } });
        open.add(dialog[0]);
        // Set before show(): the window's first layout pass replaces a direction still unset (inherit) when it was added
        // with the configuration's (LTR for an English device), so a direction set only after show() is lost (C2 CI).
        if (dialog[0].getWindow() != null) dialog[0].getWindow().getDecorView().setLayoutDirection(dir());
        dialog[0].show(); a.styleDialog(dialog[0]);
        if (dialog[0].getWindow() != null) dialog[0].getWindow().getDecorView().setLayoutDirection(dir());
        return dialog[0];
    }

    // ---- manual import (C1 D1): review, then the exact reviewed bytes go to the engine, which decides ---------------
    void pickImport() {
        if (importing) { a.notice(PresenceText.s("import.busy")); return; }
        if (status == null || !PresenceCore.Gate.of(status).open) { a.notice(PresenceText.s("import.when")); return; }
        try {
            a.startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*")
                .putExtra(Intent.EXTRA_MIME_TYPES, new String[]{"application/json", "text/plain", "application/octet-stream"}), IMPORT_REQUEST);
        } catch (RuntimeException e) { a.notice(PresenceText.s("import.unreadable")); }
    }
    /** The picked document, read on a background thread (at most 65,537 bytes), then reviewed. */
    void onPicked(Uri uri, String name) {
        if (uri == null) return;
        importing = true;
        new Thread(() -> {
            byte[] doc = null; String err = null;
            try (InputStream in = a.getContentResolver().openInputStream(uri)) {
                if (in == null) throw new IOException("no stream");
                ByteArrayOutputStream out = new ByteArrayOutputStream(); byte[] b = new byte[8192]; int n;
                // At most 65,537 bytes are read: one past the limit tells an oversized file.
                while (out.size() <= PresenceCore.Tune.MAX_DOCUMENT && (n = in.read(b, 0, Math.min(b.length, PresenceCore.Tune.MAX_DOCUMENT + 1 - out.size()))) != -1) out.write(b, 0, n);
                if (out.size() > PresenceCore.Tune.MAX_DOCUMENT) err = PresenceText.s("import.big");
                if (err == null) doc = out.toByteArray();
                if (doc != null && doc.length == 0) { doc = null; err = PresenceText.s("import.unreadable"); }
            } catch (IOException | RuntimeException e) { err = PresenceText.s("import.unreadable"); }
            final byte[] d = doc; final String e = err;
            a.main().post(() -> { if (d == null) { importing = false; a.notice(e); } else review(name == null ? "" : name, d, PresenceModel.sha256(d)); });
        }, "presence-import-read").start();
    }
    AlertDialog review(String fileName, byte[] doc, String sha) {
        if (a.isFinishing() || a.isDestroyed()) { importing = false; return null; }
        LinearLayout body = a.dialogBody(); body.setLayoutDirection(dir());
        body.addView(a.text(PresenceText.s("review.title"), 22, MainActivity.INK, true));
        body.addView(a.text(PresenceText.s("review.file") + fileName, 14, MainActivity.INK, false));
        body.addView(a.text(PresenceText.f("review.size", doc.length), 14, MainActivity.INK, false));
        body.addView(a.text(PresenceText.s("review.sha"), 13, MainActivity.MUTED, false));
        TextView shaView = a.text(sha, 13, MainActivity.INK, false); shaView.setTypeface(Typeface.MONOSPACE); shaView.setTextIsSelectable(true); shaView.setTag("sha");
        shaView.setLayoutDirection(View.LAYOUT_DIRECTION_LTR); shaView.setTextDirection(View.TEXT_DIRECTION_LTR); body.addView(shaView);
        TextView warn = a.text(PresenceText.s("review.unverified"), 14, MainActivity.BLUE, true); body.addView(warn);
        TextView claims = a.text(PresenceModel.claims(doc), 14, MainActivity.INK, false); claims.setTag("claims"); body.addView(claims);
        body.addView(a.text(PresenceText.s("review.how"), 13, MainActivity.MUTED, false));
        final boolean[] ok = {false}; final AlertDialog[] dialog = {null};
        a.button(body, PresenceText.s("review.apply"), true, () -> { ok[0] = true; dialog[0].dismiss(); }).setTag("apply");
        a.button(body, PresenceText.s("ask.cancel"), false, () -> dialog[0].dismiss()).setTag("cancel");
        dialog[0] = new AlertDialog.Builder(a).setView(a.scrollBody(body)).setCancelable(true).create();
        dialog[0].setOnDismissListener(d -> { open.remove(dialog[0]); if (ok[0]) submit(doc, sha); else importing = false; });
        open.add(dialog[0]);
        // Set before show(): the window's first layout pass replaces a direction still unset (inherit) when it was added
        // with the configuration's (LTR for an English device), so a direction set only after show() is lost (C2 CI).
        if (dialog[0].getWindow() != null) dialog[0].getWindow().getDecorView().setLayoutDirection(dir());
        dialog[0].show(); a.styleDialog(dialog[0]);
        if (dialog[0].getWindow() != null) dialog[0].getWindow().getDecorView().setLayoutDirection(dir());
        return dialog[0];
    }
    /** The reviewed bytes, unchanged, to the service, which writes them off the main thread while the gate holds. */
    private void submit(byte[] doc, String sha) {
        long at = System.currentTimeMillis() / 1000;
        if (!a.sendImport(doc)) { importing = false; importResult = PresenceText.s("import.notsent") + "unavailable"; a.notice(importResult); render(); return; }
        importSha = sha; importAt = at; importResult = "";
    }
    /** The service's answer to the import: "" (written; the engine decides next) or why it was not written. */
    void onImportReply(String result) {
        importing = false;
        if (result != null && result.isEmpty()) importResult = PresenceText.f("import.sent", importSha);
        else { importSha = ""; importResult = PresenceText.s("import.notsent") + result; }
        a.notice(importResult); render();
    }
    /** The engine went away: an import's verdict and a role-switch answer can no longer come. */
    void disconnected() { afterMode = null; importing = false; }
}
