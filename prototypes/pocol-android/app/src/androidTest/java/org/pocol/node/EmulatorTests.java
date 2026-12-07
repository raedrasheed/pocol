package org.pocol.node;

import android.app.Activity;
import android.app.AlertDialog;
import android.app.Instrumentation;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.graphics.Bitmap;
import android.os.Build;
import android.os.Bundle;
import android.os.ParcelFileDescriptor;
import android.os.SystemClock;
import android.system.Os;
import android.system.OsConstants;
import android.view.View;
import android.view.ViewGroup;
import android.widget.ScrollView;
import android.widget.TextView;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicLong;

/** Stage 4 PR C2 (owner decision C2 A7): the emulator tests of the test-only x86_64 debug build. No test library: a
 *  plain Instrumentation run by `am instrument -w`, in the app's own process and package. It covers what the host JVM
 *  cannot: Os publication into a private incoming/ (permissions, links, a swapped directory, no overwrite), the schedule
 *  file on Android storage, HTTPS through the platform TLS stack against the job's local test server (forwarded to
 *  localhost; trusted through the debug-only network security configuration), FileObserver wake-ups, Battery Saver /
 *  Data Saver / Doze, and the presence screens in English and Arabic (right to left, with screenshots), the consent
 *  question and the role switch. Every line it prints starts with "ok", "FAIL", "SKIP" or "measure". */
public final class EmulatorTests extends Instrumentation {
    private final StringBuilder out = new StringBuilder(); private int passed, failed, skipped; private Bundle args;
    interface Body { void run() throws Exception; }
    static void check(boolean c, String m) { if (!c) throw new AssertionError(m); }
    private void line(String s) { out.append(s).append('\n'); Bundle b = new Bundle(); b.putString(Instrumentation.REPORT_KEY_STREAMRESULT, s + "\n"); sendStatus(0, b); }
    private void test(String name, Body body) {
        try { body.run(); passed++; line("ok   " + name); }
        catch (Skip s) { skipped++; line("SKIP " + name + ": " + s.getMessage()); }
        catch (Throwable t) { failed++; line("FAIL " + name + ": " + t); for (StackTraceElement e : t.getStackTrace()) { if (e.getClassName().startsWith("org.pocol")) { line("     at " + e); } } }
    }
    /** CPU time (ms) of this process's threads whose names start with `prefix` (from /proc/self/task). */
    private static long cpuOf(String prefix) {
        long ticks = 0; File[] tasks = new File("/proc/self/task").listFiles(); if (tasks == null) return -1;
        for (File t : tasks) {
            try {
                String comm = new String(Files.readAllBytes(new File(t, "comm").toPath()), StandardCharsets.UTF_8).trim();
                if (!comm.startsWith(prefix)) continue;
                String stat = new String(Files.readAllBytes(new File(t, "stat").toPath()), StandardCharsets.UTF_8);
                String[] f = stat.substring(stat.lastIndexOf(')') + 2).split(" ");
                ticks += Long.parseLong(f[11]) + Long.parseLong(f[12]);
            } catch (IOException | RuntimeException ignored) {}
        }
        return ticks * 1000 / Os.sysconf(OsConstants._SC_CLK_TCK);
    }
    static final class Skip extends RuntimeException { Skip(String m) { super(m); } }

    @Override public void onCreate(Bundle arguments) { super.onCreate(arguments); args = arguments == null ? new Bundle() : arguments; start(); }
    @Override public void onStart() {
        super.onStart();
        line("PoCol presence emulator tests on " + Build.MODEL + ", API " + Build.VERSION.SDK_INT + ", " + Build.SUPPORTED_ABIS[0] + " (EMULATOR, test-only x86_64 debug build)");
        if (args.getString("screens") != null) {
            // A second run at another window size (the job sets it with `wm size`): the screens only.
            test("presence screens in English and Arabic (" + args.getString("screens") + ")", this::screens);
            line((failed == 0 ? "PASS " : "FAIL ") + passed + " passed, " + failed + " failed, " + skipped + " not run");
            Bundle r = new Bundle(); r.putString(Instrumentation.REPORT_KEY_STREAMRESULT, "\n"); finish(failed == 0 ? Activity.RESULT_OK : Activity.RESULT_CANCELED, r); return;
        }
        test("Os publication into a private incoming/", this::publication);
        test("schedule file on Android storage", this::schedule);
        test("HTTPS through the platform TLS stack", this::https);
        test("FileObserver wakes the downloader; idle costs nothing", this::watcher);
        test("Battery Saver, Data Saver and Doze", this::energy);
        test("presence screens in English and Arabic", this::screens);
        line((failed == 0 ? "PASS " : "FAIL ") + passed + " passed, " + failed + " failed, " + skipped + " not run");
        Bundle r = new Bundle(); r.putString(Instrumentation.REPORT_KEY_STREAMRESULT, "\n"); finish(failed == 0 ? Activity.RESULT_OK : Activity.RESULT_CANCELED, r);
    }

    private Context ctx() { return getTargetContext(); }
    private File fresh(String name) throws Exception {
        File d = new File(ctx().getFilesDir(), "c2test/" + name);
        delete(d); check(d.mkdirs(), "mkdirs " + d); return d;
    }
    private static void delete(File f) { if (f == null) return; File[] l = f.listFiles(); if (l != null && !Files.isSymbolicLink(f.toPath())) for (File c : l) delete(c); f.delete(); }
    private static String privateDir(File parent, String name) throws Exception { String p = new File(parent, name).getAbsolutePath(); Os.mkdir(p, 0700); return p; }
    private static int mode(String p) throws Exception { return Os.lstat(p).st_mode & 0777; }
    private String shell(String cmd) throws IOException {
        ParcelFileDescriptor pfd = getUiAutomation().executeShellCommand(cmd);
        try (InputStream in = new ParcelFileDescriptor.AutoCloseInputStream(pfd)) { return new String(readAll(in), StandardCharsets.UTF_8).trim(); }
    }
    private static byte[] readAll(InputStream in) throws IOException { java.io.ByteArrayOutputStream o = new java.io.ByteArrayOutputStream(); byte[] b = new byte[8192]; int n; while ((n = in.read(b)) > 0) o.write(b, 0, n); return o.toByteArray(); }

    // ---- A6: publication ----------------------------------------------------------------------------------------
    private void publication() throws Exception {
        File home = fresh("pub"); String inc = privateDir(home, "incoming");
        byte[] doc = "{\"signed\":\"document\"}".getBytes(StandardCharsets.UTF_8); String[] e = {""};
        PresenceAndroid.OsIncoming p = new PresenceAndroid.OsIncoming(inc);
        String name = p.publish(doc, "observers.", () -> true, e);
        // AOSP sepolicy: `neverallow all_untrusted_apps file_type:file link;`. If the link is refused, publication must
        // fail closed (nothing published, nothing left); the checks that come before the link still run below, and the
        // test then fails with the open owner decision (A6 native helper).
        boolean linkDenied = name == null && e[0].equals("link-denied");
        if (linkDenied) {
            check(new File(inc).list().length == 0, "a refused link left a file");
            line("measure emulator: SELinux refused link(2) for this app (targetSdk " + ctx().getApplicationInfo().targetSdkVersion + "): publication fails closed");
            check("publication-unsupported".equals(p.unusable()), "an unusable publisher is not reported before a pass: " + p.unusable());
        } else {
            check("observers.1.json".equals(name), "published as " + name + " (" + e[0] + ")");
            check(Arrays.equals(Files.readAllBytes(new File(inc, name).toPath()), doc), "bytes changed");
            check(mode(inc + "/" + name) == 0600 && Os.lstat(inc + "/" + name).st_uid == Os.getuid() && Os.lstat(inc + "/" + name).st_nlink == 1, "file not private, or a second name left: mode " + Integer.toOctalString(mode(inc + "/" + name)));
            for (String n : new File(inc).list()) check(!n.startsWith(".pocol-dl-"), "temporary file left: " + n);
            // A name taken at the last moment is never replaced: the next index is used.
            p.beforeLink = root -> { try { Files.write(new File(inc, "observers.2.json").toPath(), "keep".getBytes(StandardCharsets.UTF_8)); } catch (IOException x) { throw new RuntimeException(x); } };
            name = p.publish(doc, "observers.", () -> true, e); p.beforeLink = null;
            check("observers.3.json".equals(name) && new String(Files.readAllBytes(new File(inc, "observers.2.json").toPath()), StandardCharsets.UTF_8).equals("keep"), "an existing name was replaced: " + name);
        }
        // The gate closes just before publication: nothing published, nothing left.
        int before = new File(inc).list().length;
        e[0] = ""; check(p.publish(doc, "observers.", () -> false, e) == null && e[0].equals("gate-closed") && new File(inc).list().length == before, "published after the gate closed");
        // The directory swapped between the write and the link: refused, nothing written into either directory.
        p.beforeLink = root -> { try { Os.rename(inc, inc + "-moved"); Os.mkdir(inc, 0700); } catch (Exception x) { throw new RuntimeException(x); } };
        e[0] = ""; check(p.publish(doc, "observers.", () -> true, e) == null && e[0].equals("incoming-changed"), "a swapped directory was written: " + e[0]);
        p.beforeLink = null;
        check(new File(inc).list().length == 0, "the new directory got a file");
        for (String n : new File(inc + "-moved").list()) check(!n.startsWith(".pocol-dl-") && !n.equals("observers.4.json"), "the moved directory got " + n);
        // Shared, linked or missing directories are refused before anything is written.
        Os.chmod(inc, 0750); e[0] = ""; check(p.publish(doc, "observers.", () -> true, e) == null && e[0].equals("incoming-not-private"), "a group-readable directory: " + e[0]);
        Os.chmod(inc, 0700);
        File other = fresh("pub-link"); String target = privateDir(other, "real"); String link = new File(other, "incoming").getAbsolutePath(); Os.symlink(target, link);
        e[0] = ""; check(new PresenceAndroid.OsIncoming(link).publish(doc, "observers.", () -> true, e) == null && e[0].equals("incoming-not-plain") && new File(target).list().length == 0, "published through a link: " + e[0]);
        e[0] = ""; check(new PresenceAndroid.OsIncoming(new File(other, "missing").getAbsolutePath()).publish(doc, "observers.", () -> true, e) == null && e[0].equals("incoming-missing"), "missing: " + e[0]);
        // Stale temporary files of this app are cleaned; nothing else is touched.
        Files.write(new File(inc, ".pocol-dl-old.tmp").toPath(), new byte[1]); Files.write(new File(inc, "notes.tmp").toPath(), new byte[1]);
        e[0] = ""; String cleaned = p.publish(doc, "import.", () -> true, e);
        check((cleaned != null || (linkDenied && e[0].equals("link-denied"))) && !new File(inc, ".pocol-dl-old.tmp").exists() && new File(inc, "notes.tmp").exists(), "cleanup");
        if (linkDenied) throw new AssertionError("A6 not met on Android: SELinux denies link(2) to apps, so atomic no-overwrite publication needs the narrow native helper (renameat2 RENAME_NOREPLACE) awaiting the owner's approval; every other publication check above passed");
    }

    // ---- the schedule on Android storage --------------------------------------------------------------------------
    private void schedule() throws Exception {
        File home = fresh("sched"); Path path = new File(home, "presence-download.json").toPath(); PresenceCore.Tune t = new PresenceCore.Tune();
        long now = System.currentTimeMillis() / 1000;
        check(PresenceCore.Schedule.save(path, now + 3600, 1, PresenceAndroid::syncDir), "save");
        PresenceCore.Schedule s = PresenceCore.Schedule.load(path, now, t);
        check(!s.missing && s.failures == 1 && s.next == now + 3600 && mode(path.toString()) == 0600, "load back: mode " + Integer.toOctalString(mode(path.toString())));
        Os.symlink(new File(home, "elsewhere").getAbsolutePath(), path + ".tmp");
        check(!PresenceCore.Schedule.save(path, now, 0, PresenceAndroid::syncDir) && !new File(home, "elsewhere").exists(), "a link in the temporary file's place was followed");
    }

    // ---- A5: HTTPS --------------------------------------------------------------------------------------------------
    private int port(String k, int d) { try { return Integer.parseInt(args.getString(k, String.valueOf(d))); } catch (NumberFormatException e) { return d; } }
    private byte[] get(int port, String path, double deadline, String[] e) {
        // null: a fresh TLS context per request, as in production (the debug network security configuration applies).
        e[0] = ""; return PresenceAndroid.Https.fetchUrl("https://localhost:" + port + path, null, null, deadline, e);
    }
    private void https() throws Exception {
        if (!"1".equals(args.getString("tls"))) throw new Skip("no local TLS test server (the CI job starts one and passes -e tls 1)");
        int ok = port("tlsPort", 8443), untrusted = port("untrustedPort", 8444), wrong = port("wrongHostPort", 8445);
        String[] e = {""};
        byte[] body = get(ok, "/ok", 10, e); check(body != null && new String(body, StandardCharsets.UTF_8).equals("{}"), "a trusted response refused: " + e[0]);
        check(get(untrusted, "/ok", 10, e) == null && (e[0].equals("certificate") || e[0].equals("tls")), "an untrusted certificate: " + e[0]);
        line("measure emulator: an untrusted certificate is refused as " + e[0]);
        check(get(wrong, "/ok", 10, e) == null && (e[0].equals("hostname") || e[0].equals("certificate")), "a certificate for another host: " + e[0]);
        line("measure emulator: a certificate for another host name is refused as " + e[0]);
        check(get(ok, "/redirect", 10, e) == null && e[0].equals("redirect"), "a redirect was followed: " + e[0]);
        check(get(ok, "/insecure", 10, e) == null && e[0].equals("redirect"), "an insecure redirect was followed: " + e[0]);
        check(get(ok, "/big", 10, e) == null && e[0].equals("too-large"), "Content-Length 70000: " + e[0]);
        check(get(ok, "/chunked", 10, e) == null && e[0].equals("too-large"), "an oversized chunked body: " + e[0]);
        check(get(ok, "/exact", 10, e) != null, "65,536 chunked bytes refused: " + e[0]);
        check(get(ok, "/gzip", 10, e) == null && e[0].equals("encoded"), "an encoded body: " + e[0]);
        // The whole response is bounded at the socket (Conscrypt and the platform's HTTP stack): a 2 MiB header and a
        // 10 MiB body are refused as too large after at most 256 KiB, and never retried on another address.
        long hh = SystemClock.elapsedRealtime();
        check(get(ok, "/hugeheader", 30, e) == null && e[0].equals("too-large"), "a 2 MiB header: " + e[0]);
        check(get(ok, "/hugebody", 30, e) == null && e[0].equals("too-large"), "a 10 MiB body: " + e[0]);
        line("measure emulator: a 2 MiB header and a 10 MiB body refused in " + (SystemClock.elapsedRealtime() - hh) + " ms");
        check(get(ok, "/404", 10, e) == null && e[0].equals("http-404"), "404: " + e[0]);
        check(get(ok, "/cookie", 10, e) != null && get(ok, "/after-cookie", 10, e) != null, "cookie fetches: " + e[0]);
        long t0 = SystemClock.elapsedRealtime();
        check(get(ok, "/slow", 2, e) == null && e[0].equals("deadline") && SystemClock.elapsedRealtime() - t0 < 4000, "deadline: " + e[0] + " " + (SystemClock.elapsedRealtime() - t0));
        PresenceCore.Cancel cancel = new PresenceCore.Cancel(Executors.newSingleThreadExecutor());
        String[] ce = {""}; long[] took = {0};
        Thread th = new Thread(() -> { long s = SystemClock.elapsedRealtime(); PresenceAndroid.Https.fetchUrl("https://localhost:" + ok + "/slow", null, cancel, 30, ce); took[0] = SystemClock.elapsedRealtime() - s; });
        th.start(); Thread.sleep(500); long c0 = SystemClock.elapsedRealtime(); cancel.cancel(); th.join(10000);
        long latency = SystemClock.elapsedRealtime() - c0;
        check(ce[0].equals("cancelled") && latency < 2000, "cancel: " + ce[0] + " " + latency + " ms");
        line("measure emulator: real HTTPS request cancelled " + latency + " ms after the cancel");
        // What the server saw: only the fixed headers, never a cookie, credential or referer, and TLS 1.2 or 1.3.
        byte[] log = get(ok, "/log", 10, e); check(log != null, "log: " + e[0]);
        Object parsed = Json.parse(new String(log, StandardCharsets.UTF_8));
        int seen = 0;
        for (Object o : (List<?>) parsed) {
            Map<String, Object> r = Json.cast(o); Map<String, Object> h = Json.obj(r, "headers"); seen++;
            check("PoCol".equals(Json.str(h, "user-agent")), "User-Agent " + h);
            check(!h.containsKey("cookie") && !h.containsKey("authorization") && !h.containsKey("referer") && !h.containsKey("proxy-authorization"), "a header that must not be sent: " + h.keySet());
            check("identity".equals(Json.str(h, "accept-encoding")), "Accept-Encoding " + h.get("accept-encoding"));
            String tls = Json.str(r, "tls"); check(tls.equals("TLSv1.2") || tls.equals("TLSv1.3"), "protocol " + tls);
        }
        check(seen >= 8, "the server saw " + seen + " requests");
        line("measure emulator: TLS protocol negotiated with the test server: " + Json.str(Json.cast(((List<?>) parsed).get(0)), "tls"));
    }

    // ---- A3: file events --------------------------------------------------------------------------------------------
    static final String U1 = "https://explorer.example.test/observers.pocol.json";
    static Map<String, Object> m(Object... kv) { Map<String, Object> d = new LinkedHashMap<>(); for (int i = 0; i < kv.length; i += 2) d.put((String) kv[i], kv[i + 1]); return d; }
    static Map<String, Object> openStatus(boolean mining, boolean consent, String answerAppMode) {
        Map<String, Object> gate = m("eligible", true, "minerRole", true, "consent", consent, "miningKeyArmed", mining, "synced", true, "activity", true, "checkIn", true, "configFetch", true);
        Map<String, Object> client = m("state", "active", "reason", "checking-in", "consent", consent, "gate", gate, "configUrls", new ArrayList<Object>(Arrays.asList(U1)), "fetchWanted", true,
            "config", m("source", "adopted", "sequence", 12L, "notAfter", 2000000000L, "held", false), "observers", m("a", m("lastOk", 1765000000L)));
        return m("type", "status", "address", "0x1111111111111111111111111111111111111111", "appMode", answerAppMode, "miningEnabled", mining,
            "presence", m("consent", consent, "disclosureVersion", 1L, "available", true, "client", client));
    }
    private void watcher() throws Exception {
        File home = fresh("watch"); privateDir(home, "incoming");
        AtomicLong seq = new AtomicLong(1); final Map<String, Object>[] status = new Map[]{openStatus(true, true, "miner")};
        Thread pub = new Thread(() -> { while (!Thread.currentThread().isInterrupted()) { try { Thread.sleep(100); } catch (InterruptedException x) { return; } seq.incrementAndGet(); } });
        pub.setDaemon(true); pub.start();
        AtomicLong reads = new AtomicLong();
        PresenceCore.StatusSource src = () -> { reads.incrementAndGet(); Map<String, Object> s = new LinkedHashMap<>(status[0]); s.put("run", "emulator"); s.put("statusSeq", seq.get()); return Json.write(s); };
        CountDownLatch fetched = new CountDownLatch(1); long[] fetchAt = {0};
        PresenceCore.Fetch fetch = (url, c, d, err) -> { fetchAt[0] = SystemClock.elapsedRealtime(); fetched.countDown(); return "{\"doc\":1}".getBytes(StandardCharsets.UTF_8); };
        PresenceCore.Tune t = new PresenceCore.Tune(); t.startMinSeconds = 0; t.startMaxSeconds = 0; t.staleSeconds = 1; t.watchdogMillis = 100; t.freshPollMillis = 50;
        // An in-memory publisher: this test is about the file watch and the schedule (publication is tested above).
        List<String> handed = java.util.Collections.synchronizedList(new ArrayList<>());
        PresenceCore.Incoming memory = (doc, prefix, stillOpen, err) -> { if (!stillOpen.getAsBoolean()) { err[0] = "gate-closed"; return null; } handed.add(prefix); return prefix + handed.size() + ".json"; };
        PresenceCore.Downloader dl = new PresenceCore.Downloader(home.toPath(), fetch, memory, new PresenceAndroid.DeviceClock(), t, src, null, PresenceAndroid::syncDir);
        PresenceAndroid.Watcher w = new PresenceAndroid.Watcher(home.getAbsolutePath(), dl);
        try {
            Runtime rt = Runtime.getRuntime(); System.gc(); Thread.sleep(200);
            long heap0 = rt.totalMemory() - rt.freeMemory(), native0 = android.os.Debug.getNativeHeapAllocatedSize(); int threads0 = Thread.activeCount();
            w.start(); dl.start(); check(dl.drain(5), "control");
            System.gc(); Thread.sleep(200);
            line("measure emulator: an idle downloader and its file watch: " + (Thread.activeCount() - threads0) + " thread(s) (the control thread and the FileObserver thread; the cancel and download threads start with a first pass), Java heap "
                + ((rt.totalMemory() - rt.freeMemory() - heap0) / 1024) + " KiB, native heap " + ((android.os.Debug.getNativeHeapAllocatedSize() - native0) / 1024) + " KiB (noisy: other app activity is included)");
            Files.write(new File(home, "presence.json").toPath(), "{\"consent\":\"on\",\"disclosureVersion\":1}\n".getBytes(StandardCharsets.UTF_8));
            // The engine writes the marker through a temporary file and a rename (an IN_MOVED_TO event).
            Path tmp = new File(home, "presence-fetch-wanted.tmp").toPath();
            Files.write(tmp, ("{\"version\":1,\"configUrls\":[\"" + U1 + "\"]}").getBytes(StandardCharsets.UTF_8));
            long written = SystemClock.elapsedRealtime(); Files.move(tmp, new File(home, "presence-fetch-wanted").toPath(), StandardCopyOption.ATOMIC_MOVE);
            check(fetched.await(10, TimeUnit.SECONDS), "the marker's file event did not start a pass");
            line("measure emulator: marker written to first request " + (fetchAt[0] - written) + " ms (FileObserver, status freshness check included)");
            check(dl.join(10) && dl.drain(5), "pass");
            check(handed.size() == 1, "the downloaded document was not handed for publication: " + dl.lastError);
            check(dl.answer.equals("on"), "the recorded answer was not read from the files: " + dl.answer);
            long r0 = reads.get(), wk = dl.wakeups.get(), cpu0 = cpuOf("presence-"); Thread.sleep(3000);
            check(reads.get() == r0 && dl.wakeups.get() == wk, "the idle downloader polled: " + (reads.get() - r0) + " status reads in 3 s");
            line("measure emulator: idle downloader after a pass: 0 status reads, 0 wake-ups and " + (cpuOf("presence-") - cpu0) + " ms CPU of its threads in 3 s; the pass made " + dl.statusReads.get() + " status reads in all");
            // A withdrawal on disk is noticed from its file event.
            Files.write(new File(home, "presence-withdrawn").toPath(), "{}".getBytes(StandardCharsets.UTF_8));
            long end = SystemClock.elapsedRealtime() + 5000; while (!dl.answer.equals("off") && SystemClock.elapsedRealtime() < end) Thread.sleep(20);
            check(dl.answer.equals("off"), "the withdrawal record was not noticed");
            w.stop(); long ev = dl.fileEvents.get();
            Files.write(new File(home, "presence.json").toPath(), "{}".getBytes(StandardCharsets.UTF_8)); Thread.sleep(500);
            check(dl.fileEvents.get() == ev, "events after the watch stopped");
        } finally { w.stop(); dl.shutdown(); pub.interrupt(); }
    }

    // ---- A4: power and data saver -----------------------------------------------------------------------------------
    private void energy() throws Exception {
        PresenceAndroid.DeviceEnergy e = new PresenceAndroid.DeviceEnergy(ctx());
        shell("cmd power set-mode 0"); shell("cmd netpolicy set restrict-background false");
        check(e.restriction() == null, "restricted at rest: " + e.restriction());
        List<String> got = new ArrayList<>();
        BroadcastReceiver r = new BroadcastReceiver() { @Override public void onReceive(Context c, Intent i) { synchronized (got) { got.add(i.getAction()); } } };
        if (Build.VERSION.SDK_INT >= 33) ctx().registerReceiver(r, PresenceAndroid.DeviceEnergy.changes(), Context.RECEIVER_NOT_EXPORTED); else ctx().registerReceiver(r, PresenceAndroid.DeviceEnergy.changes());
        try {
            // Battery Saver cannot turn on while the emulator reports AC power: run on (simulated) battery.
            shell("dumpsys battery unplug");
            shell("cmd power set-mode 1");
            check(waitFor(() -> "battery-saver".equals(e.restriction()), 5000), "Battery Saver not seen: " + e.restriction());
            shell("cmd power set-mode 0"); check(waitFor(() -> e.restriction() == null, 5000), "Battery Saver did not end");
            shell("cmd netpolicy set restrict-background true");
            check(waitFor(() -> "data-saver".equals(e.restriction()), 5000), "Data Saver not seen: " + e.restriction());
            shell("cmd netpolicy set restrict-background false"); check(waitFor(() -> e.restriction() == null, 5000), "Data Saver did not end");
            check(waitFor(() -> { synchronized (got) { return got.contains(android.os.PowerManager.ACTION_POWER_SAVE_MODE_CHANGED) && got.contains(android.net.ConnectivityManager.ACTION_RESTRICT_BACKGROUND_CHANGED); } }, 5000), "change broadcasts not received: " + got);
            shell("dumpsys deviceidle enable"); shell("dumpsys deviceidle force-idle");
            boolean doze = waitFor(() -> "doze".equals(e.restriction()), 5000);
            shell("dumpsys deviceidle unforce");
            if (doze) line("measure emulator: Doze (forced idle) seen as a restriction");
            else line("measure emulator: Doze could not be forced on this emulator image; its check is the platform's isDeviceIdleMode");
        } finally { shell("cmd power set-mode 0"); shell("cmd netpolicy set restrict-background false"); shell("dumpsys battery reset"); ctx().unregisterReceiver(r); }
    }
    interface Cond { boolean ok() throws Exception; }
    private static boolean waitFor(Cond c, long ms) throws Exception { long end = SystemClock.elapsedRealtime() + ms; while (SystemClock.elapsedRealtime() < end) { if (c.ok()) return true; Thread.sleep(50); } return c.ok(); }

    // ---- A8: the screens --------------------------------------------------------------------------------------------
    private <T> T onMain(java.util.concurrent.Callable<T> c) { Object[] r = {null}; RuntimeException[] e = {null}; runOnMainSync(() -> { try { r[0] = c.call(); } catch (Exception x) { e[0] = new RuntimeException(x); } }); if (e[0] != null) throw e[0]; @SuppressWarnings("unchecked") T t = (T) r[0]; return t; }
    private void screenshot(String name) throws Exception {
        waitForIdleSync(); Thread.sleep(400);
        Bitmap b = getUiAutomation().takeScreenshot(); check(b != null, "no screenshot");
        String size = args.getString("screens"); if (size != null) name = name + "-" + size;
        File d = ctx().getExternalFilesDir("screens"); check(d != null && (d.isDirectory() || d.mkdirs()), "screens dir");
        try (FileOutputStream o = new FileOutputStream(new File(d, name + ".png"))) { b.compress(Bitmap.CompressFormat.PNG, 100, o); }
        line("measure emulator: screenshot " + name + ".png " + b.getWidth() + "x" + b.getHeight());
    }
    private static View find(View root, java.util.function.Predicate<View> p) {
        if (p.test(root)) return root;
        if (root instanceof ViewGroup) for (int i = 0; i < ((ViewGroup) root).getChildCount(); i++) { View v = find(((ViewGroup) root).getChildAt(i), p); if (v != null) return v; }
        return null;
    }
    private void screens() throws Exception {
        Intent i = new Intent(Intent.ACTION_MAIN).setClassName(ctx().getPackageName(), "org.pocol.node.MainActivity").addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        MainActivity a = (MainActivity) startActivitySync(i);
        List<String[]> sent = new ArrayList<>();
        onMain(() -> { a.presenceSink = (cmd, kind) -> { synchronized (sent) { sent.add(new String[]{cmd, kind}); } }; return null; });
        String lang0 = PresenceText.lang;
        try {
            for (String lang : new String[]{"en", "ar"}) {
                int want = lang.equals("ar") ? View.LAYOUT_DIRECTION_RTL : View.LAYOUT_DIRECTION_LTR;
                Map<String, Object> s = openStatus(true, false, "miner"); s.put("run", "ui"); s.put("statusSeq", 1L);
                onMain(() -> { PresenceText.lang = lang; a.showTab("Settings"); a.update(Json.write(s), "off", "idle"); return null; });
                waitForIdleSync();
                View root = a.getWindow().getDecorView();
                View saved = onMain(() -> root.findViewWithTag("saved")); check(saved != null, "the presence card is not shown");
                View card = (View) saved.getParent();
                check(onMain(card::getLayoutDirection) == want, lang + ": presence card direction " + onMain(card::getLayoutDirection));
                View role = onMain(() -> find(root, v -> v instanceof TextView && ((TextView) v).getText().toString().startsWith(WalletText.MODE_TITLE)));
                check(role != null && onMain(((View) role.getParent())::getLayoutDirection) == View.LAYOUT_DIRECTION_LTR, lang + ": an existing card changed direction");
                check(onMain(root::getLayoutDirection) == View.LAYOUT_DIRECTION_LTR, lang + ": the screen changed direction");
                for (String tag : new String[]{"on", "off", "read", "import"}) { View b = onMain(() -> root.findViewWithTag(tag)); check(b != null && b.getHeight() >= a.dp(48), lang + ": button " + tag + " missing or under 48 dp"); }
                onMain(() -> { View sv = find(root, v -> v instanceof ScrollView); if (sv != null) ((ScrollView) sv).scrollTo(0, card.getTop()); return null; });
                screenshot("settings-presence-" + lang);
                // The consent question: two equal choices, neither preselected; closing sends nothing.
                List<String> choices = new ArrayList<>();
                AlertDialog d = onMain(() -> a.presence.ask("startup", c -> choices.add(String.valueOf(c))));
                waitForIdleSync();
                View dr = d.getWindow().getDecorView();
                View on = onMain(() -> dr.findViewWithTag("on")), off = onMain(() -> dr.findViewWithTag("off"));
                check(on != null && off != null && on.getWidth() == off.getWidth() && on.getHeight() == off.getHeight(), lang + ": the two choices differ in size");
                check(!onMain(on::isFocused) && !onMain(off::isFocused), lang + ": a choice is preselected");
                check(onMain(dr::getLayoutDirection) == want, lang + ": dialog direction");
                screenshot("consent-" + lang);
                onMain(() -> { d.cancel(); return null; }); waitForIdleSync();
                check(choices.equals(Arrays.asList("null")), lang + ": closing gave " + choices);
                // The review of a manual import: the SHA-256 of the exact bytes, left to right in either language.
                byte[] doc = "{\"statement\":{\"sequence\":13,\"issuedAt\":1765000000,\"notAfter\":1767000000}}".getBytes(StandardCharsets.UTF_8);
                AlertDialog rv = onMain(() -> a.presence.review("observers.pocol.json", doc, PresenceModel.sha256(doc)));
                waitForIdleSync();
                View sha = onMain(() -> rv.getWindow().getDecorView().findViewWithTag("sha"));
                check(sha != null && ((TextView) sha).getText().toString().equals(PresenceModel.sha256(doc)) && onMain(sha::getLayoutDirection) == View.LAYOUT_DIRECTION_LTR, lang + ": SHA-256 shown wrongly");
                screenshot("import-review-" + lang);
                onMain(() -> { rv.cancel(); return null; }); waitForIdleSync();
            }
            // The role switch waits for an answer: cancel keeps wallet only; "Don't share" switches, then sends off.
            PresenceText.lang = "en";
            Map<String, Object> wallet = openStatus(false, false, "wallet"); wallet.put("run", "ui"); wallet.put("statusSeq", 2L);
            onMain(() -> { a.update(Json.write(wallet), "none", "idle"); return null; });
            int[] proceeded = {0};
            AlertDialog q1 = onMain(() -> a.presence.beforeMiner(() -> proceeded[0]++)); waitForIdleSync();
            check(q1 != null && proceeded[0] == 0, "the role switched before an answer");
            onMain(() -> { q1.cancel(); return null; }); waitForIdleSync();
            check(proceeded[0] == 0, "closing the question switched the role");
            synchronized (sent) { sent.clear(); }
            AlertDialog q2 = onMain(() -> a.presence.beforeMiner(() -> proceeded[0]++)); waitForIdleSync();
            onMain(() -> q2.getWindow().getDecorView().findViewWithTag("off").performClick()); waitForIdleSync();
            check(proceeded[0] == 1, "Don't share did not switch the role");
            synchronized (sent) { check(sent.isEmpty(), "set_presence sent before the engine confirmed the role"); }
            // The engine confirms the miner role: the answer given is sent then.
            Map<String, Object> miner = openStatus(false, false, "miner"); miner.put("run", "ui"); miner.put("statusSeq", 3L);
            onMain(() -> { a.update(Json.write(miner), "none", "idle"); Map<String, Object> r = new LinkedHashMap<>(); r.put("type", "mode"); a.presence.onModeAnswer(new Replies.Answer(5, "mode", r, false, false)); return null; });
            synchronized (sent) { check(sent.size() == 1 && sent.get(0)[0].equals(PresenceModel.command(false)) && sent.get(0)[1].equals("off"), "the role-switch answer was not sent: " + sent.size()); }
            synchronized (sent) { sent.clear(); }
            onMain(() -> { a.presence.send(false); return null; });
            synchronized (sent) { check(sent.size() == 1 && sent.get(0)[0].equals(PresenceModel.command(false)), "Turn off did not send the withdrawal"); }
        } finally { PresenceText.lang = lang0; onMain(() -> { a.finish(); return null; }); }
    }
}
