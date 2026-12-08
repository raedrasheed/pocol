package org.pocol.node;

import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.FileAlreadyExistsException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashMap;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.function.BooleanSupplier;
import java.util.function.Consumer;
import java.util.function.Function;

/** Stage 4 PR C2: the Android downloader's logic on the host JVM (deploy/standalone/test_android_presence.py runs it).
 *  The C1 Windows tests ported (PresenceDownloaderTests.cs), plus the Android-only rules: file events instead of a
 *  status loop (no polling), status freshness by the engine's count, adoption versus a closed gate when the marker
 *  goes, Battery Saver / Data Saver / Doze, request ids and the screens' logic. A portable publisher stands in for the
 *  Os one, which the emulator tests run; no network beyond nothing (the fetch is fake here, TLS runs on the emulator). */
public final class PresenceHostTest {
    static int passed; static final List<String> measures = new ArrayList<>();
    static void check(boolean c, String m) { if (!c) throw new AssertionError(m); }
    static void ok(String name) { passed++; System.out.println("ok   " + name); }

    static final String U1 = "https://explorer.example.test/observers.pocol.json", U2 = "https://mirror.example.test/c/observers.json", U3 = "https://third.example.test/o.json";

    // ---- a small JSON writer for the fake engine's status --------------------------------------------------------
    static String json(Object o) {
        if (o == null) return "null";
        if (o instanceof String) { StringBuilder b = new StringBuilder("\""); for (char c : ((String) o).toCharArray()) { if (c == '"' || c == '\\') b.append('\\'); b.append(c); } return b.append('"').toString(); }
        if (o instanceof Map) { StringBuilder b = new StringBuilder("{"); boolean first = true; for (Map.Entry<?, ?> e : ((Map<?, ?>) o).entrySet()) { if (!first) b.append(','); first = false; b.append(json(e.getKey())).append(':').append(json(e.getValue())); } return b.append('}').toString(); }
        if (o instanceof List) { StringBuilder b = new StringBuilder("["); for (int i = 0; i < ((List<?>) o).size(); i++) { if (i > 0) b.append(','); b.append(json(((List<?>) o).get(i))); } return b.append(']').toString(); }
        return String.valueOf(o);
    }
    static Map<String, Object> m(Object... kv) { Map<String, Object> d = new LinkedHashMap<>(); for (int i = 0; i < kv.length; i += 2) d.put((String) kv[i], kv[i + 1]); return d; }
    /** A wallet status with the engine's presence gate open (the shape wallet.rs and checkin.rs emit). */
    static Map<String, Object> open(String... urls) {
        Map<String, Object> gate = m("eligible", true, "minerRole", true, "consent", true, "miningKeyArmed", true, "synced", true, "activity", true, "checkIn", true, "configFetch", true);
        Map<String, Object> client = m("state", "active", "consent", true, "gate", gate, "configUrls", new ArrayList<Object>(Arrays.asList(urls)), "fetchWanted", true, "config", m("source", "adopted", "sequence", 12L, "notAfter", 2000000000L, "held", false));
        return m("type", "status", "appMode", "miner", "miningEnabled", true, "presence", m("consent", true, "disclosureVersion", 1L, "available", true, "client", client));
    }
    @SuppressWarnings("unchecked") static Map<String, Object> client(Map<String, Object> s) { return (Map<String, Object>) ((Map<String, Object>) s.get("presence")).get("client"); }
    @SuppressWarnings("unchecked") static Map<String, Object> gate(Map<String, Object> s) { return (Map<String, Object>) client(s).get("gate"); }

    /** The engine as the downloader sees it: a status published every `period` ms with an advancing count. */
    static final class Engine implements PresenceCore.StatusSource {
        volatile Map<String, Object> status; volatile String run = "run-1"; volatile boolean alive = true; volatile long seq = 1;
        final java.util.concurrent.atomic.AtomicLong reads = new java.util.concurrent.atomic.AtomicLong();
        final Thread publisher;
        Engine(int period) {
            publisher = new Thread(() -> { while (true) { try { Thread.sleep(period); } catch (InterruptedException e) { return; } if (alive) seq++; } });
            publisher.setDaemon(true); publisher.start();
        }
        public String read() {
            reads.incrementAndGet();
            Map<String, Object> s = status; if (s == null) return "{}";
            Map<String, Object> c = new LinkedHashMap<>(s); c.put("run", run); c.put("statusSeq", seq);
            return json(c);
        }
    }
    static final class TestClock implements PresenceCore.Clock {
        volatile long wallOffset;
        public long wallSeconds() { return System.currentTimeMillis() / 1000 + wallOffset; }
        public double monoSeconds() { return System.nanoTime() / 1e9; }
    }
    static final class FakeFetch implements PresenceCore.Fetch {
        final List<String> urls = Collections.synchronizedList(new ArrayList<>()); final List<Double> at = Collections.synchronizedList(new ArrayList<>());
        final Map<String, byte[]> bodies = new HashMap<>(); volatile boolean block; volatile Consumer<String> onFetch;
        volatile CountDownLatch entered = new CountDownLatch(1);
        public byte[] fetch(String url, PresenceCore.Cancel c, double d, String[] error) {
            urls.add(url); at.add(System.nanoTime() / 1e9); entered.countDown();
            if (onFetch != null) onFetch.accept(url);
            if (block) { c.await(30); error[0] = "cancelled"; return null; }
            byte[] b = bodies.get(url); if (b != null) return b; error[0] = "http-404"; return null;
        }
    }
    /** The publication rules without the Os calls (create-new temporary file, gate asked last, no overwrite). */
    static final class PortableIncoming implements PresenceCore.Incoming {
        final Path dir; PortableIncoming(Path d) { dir = d; }
        public String publish(byte[] doc, String prefix, BooleanSupplier stillOpen, String[] error) {
            try {
                if (doc == null || doc.length > PresenceCore.Tune.MAX_DOCUMENT) { error[0] = "too-large"; return null; }
                if (!Files.isDirectory(dir, java.nio.file.LinkOption.NOFOLLOW_LINKS)) { error[0] = "incoming-missing"; return null; }
                Path tmp = dir.resolve(".pocol-dl-" + System.nanoTime() + ".tmp");
                Files.write(tmp, doc, java.nio.file.StandardOpenOption.CREATE_NEW, java.nio.file.StandardOpenOption.WRITE);
                if (stillOpen != null && !stillOpen.getAsBoolean()) { Files.delete(tmp); error[0] = "gate-closed"; return null; }
                long max = 0; try (java.util.stream.Stream<Path> l = Files.list(dir)) { for (Path p : (Iterable<Path>) l::iterator) max = Math.max(max, PresenceCore.incomingIndex(p.getFileName().toString(), prefix)); }
                for (long n = max + 1; n < max + 9; n++) {
                    try { Files.createLink(dir.resolve(prefix + n + ".json"), tmp); Files.delete(tmp); return prefix + n + ".json"; } catch (FileAlreadyExistsException e) { }
                }
                Files.delete(tmp); error[0] = "rename"; return null;
            } catch (IOException e) { error[0] = "io"; return null; }
        }
    }
    static final class Energy implements PresenceCore.Energy {
        volatile String why; volatile Thread hookThread; volatile Runnable hook;
        public String restriction() {
            String r = why; Runnable h = hook;
            if (h != null && Thread.currentThread() == hookThread) { hook = null; h.run(); }
            return r;
        }
    }

    static PresenceCore.Tune fast() {
        PresenceCore.Tune t = new PresenceCore.Tune();
        t.startMinSeconds = 0; t.startMaxSeconds = 0; t.gapMinSeconds = 0.05; t.gapMaxSeconds = 0.1; t.staleSeconds = 0.6; t.requestSeconds = 3;
        t.watchdogMillis = 50; t.freshWaitSeconds = 1; t.freshPollMillis = 40;
        return t;
    }
    static Path newHome(String name) throws IOException { return Files.createTempDirectory("pocol-c2-" + name + "-"); }
    static void consent(Path home, boolean on) throws IOException { Files.write(home.resolve("presence.json"), ("{\"consent\":\"" + (on ? "on" : "off") + "\",\"disclosureVersion\":1}\n").getBytes(StandardCharsets.UTF_8)); }
    static void marker(Path home, String... urls) throws IOException {
        StringBuilder b = new StringBuilder("{\"configUrls\":["); for (int i = 0; i < urls.length; i++) { if (i > 0) b.append(','); b.append('"').append(urls[i]).append('"'); }
        Files.write(home.resolve("presence-fetch-wanted"), b.append("],\"version\":1}").toString().getBytes(StandardCharsets.UTF_8));
    }

    static final class World {
        final Path home; final FakeFetch fetch = new FakeFetch(); final TestClock clock = new TestClock(); final PresenceCore.Tune tune = fast();
        final Engine engine = new Engine(100); final Energy energy = new Energy(); PresenceCore.Downloader dl;
        World(String name, String... urls) throws IOException {
            home = newHome(name); Files.createDirectory(home.resolve("incoming")); consent(home, true); marker(home, urls);
            for (String u : urls) fetch.bodies.put(u, ("{\"doc\":\"" + u + "\"}").getBytes(StandardCharsets.UTF_8));
            engine.status = open(urls); fresh();
        }
        void fresh() { if (dl != null) dl.shutdown(); dl = new PresenceCore.Downloader(home, fetch, new PortableIncoming(home.resolve("incoming")), clock, tune, engine, energy, null); }
        /** The marker appeared (a file event), and everything it set off has ended. */
        void kick() { dl.onFileEvent("presence-fetch-wanted", false); settle(); }
        void settle() { check(dl.drain(10), "control thread stuck"); check(dl.join(20), "the pass did not end"); check(dl.drain(10), "control thread stuck"); }
        String[] published(String prefix) throws IOException { List<String> o = new ArrayList<>(); try (java.util.stream.Stream<Path> l = Files.list(home.resolve("incoming"))) { l.forEach(p -> { String n = p.getFileName().toString(); if (n.startsWith(prefix)) o.add(n); }); } Collections.sort(o); return o.toArray(new String[0]); }
        String schedule() throws IOException { Path p = home.resolve("presence-download.json"); return Files.isRegularFile(p) ? new String(Files.readAllBytes(p), StandardCharsets.US_ASCII) : null; }
        PresenceCore.Schedule sched() { return PresenceCore.Schedule.load(home.resolve("presence-download.json"), clock.wallSeconds(), tune); }
        void close() { dl.shutdown(); engine.publisher.interrupt(); }
    }

    // =================================================================================================================
    static void closedGatesFetchNothing() throws Exception {
        World w = new World("closed", U1);
        List<Object[]> cases = new ArrayList<>();
        cases.add(new Object[]{"mining off", (Consumer<Map<String, Object>>) s -> s.put("miningEnabled", false)});
        cases.add(new Object[]{"wallet only", (Consumer<Map<String, Object>>) s -> s.put("appMode", "wallet")});
        cases.add(new Object[]{"no appMode", (Consumer<Map<String, Object>>) s -> s.remove("appMode")});
        cases.add(new Object[]{"client unavailable", (Consumer<Map<String, Object>>) s -> ((Map<String, Object>) s.get("presence")).put("available", false)});
        cases.add(new Object[]{"no presence", (Consumer<Map<String, Object>>) s -> s.remove("presence")});
        for (String k : new String[]{"eligible", "minerRole", "consent", "miningKeyArmed", "activity", "configFetch"}) {
            cases.add(new Object[]{"gate " + k + " false", (Consumer<Map<String, Object>>) s -> gate(s).put(k, false)});
            cases.add(new Object[]{"gate " + k + " missing", (Consumer<Map<String, Object>>) s -> gate(s).remove(k)});
            cases.add(new Object[]{"gate " + k + " not a bool", (Consumer<Map<String, Object>>) s -> gate(s).put(k, "true")});
        }
        cases.add(new Object[]{"state idle", (Consumer<Map<String, Object>>) s -> client(s).put("state", "idle")});
        cases.add(new Object[]{"incoming not private", (Consumer<Map<String, Object>>) s -> client(s).put("incoming", "not-private")});
        cases.add(new Object[]{"no urls", (Consumer<Map<String, Object>>) s -> client(s).put("configUrls", new ArrayList<>())});
        cases.add(new Object[]{"five urls", (Consumer<Map<String, Object>>) s -> client(s).put("configUrls", Arrays.asList(U1, U2, U3, "https://a.example.test", "https://b.example.test"))});
        cases.add(new Object[]{"http url", (Consumer<Map<String, Object>>) s -> client(s).put("configUrls", Arrays.asList("http://explorer.example.test/x"))});
        cases.add(new Object[]{"url with port", (Consumer<Map<String, Object>>) s -> client(s).put("configUrls", Arrays.asList("https://explorer.example.test:8443/x"))});
        cases.add(new Object[]{"url with query", (Consumer<Map<String, Object>>) s -> client(s).put("configUrls", Arrays.asList("https://explorer.example.test/x?id=1"))});
        cases.add(new Object[]{"fetchWanted missing", (Consumer<Map<String, Object>>) s -> client(s).remove("fetchWanted")});
        cases.add(new Object[]{"fetchWanted false", (Consumer<Map<String, Object>>) s -> client(s).put("fetchWanted", false)});
        for (Object[] c : cases) {
            Map<String, Object> s = open(U1); @SuppressWarnings("unchecked") Consumer<Map<String, Object>> f = (Consumer<Map<String, Object>>) c[1]; f.accept(s);
            w.engine.status = s; w.kick(); check(!w.dl.running(), "a pass started: " + c[0]);
        }
        w.engine.status = null; w.kick();
        // An engine of an earlier release (no run or count): closed.
        World v = new World("noseq", U1); v.engine.run = null;
        PresenceCore.StatusSource old = () -> json(open(U1));
        v.dl.shutdown(); v.dl = new PresenceCore.Downloader(v.home, v.fetch, new PortableIncoming(v.home.resolve("incoming")), v.clock, v.tune, old, v.energy, null); v.kick();
        check(w.fetch.urls.isEmpty() && w.dl.passCount.get() == 0 && w.schedule() == null && v.fetch.urls.isEmpty(), "something was fetched or scheduled with the gate closed");
        ok("closed gates fetch nothing (" + (cases.size() + 2) + " cases, mining off and an engine without a status count included)");
        w.close(); v.close();
    }

    static void filesMustAgree() throws Exception {
        Map<String, Consumer<Path>> cases = new LinkedHashMap<>();
        cases.put("no marker", h -> del(h.resolve("presence-fetch-wanted")));
        cases.put("stale marker (other urls)", h -> io(() -> marker(h, U2)));
        cases.put("malformed marker", h -> write(h.resolve("presence-fetch-wanted"), "{\"version\":1,\"configUrls\":"));
        cases.put("marker with an extra key", h -> write(h.resolve("presence-fetch-wanted"), "{\"version\":1,\"configUrls\":[\"" + U1 + "\"],\"x\":1}"));
        cases.put("marker with a repeated key", h -> write(h.resolve("presence-fetch-wanted"), "{\"version\":1,\"version\":1,\"configUrls\":[\"" + U1 + "\"]}"));
        cases.put("marker version 2", h -> write(h.resolve("presence-fetch-wanted"), "{\"version\":2,\"configUrls\":[\"" + U1 + "\"]}"));
        cases.put("marker as a link", h -> io(() -> { Path real = h.resolve("elsewhere"); Files.move(h.resolve("presence-fetch-wanted"), real); Files.createSymbolicLink(h.resolve("presence-fetch-wanted"), real); }));
        cases.put("consent off", h -> io(() -> consent(h, false)));
        cases.put("no consent file", h -> del(h.resolve("presence.json")));
        cases.put("consent file as a link", h -> io(() -> { Path real = h.resolve("c"); Files.move(h.resolve("presence.json"), real); Files.createSymbolicLink(h.resolve("presence.json"), real); }));
        cases.put("withdrawal record", h -> write(h.resolve("presence-withdrawn"), "{}"));
        cases.put("withdrawal record as a directory", h -> io(() -> Files.createDirectory(h.resolve("presence-withdrawn"))));
        cases.put("consent of another version", h -> write(h.resolve("presence.json"), "{\"consent\":\"on\",\"disclosureVersion\":2}\n"));
        cases.put("consent with a BOM", h -> write(h.resolve("presence.json"), "﻿{\"consent\":\"on\",\"disclosureVersion\":1}\n"));
        cases.put("consent with duplicate keys", h -> write(h.resolve("presence.json"), "{\"consent\":\"off\",\"consent\":\"on\",\"disclosureVersion\":1}\n"));
        for (Map.Entry<String, Consumer<Path>> c : cases.entrySet()) {
            World w = new World("files", U1); c.getValue().accept(w.home); w.kick();
            check(w.fetch.urls.isEmpty() && w.schedule() == null, "fetched although " + c.getKey());
            w.close();
        }
        ok("the marker, the consent file and the withdrawal record are checked by the app too, links never followed (" + cases.size() + " cases)");
    }
    interface Io { void run() throws IOException; }
    static void io(Io r) { try { r.run(); } catch (IOException e) { throw new RuntimeException(e); } }
    static void del(Path p) { io(() -> Files.delete(p)); }
    static void write(Path p, String s) { io(() -> Files.write(p, s.getBytes(StandardCharsets.UTF_8))); }

    static void allUrlsRandomOrderAndGaps() throws Exception {
        World w = new World("all", U1, U2, U3);
        String[] atFirst = {null};
        w.fetch.onFetch = u -> { if (atFirst[0] == null) try { atFirst[0] = w.schedule(); } catch (IOException e) { atFirst[0] = "io"; } };
        w.kick();
        check(w.fetch.urls.size() == 3 && new HashSet<>(w.fetch.urls).size() == 3, "not every URL fetched: " + w.fetch.urls);
        check(atFirst[0] != null && atFirst[0].contains("\"failures\":1"), "the schedule was not saved before the first request: " + atFirst[0]);
        for (int i = 1; i < 3; i++) { double gap = w.fetch.at.get(i) - w.fetch.at.get(i - 1); check(gap >= w.tune.gapMinSeconds * 0.9 && gap <= w.tune.gapMaxSeconds + 1, "gap " + gap); }
        String[] pub = w.published("observers.");
        check(pub.length == 3 && pub[0].equals("observers.1.json") && pub[2].equals("observers.3.json"), "published: " + Arrays.toString(pub));
        check(w.dl.published.get() == 3 && w.dl.bytesIn.get() > 0 && w.dl.requests.get() == 3, "counters");
        check(w.published(".pocol-dl-").length == 0, "a temporary file was left");
        w.close();
        Set<String> seen = new HashSet<>();
        for (int k = 0; k < 20 && seen.size() < 2; k++) { World v = new World("order", U1, U2); v.tune.gapMinSeconds = 0; v.tune.gapMaxSeconds = 0; v.fresh(); v.kick(); seen.add(String.join(" ", v.fetch.urls)); v.close(); }
        check(seen.size() == 2, "the order never changed");
        ok("every authorized URL, in random order, with random gaps; the schedule saved before the first request; published as observers.<n>.json");
    }

    static void scheduleBoundsRetriesAcrossRestarts() throws Exception {
        World w = new World("sched", U1);
        w.fetch.bodies.clear(); // every response refused: the engine never ends the pass (marker stays)
        w.kick(); check(w.fetch.urls.size() == 1, "first pass");
        long now = w.clock.wallSeconds(); PresenceCore.Schedule sc = w.sched();
        check(sc.failures == 1 && sc.next >= now + 3600 && sc.next <= now + 3960 + 5, "1 h after the first failure: " + w.schedule());
        for (int i = 0; i < 50; i++) w.dl.onFileEvent("presence-fetch-wanted", false);
        w.settle(); check(w.fetch.urls.size() == 1, "a persistent marker or repeated events caused a download");
        w.fresh(); w.kick(); check(w.fetch.urls.size() == 1, "a restart bypassed the wait");
        double[] want = {2, 4, 8, 12, 12};
        for (double h : want) {
            // Past the longest wait the last pass can have set (12 h plus up to 10% jitter = 13.2 h).
            w.clock.wallOffset += 14 * 3600; w.fresh(); w.kick(); now = w.clock.wallSeconds(); sc = w.sched();
            check(sc.next >= now + h * 3600 && sc.next <= now + h * 3600 * 1.1 + 5, "wait " + h + " h: " + w.schedule());
        }
        check(w.fetch.urls.size() == 6, "one request per permitted pass: " + w.fetch.urls.size());
        // The engine adopted one (fetchWanted false) and removed the marker: the count starts again.
        client(w.engine.status).put("fetchWanted", false); del(w.home.resolve("presence-fetch-wanted"));
        w.dl.onFileEvent("presence-fetch-wanted", true); w.settle();
        sc = w.sched(); check(sc.failures == 0 && sc.next <= w.clock.wallSeconds(), "not reset after the engine withdrew the marker: " + w.schedule());
        ok("C1 D3 backoff 1, 2, 4, 8, 12 h with jitter, persisted before the request, honoured across restarts, reset only by the engine");
        w.close();
    }

    static void scheduleFileSafety() throws Exception {
        World w = new World("corrupt", U1); write(w.home.resolve("presence-download.json"), "garbage"); w.kick();
        long now = w.clock.wallSeconds(); PresenceCore.Schedule sc = w.sched();
        check(w.fetch.urls.isEmpty(), "fetched with a corrupt schedule");
        check(!sc.rewrite && sc.failures == 1 && sc.next >= now + 3590 && sc.next <= now + 3610, "corrupt file not replaced by an hour's wait: " + w.schedule());
        w.close();
        w = new World("future", U1); write(w.home.resolve("presence-download.json"), PresenceCore.Schedule.text(w.clock.wallSeconds() + 30 * 86400, 3)); w.kick();
        now = w.clock.wallSeconds(); sc = w.sched();
        check(w.fetch.urls.isEmpty() && sc.next <= now + (long) (12 * 3600 * 1.1) + 2 && sc.next > now + 12 * 3600, "future-dated schedule: " + w.schedule());
        w.close();
        w = new World("unsaved", U1); Files.createDirectory(w.home.resolve("presence-download.json")); w.kick();
        check(w.fetch.urls.isEmpty() && w.dl.suspended, "fetched although the schedule could not be saved");
        w.kick(); check(w.fetch.urls.isEmpty(), "retried while suspended"); w.close();
        w = new World("link", U1); Path elsewhere = w.home.resolve("elsewhere.json"); write(elsewhere, "keep");
        Files.createSymbolicLink(w.home.resolve("presence-download.json.tmp"), elsewhere); w.kick();
        check(w.fetch.urls.isEmpty() && w.dl.suspended && new String(Files.readAllBytes(elsewhere), StandardCharsets.UTF_8).equals("keep"), "a link in the temporary file's place was followed or replaced");
        w.close();
        for (String bad : new String[]{"{\"version\":1,\"next\":12345678901234,\"failures\":1}\n", "{\"version\":1,\"next\":-5,\"failures\":1}", "{\"version\":1,\"next\":5,\"failures\":9}x"}) {
            w = new World("bad", U1); write(w.home.resolve("presence-download.json"), bad); w.kick(); check(w.fetch.urls.isEmpty(), "fetched with schedule " + bad); w.close();
        }
        World p = new World("perm", U1); p.fetch.bodies.clear(); p.kick();
        Set<java.nio.file.attribute.PosixFilePermission> perms = Files.getPosixFilePermissions(p.home.resolve("presence-download.json"), java.nio.file.LinkOption.NOFOLLOW_LINKS);
        check(perms.equals(java.nio.file.attribute.PosixFilePermissions.fromString("rw-------")), "schedule file permissions " + perms);
        p.close();
        ok("C1 D3 schedule file: corrupt, future-dated and unwritable cases fail toward fewer downloads; a link is never followed; written 0600");
    }

    static void scheduleRaces() throws Exception {
        World w = new World("race", U1); w.fetch.bodies.clear();
        long before = w.dl.reservations(); w.kick(); check(w.fetch.urls.size() == 1 && w.dl.reservations() == before + 1, "first pass");
        String reserved = w.schedule();
        w.dl.resetFailures(before); check(w.schedule().equals(reserved), "a stale reset undid the reservation: " + w.schedule());
        List<Thread> ts = new ArrayList<>(); long now = w.dl.reservations();
        for (int i = 0; i < 16; i++) { Thread t = new Thread(() -> w.dl.resetFailures(now)); ts.add(t); t.start(); }
        for (Thread t : ts) t.join();
        PresenceCore.Schedule sc = w.sched();
        check(!sc.missing && !sc.rewrite && sc.failures == 0 && !Files.exists(w.home.resolve("presence-download.json.tmp")), "concurrent resets: " + w.schedule());
        w.close();
        World v = new World("race2", U1); v.fetch.block = true; long g = v.dl.reservations(); v.dl.onFileEvent("presence-fetch-wanted", false);
        check(v.fetch.entered.await(5, TimeUnit.SECONDS), "no request");
        v.dl.resetFailures(g); v.dl.close("test"); v.settle(); sc = v.sched();
        check(sc.failures == 1 && sc.next > v.clock.wallSeconds(), "a reset during a pass undid its reservation: " + v.schedule()); v.close();
        World c = new World("crash", U1); c.fetch.bodies.clear(); long t0 = c.clock.wallSeconds();
        write(c.home.resolve("presence-download.json"), PresenceCore.Schedule.text(t0 + 3600, 2)); write(c.home.resolve("presence-download.json.tmp"), PresenceCore.Schedule.text(0, 0));
        c.kick(); check(c.fetch.urls.isEmpty(), "a leftover temporary file was read as a schedule");
        c.clock.wallOffset += 3700; c.fresh(); c.kick(); sc = c.sched();
        check(c.fetch.urls.size() == 1 && sc.failures == 3 && !Files.exists(c.home.resolve("presence-download.json.tmp")), "after the earlier wait: " + c.schedule());
        c.close();
        ok("schedule races: a stale or concurrent reset never undoes a reservation; a crash before the rename keeps the earlier schedule");
    }

    static void cancellationAndLatency() throws Exception {
        List<Double> lat = new ArrayList<>();
        for (String k : new String[]{"eligible", "miningKeyArmed", "consent"}) {
            World w = new World("cancel", U1); w.fetch.block = true; w.dl.onFileEvent("presence-fetch-wanted", false);
            check(w.fetch.entered.await(5, TimeUnit.SECONDS), "no request");
            Map<String, Object> closed = open(U1); gate(closed).put(k, false); long c0 = System.nanoTime(); w.engine.status = closed;
            while (w.dl.cancelledPasses.get() == 0 && System.nanoTime() - c0 < 10_000_000_000L) Thread.sleep(1);
            lat.add((System.nanoTime() - c0) / 1e9); w.settle();
            check(w.dl.cancelledPasses.get() == 1 && w.published("observers.").length == 0, "not cancelled on " + k); w.close();
        }
        World u = new World("withdraw", U1); u.fetch.block = true; u.dl.onFileEvent("presence-fetch-wanted", false); check(u.fetch.entered.await(5, TimeUnit.SECONDS), "no request");
        long t = System.nanoTime(); u.dl.close("withdraw"); double closeCall = (System.nanoTime() - t) / 1e9;
        while (u.dl.cancelledPasses.get() == 0 && System.nanoTime() - t < 10_000_000_000L) Thread.sleep(1);
        double withdrawn = (System.nanoTime() - t) / 1e9; u.settle();
        check(u.dl.cancelledPasses.get() == 1 && closeCall < 0.05, "withdrawal did not cancel at once: " + closeCall); lat.add(withdrawn);
        World e = new World("exit", U1); e.fetch.block = true; e.dl.onFileEvent("presence-fetch-wanted", false); check(e.fetch.entered.await(5, TimeUnit.SECONDS), "no request");
        e.engine.alive = false; long w0 = System.nanoTime();
        while (e.dl.cancelledPasses.get() == 0 && System.nanoTime() - w0 < 10_000_000_000L) Thread.sleep(5);
        double exit = (System.nanoTime() - w0) / 1e9; e.settle();
        check(e.dl.cancelledPasses.get() == 1 && exit < e.tune.staleSeconds + 1, "engine exit (status no longer advancing) not noticed: " + exit); lat.add(e.dl.lastCancelSeconds);
        World r = new World("restart", U1); r.fetch.block = true; r.dl.onFileEvent("presence-fetch-wanted", false); check(r.fetch.entered.await(5, TimeUnit.SECONDS), "no request");
        r.engine.run = "run-2"; r.settle(); check(r.dl.cancelledPasses.get() == 1, "an engine restart (another run) did not cancel"); r.close();
        // A closed downloader opens only after `reopen` and a new open status.
        u.fetch.block = false; u.fetch.entered = new CountDownLatch(1); u.kick(); check(u.fetch.urls.size() == 1, "a closed downloader reopened by itself");
        u.close(); e.close();
        Collections.sort(lat);
        measures.add(String.format(java.util.Locale.ROOT, "host-JVM: from the engine's status closing the gate, or the user's withdrawal, to the request aborted and the pass ended: min %.3f s, max %.3f s (status published every 0.1 s and a %d ms watchdog in tests; in the app every 2 s and 250 ms, so about 2.25 s at most for a gate change, at once for a withdrawal); engine exit: %.3f s for a %.1f s staleness limit (5 s in the app)", lat.get(0), lat.get(lat.size() - 1), fast().watchdogMillis, exit, fast().staleSeconds));
        measures.add(String.format(java.util.Locale.ROOT, "host-JVM: close() on the caller's thread returned in %.4f s (no network or file work on it)", closeCall));
        ok("cancellation: gate closed by the engine, withdrawal, engine exit (stale count), engine restart");
    }

    static void noPublicationAfterTheGateCloses() throws Exception {
        World w = new World("late", U1); w.fetch.onFetch = u -> write(w.home.resolve("presence-withdrawn"), "{}"); w.kick();
        check(w.published("observers.").length == 0 && w.published(".pocol-dl-").length == 0, "published after the withdrawal"); w.close();
        World v = new World("urls", U1, U2); v.tune.gapMinSeconds = 0.3; v.tune.gapMaxSeconds = 0.3; v.fresh();
        v.fetch.onFetch = u -> { if (v.fetch.urls.size() == 1) v.engine.status = open(U3); }; v.kick();
        check(v.fetch.urls.size() == 1, "a URL no longer authorized was fetched"); v.close();
        ok("nothing is published or fetched once consent is withdrawn or the authorized URLs change");
    }

    static void responses() throws Exception {
        World w = new World("resp", U1, U2, U3);
        w.fetch.bodies.put(U1, new byte[PresenceCore.Tune.MAX_DOCUMENT + 1]); w.fetch.bodies.put(U2, new byte[0]); w.fetch.bodies.put(U3, new byte[PresenceCore.Tune.MAX_DOCUMENT]);
        w.kick(); String[] pub = w.published("observers.");
        check(pub.length == 1 && Files.size(w.home.resolve("incoming").resolve(pub[0])) == PresenceCore.Tune.MAX_DOCUMENT, "size limits: " + Arrays.toString(pub)); w.close();
        String[] e = {""};
        check(PresenceCore.readBounded(new ByteArrayInputStream(new byte[65536]), 65536, null, e).length == 65536, "65,536 bytes refused");
        check(PresenceCore.readBounded(new ByteArrayInputStream(new byte[65537]), 65536, null, e) == null && e[0].equals("too-large"), "65,537 bytes accepted");
        long[] read = {0};
        InputStream trickle = new InputStream() { long left = 200000; public int read() { return -1; } public int read(byte[] b, int o, int c) { int n = (int) Math.min(Math.min(c, 1000), left); left -= n; read[0] += n; return n == 0 ? -1 : n; } };
        check(PresenceCore.readBounded(trickle, 65536, null, e) == null && e[0].equals("too-large") && read[0] == 65537, "an unbounded stream: read " + read[0]);
        ok("responses: over 65,536 bytes refused after reading 65,537 at most, empty bodies refused, 65,536 accepted");
    }

    static void manualImport() throws Exception {
        World w = new World("import", U1); byte[] doc = "{\"signed\":\"document\"}".getBytes(StandardCharsets.UTF_8);
        w.engine.status = null; check(w.dl.importDoc(doc).equals("gate-closed"), "imported without an open gate");
        Map<String, Object> s = open(U1); client(s).put("fetchWanted", false); w.engine.status = s;
        check(w.dl.importDoc(doc).isEmpty(), "import refused");
        String[] pub = w.published("import."); check(pub.length == 1 && pub[0].equals("import.1.json"), "import file: " + Arrays.toString(pub));
        check(Arrays.equals(Files.readAllBytes(w.home.resolve("incoming").resolve(pub[0])), doc), "the imported bytes changed");
        check(w.published("observers.").length == 0, "an import was published as a download");
        check(w.dl.importDoc(new byte[PresenceCore.Tune.MAX_DOCUMENT + 1]).equals("size"), "an oversized import");
        consent(w.home, false); check(!w.dl.importDoc(doc).isEmpty(), "imported with consent off on disk");
        consent(w.home, true); w.dl.close("withdraw"); check(w.dl.importDoc(doc).equals("gate-closed"), "imported after a withdrawal");
        ok("manual import: only while the gate holds, exact bytes, as import.<n>.json (never as a download)");
        w.close();
    }

    // ---- Android-only rules (owner decisions C2 A3-A4) --------------------------------------------------------------
    static void eventsNotPolling() throws Exception {
        World w = new World("idle", U1); del(w.home.resolve("presence-fetch-wanted"));
        client(w.engine.status).put("fetchWanted", false);
        w.dl.start(); w.settle(); Thread.sleep(300); w.settle();
        long reads = w.engine.reads.get(), wake = w.dl.wakeups.get();
        Thread.sleep(1500);
        check(w.engine.reads.get() == reads && w.dl.wakeups.get() == wake, "the idle downloader read the status or woke up on its own: " + (w.engine.reads.get() - reads) + " reads");
        // Unrelated files in the home make no work at all.
        for (int i = 0; i < 100; i++) w.dl.onFileEvent("chain.redb", false);
        w.settle(); check(w.dl.wakeups.get() == wake && w.engine.reads.get() == reads, "an unrelated file event woke the downloader");
        // Mining off: a consent change is read from the files only, with no status polling afterwards.
        w.engine.status.put("miningEnabled", false); w.dl.onFileEvent("presence.json", false); w.settle();
        long after = w.engine.reads.get(); Thread.sleep(800); check(w.engine.reads.get() == after, "status polled while mining is off");
        measures.add("host-JVM: idle with no marker: 0 status reads and 0 wake-ups in 1.5 s; 100 unrelated file events: 0 wake-ups");
        w.close();
        // A marker present at start is picked up after the start delay, without any event.
        World s = new World("startup", U1); s.tune.startMinSeconds = 0.2; s.tune.startMaxSeconds = 0.2; s.fresh(); s.dl.start();
        Thread.sleep(100); check(s.fetch.urls.isEmpty(), "fetched before the start delay");
        long end = System.nanoTime() + 5_000_000_000L; while (s.fetch.urls.isEmpty() && System.nanoTime() < end) Thread.sleep(20); s.settle();
        check(s.fetch.urls.size() == 1, "an existing marker was not picked up at startup"); s.close();
        // A marker event during the start delay waits for it (one deferred check, no fetch early).
        World d = new World("delay", U1); d.tune.startMinSeconds = 0.5; d.tune.startMaxSeconds = 0.5; d.fresh(); d.dl.start(); d.kick();
        check(d.fetch.urls.isEmpty(), "a marker event bypassed the start delay");
        end = System.nanoTime() + 5_000_000_000L; while (d.fetch.urls.isEmpty() && System.nanoTime() < end) Thread.sleep(20); d.settle();
        check(d.fetch.urls.size() == 1, "the deferred check never ran"); d.close();
        // A missed event (overflow, re-watch): a null name re-checks everything.
        World m = new World("missed", U1); m.dl.onFileEvent(null, false); m.settle(); check(m.fetch.urls.size() == 1, "an overflow did not re-check the marker"); m.close();
        ok("file events, not polling: idle costs nothing, unrelated files are ignored, a marker left from before is found after the start delay, a missed event is recovered");
    }
    static void freshStatusRequired() throws Exception {
        World w = new World("frozen", U1); w.engine.alive = false; w.kick();
        check(w.fetch.urls.isEmpty() && w.dl.passCount.get() == 0, "a status that never advanced was trusted"); w.close();
        World r = new World("runs", U1); r.fetch.bodies.clear(); r.kick(); check(r.fetch.urls.size() == 1, "first pass");
        ok("every pass needs the engine's status seen advancing (a frozen engine or an earlier run is never trusted)");
        r.close();
    }
    static void adoptionVersusClosure() throws Exception {
        // The engine adopts the first answer and removes the marker while its gate holds: the pass goes on.
        World w = new World("adopt", U1, U2, U3); w.tune.gapMinSeconds = 0.2; w.tune.gapMaxSeconds = 0.2; w.fresh();
        w.fetch.onFetch = u -> { if (w.fetch.urls.size() == 1) { client(w.engine.status).put("fetchWanted", false); del(w.home.resolve("presence-fetch-wanted")); w.dl.onFileEvent("presence-fetch-wanted", true); } };
        w.kick(); Thread.sleep(200); w.settle();
        check(w.fetch.urls.size() == 3 && w.dl.cancelledPasses.get() == 0, "an adoption ended the pass: " + w.fetch.urls);
        check(w.sched().failures == 0, "the adoption did not reset the count afterwards: " + w.schedule());
        w.close();
        // The marker goes because the gate closed (mining off): the pass is cancelled at once.
        World c = new World("closure", U1, U2); c.fetch.block = true; c.dl.onFileEvent("presence-fetch-wanted", false); check(c.fetch.entered.await(5, TimeUnit.SECONDS), "no request");
        c.engine.status.put("miningEnabled", false); del(c.home.resolve("presence-fetch-wanted")); long t = System.nanoTime(); c.dl.onFileEvent("presence-fetch-wanted", true); c.settle();
        double took = (System.nanoTime() - t) / 1e9;
        check(c.dl.cancelledPasses.get() == 1 && c.fetch.urls.size() == 1, "a closure kept the pass going");
        measures.add(String.format(java.util.Locale.ROOT, "host-JVM: marker removed with the gate closed: pass cancelled and ended %.3f s after the event", took));
        c.close();
        ok("the marker going after an adoption keeps fetching every authorized URL; going with a closed gate cancels at once");
    }
    static void energyRestrictions() throws Exception {
        for (String why : new String[]{"battery-saver", "data-saver", "doze", "no-network"}) {
            World w = new World("energy", U1); w.energy.why = why; w.kick();
            check(w.fetch.urls.isEmpty() && w.schedule() == null && w.dl.displayState().equals("restricted"), "fetched under " + why);
            w.energy.why = null; w.dl.onEnvironmentChanged(); w.settle();
            check(w.fetch.urls.size() == 1, "did not resume after " + why + " ended"); w.close();
        }
        World r = new World("energy2", U1, U2); r.tune.gapMinSeconds = 0.3; r.tune.gapMaxSeconds = 0.3; r.fresh();
        r.fetch.onFetch = u -> { r.energy.why = "battery-saver"; r.dl.onEnvironmentChanged(); }; r.kick();
        check(r.fetch.urls.size() == 1 && r.dl.cancelledPasses.get() == 1, "a pass went on after Battery Saver turned on"); r.close();
        ok("C2 A4: Battery Saver, Data Saver and Doze hold downloads (no reservation used) and cancel a running pass; the next change resumes");
    }

    /** Review C2: a pass that leaves the marker (the engine did not adopt) schedules the next permitted pass by itself;
     *  closing reasons are lifted only by their own opposite action. */
    static void recheckAndLatches() throws Exception {
        World w = new World("again", U1); w.fetch.bodies.clear(); w.tune.backoffHours = new double[]{0.0003}; w.fresh();
        w.kick(); check(w.fetch.urls.size() == 1, "first pass");
        long end = System.nanoTime() + 10_000_000_000L; while (w.fetch.urls.size() < 2 && System.nanoTime() < end) Thread.sleep(50);
        check(w.fetch.urls.size() >= 2, "no deferred re-check after a pass the engine did not end: " + w.fetch.urls.size());
        w.close();
        World l = new World("latch", U1); l.fetch.bodies.clear();
        l.dl.close("withdraw"); l.dl.close("mining-off"); l.dl.reopen("mining-off"); l.kick();
        check(l.fetch.urls.isEmpty(), "turning mining on lifted a withdrawal");
        l.dl.reopen("withdraw"); l.settle();
        check(l.fetch.urls.size() == 1, "consent after the withdrawal did not reopen: " + l.fetch.urls.size());
        l.close();
        ok("a pass the engine did not end schedules the next permitted pass; each closing reason is lifted only by its own opposite");
    }
    /** Review C2: a publisher that can never work (Android refuses link(2)) means no request at all, not a download thrown away. */
    /** C2 A4: the network goes during a pass before any server answered: a deferral, not a failed download (the
     *  reservation is given back, the failure count unchanged); the next network change resumes at once. A pass in which
     *  a server answered keeps its reservation even if the network goes afterwards. */
    static void networkLossIsADeferral() throws Exception {
        World w = new World("netloss", U1);
        w.fetch.bodies.clear();
        w.fetch.onFetch = u -> w.energy.why = "no-network";
        PresenceHostTest.Engine eng = w.engine;
        // The fake fetch answers "http-404" (a server answered) unless told otherwise: make this one unreachable.
        PresenceCore.Fetch unreachable = (url, c, d, err) -> { w.fetch.fetch(url, c, d, new String[]{""}); err[0] = "dns"; return null; };
        w.dl.shutdown(); w.dl = new PresenceCore.Downloader(w.home, unreachable, new PortableIncoming(w.home.resolve("incoming")), w.clock, w.tune, eng, w.energy, null);
        w.kick();
        check(w.fetch.urls.size() == 1, "one request");
        PresenceCore.Schedule sc = w.sched();
        check(sc.failures == 0 && sc.next <= w.clock.wallSeconds() && w.dl.displayState().equals("restricted"), "a network loss before any answer counted as a failed download: " + w.schedule());
        w.energy.why = null; w.fetch.onFetch = null; w.dl.onEnvironmentChanged(); w.settle();
        check(w.fetch.urls.size() == 2, "the network's return did not resume at once: " + w.fetch.urls.size());
        check(w.sched().failures == 1, "the resumed pass did not reserve: " + w.schedule());
        w.close();
        // A server answered (404), then the network went: an attempt, counted.
        World v = new World("netloss2", U1); v.fetch.bodies.clear(); v.fetch.onFetch = u -> v.energy.why = "no-network"; v.kick();
        check(v.sched().failures == 1, "an answered attempt was given back: " + v.schedule());
        v.close();
        // Headers came, then the connection broke: an attempt, counted (review C2).
        World x = new World("netloss3", U1); x.fetch.bodies.clear();
        PresenceCore.Fetch broken = (url, c, d, err) -> { x.fetch.fetch(url, c, d, new String[]{""}); x.energy.why = "no-network"; err[0] = "body-network"; return null; };
        x.dl.shutdown(); x.dl = new PresenceCore.Downloader(x.home, broken, new PortableIncoming(x.home.resolve("incoming")), x.clock, x.tune, x.engine, x.energy, null); x.kick();
        check(x.sched().failures == 1, "a failure after the server answered was given back: " + x.schedule());
        x.close();
        // The network came back just after the pass found it gone (its last check) and before the pass ended: the
        // change seen while the pass still ran is checked once it ends (review C2), not lost.
        World y = new World("netloss4", U1); y.fetch.bodies.clear();
        int[] calls = {0};
        PresenceCore.Fetch flap = (url, c, d, err) -> {
            y.fetch.fetch(url, c, d, new String[]{""});
            if (calls[0]++ == 0) {
                y.energy.why = "no-network"; y.energy.hookThread = Thread.currentThread();
                y.energy.hook = () -> {
                    y.energy.why = null; y.dl.onEnvironmentChanged();
                    try { Thread.sleep(300); } catch (InterruptedException e) { Thread.currentThread().interrupt(); }
                };
                err[0] = "dns";
            } else err[0] = "http-404";
            return null;
        };
        y.dl.shutdown(); y.dl = new PresenceCore.Downloader(y.home, flap, new PortableIncoming(y.home.resolve("incoming")), y.clock, y.tune, y.engine, y.energy, null); y.kick(); y.settle();
        check(y.fetch.urls.size() == 2 && y.sched().failures == 1, "a network return during a deferred pass was lost: " + y.fetch.urls.size() + " " + y.schedule());
        y.close();
        ok("C2 A4: a network loss before any server answered gives the reservation back and resumes on the next change, also when it returned during the pass; an answered attempt counts");
    }
    static void unusablePublisher() throws Exception {
        World w = new World("unusable", U1);
        PresenceCore.Incoming never = new PresenceCore.Incoming() {
            public String publish(byte[] d, String p, java.util.function.BooleanSupplier o, String[] e) { e[0] = "link-denied"; return null; }
            public String unusable() { return "publication-unsupported"; }
        };
        w.dl.shutdown(); w.dl = new PresenceCore.Downloader(w.home, w.fetch, never, w.clock, w.tune, w.engine, w.energy, null); w.kick();
        check(w.fetch.urls.isEmpty() && w.schedule() == null && w.dl.displayState().equals("suspended") && "publication-unsupported".equals(w.dl.lastError), "requests made although nothing could be published");
        w.close();
        ok("a publisher that cannot work stops the downloader before any request or reservation");
    }
    static void droppedRequests() {
        Replies r = new Replies();
        r.accepted(m("queued", true, "id", 1L, "run", "A"), "off");
        check(r.drainDropped().isEmpty(), "nothing dropped yet");
        r.accepted(m("queued", true, "id", 1L, "run", "B"), "general");
        List<Replies.Answer> d = r.drainDropped();
        check(d.size() == 1 && d.get(0).restarted && d.get(0).kind.equals("off") && PresenceModel.answerText(d.get(0)).equals(PresenceText.s("off.unknown")), "a run change dropped a withdrawal silently");
        for (long i = 2; i <= Replies.MAX_AWAITED + 1; i++) r.accepted(m("queued", true, "id", i, "run", "B"), "general");
        d = r.drainDropped(); check(d.size() == 1 && d.get(0).lost && d.get(0).id == 1, "the cap evicted silently");
        ok("requests given up on an engine run change or over the cap are reported, never dropped silently");
    }

    // ---- request ids (C2 A1) and the screens -------------------------------------------------------------------
    static Map<String, Object> st(Object... kv) { Map<String, Object> s = m(kv); return s; }
    static Map<String, Object> entry(long id, String method, Map<String, Object> resp) { return m("id", id, "method", method, "response", resp); }
    static void replies() {
        Replies r = new Replies();
        check(r.accepted(m("queued", true, "id", 5L, "run", "A"), "general") == null, "accepted");
        check(r.accepted(m("queued", true, "id", 6L, "run", "A"), "off") == null, "accepted");
        check(r.accepted(m("error", "Wallet busy, try again"), "general").equals("Wallet busy, try again"), "busy");
        // The withdrawal ran first (its id is newer): it is answered, the earlier request waits (still queued).
        List<Replies.Answer> a = r.onStatus(st("run", "A", "accepted", 6L, "queued", new ArrayList<>(Arrays.asList(5L)), "responses", Arrays.asList(entry(6, "set_presence", m("type", "presence", "withdrawal", "saved"))), "presenceResponses", new ArrayList<>(), "lastWithdrawal", Json.NULL));
        check(a.size() == 1 && a.get(0).id == 6 && "off".equals(a.get(0).kind) && PresenceModel.answerText(a.get(0)).equals(PresenceText.s("off.saved")), "the withdrawal's answer");
        check(r.count() == 1, "the earlier request was given up");
        // A status from before the request was accepted answers nothing.
        check(r.onStatus(st("run", "A", "accepted", 4L, "queued", new ArrayList<>(), "responses", new ArrayList<>())).isEmpty(), "a status older than the request answered it");
        // Pushed out of every history: reported as lost, never silently dropped.
        a = r.onStatus(st("run", "A", "accepted", 40L, "queued", new ArrayList<>(), "responses", Arrays.asList(entry(30, "status", m("type", "status")))));
        check(a.size() == 1 && a.get(0).id == 5 && a.get(0).lost, "a lost answer was not reported");
        // A withdrawal answer pushed out of the general history is still found in presenceResponses or lastWithdrawal.
        r.accepted(m("queued", true, "id", 41L, "run", "A"), "off");
        a = r.onStatus(st("run", "A", "accepted", 60L, "queued", new ArrayList<>(), "responses", new ArrayList<>(), "presenceResponses", new ArrayList<>(), "lastWithdrawal", entry(41, "set_presence", m("type", "error", "withdrawal", "not-saved", "message", "x"))));
        check(a.size() == 1 && PresenceModel.answerText(a.get(0)).equals(PresenceText.s("off.not-saved")), "lastWithdrawal not used");
        // An engine restart (another run): every awaited request ends as restarted; stale answers of the old run never match.
        r.accepted(m("queued", true, "id", 61L, "run", "A"), "general"); r.accepted(m("queued", true, "id", 62L, "run", "A"), "on");
        a = r.onStatus(st("run", "B", "accepted", 62L, "queued", new ArrayList<>(), "responses", Arrays.asList(entry(61, "quote_send", m("type", "quote")), entry(62, "set_presence", m("type", "presence")))));
        check(a.size() == 2 && a.get(0).restarted && a.get(1).restarted && r.count() == 0, "a new run's answers were matched to the old run's requests");
        check(PresenceModel.answerText(a.get(1)).equals(PresenceText.s("restarted")), "restart wording");
        // A superseded consent.
        r.accepted(m("queued", true, "id", 3L, "run", "B"), "on");
        a = r.onStatus(st("run", "B", "accepted", 4L, "queued", new ArrayList<>(Arrays.asList(4L)), "presenceResponses", Arrays.asList(entry(3, "set_presence", m("type", "error", "superseded", true, "message", "m")))));
        check(a.size() == 1 && PresenceModel.answerText(a.get(0)).equals(PresenceText.s("off.superseded")), "superseded consent");
        // No run in the status (an engine before C2): nothing is matched.
        r.accepted(m("queued", true, "id", 9L, "run", "B"), "general"); check(r.onStatus(st("responseId", 9L)).isEmpty(), "an engine without runs matched");
        check(r.disconnected().size() == 1 && r.count() == 0, "disconnect");
        ok("C2 A1 request ids: matched by id and run only; reordering by a withdrawal, lost answers, engine restarts and superseded consents reported");
    }
    static void screens() {
        String lang = PresenceText.lang;
        try {
            for (String l : new String[]{"en", "ar"}) {
                PresenceText.lang = l;
                Map<String, Object> s = open(U1);
                check(PresenceModel.card(m("type", "status"), "none", "idle", false, "", "") == null, "a card without a presence client");
                Map<String, Object> unavailable = open(U1); ((Map<String, Object>) unavailable.get("presence")).put("available", false);
                check(PresenceModel.card(unavailable, "none", "idle", false, "", "") == null, "a card with presence unavailable");
                PresenceModel.Card k = PresenceModel.card(s, "on", "downloading", true, "", "");
                List<String> tags = new ArrayList<>(); for (PresenceModel.Button b : k.buttons) tags.add(b.tag);
                check(tags.equals(Arrays.asList("off", "read", "import")), "consent saved: no Turn on: " + tags);
                ((Map<String, Object>) s.get("presence")).put("consent", false);
                k = PresenceModel.card(s, "none", "restricted", false, "", "");
                tags.clear(); for (PresenceModel.Button b : k.buttons) tags.add(b.tag);
                check(tags.equals(Arrays.asList("on", "off", "read", "import")) && !k.buttons.get(3).enabled, "consent off: " + tags);
                boolean restricted = false; for (PresenceModel.Line line : k.lines) if (line.tag.equals("download") && line.text.contains(PresenceText.s("download.restricted"))) restricted = true;
                check(restricted, "the restricted state is not shown");
                ((Map<String, Object>) s.get("presence")).put("disclosureVersion", 2L);
                k = PresenceModel.card(s, "none", "idle", false, "", "");
                tags.clear(); for (PresenceModel.Button b : k.buttons) tags.add(b.tag);
                check(tags.get(0).equals("off") && k.lines.get(1).tag.equals("version"), "another disclosure version still offers Turn on");
                check(!PresenceModel.needsAnswer(s, "none"), "asked for another version");
                ((Map<String, Object>) s.get("presence")).put("disclosureVersion", 1L);
                check(PresenceModel.needsAnswer(s, "none") && PresenceModel.needsAnswer(s, "renew") && !PresenceModel.needsAnswer(s, "on") && !PresenceModel.needsAnswer(s, "off"), "needsAnswer");
                for (String f : new String[]{"saved", "partly", "unconfirmed", "not-saved", "other"})
                    check(!PresenceModel.outcomeText(f).isEmpty(), "outcome " + f);
                check(PresenceModel.outcomeText("saved").equals(PresenceText.s("off.saved")) && PresenceModel.outcomeText("x").equals(PresenceText.s("off.unknown")), "outcome mapping");
            }
        } finally { PresenceText.lang = lang; }
        check(PresenceModel.command(false).equals("{\"method\":\"set_presence\",\"consent\":false,\"disclosure_version\":1}"), "command");
        byte[] doc = "{\"statement\":{\"sequence\":7,\"issuedAt\":1700000000,\"notAfter\":1800000000}}".getBytes(StandardCharsets.UTF_8);
        check(PresenceModel.claims(doc).contains("7") && PresenceModel.claims("not json".getBytes(StandardCharsets.UTF_8)).equals(PresenceText.s("review.noclaims")), "claims");
        check(PresenceModel.sha256(new byte[0]).equals("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"), "sha256");
        Map<String, Object> s = open(U1); client(s).put("manualImport", m("sha256", "ab", "result", "import-held", "at", 100L));
        check(PresenceModel.importVerdict(s, "ab", 101) == null && PresenceModel.importVerdict(s, "ab", 100).equals(PresenceText.s("import.held")) && PresenceModel.importVerdict(s, "cd", 0) == null, "import verdict matching");
        for (Map.Entry<String, String[]> e : PresenceText.all().entrySet())
            check(e.getValue().length == 2 && !e.getValue()[0].isEmpty() && !e.getValue()[1].isEmpty() && !e.getValue()[0].equals(e.getValue()[1]) || e.getKey().equals("lang"), "text " + e.getKey());
        ok("screens: hidden without a presence client; Turn off always offered; Turn on only for the current disclosure; withdrawal outcomes by field; EN and AR for every text");
    }
    static void json() {
        for (String bad : new String[]{"", "{", "{\"a\":1,\"a\":2}", "[1,]", "01", "1.", "\"\u0001\"", "{\"a\":1}x", "99999999999999999999", "tru"})
            check(Json.object(bad) == null, "accepted malformed JSON: " + bad);
        Map<String, Object> o = Json.object("{\"a\":[1,-2,3.5,true,null,\"\\u00e9\\n\"],\"b\":{}}");
        check(o != null && ((List<?>) o.get("a")).get(0).equals(1L) && ((List<?>) o.get("a")).get(4) == Json.NULL && "é\n".equals(((List<?>) o.get("a")).get(5)), "a valid document");
        StringBuilder deep = new StringBuilder(); for (int i = 0; i < 100; i++) deep.append('['); for (int i = 0; i < 100; i++) deep.append(']');
        check(Json.object("{\"x\":" + deep + "}") == null, "depth not limited");
        ok("JSON: strict (repeated keys, trailing data, bad numbers and depth refused)");
    }

    public static void main(String[] args) throws Exception {
        long cpu0 = java.lang.management.ManagementFactory.getThreadMXBean().getCurrentThreadCpuTime(); long t0 = System.nanoTime();
        System.out.println("PoCol Android presence logic on the host JVM (SIMULATED platform: portable publisher, fake HTTPS; the Os publisher, TLS, FileObserver and power checks run in the emulator tests)");
        json(); closedGatesFetchNothing(); filesMustAgree(); allUrlsRandomOrderAndGaps(); scheduleBoundsRetriesAcrossRestarts(); scheduleFileSafety(); scheduleRaces();
        cancellationAndLatency(); noPublicationAfterTheGateCloses(); responses(); manualImport();
        eventsNotPolling(); freshStatusRequired(); adoptionVersusClosure(); energyRestrictions(); recheckAndLatches(); networkLossIsADeferral(); unusablePublisher(); droppedRequests(); replies(); screens();
        for (String m : measures) System.out.println("measure " + m);
        System.out.println(String.format(java.util.Locale.ROOT, "measure host-JVM: test run %.1f s wall, main-thread CPU %.0f ms", (System.nanoTime() - t0) / 1e9, (java.lang.management.ManagementFactory.getThreadMXBean().getCurrentThreadCpuTime() - cpu0) / 1e6));
        System.out.println("PASS " + passed + " Android presence checks");
        System.exit(0);
    }
}
