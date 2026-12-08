package org.pocol.node;

import java.util.ArrayList;
import java.util.HashMap;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/** Stage 4 PR C2 (owner decision C2 A1): the app's side of request ids. Every command the engine accepts comes back with
 *  its request id and the engine run that will answer it; each status carries that run, the answers kept by id
 *  (responses, presenceResponses, lastWithdrawal), the highest id accepted and the ids still queued. An awaited request
 *  is answered from those only: by its own id, never by position, and never from another engine run. No Android types:
 *  the host JVM tests use this class unchanged. Main thread only. */
final class Replies {
    /** One outcome for an awaited request. `response` is the engine's answer, or null when it was `lost` (answered but
     *  no longer kept) or the engine `restarted` before answering. */
    static final class Answer {
        final long id; final String kind; final Map<String, Object> response; final boolean lost, restarted;
        Answer(long id, String kind, Map<String, Object> response, boolean lost, boolean restarted) { this.id = id; this.kind = kind; this.response = response; this.lost = lost; this.restarted = restarted; }
    }
    /** At most this many requests are awaited; the oldest is given up beyond (the engine queues at most 8 plus withdrawals). */
    static final int MAX_AWAITED = 32;
    private String run = "";
    private final LinkedHashMap<Long, String> awaiting = new LinkedHashMap<>();
    /** Requests given up by `accepted` (another engine run, or over the cap), reported by the next `drainDropped`. */
    private final List<Answer> dropped = new ArrayList<>();

    /** The service's reply to a command: {"queued":true,"id":n,"run":r} (returns null) or an error (returns its text). */
    String accepted(Map<String, Object> reply, String kind) {
        if (reply == null) return "Wallet service unavailable";
        if (reply.containsKey("error")) return Json.str(reply, "error").isEmpty() ? "Wallet command failed" : Json.str(reply, "error");
        long id = Json.num(reply, "id", -1); String r = Json.str(reply, "run");
        if (!Json.flag(reply, "queued") || id <= 0 || r.isEmpty()) return "Wallet command failed";
        // Review C2: never silently. A new run means the requests of the old one can no longer be answered; over the cap
        // the oldest is given up as lost.
        if (!r.equals(run)) { for (Map.Entry<Long, String> e : awaiting.entrySet()) dropped.add(new Answer(e.getKey(), e.getValue(), null, false, true)); awaiting.clear(); run = r; }
        if (awaiting.size() >= MAX_AWAITED) { Iterator<Map.Entry<Long, String>> it = awaiting.entrySet().iterator(); Map.Entry<Long, String> e = it.next(); dropped.add(new Answer(e.getKey(), e.getValue(), null, true, false)); it.remove(); }
        awaiting.put(id, kind);
        return null;
    }
    /** The requests `accepted` gave up since the last call (each reported once). */
    List<Answer> drainDropped() { List<Answer> o = new ArrayList<>(dropped); dropped.clear(); return o; }
    boolean awaiting(String kind) { return awaiting.containsValue(kind); }
    int count() { return awaiting.size(); }
    /** The awaited kinds, oldest first (tests and the card). */
    List<String> kinds() { return new ArrayList<>(awaiting.values()); }

    /** The answers a status makes available, in request-id order. A status of another engine run ends every awaited
     *  request as `restarted` (its answer can never come); a status without a run (an engine before C2) answers none. */
    List<Answer> onStatus(Map<String, Object> s) {
        List<Answer> out = new ArrayList<>();
        if (s == null || awaiting.isEmpty() || !(s.get("run") instanceof String)) return out;
        if (!run.equals(s.get("run"))) {
            for (Map.Entry<Long, String> e : awaiting.entrySet()) out.add(new Answer(e.getKey(), e.getValue(), null, false, true));
            awaiting.clear(); return out;
        }
        Map<Long, Map<String, Object>> found = new HashMap<>();
        index(found, s.get("responses")); index(found, s.get("presenceResponses"));
        Object w = s.get("lastWithdrawal"); if (w instanceof Map) { List<Object> one = new ArrayList<>(); one.add(w); index(found, one); }
        long accepted = Json.num(s, "accepted", -1);
        List<Long> queued = new ArrayList<>();
        if (s.get("queued") instanceof List) for (Object q : (List<?>) s.get("queued")) if (q instanceof Long) queued.add((Long) q);
        List<Long> ids = new ArrayList<>(awaiting.keySet()); java.util.Collections.sort(ids);
        for (long id : ids) {
            Map<String, Object> r = found.get(id);
            if (r != null) out.add(new Answer(id, awaiting.remove(id), r, false, false));
            else if (accepted >= id && !queued.contains(id)) out.add(new Answer(id, awaiting.remove(id), null, true, false));
        }
        return out;
    }
    private static void index(Map<Long, Map<String, Object>> found, Object list) {
        if (!(list instanceof List)) return;
        for (Object o : (List<?>) list) {
            if (!(o instanceof Map)) continue;
            Map<String, Object> e = Json.cast(o);
            Object id = e.get("id"), r = e.get("response");
            if (id instanceof Long && r instanceof Map) found.put((Long) id, Json.cast(r));
        }
    }
    /** The engine went away (the service disconnected): nothing awaited can be answered by a later run. */
    List<Answer> disconnected() {
        List<Answer> out = new ArrayList<>();
        for (Map.Entry<Long, String> e : awaiting.entrySet()) out.add(new Answer(e.getKey(), e.getValue(), null, false, true));
        awaiting.clear(); return out;
    }
}
