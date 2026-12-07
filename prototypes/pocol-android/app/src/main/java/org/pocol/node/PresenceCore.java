package org.pocol.node;

import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.channels.SeekableByteChannel;
import java.nio.charset.CharacterCodingException;
import java.nio.charset.CodingErrorAction;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.NoSuchFileException;
import java.nio.file.OpenOption;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.nio.file.StandardOpenOption;
import java.nio.file.attribute.BasicFileAttributes;
import java.nio.file.attribute.PosixFilePermissions;
import java.security.SecureRandom;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.Executor;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.ScheduledFuture;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicLong;
import java.util.function.BooleanSupplier;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/** Stage 4 PR C2: the Android configuration downloader's logic (VA-SPEC §8.10, §8.24; owner decisions B6 A6-A8, C1 D3-D4
 *  and C2 A3-A6), ported from the Windows wallet's PresenceDownloader.cs. The engine decides when a refresh is wanted
 *  (the marker presence-fetch-wanted, written only while its gate holds) and is the only authority on configurations:
 *  it verifies and adopts what this downloader leaves in incoming/. This code only downloads, and only while the
 *  engine's gate holds, read afresh from the engine's own status before every request, after every wait and before
 *  publication. No Android types: the platform parts (TLS, file publication, file events, power and data-saver
 *  checks, the monotonic clock) come in through the interfaces below (PresenceAndroid), and the host JVM tests run this
 *  class with fakes. */
final class PresenceCore {
    private PresenceCore() {}

    /** The timing and size rules (the approved values; tests shorten the times). */
    static final class Tune {
        static final int MAX_DOCUMENT = 65536;
        static final int MAX_URLS = 4;
        /** C1 D4: a status not seen to advance within this many seconds (monotonic) closes the gate. */
        double staleSeconds = 5;
        /** C1 D4: hard deadline of one request, connection to last byte. */
        double requestSeconds = 60;
        /** C1 D4: random gap between two URLs of one pass. */
        double gapMinSeconds = 5, gapMaxSeconds = 30;
        /** C1 D3: random delay after the service starts before the first pass. */
        double startMinSeconds = 30, startMaxSeconds = 300;
        /** C1 D3: waits after the k-th consecutive pass the engine did not end (1, 2, 4, 8, then 12 h), plus up to 10%. */
        double[] backoffHours = {1, 2, 4, 8, 12};
        /** How often a running pass reads the engine's status (no timer runs while no pass does). */
        int watchdogMillis = 250;
        /** How long a check waits for the engine's status to advance (it publishes every 2 s). */
        double freshWaitSeconds = 3;
        int freshPollMillis = 250;
    }

    /** What one engine status says about the download (strict: any missing or malformed field means closed). */
    static final class Gate {
        boolean open; String reason = ""; final List<String> urls = new ArrayList<>(); boolean fetchWanted;
        /** The engine run and status count (C2 A1): an advancing count shows the status is current. */
        String run = ""; long seq = -1;
        static Gate closed(String why) { Gate g = new Gate(); g.reason = why; return g; }
        /** The download gate from one wallet status: the role is miner with mining on, the engine runs a presence client
         *  whose gate (eligible, miner role, consent, key armed, activity, configFetch) holds, its state is active, its
         *  incoming directory usable, and it lists 1-4 valid configuration URLs. */
        static Gate of(Map<String, Object> s) {
            Gate g = new Gate();
            try {
                if (s == null) { g.reason = "no-status"; return g; }
                Object run = s.get("run"), seq = s.get("statusSeq");
                if (!(run instanceof String) || !(seq instanceof Long)) { g.reason = "no-sequence"; return g; }
                g.run = (String) run; g.seq = (Long) seq;
                if (!"miner".equals(s.get("appMode"))) { g.reason = "not-miner-role"; return g; }
                if (!Json.flag(s, "miningEnabled")) { g.reason = "mining-off"; return g; }
                Map<String, Object> p = Json.obj(s, "presence");
                if (p == null || !Json.flag(p, "available")) { g.reason = "unavailable"; return g; }
                Map<String, Object> c = Json.obj(p, "client");
                if (c == null) { g.reason = "unavailable"; return g; }
                Map<String, Object> gate = Json.obj(c, "gate");
                if (gate == null) { g.reason = "malformed"; return g; }
                for (String k : new String[]{"eligible", "minerRole", "consent", "miningKeyArmed", "activity", "configFetch"})
                    if (!Json.flag(gate, k)) { g.reason = "gate-" + k; return g; }
                if (!"active".equals(c.get("state"))) { g.reason = "not-active"; return g; }
                Object inc = c.get("incoming");
                if (inc != null && inc != Json.NULL) { g.reason = "incoming-" + inc; return g; }
                Object urls = c.get("configUrls");
                if (!(urls instanceof List)) { g.reason = "malformed"; return g; }
                for (Object u : (List<?>) urls) {
                    if (!(u instanceof String) || !Files2.urlOk((String) u)) { g.reason = "bad-url"; g.urls.clear(); return g; }
                    g.urls.add((String) u);
                }
                if (g.urls.size() < 1 || g.urls.size() > Tune.MAX_URLS) { g.reason = "no-urls"; g.urls.clear(); return g; }
                Object fw = c.get("fetchWanted");
                if (!(fw instanceof Boolean)) { g.reason = "malformed"; g.urls.clear(); return g; }
                g.fetchWanted = (Boolean) fw; g.open = true; return g;
            } catch (RuntimeException e) { return closed("malformed"); }
        }
    }

    /** Read-only checks of the engine's files, made by the app on its own (never instead of the engine's gate). Links are
     *  never followed. */
    static final class Files2 {
        static final String CONSENT = "presence.json", WITHDRAWN = "presence-withdrawn", MARKER = "presence-fetch-wanted",
            SCHEDULE = "presence-download.json", INCOMING = "incoming";
        private static final Pattern URL = Pattern.compile("^https://[A-Za-z0-9.-]{1,253}(/[A-Za-z0-9._~/-]*)?$");
        /** VA-SPEC §8.4: https://host[/path], the path of A-Z a-z 0-9 . _ ~ / - with no //, no port, user, query or
         *  fragment, at most 200 characters. */
        static boolean urlOk(String u) {
            if (u == null || u.length() > 200 || !URL.matcher(u).matches()) return false;
            String rest = u.substring(8); int slash = rest.indexOf('/');
            return slash < 0 || !rest.substring(slash).contains("//");
        }
        /** Exists in any form (a file, a directory, a link), or cannot be ruled out (any error but "not found"). */
        static boolean present(Path p) {
            try { Files.readAttributes(p, BasicFileAttributes.class, LinkOption.NOFOLLOW_LINKS); return true; }
            catch (NoSuchFileException e) { return false; }
            catch (IOException | RuntimeException e) { return true; }
        }
        /** A regular file (not a link) of at most `max` bytes; null otherwise. */
        static byte[] readSmall(Path p, int max) {
            try {
                if (!Files.readAttributes(p, BasicFileAttributes.class, LinkOption.NOFOLLOW_LINKS).isRegularFile()) return null;
                try (SeekableByteChannel ch = Files.newByteChannel(p, StandardOpenOption.READ, LinkOption.NOFOLLOW_LINKS)) {
                    ByteBuffer b = ByteBuffer.allocate(max + 1);
                    while (b.hasRemaining() && ch.read(b) > 0) { }
                    if (b.position() > max) return null;
                    byte[] o = new byte[b.position()]; b.flip(); b.get(o); return o;
                }
            } catch (IOException | RuntimeException e) { return null; }
        }
        static String utf8(byte[] raw) {
            try { return StandardCharsets.UTF_8.newDecoder().onMalformedInput(CodingErrorAction.REPORT).onUnmappableCharacter(CodingErrorAction.REPORT).decode(ByteBuffer.wrap(raw)).toString(); }
            catch (CharacterCodingException e) { return null; }
        }
        /** The consent the app accepts on its own: exactly the bytes the engine writes for "on" at the current disclosure
         *  version, and no withdrawal record. Anything else (missing, malformed, obsolete, another version) is off. */
        static boolean consentOn(Path home) {
            if (present(home.resolve(WITHDRAWN))) return false;
            byte[] raw = readSmall(home.resolve(CONSENT), 4096); if (raw == null) return false;
            String s = utf8(raw); if (s == null) return false;
            String want = "{\"consent\":\"on\",\"disclosureVersion\":" + PresenceText.DISCLOSURE_VERSION + "}";
            return s.equals(want) || s.equals(want + "\n");
        }
        private static final Pattern ANSWER = Pattern.compile("^\\{\"consent\":\"(on|off)\",\"disclosureVersion\":([0-9]{1,9})\\}\\n?$");
        /** What the files of this home record (read only; the engine decides what they mean): "on" (current version),
         *  "off" (any answer of off, or a withdrawal record), "renew" (on, for another disclosure version) or "none" (no
         *  answer, or an unreadable or malformed file, which is off and asks again; never read as on). */
        static String answer(Path home) {
            if (present(home.resolve(WITHDRAWN))) return "off";
            byte[] raw = readSmall(home.resolve(CONSENT), 4096); if (raw == null) return "none";
            String s = utf8(raw); if (s == null) return "none";
            Matcher m = ANSWER.matcher(s); if (!m.matches()) return "none";
            if (m.group(1).equals("off")) return "off";
            return Integer.parseInt(m.group(2)) == PresenceText.DISCLOSURE_VERSION ? "on" : "renew";
        }
        /** The marker's URLs ({"version":1,"configUrls":[1-4 distinct valid URLs]} and nothing else), or null. */
        static List<String> markerUrls(Path home) {
            byte[] raw = readSmall(home.resolve(MARKER), 4096); if (raw == null) return null;
            String text = utf8(raw); if (text == null) return null;
            Map<String, Object> d = Json.object(text);
            if (d == null || d.size() != 2 || !Long.valueOf(1).equals(d.get("version")) || !(d.get("configUrls") instanceof List)) return null;
            List<String> o = new ArrayList<>();
            for (Object x : (List<?>) d.get("configUrls")) {
                if (!(x instanceof String) || !urlOk((String) x) || o.contains(x)) return null;
                o.add((String) x);
            }
            return o.size() >= 1 && o.size() <= Tune.MAX_URLS ? o : null;
        }
        static boolean sameSet(List<String> a, List<String> b) { return a != null && b != null && a.size() == b.size() && new HashSet<>(a).equals(new HashSet<>(b)); }
    }

    /** Wall and monotonic time (Android: System.currentTimeMillis and SystemClock.elapsedRealtime; tests shift them). */
    interface Clock { long wallSeconds(); double monoSeconds(); }

    /** Makes a directory's entries durable (fsync of the directory). */
    interface DirSync { void sync(Path dir) throws IOException; }

    /** C1 D3: presence-download.json, the next permitted automatic pass and the count of consecutive passes the engine did
     *  not end. Private, bounded (256 bytes read), written through a new private temporary file (no link followed),
     *  synced, renamed over the file, and the directory synced; only times and a count. */
    static final class Schedule {
        long next; int failures;
        /** The file was corrupt or dated too far ahead: the corrected value must be written back (once). */
        boolean rewrite;
        boolean missing;
        private static final Pattern FORM = Pattern.compile("^\\{\"version\":1,\"next\":([0-9]{1,12}),\"failures\":([0-9])\\}\\n?$");
        /** A missing file: no constraint. A corrupt, unreadable or unsafe one: wait an hour (fewer fetches, never more). A
         *  next time further ahead than any wait this policy writes (the clock went back): that longest wait from now. */
        static Schedule load(Path path, long now, Tune t) {
            Schedule s = new Schedule();
            s.missing = !Files2.present(path); if (s.missing) return s;
            byte[] raw = Files2.readSmall(path, 256);
            Matcher m = raw == null ? null : FORM.matcher(new String(raw, StandardCharsets.ISO_8859_1));
            if (m == null || !m.matches()) { s.next = now + (long) (t.backoffHours[0] * 3600); s.failures = 1; s.rewrite = true; return s; }
            s.next = Long.parseLong(m.group(1)); s.failures = Math.min(Integer.parseInt(m.group(2)), t.backoffHours.length);
            long longest = (long) (t.backoffHours[t.backoffHours.length - 1] * 3600 * 1.1) + 1;
            if (s.next > now + longest) { s.next = now + longest; s.rewrite = true; }
            return s;
        }
        static String text(long next, int failures) { return "{\"version\":1,\"next\":" + next + ",\"failures\":" + failures + "}\n"; }
        /** Atomic replace; false when it could not be done. Callers serialize it (the downloader's schedule lock). */
        static boolean save(Path path, long next, int failures, DirSync dirSync) {
            Path tmp = path.resolveSibling(path.getFileName() + ".tmp");
            byte[] b = text(next, failures).getBytes(StandardCharsets.US_ASCII);
            try {
                if (Files2.present(tmp)) {
                    if (!Files.readAttributes(tmp, BasicFileAttributes.class, LinkOption.NOFOLLOW_LINKS).isRegularFile()) return false;
                    Files.delete(tmp);
                }
                if (Files2.present(path) && !Files.readAttributes(path, BasicFileAttributes.class, LinkOption.NOFOLLOW_LINKS).isRegularFile()) return false;
                Set<OpenOption> o = new HashSet<>(); Collections.addAll(o, StandardOpenOption.CREATE_NEW, StandardOpenOption.WRITE, LinkOption.NOFOLLOW_LINKS);
                try (java.nio.channels.FileChannel ch = java.nio.channels.FileChannel.open(tmp, o, PosixFilePermissions.asFileAttribute(PosixFilePermissions.fromString("rw-------")))) {
                    ByteBuffer buf = ByteBuffer.wrap(b); while (buf.hasRemaining()) ch.write(buf); ch.force(true);
                }
                Files.move(tmp, path, StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
                if (dirSync != null) dirSync.sync(path.getParent());
                byte[] back = Files2.readSmall(path, 256);
                return back != null && new String(back, StandardCharsets.US_ASCII).equals(text(next, failures));
            } catch (IOException | RuntimeException e) {
                try { Files.deleteIfExists(tmp); } catch (IOException | RuntimeException ignored) {}
                return false;
            }
        }
    }

    /** A cancellation signal: its listeners run on a background executor (never on the caller's thread, which may be a
     *  main thread), so that closing a connection never blocks the caller. */
    static final class Cancel {
        private final Executor listeners; private final List<Runnable> on = new ArrayList<>(); private boolean cancelled;
        Cancel(Executor listeners) { this.listeners = listeners; }
        synchronized boolean cancelled() { return cancelled; }
        void cancel() {
            List<Runnable> run;
            synchronized (this) { if (cancelled) return; cancelled = true; notifyAll(); run = new ArrayList<>(on); on.clear(); }
            for (Runnable r : run) listeners.execute(r);
        }
        /** Runs `r` on cancellation (at once, on the executor, if already cancelled). Returns a handle that removes it. */
        Runnable onCancel(Runnable r) {
            synchronized (this) { if (!cancelled) { on.add(r); return () -> { synchronized (this) { on.remove(r); } }; } }
            listeners.execute(r); return () -> {};
        }
        /** Waits `seconds` or until cancelled; false when cancelled. */
        synchronized boolean await(double seconds) {
            long end = System.nanoTime() + (long) (Math.max(0, seconds) * 1e9);
            while (!cancelled) { long left = end - System.nanoTime(); if (left <= 0) return true; try { TimeUnit.NANOSECONDS.timedWait(this, left); } catch (InterruptedException e) { Thread.currentThread().interrupt(); return false; } }
            return false;
        }
    }

    /** One HTTPS download. Returns the body, or null with error[0] set. */
    interface Fetch { byte[] fetch(String url, Cancel cancel, double deadlineSeconds, String[] error); }
    /** Publication into incoming/ under `prefix`<n>.json; `stillOpen` is asked last, just before the name is taken.
     *  Returns the name, or null with error[0] set. */
    interface Incoming {
        String publish(byte[] doc, String prefix, BooleanSupplier stillOpen, String[] error);
        /** Whether publication can work here at all; checked before a pass makes any request (review C2: no download
         *  that could never be handed to the engine). Null when it can, else why not. */
        default String unusable() { return null; }
    }
    /** The engine's current status text (Native.status), or null when no engine runs. */
    interface StatusSource { String read(); }
    /** C2 A4: why background data must wait now (Battery Saver, Data Saver, Doze), or null. */
    interface Energy { String restriction(); }

    /** The index n of `prefix`<n>.json (1-99999999, no leading zero), or -1 for any other name. */
    static long incomingIndex(String name, String prefix) {
        if (name == null || !name.startsWith(prefix) || !name.endsWith(".json")) return -1;
        String n = name.substring(prefix.length(), name.length() - 5);
        if (n.length() < 1 || n.length() > 8 || (n.length() > 1 && n.charAt(0) == '0')) return -1;
        for (int k = 0; k < n.length(); k++) if (n.charAt(k) < '0' || n.charAt(k) > '9') return -1;
        return Long.parseLong(n);
    }
    static final long MAX_INDEX = 99999999L;

    /** At most `max` bytes from `in`: reading stops at max + 1, and a body that long is refused (whatever the headers). */
    static byte[] readBounded(java.io.InputStream in, int max, Cancel cancel, String[] error) throws IOException {
        byte[] buf = new byte[max + 1]; int n = 0, r;
        while (n < buf.length) {
            if (cancel != null && cancel.cancelled()) { error[0] = "cancelled"; return null; }
            r = in.read(buf, n, buf.length - n); if (r < 0) break; n += r;
        }
        if (n > max) { error[0] = "too-large"; return null; }
        byte[] o = new byte[n]; System.arraycopy(buf, 0, o, 0, n); return o;
    }

    /** The downloader (owner decision C2 A3): woken by file events on the engine's home (the marker appearing or going),
     *  by power and data-saver changes and by the user's own commands, never by a recurring timer while it has nothing
     *  to do. One pass at a time on a background thread; a watchdog reads the engine's status only while a pass runs and
     *  cancels it at once when the gate closes, the status goes stale, the engine exits, or the user withdraws, turns
     *  mining off or switches to wallet only. */
    static final class Downloader {
        final Path home; final Fetch fetch; final Incoming incoming; final Clock clock; final Tune tune;
        final StatusSource status; final Energy energy; final DirSync dirSync;
        /** Every check, decision and status read runs here, in order; never on a main thread. */
        final ScheduledExecutorService control;
        /** Cancellation listeners (closing a connection) and the pass itself. */
        private final ExecutorService cancels, passes;
        private final Object sync = new Object();
        /** Why the user's own action keeps downloads closed ("withdraw", "mining-off", "wallet-only", "stopping"):
         *  each is lifted only by its own opposite action, accepted by the engine (review C2). */
        private final Set<String> closed = new HashSet<>();
        private boolean shut;
        /** No pass before this monotonic time: the C1 D3 start delay is set at construction (review C2: a file event or a
         *  broadcast arriving before `start` must not skip it), then each pass's backoff. */
        private Cancel running; private double closedAt = -1, monoNext;
        /** Consecutive checks that found the marker but no current status (the engine busy or not publishing yet). */
        private int transientRetries;
        private ScheduledFuture<?> recheck, watchdog; private double recheckAt = Double.POSITIVE_INFINITY;
        /** Status freshness (C2 A1): the run and count last read, when, and until when the status is known current. */
        private String lastRun; private long lastSeq = -1; private double lastReadAt = Double.NEGATIVE_INFINITY, freshUntil = Double.NEGATIVE_INFINITY;
        private Gate lastGate = Gate.closed("not-read");
        /** The engine adopted a configuration (the marker went while the gate held) during the running pass. */
        private boolean adoptedDuringPass;
        /** A check found a pass running (a network or power change, a file event): one more check when it ends. */
        private boolean wokeDuringPass;
        private final Object scheduleLock = new Object();
        private final AtomicLong reservations = new AtomicLong();
        private volatile int knownFailures = -1;
        private final SecureRandom rng = new SecureRandom();
        /** The answer recorded on disk ("on", "off", "renew", "none"), kept current from file events off the main thread. */
        volatile String answer = "none";
        // Measurements (VA-SPEC §8.24): passes, requests, bytes, outcomes, cancellation latency, wake-ups and status reads.
        final AtomicLong passCount = new AtomicLong(), requests = new AtomicLong(), bytesIn = new AtomicLong(), published = new AtomicLong(),
            rejected = new AtomicLong(), cancelledPasses = new AtomicLong(), watchdogTicks = new AtomicLong(), skipped = new AtomicLong(),
            statusReads = new AtomicLong(), wakeups = new AtomicLong(), fileEvents = new AtomicLong();
        volatile double lastCancelSeconds = -1; volatile String lastError = "", state = "idle"; volatile boolean suspended;

        Downloader(Path home, Fetch fetch, Incoming incoming, Clock clock, Tune tune, StatusSource status, Energy energy, DirSync dirSync) {
            this.home = home; this.fetch = fetch; this.incoming = incoming; this.clock = clock; this.tune = tune;
            this.status = status; this.energy = energy; this.dirSync = dirSync;
            control = Executors.newSingleThreadScheduledExecutor(r -> daemon(r, "presence-control"));
            cancels = Executors.newSingleThreadExecutor(r -> daemon(r, "presence-cancel"));
            passes = Executors.newSingleThreadExecutor(r -> daemon(r, "presence-download"));
            monoNext = clock.monoSeconds() + tune.startMinSeconds + rand() * (tune.startMaxSeconds - tune.startMinSeconds);
        }
        private static Thread daemon(Runnable r, String name) { Thread t = new Thread(r, name); t.setDaemon(true); return t; }
        double rand() { return rng.nextDouble(); }

        /** C1 D3: after a random start delay, the first check (a marker left from before is picked up then). */
        void start() {
            post(this::refreshAnswer);
            synchronized (sync) { scheduleRecheckLocked(Math.max(0, monoNext - clock.monoSeconds())); }
        }
        /** Runs `r` on the control thread (dropped after shutdown). */
        void post(Runnable r) { try { control.execute(guard(r)); } catch (RuntimeException ignored) {} }
        /** Every task's entry point: nothing thrown here may end the process (the node and mining run in it). */
        private Runnable guard(Runnable r) { return () -> { try { r.run(); } catch (Throwable e) { lastError = "internal:" + e.getClass().getSimpleName(); } }; }

        /** A file event in the home directory: `name` changed (null: unknown, after an overflow or a re-watch). */
        void onFileEvent(String name, boolean removed) {
            fileEvents.incrementAndGet();
            if (name != null && !name.equals(Files2.MARKER) && !name.equals(Files2.CONSENT) && !name.equals(Files2.WITHDRAWN)) return;
            post(() -> {
                if (name == null || !name.equals(Files2.MARKER)) refreshAnswer();
                if (name != null && name.equals(Files2.MARKER) && removed) markerRemoved(); else evaluate();
            });
        }
        /** Power or data-saver state changed: check again (resume, or cancel a running pass). */
        void onEnvironmentChanged() { post(this::evaluate); }
        void refreshAnswer() { answer = Files2.answer(home); }

        /** The user withdrew (`withdraw`), turned mining off (`mining-off`) or chose wallet only (`wallet-only`), called
         *  before the command reaches the engine, or the engine is stopping (`stopping`): cancel now, from any thread,
         *  without blocking; nothing starts again until every reason is lifted by `reopen`. */
        /** Returns whether this reason was newly set (not already closing downloads). */
        boolean close(String why) {
            synchronized (sync) { boolean added = closed.add(why); cancelLocked("user:" + why); cancelRecheckLocked(); return added; }
        }
        /** The opposite action, once the engine accepted it (consent: `withdraw`; mining on: `mining-off`; the miner role:
         *  `wallet-only`), lifts that reason only; the engine's gate decides the rest. */
        void reopen(String why) { boolean open; synchronized (sync) { closed.remove(why); open = closed.isEmpty(); } if (open) post(this::evaluate); }
        private boolean closedByUser() { return !closed.isEmpty(); }
        void shutdown() {
            synchronized (sync) { shut = true; closed.add("shutdown"); cancelLocked("shutdown"); cancelRecheckLocked(); }
            control.shutdownNow(); passes.shutdown(); cancels.shutdown();
        }
        private void cancelLocked(String why) {
            if (running != null && !running.cancelled()) { closedAt = clock.monoSeconds(); lastError = why; running.cancel(); }
        }
        private void scheduleRecheckLocked(double seconds) {
            if (shut) return;
            double at = clock.monoSeconds() + Math.max(0, seconds);
            if (recheck != null && !recheck.isDone() && recheckAt <= at) return;
            if (recheck != null) recheck.cancel(false);
            recheckAt = at;
            try { recheck = control.schedule(guard(this::evaluate), (long) Math.ceil(Math.max(0, seconds) * 1000), TimeUnit.MILLISECONDS); }
            catch (RuntimeException ignored) {}
        }
        private void cancelRecheckLocked() { if (recheck != null) { recheck.cancel(false); recheck = null; recheckAt = Double.POSITIVE_INFINITY; } }

        /** Reads the engine's status once and records whether it is current: its count must be seen to change between two
         *  reads, and it stays current for `staleSeconds` after the earlier of the two. */
        Gate read() {
            statusReads.incrementAndGet();
            String raw = status.read();
            Gate g = Gate.of(raw == null ? null : Json.object(raw));
            double now = clock.monoSeconds();
            synchronized (sync) {
                if (g.seq < 0) { lastRun = null; lastSeq = -1; freshUntil = Double.NEGATIVE_INFINITY; }
                else if (!g.run.equals(lastRun)) { lastRun = g.run; lastSeq = g.seq; freshUntil = Double.NEGATIVE_INFINITY; }
                // Only an increase counts (two threads read; an older read arriving late must not extend the window).
                else if (g.seq > lastSeq) { lastSeq = g.seq; freshUntil = lastReadAt + tune.staleSeconds; }
                lastReadAt = now;
                if (now > freshUntil) { Gate stale = Gate.closed(g.seq < 0 ? g.reason : "stale"); stale.run = g.run; stale.seq = g.seq; lastGate = stale; return stale; }
                lastGate = g; return g;
            }
        }
        /** A current status, waiting briefly for the engine's next publication if needed (control thread only). */
        Gate fresh() {
            Gate g = read();
            double end = clock.monoSeconds() + tune.freshWaitSeconds;
            while ("stale".equals(g.reason) && clock.monoSeconds() < end) {
                try { Thread.sleep(tune.freshPollMillis); } catch (InterruptedException e) { Thread.currentThread().interrupt(); return g; }
                synchronized (sync) { if (shut) return g; }
                g = read();
            }
            return g;
        }

        /** The decision, on the control thread: cancel what the engine no longer allows, reset the schedule once the engine
         *  wants nothing, or start a pass when everything allows it. */
        void evaluate() {
            wakeups.incrementAndGet();
            synchronized (sync) { if (shut) return; }
            boolean present = Files2.present(home.resolve(Files2.MARKER));
            boolean passRunning; synchronized (sync) { passRunning = running != null; }
            if (!present && !passRunning) {
                synchronized (sync) { transientRetries = 0; }
                // Nothing wanted by the engine (or the gate closed and the engine removed the marker): no status read
                // unless a reset of the schedule may be due.
                if (knownFailures != 0) { Gate g = fresh(); if (g.open && !g.fetchWanted) resetFailures(reservations.get()); }
                synchronized (sync) { cancelRecheckLocked(); }
                return;
            }
            Gate g = fresh();
            String restricted = energy == null ? null : energy.restriction();
            synchronized (sync) {
                if (!g.open) {
                    cancelLocked("gate:" + g.reason);
                    // Review C2: the app could not read a current status (the engine busy, starting, or not publishing):
                    // the engine did not close its gate and will not rewrite an unchanged marker, so check again later,
                    // a bounded number of times. A gate the engine reports closed needs no check (its next marker
                    // write is an event).
                    boolean transientReason = g.reason.equals("stale") || g.reason.equals("no-status") || g.reason.equals("no-sequence");
                    if (transientReason && running == null) {
                        // 30 s, 60 s, ... at most an hour apart, only while the marker is there and no status is current.
                        double wait = Math.min(3600, 30 * Math.pow(2, Math.min(transientRetries, 7)));
                        transientRetries++; scheduleRecheckLocked(wait);
                    } else { transientRetries = 0; cancelRecheckLocked(); }
                    return;
                }
                transientRetries = 0;
                if (restricted != null) { cancelLocked("restricted:" + restricted); if (running == null) state = "restricted"; return; }
                if ("restricted".equals(state) && running == null) state = "idle";
                if (closedByUser()) return;
                if (!g.fetchWanted) { if (running != null) adoptedDuringPass = true; }
                // Review C2: a change seen while a pass runs is remembered, and checked once the pass ends.
                if (running != null) { wokeDuringPass = true; return; }
            }
            if (!g.fetchWanted) { if (knownFailures != 0) resetFailures(reservations.get()); return; }
            synchronized (sync) {
                if (suspended) return;
                double now = clock.monoSeconds();
                if (now < monoNext) { scheduleRecheckLocked(monoNext - now); return; }
            }
            startPass();
        }
        /** The marker went. While a pass runs, a fresh status tells an adoption (the gate still holds: the pass fetches its
         *  remaining URLs) from a closed gate (the pass is cancelled at once). */
        void markerRemoved() {
            synchronized (sync) { transientRetries = 0; }
            Gate g = fresh();
            synchronized (sync) {
                if (!g.open) { cancelLocked("gate:" + g.reason); cancelRecheckLocked(); return; }
                if (running != null) { if (!g.fetchWanted) adoptedDuringPass = true; return; }
                cancelRecheckLocked();
            }
            if (!g.fetchWanted && knownFailures != 0) resetFailures(reservations.get());
        }

        /** The gate as it stands now (one status read, no wait): open, current, not closed by the user. */
        boolean gateOpenNow() {
            synchronized (sync) { if (closedByUser() || shut) return false; }
            Gate g = read();
            return g.open;
        }
        /** The gate and the engine's files together, as checked before each request, after each wait and before
         *  publication: an open current status, the consent file on (no withdrawal record), and the pass's URLs still
         *  the engine's authorized ones; at the start of a pass, the marker too. */
        boolean stillOpen(List<String> urls, boolean marker) {
            if (!gateOpenNow()) return false;
            List<String> snap; synchronized (sync) { snap = new ArrayList<>(lastGate.urls); }
            if (!Files2.consentOn(home) || !Files2.sameSet(urls, snap)) return false;
            if (!marker) return true;
            return Files2.sameSet(Files2.markerUrls(home), snap);
        }
        /** The engine no longer wants a refresh: the next wanted refresh starts afresh. `gen` is the reservation count
         *  when the engine said so; a pass that reserved since (or is running) wins. */
        void resetFailures(long gen) {
            try {
                synchronized (scheduleLock) {
                    if (reservations.get() != gen || running()) return;
                    Path path = home.resolve(Files2.SCHEDULE);
                    Schedule s = Schedule.load(path, clock.wallSeconds(), tune);
                    if (s.missing || s.failures == 0) { knownFailures = 0; return; }
                    if (gateOpenNow() && !s.rewrite && Schedule.save(path, Math.min(s.next, clock.wallSeconds()), 0, dirSync)) knownFailures = 0;
                }
            } catch (RuntimeException ignored) {}
        }
        long reservations() { return reservations.get(); }
        boolean running() { synchronized (sync) { return running != null; } }

        private void startPass() {
            Cancel c = new Cancel(cancels);
            synchronized (sync) {
                if (running != null || shut) return;
                running = c; closedAt = -1; adoptedDuringPass = false; wokeDuringPass = false;
                int ms = tune.watchdogMillis;
                watchdog = control.scheduleWithFixedDelay(guard(() -> {
                    watchdogTicks.incrementAndGet();
                    if (!gateOpenNow()) synchronized (sync) { if (running == c) cancelLocked("watchdog:" + lastGate.reason); }
                }), ms, ms, TimeUnit.MILLISECONDS);
            }
            try { passes.execute(() -> pass(c)); }
            catch (RuntimeException e) { synchronized (sync) { running = null; if (watchdog != null) watchdog.cancel(false); } }
        }
        private double backoff(int failures) {
            double h = tune.backoffHours[Math.min(Math.max(failures, 1), tune.backoffHours.length) - 1];
            return h * 3600 * (1 + 0.1 * rand());
        }
        /** Errors that mean no server answered (DNS, connection, TLS, deadline or cancellation before an answer); a failure
         *  after the server answered carries the prefix "body-" and never counts as unreached. */
        private static final java.util.Set<String> UNREACHED = new HashSet<>(java.util.Arrays.asList("dns", "network", "deadline", "cancelled", "tls", ""));
        /** Gives back the reservation `mine` (only if no later pass reserved since): the schedule as it was before it. */
        private void refund(Path path, long mine) {
            synchronized (scheduleLock) {
                if (reservations.get() != mine) return;
                if (Schedule.save(path, prevNext, prevFailures, dirSync)) knownFailures = prevFailures;
            }
            synchronized (sync) { monoNext = clock.monoSeconds(); }
        }
        /** The schedule before the running pass reserved its time (pass thread and scheduleLock only). */
        private long prevNext; private int prevFailures;
        private void pass(Cancel ct) {
            boolean again = false, responded = false; long myReservation = 0; Path path = home.resolve(Files2.SCHEDULE);
            try {
                // The marker (the engine wants a refresh) starts a pass; it lists the same URLs as the engine's status.
                List<String> urls = Files2.markerUrls(home);
                if (urls == null || !stillOpen(urls, true)) { skipped.incrementAndGet(); state = "idle"; return; }
                String unusable = incoming.unusable();
                if (unusable != null) { suspended = true; state = "suspended"; lastError = unusable; return; }
                // C2 A4: no usable network, Data Saver on a metered network, Battery Saver or Doze: deferred, before any
                // reservation (a deferral is never a failed download); the next network or power change checks again.
                String held = energy == null ? null : energy.restriction();
                if (held != null) { state = "restricted"; lastError = "deferred:" + held; return; }
                // C1 D3: the schedule, persisted before any network activity; no safe persistence suspends downloads.
                double wait;
                synchronized (scheduleLock) {
                    long now = clock.wallSeconds();
                    Schedule s = Schedule.load(path, now, tune);
                    prevNext = s.missing ? now : s.next; prevFailures = s.missing ? 0 : s.failures;
                    if (s.rewrite && !Schedule.save(path, s.next, s.failures, dirSync)) { suspended = true; state = "suspended"; lastError = "schedule-not-saved"; return; }
                    if (!s.missing && now < s.next) {
                        synchronized (sync) { monoNext = Math.max(monoNext, clock.monoSeconds() + Math.min(s.next - now, 3600)); }
                        skipped.incrementAndGet(); state = "waiting"; again = true; return;
                    }
                    int failures = Math.min(s.failures + 1, tune.backoffHours.length); wait = backoff(failures);
                    myReservation = reservations.incrementAndGet();
                    if (!Schedule.save(path, now + (long) Math.ceil(wait), failures, dirSync)) { suspended = true; state = "suspended"; lastError = "schedule-not-saved"; return; }
                    knownFailures = failures;
                }
                synchronized (sync) { monoNext = clock.monoSeconds() + wait; }
                passCount.incrementAndGet(); state = "downloading"; again = true;
                // Every authorized URL, in random order, with a random gap between two (C2 A3: even after the engine
                // adopted one file and removed the marker, while its gate holds).
                List<String> order = new ArrayList<>(urls);
                for (int i = order.size() - 1; i > 0; i--) { int j = Math.min(i, (int) (rand() * (i + 1))); String x = order.get(i); order.set(i, order.get(j)); order.set(j, x); }
                for (int i = 0; i < order.size(); i++) {
                    if (i > 0 && !ct.await(tune.gapMinSeconds + rand() * (tune.gapMaxSeconds - tune.gapMinSeconds))) break;
                    if (ct.cancelled() || !stillOpen(urls, false)) break;
                    if (energy != null && energy.restriction() != null) { synchronized (sync) { cancelLocked("restricted"); } break; }
                    requests.incrementAndGet(); String[] err = {""};
                    byte[] body = fetch.fetch(order.get(i), ct, tune.requestSeconds, err);
                    // A server answered (anything but a failure to reach one): the attempt counts from here.
                    if (body != null || !UNREACHED.contains(err[0])) responded = true;
                    if (ct.cancelled()) break;
                    if (body == null || body.length == 0 || body.length > Tune.MAX_DOCUMENT) { rejected.incrementAndGet(); lastError = body != null && body.length == 0 ? "empty" : err[0]; continue; }
                    bytesIn.addAndGet(body.length);
                    // Never an adoption: the engine's worker decides. Published only while the gate still holds.
                    String[] perr = {""};
                    if (incoming.publish(body, "observers.", () -> !ct.cancelled() && stillOpen(urls, false), perr) != null) published.incrementAndGet();
                    else { rejected.incrementAndGet(); lastError = perr[0]; }
                }
                if (ct.cancelled()) { cancelledPasses.incrementAndGet(); state = "cancelled"; } else state = "idle";
                // C2 A4: the network went (or Battery Saver, Data Saver or Doze came) before any server answered: a
                // deferral, not a failed download. The reservation is given back, and the next change checks again.
                String now = energy == null ? null : energy.restriction();
                if (!responded && now != null && myReservation > 0) { refund(path, myReservation); state = "restricted"; lastError = "deferred:" + now; again = false; }
            } catch (Throwable e) { lastError = "internal:" + e.getClass().getSimpleName(); state = "idle"; }
            finally {
                boolean adopted;
                synchronized (sync) {
                    if (watchdog != null) { watchdog.cancel(false); watchdog = null; }
                    if (closedAt >= 0) lastCancelSeconds = clock.monoSeconds() - closedAt;
                    if (running == ct) running = null;
                    adopted = adoptedDuringPass || wokeDuringPass; adoptedDuringPass = false; wokeDuringPass = false;
                }
                // Review C2: one check once a pass ran or waited. A marker still there (the engine did not adopt) schedules the
                // next permitted pass as a single deferred check (C1 D3 backoff); an adoption resets the count; a closed
                // gate cancels any check. A pass skipped for a stale marker waits for the engine's next marker event.
                if (adopted || again) post(this::evaluate);
            }
        }
        /** Waits for a running pass to end (tests and shutdown), at most `seconds`. */
        boolean join(double seconds) {
            long end = System.nanoTime() + (long) (seconds * 1e9);
            while (running()) { if (System.nanoTime() > end) return false; try { Thread.sleep(5); } catch (InterruptedException e) { return false; } }
            return true;
        }
        /** Waits until the control thread has handled everything posted so far (tests). */
        boolean drain(double seconds) {
            try { return control.submit(() -> {}).get((long) (seconds * 1000), TimeUnit.MILLISECONDS) == null; } catch (Exception e) { return false; }
        }
        /** Manual import (owner decision C1 D1), on the control thread: the exact bytes the user reviewed, as
         *  incoming/import.<n>.json, only while the gate holds. Returns "" or the reason it was not written. */
        String importDoc(byte[] doc) {
            if (doc == null || doc.length == 0 || doc.length > Tune.MAX_DOCUMENT) return "size";
            Gate g = fresh();
            synchronized (sync) { if (closedByUser() || !g.open) return "gate-closed"; }
            if (!Files2.consentOn(home)) return "gate-closed";
            String[] err = {""};
            return incoming.publish(doc, "import.", () -> gateOpenNow() && Files2.consentOn(home), err) != null ? "" : err[0];
        }
        /** The downloader's state for the card. */
        String displayState() { return suspended ? "suspended" : state; }
    }
}
