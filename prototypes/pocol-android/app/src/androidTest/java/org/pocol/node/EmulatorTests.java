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
import android.widget.Button;
import android.widget.EditText;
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
        if (args.getString("baseline") != null) {
            // Wallet UX evidence only: the job installs the pull request's base build first and takes the same screens
            // "before" (no assertion on the old layout); its output never counts as a test run.
            try { walletBaseline(); line("BASELINE ok screenshots of the app before Wallet UX"); } catch (Throwable t) { line("BASELINE failed: " + t); }
            Bundle r = new Bundle(); r.putString(Instrumentation.REPORT_KEY_STREAMRESULT, "\n"); finish(Activity.RESULT_OK, r); return;
        }
        if (args.getString("previous") != null) {
            // Owner decision 5.1 evidence only: the job installs this pull request's build from before the decision
            // (the grouped MAX fill and the comma-decimal locale rule) and takes the MAX field and Review "previous".
            try { walletPrevious(); line("PREVIOUS ok screenshots of the MAX field and Review before owner decision 5.1"); } catch (Throwable t) { line("PREVIOUS failed: " + t); }
            Bundle r = new Bundle(); r.putString(Instrumentation.REPORT_KEY_STREAMRESULT, "\n"); finish(Activity.RESULT_OK, r); return;
        }
        if (args.getString("screens") != null) {
            // A second run at another window size (the job sets it with `wm size`): the screens only.
            test("presence screens in English and Arabic (" + args.getString("screens") + ")", this::screens);
            test("wallet amounts, MAX and navigation (" + args.getString("screens") + ")", this::walletUx);
            line((failed == 0 ? "PASS " : "FAIL ") + passed + " passed, " + failed + " failed, " + skipped + " not run");
            Bundle r = new Bundle(); r.putString(Instrumentation.REPORT_KEY_STREAMRESULT, "\n"); finish(failed == 0 ? Activity.RESULT_OK : Activity.RESULT_CANCELED, r); return;
        }
        test("Os publication into a private incoming/", this::publication);
        test("schedule file on Android storage", this::schedule);
        test("HTTPS through the platform TLS stack", this::https);
        test("FileObserver wakes the downloader; idle costs nothing", this::watcher);
        test("Battery Saver, Data Saver and Doze", this::energy);
        test("presence screens in English and Arabic", this::screens);
        test("wallet amounts, MAX and navigation", this::walletUx);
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
        // The app runs in its SELinux domain (untrusted_app) under an enforcing policy: what follows is what devices do.
        String enforce = shell("getenforce");
        check("Enforcing".equals(enforce), "SELinux is not enforcing on this image: " + enforce);
        line("measure emulator: SELinux " + enforce + ", API " + Build.VERSION.SDK_INT + "; publication path: " + (Build.VERSION.SDK_INT >= 30 ? "renameat2 RENAME_NOREPLACE (and the locked path, forced)" : "locked check and renameat (renameat2 not used below API 30)"));
        if (Build.VERSION.SDK_INT >= 30) publicationPath("renameat2", true);
        publicationPath("locked", false);
    }
    private void publicationPath(String label, boolean renameat2) throws Exception {
        File home = fresh("pub-" + label); String inc = privateDir(home, "incoming");
        byte[] doc = ("{\"signed\":\"" + label + "\"}").getBytes(StandardCharsets.UTF_8); String[] e = {""};
        PresenceAndroid.OsIncoming p = new PresenceAndroid.OsIncoming(inc); p.renameat2 = renameat2;
        check(p.unusable() == null, label + ": the bridge's helper is missing");
        String name = p.publish(doc, "observers.", () -> true, e);
        check("observers.1.json".equals(name), label + ": published as " + name + " (" + e[0] + ")");
        check(Arrays.equals(Files.readAllBytes(new File(inc, name).toPath()), doc), label + ": bytes changed");
        check(mode(inc + "/" + name) == 0600 && Os.lstat(inc + "/" + name).st_uid == Os.getuid() && Os.lstat(inc + "/" + name).st_nlink == 1, label + ": file not private, or a second name: mode " + Integer.toOctalString(mode(inc + "/" + name)));
        for (String n : new File(inc).list()) check(!n.startsWith(".pocol-dl-"), label + ": temporary file left: " + n);
        // A name taken at the last moment is never replaced: the next index is used; the same for a dangling link.
        p.beforePublish = root -> { try { Files.write(new File(inc, "observers.2.json").toPath(), "keep".getBytes(StandardCharsets.UTF_8)); } catch (IOException x) { throw new RuntimeException(x); } };
        name = p.publish(doc, "observers.", () -> true, e);
        check("observers.3.json".equals(name) && new String(Files.readAllBytes(new File(inc, "observers.2.json").toPath()), StandardCharsets.UTF_8).equals("keep"), label + ": an existing name was replaced: " + name);
        p.beforePublish = root -> { try { Os.symlink("/nonexistent-target", inc + "/observers.4.json"); } catch (Exception x) { throw new RuntimeException(x); } };
        name = p.publish(doc, "observers.", () -> true, e);
        check("observers.5.json".equals(name) && "/nonexistent-target".equals(Os.readlink(inc + "/observers.4.json")), label + ": a link at the name was replaced: " + name);
        p.beforePublish = null;
        // The gate closes just before publication: nothing published, nothing left.
        int before = new File(inc).list().length;
        e[0] = ""; check(p.publish(doc, "observers.", () -> false, e) == null && e[0].equals("gate-closed") && new File(inc).list().length == before, label + ": published after the gate closed");
        // The directory swapped between the write and the rename: refused, nothing written into either directory.
        p.beforePublish = root -> { try { Os.rename(inc, inc + "-moved"); Os.mkdir(inc, 0700); } catch (Exception x) { throw new RuntimeException(x); } };
        e[0] = ""; check(p.publish(doc, "observers.", () -> true, e) == null && e[0].equals("incoming-changed"), label + ": a swapped directory was written: " + e[0]);
        p.beforePublish = null;
        check(new File(inc).list().length == 0, label + ": the new directory got a file");
        for (String n : new File(inc + "-moved").list()) check(!n.startsWith(".pocol-dl-") && !n.equals("observers.6.json"), label + ": the moved directory got " + n);
        // Shared, unusable, linked or missing directories are refused before anything is written.
        Os.chmod(inc, 0750); e[0] = ""; check(p.publish(doc, "observers.", () -> true, e) == null && e[0].equals("incoming-not-private"), label + ": a group-readable directory: " + e[0]);
        Os.chmod(inc, 0500); e[0] = ""; check(p.publish(doc, "observers.", () -> true, e) == null && e[0].equals("incoming-not-usable"), label + ": a read-only directory: " + e[0]);
        Os.chmod(inc, 0700);
        File other = fresh("pub-link-" + label); String target = privateDir(other, "real"); String link = new File(other, "incoming").getAbsolutePath(); Os.symlink(target, link);
        e[0] = ""; check(new PresenceAndroid.OsIncoming(link).publish(doc, "observers.", () -> true, e) == null && e[0].equals("incoming-not-plain") && new File(target).list().length == 0, label + ": published through a link: " + e[0]);
        e[0] = ""; check(new PresenceAndroid.OsIncoming(new File(other, "missing").getAbsolutePath()).publish(doc, "observers.", () -> true, e) == null && e[0].equals("incoming-missing"), label + ": missing: " + e[0]);
        // Publishers on separate descriptors at once (the bridge's lock or renameat2): every document kept.
        File busy = fresh("pub-busy-" + label); String bdir = privateDir(busy, "incoming");
        int threads = 4, each = 25; java.util.concurrent.atomic.AtomicInteger failed = new java.util.concurrent.atomic.AtomicInteger();
        List<Thread> ts = new ArrayList<>();
        for (int t = 0; t < threads; t++) {
            final int id = t;
            Thread th = new Thread(() -> {
                try {
                    java.io.FileDescriptor d = Os.open(bdir, OsConstants.O_RDONLY | OsConstants.O_NOFOLLOW | OsConstants.O_NONBLOCK, 0);
                    ParcelFileDescriptor pin = ParcelFileDescriptor.dup(d);
                    try {
                        for (int i = 0; i < each; i++) {
                            String tmp = ".pocol-dl-t" + id + "-" + i + ".tmp";
                            Files.write(new File(bdir, tmp).toPath(), (id + "-" + i).getBytes(StandardCharsets.UTF_8));
                            int n = 1, r;
                            while ((r = Native.publishNoReplace(pin.getFd(), tmp, "observers." + n + ".json", renameat2)) == OsConstants.EEXIST) n++;
                            if (r != 0) failed.incrementAndGet();
                        }
                    } finally { pin.close(); Os.close(d); }
                } catch (Exception x) { failed.incrementAndGet(); }
            });
            ts.add(th); th.start();
        }
        for (Thread th : ts) th.join(60000);
        java.util.Set<String> seen = new java.util.HashSet<>();
        for (String n : new File(bdir).list()) if (n.startsWith("observers.")) seen.add(new String(Files.readAllBytes(new File(bdir, n).toPath()), StandardCharsets.UTF_8));
        check(failed.get() == 0 && seen.size() == threads * each, label + ": publishers at once lost documents: kept " + seen.size() + " of " + threads * each + ", failures " + failed.get());
        // Stale temporary files of this app (10 minutes untouched) are cleaned; a fresh one and anything else is kept.
        File stale = new File(inc, ".pocol-dl-old.tmp"); Files.write(stale.toPath(), new byte[1]); check(stale.setLastModified(System.currentTimeMillis() - 3600_000L), "mtime");
        Files.write(new File(inc, ".pocol-dl-new.tmp").toPath(), new byte[1]); Files.write(new File(inc, "notes.tmp").toPath(), new byte[1]);
        e[0] = ""; String cleaned = p.publish(doc, "import.", () -> true, e);
        check(cleaned != null && !stale.exists() && new File(inc, ".pocol-dl-new.tmp").exists() && new File(inc, "notes.tmp").exists(), label + ": cleanup (" + e[0] + ")");
        line("measure emulator: " + label + " path: collisions, a link at the name, gate closed, swapped/shared/read-only/linked/missing directory, " + threads + "x" + each + " concurrent publications: all as required");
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
        // After the headers, a failure is an attempt (counted), never a deferral (review C2).
        t0 = SystemClock.elapsedRealtime();
        check(get(ok, "/slowbody", 2, e) == null && e[0].equals("body-deadline") && SystemClock.elapsedRealtime() - t0 < 4000, "body deadline: " + e[0] + " " + (SystemClock.elapsedRealtime() - t0));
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
    /** Battery Saver on or off: `cmd power set-mode` from API 28, the low_power setting before. Returns the command
     *  and its answer, for the evidence. */
    private String saver(boolean on) throws IOException {
        String cmd = Build.VERSION.SDK_INT >= 28 ? "cmd power set-mode " + (on ? 1 : 0) : "settings put global low_power " + (on ? 1 : 0);
        return "'" + cmd + "' answered '" + shell(cmd).trim() + "'";
    }
    /** The sticky battery broadcast's plug type (0: on battery), as the app sees it. */
    private int plugged() {
        android.content.IntentFilter f = new android.content.IntentFilter(Intent.ACTION_BATTERY_CHANGED);
        Intent b = Build.VERSION.SDK_INT >= 33 ? ctx().registerReceiver(null, f, Context.RECEIVER_NOT_EXPORTED) : ctx().registerReceiver(null, f);
        return b == null ? -1 : b.getIntExtra(android.os.BatteryManager.EXTRA_PLUGGED, -1);
    }
    /** On battery as every layer reports it: the sticky battery broadcast and BatteryManager (what apps read), and the
     *  power manager's own state (`dumpsys power`: mIsPowered), which decides whether Battery Saver may be on. The
     *  unplug reaches them asynchronously, so Battery Saver is asked for only once all three agree. */
    private boolean onBattery() throws IOException {
        return plugged() == 0 && !ctx().getSystemService(android.os.BatteryManager.class).isCharging() && shell("dumpsys power").contains("mIsPowered=false");
    }
    /** The battery and power state, for a failure's diagnostics (charging fields of `dumpsys battery`, the power
     *  manager's power and saver fields of `dumpsys power`, and what PowerManager and the app see). */
    private String powerState() throws IOException {
        StringBuilder b = new StringBuilder("dumpsys battery {");
        for (String l : shell("dumpsys battery").split("\n")) { String t = l.trim(); if (t.matches("(?i)(AC|USB|Wireless|Dock) powered:.*|status:.*|level:.*|Charge counter.*")) b.append(t).append("; "); }
        b.append("} dumpsys power {");
        for (String l : shell("dumpsys power").split("\n")) { String t = l.trim(); if (t.matches("(?i)(mIsPowered|mPlugType|mBatteryLevel|mBatteryLevelLow|mLowPowerModeEnabled|mLowPowerModeSetting|mBatterySaver\\w*|mSettingBatterySaver\\w*|mIsPluggedIn|mIsBatteryLevelLow|mBatterySaverEnabled)[=:].*|.*[Bb]attery [Ss]aver.*")) b.append(t).append("; "); }
        android.os.PowerManager pm = ctx().getSystemService(android.os.PowerManager.class);
        return b.append("} PowerManager.isPowerSaveMode ").append(pm.isPowerSaveMode()).append(", plugged ").append(plugged())
                .append(", BatteryManager.isCharging ").append(ctx().getSystemService(android.os.BatteryManager.class).isCharging()).toString();
    }
    /** Every network the app sees ("*" marks the default): transports and the capabilities DeviceEnergy reads. */
    private String networks() {
        android.net.ConnectivityManager cm = ctx().getSystemService(android.net.ConnectivityManager.class);
        android.net.Network active = cm.getActiveNetwork(); StringBuilder b = new StringBuilder("[");
        for (android.net.Network n : cm.getAllNetworks()) {
            android.net.NetworkCapabilities c = cm.getNetworkCapabilities(n);
            b.append(n.equals(active) ? "*" : "").append(n).append(':');
            if (c == null) { b.append("gone "); continue; }
            String[] tn = {"wifi", "cellular", "ethernet", "vpn", "bluetooth"};
            int[] tv = {android.net.NetworkCapabilities.TRANSPORT_WIFI, android.net.NetworkCapabilities.TRANSPORT_CELLULAR, android.net.NetworkCapabilities.TRANSPORT_ETHERNET, android.net.NetworkCapabilities.TRANSPORT_VPN, android.net.NetworkCapabilities.TRANSPORT_BLUETOOTH};
            for (int i = 0; i < tn.length; i++) if (c.hasTransport(tv[i])) b.append(tn[i]).append(',');
            b.append(c.hasCapability(android.net.NetworkCapabilities.NET_CAPABILITY_INTERNET) ? "internet," : "").append(c.hasCapability(android.net.NetworkCapabilities.NET_CAPABILITY_VALIDATED) ? "validated," : "")
             .append(c.hasCapability(android.net.NetworkCapabilities.NET_CAPABILITY_NOT_METERED) ? "unmetered" : "metered").append(' ');
        }
        return b.append(active == null ? "] default none" : "]").toString();
    }
    private void network(boolean wifi, boolean data) throws IOException { wifi(wifi); shell("svc data " + (data ? "enable" : "disable")); }
    /** Turns Wi-Fi on or off and says how. Below API 29 the shell lacks CHANGE_WIFI_STATE (the API 26 image's Shell
     *  package does not declare it), so WifiServiceImpl refuses `svc wifi` and Wi-Fi stays connected: there the test's
     *  own process switches it through WifiManager (the emulator test build holds CHANGE_WIFI_STATE; apps may toggle
     *  Wi-Fi below API 29). From API 29 apps no longer may, and the shell's `svc wifi` does it. */
    private String wifi(boolean on) throws IOException {
        if (Build.VERSION.SDK_INT >= 29) return "'svc wifi " + (on ? "enable" : "disable") + "' answered '" + shell("svc wifi " + (on ? "enable" : "disable")).trim() + "'";
        @SuppressWarnings("deprecation") boolean done = wifiManager().setWifiEnabled(on);
        return "WifiManager.setWifiEnabled(" + on + ") returned " + done;
    }
    private android.net.wifi.WifiManager wifiManager() { return ctx().getApplicationContext().getSystemService(android.net.wifi.WifiManager.class); }
    /** Whether Wi-Fi reached the state asked (enabled or disabled) within `ms`, as WifiManager reports it. */
    private boolean wifiReached(boolean on, long ms) throws Exception {
        int want = on ? android.net.wifi.WifiManager.WIFI_STATE_ENABLED : android.net.wifi.WifiManager.WIFI_STATE_DISABLED;
        return waitFor(() -> wifiManager().getWifiState() == want, ms);
    }
    private void energy() throws Exception {
        PresenceAndroid.DeviceEnergy e = new PresenceAndroid.DeviceEnergy(ctx());
        saver(false); shell("cmd netpolicy set restrict-background false"); network(true, true);
        check(waitFor(() -> e.restriction() == null, 20000), "restricted at rest: " + e.restriction());
        List<String> got = new ArrayList<>();
        BroadcastReceiver r = new BroadcastReceiver() { @Override public void onReceive(Context c, Intent i) { synchronized (got) { got.add(i.getAction()); } } };
        if (Build.VERSION.SDK_INT >= 33) ctx().registerReceiver(r, PresenceAndroid.DeviceEnergy.changes(), Context.RECEIVER_NOT_EXPORTED); else ctx().registerReceiver(r, PresenceAndroid.DeviceEnergy.changes());
        // The network callback, as the service registers it, waking a downloader that has nothing to do.
        PresenceCore.Tune t = new PresenceCore.Tune(); t.startMinSeconds = 3600; t.startMaxSeconds = 3600;
        File home = fresh("energy");
        PresenceCore.Downloader dl = new PresenceCore.Downloader(home.toPath(), (u, c, d, x) -> null, (d, p, o, x) -> null, new PresenceAndroid.DeviceClock(), t, () -> null, e, null);
        android.net.ConnectivityManager.NetworkCallback cb = e.callback(dl); e.register(cb);
        try {
            // Battery Saver cannot turn on while the device is powered: run on (simulated) battery. The unplug reaches the
            // power manager asynchronously (Wallet UX CI, API 35: asked for at once, Battery Saver was not seen), so it is
            // asked for only after every layer reports battery power; the emulator's controls are checked as such.
            int plugged0 = plugged();
            String unplug = shell("dumpsys battery unplug").trim();
            boolean onBattery = waitFor(this::onBattery, 10000);
            line("measure emulator: 'dumpsys battery unplug' answered '" + unplug + "' (plugged before: " + plugged0 + "); on battery: " + onBattery + "; " + powerState());
            check(onBattery, "emulator control: still on external power after 'dumpsys battery unplug': " + powerState());
            String saverOn = saver(true);
            boolean saverSeen = waitFor(() -> "battery-saver".equals(e.restriction()), 5000);
            if (!saverSeen) line("measure emulator: Battery Saver not seen after " + saverOn + ": " + powerState());
            check(saverSeen, "Battery Saver not seen: " + e.restriction() + "; " + saverOn + "; " + powerState());
            saver(false); check(waitFor(() -> e.restriction() == null, 5000), "Battery Saver did not end");
            // C2 A4: no usable network defers; its return is an event.
            check(dl.drain(5), "control"); Thread.sleep(1000); long w0 = dl.wakeups.get();
            Thread.sleep(5000);
            long idle = dl.wakeups.get() - w0;
            check(idle == 0, "the network callback woke the downloader with nothing changed: " + idle + " wake-ups in 5 s");
            // Evidence (Wallet UX CI, API 26): every network's transports and capabilities and the default network,
            // before and after, and what the shell commands answered. The emulator image decides the topology: with
            // its Wi-Fi feature, Wi-Fi and cellular (which svc controls); without it, an Ethernet default network on
            // eth0 that nothing here can turn off (init.ranchu-net.sh), which DeviceEnergy rightly reports usable.
            line("measure emulator: networks at rest " + networks() + "; " + shell("getprop ro.kernel.qemu.wifi").trim() + "/" + shell("getprop ro.boot.qemu.wifi").trim() + " (ro.kernel.qemu.wifi/ro.boot.qemu.wifi)");
            String wifiOff = wifi(false), dataOff = shell("svc data disable").trim();
            boolean wifiDisabled = wifiReached(false, 20000);
            line("measure emulator: Wi-Fi off: " + wifiOff + ", WifiManager state " + wifiManager().getWifiState() + " (1 = disabled); 'svc data disable' answered '" + dataOff + "'");
            // The emulator's controls first: a Wi-Fi radio that did not turn off is the harness's failure, not DeviceEnergy's.
            check(wifiDisabled, "emulator control: Wi-Fi was not turned off (" + wifiOff + ", WifiManager state " + wifiManager().getWifiState() + "): " + networks());
            boolean gone = waitFor(() -> "no-network".equals(e.restriction()), 20000);
            line("measure emulator: networks after disabling Wi-Fi and data " + networks() + "; DeviceEnergy " + e.restriction());
            if (!gone) {
                android.net.ConnectivityManager cmx = ctx().getSystemService(android.net.ConnectivityManager.class);
                android.net.Network act = cmx.getActiveNetwork(); android.net.NetworkCapabilities caps = act == null ? null : cmx.getNetworkCapabilities(act);
                boolean usable = caps != null && caps.hasCapability(android.net.NetworkCapabilities.NET_CAPABILITY_INTERNET) && caps.hasCapability(android.net.NetworkCapabilities.NET_CAPABILITY_VALIDATED);
                check(usable, "DeviceEnergy defect: no usable default network, yet the restriction is " + e.restriction() + ": " + networks());
                check(!caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_ETHERNET), "emulator connectivity: a usable Ethernet default network remains after Wi-Fi and data were disabled (the image's no-Wi-Fi topology); DeviceEnergy rightly reports it usable: " + networks());
            }
            check(gone, "no network not seen: " + e.restriction() + ": " + networks());
            check(waitFor(() -> dl.wakeups.get() > w0, 10000), "the network loss did not wake the downloader");
            network(true, true);
            check(waitFor(() -> e.restriction() == null, 30000), "the network did not come back: " + e.restriction());
            line("measure emulator: network callback: 0 wake-ups in 5 s while nothing changed; " + (dl.wakeups.get() - w0) + " for a network loss and return");
            // Data Saver applies to a metered network only: tested on the metered (cellular) network when the emulator has
            // one, and an unmetered one is never held by it.
            android.net.ConnectivityManager cm = ctx().getSystemService(android.net.ConnectivityManager.class);
            shell("cmd netpolicy set restrict-background true");
            check(waitFor(() -> { boolean metered = cm.isActiveNetworkMetered(); String why = e.restriction(); return metered ? "data-saver".equals(why) : why == null; }, 5000), "Data Saver on the default network: " + e.restriction());
            wifi(false); check(wifiReached(false, 20000), "emulator control: Wi-Fi was not turned off for the Data Saver check");
            boolean cellular = waitFor(() -> cm.getActiveNetwork() != null && cm.isActiveNetworkMetered(), 20000);
            if (cellular) check(waitFor(() -> "data-saver".equals(e.restriction()), 10000), "Data Saver on a metered network not seen: " + e.restriction());
            line("measure emulator: Data Saver " + (cellular ? "holds downloads on the metered cellular network" : "not tested on a metered network (this image has no cellular data)") + " and never on an unmetered one");
            wifi(true); shell("cmd netpolicy set restrict-background false");
            check(waitFor(() -> e.restriction() == null, 30000), "Data Saver did not end: " + e.restriction());
            check(waitFor(() -> { synchronized (got) { return got.contains(android.os.PowerManager.ACTION_POWER_SAVE_MODE_CHANGED) && got.contains(android.net.ConnectivityManager.ACTION_RESTRICT_BACKGROUND_CHANGED); } }, 5000), "change broadcasts not received: " + got);
            shell("dumpsys deviceidle enable"); shell("dumpsys deviceidle force-idle");
            boolean doze = waitFor(() -> "doze".equals(e.restriction()), 5000);
            shell("dumpsys deviceidle unforce");
            if (doze) line("measure emulator: Doze (forced idle) seen as a restriction");
            else line("measure emulator: Doze could not be forced on this emulator image; its check is the platform's isDeviceIdleMode");
        } finally {
            saver(false); shell("cmd netpolicy set restrict-background false"); network(true, true); shell("dumpsys battery reset");
            // The emulator's own battery state is back (the reset ends every simulated value): reported, not asserted here.
            line("measure emulator: battery restored ('dumpsys battery reset'): " + powerState());
            ctx().unregisterReceiver(r); e.unregister(cb); dl.shutdown();
        }
    }
    interface Cond { boolean ok() throws Exception; }
    private static boolean waitFor(Cond c, long ms) throws Exception { long end = SystemClock.elapsedRealtime() + ms; while (SystemClock.elapsedRealtime() < end) { if (c.ok()) return true; Thread.sleep(50); } return c.ok(); }

    // ---- A8: the screens --------------------------------------------------------------------------------------------
    private <T> T onMain(java.util.concurrent.Callable<T> c) { Object[] r = {null}; RuntimeException[] e = {null}; runOnMainSync(() -> { try { r[0] = c.call(); } catch (Exception x) { e[0] = new RuntimeException(x); } }); if (e[0] != null) throw e[0]; @SuppressWarnings("unchecked") T t = (T) r[0]; return t; }
    /** A screenshot of the display at its full (logical) size, checked against that size. `windows` are the windows on
     *  screen, bottom first (the activity, then any dialog). Android 8 refuses a capture larger than the physical panel
     *  (SurfaceFlinger "size mismatch"), which the wide run's 2560x1600 override is on a phone-sized emulator: there,
     *  after bounded retries, the same windows are rendered at the display's full size from their view hierarchies (no
     *  system bars), and the output says so. A phone-sized image never stands in for the wide one. */
    private void screenshot(String name, View... windows) throws Exception {
        android.util.DisplayMetrics real = new android.util.DisplayMetrics();
        ctx().getSystemService(android.view.WindowManager.class).getDefaultDisplay().getRealMetrics(real);
        String size = args.getString("screens");
        if ("wide".equals(size)) {
            int smallestDp = Math.min(real.widthPixels, real.heightPixels) * 160 / real.densityDpi;
            check(real.widthPixels > real.heightPixels && smallestDp >= 600, "the wide run's display is not a wide one: " + real.widthPixels + "x" + real.heightPixels + " at " + real.densityDpi + " dpi");
        }
        Bitmap b = null; String how = "captured";
        for (int i = 0; i < 4 && b == null; i++) { waitForIdleSync(); Thread.sleep(400 + 400L * i); b = getUiAutomation().takeScreenshot(); }
        if (b == null && Build.VERSION.SDK_INT < Build.VERSION_CODES.P && windows.length > 0) {
            b = onMain(() -> render(real.widthPixels, real.heightPixels, windows));
            how = "rendered from the app's windows (Android 8 cannot capture a display larger than its panel; no system bars)";
        }
        check(b != null, "no screenshot (display " + real.widthPixels + "x" + real.heightPixels + ")");
        check(b.getWidth() == real.widthPixels && b.getHeight() == real.heightPixels, "screenshot " + b.getWidth() + "x" + b.getHeight() + " is not the display's " + real.widthPixels + "x" + real.heightPixels);
        if (size != null) name = name + "-" + size;
        File d = ctx().getExternalFilesDir("screens"); check(d != null && (d.isDirectory() || d.mkdirs()), "screens dir");
        try (FileOutputStream o = new FileOutputStream(new File(d, name + ".png"))) { b.compress(Bitmap.CompressFormat.PNG, 100, o); }
        line("measure emulator: screenshot " + name + ".png " + b.getWidth() + "x" + b.getHeight() + " " + how);
    }
    private static Bitmap render(int width, int height, View... windows) {
        Bitmap b = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888);
        android.graphics.Canvas c = new android.graphics.Canvas(b);
        c.drawColor(android.graphics.Color.BLACK);
        for (View w : windows) {
            int[] at = new int[2]; w.getLocationOnScreen(at);
            ViewGroup.LayoutParams p = w.getLayoutParams();
            if (p instanceof android.view.WindowManager.LayoutParams && (((android.view.WindowManager.LayoutParams) p).flags & android.view.WindowManager.LayoutParams.FLAG_DIM_BEHIND) != 0)
                c.drawColor(android.graphics.Color.argb(Math.round(((android.view.WindowManager.LayoutParams) p).dimAmount * 255), 0, 0, 0));
            c.save(); c.translate(at[0], at[1]); w.draw(c); c.restore();
        }
        return b;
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
                screenshot("settings-presence-" + lang, root);
                // The consent question: two equal choices, neither preselected; closing sends nothing.
                List<String> choices = new ArrayList<>();
                AlertDialog d = onMain(() -> a.presence.ask("startup", c -> choices.add(String.valueOf(c))));
                waitForIdleSync();
                View dr = d.getWindow().getDecorView();
                View on = onMain(() -> dr.findViewWithTag("on")), off = onMain(() -> dr.findViewWithTag("off"));
                check(on != null && off != null && on.getWidth() == off.getWidth() && on.getHeight() == off.getHeight(), lang + ": the two choices differ in size");
                check(!onMain(on::isFocused) && !onMain(off::isFocused), lang + ": a choice is preselected");
                check(onMain(dr::getLayoutDirection) == want, lang + ": dialog direction");
                screenshot("consent-" + lang, root, dr);
                onMain(() -> { d.cancel(); return null; }); waitForIdleSync();
                check(choices.equals(Arrays.asList("null")), lang + ": closing gave " + choices);
                // The review of a manual import: the SHA-256 of the exact bytes, left to right in either language.
                byte[] doc = "{\"statement\":{\"sequence\":13,\"issuedAt\":1765000000,\"notAfter\":1767000000}}".getBytes(StandardCharsets.UTF_8);
                AlertDialog rv = onMain(() -> a.presence.review("observers.pocol.json", doc, PresenceModel.sha256(doc)));
                waitForIdleSync();
                View sha = onMain(() -> rv.getWindow().getDecorView().findViewWithTag("sha"));
                check(sha != null && ((TextView) sha).getText().toString().equals(PresenceModel.sha256(doc)) && onMain(sha::getLayoutDirection) == View.LAYOUT_DIRECTION_LTR, lang + ": SHA-256 shown wrongly");
                screenshot("import-review-" + lang, root, rv.getWindow().getDecorView());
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

    // ---- Wallet UX-01, UX-02, UX-03 --------------------------------------------------------------------------------
    /** The node service's place in this process: a Messenger on the main looper that takes each wallet command the
     *  activity sends (what 3, with its kind) and accepts it with a request id and the engine run, as NodeService does;
     *  the answers then come with a status, by id (C2). The activity's own Messenger path, Replies and SendMax all run. */
    private static final class FakeService {
        final List<String[]> commands = new ArrayList<>(); volatile String run = "ux"; long nextId = 100;
        final android.os.Messenger messenger = new android.os.Messenger(new android.os.Handler(android.os.Looper.getMainLooper(), msg -> {
            if (msg.what != 3) return true;
            String cmd = msg.getData().getString("command"), kind = msg.getData().getString("kind", "general"); long id;
            synchronized (commands) { id = nextId++; commands.add(new String[]{cmd, kind, String.valueOf(id)}); }
            android.os.Message r = android.os.Message.obtain(null, 3); Bundle b = new Bundle();
            b.putString("result", "{\"queued\":true,\"id\":" + id + ",\"run\":\"" + run + "\"}"); b.putString("kind", kind); r.setData(b);
            try { msg.replyTo.send(r); } catch (android.os.RemoteException e) { throw new RuntimeException(e); }
            return true;
        }));
        int count() { synchronized (commands) { return commands.size(); } }
        String[] last() { synchronized (commands) { return commands.get(commands.size() - 1); } }
    }
    private static void setField(Object o, String name, Object v) throws Exception { java.lang.reflect.Field f = MainActivity.class.getDeclaredField(name); f.setAccessible(true); f.set(o, v); }
    @SuppressWarnings("unchecked") private static <T> T getField(Object o, String name) throws Exception { java.lang.reflect.Field f = MainActivity.class.getDeclaredField(name); f.setAccessible(true); return (T) f.get(o); }
    static final String ME = "0x1111111111111111111111111111111111111111", OTHER = "0x2222222222222222222222222222222222222222";
    static final String R1 = "0x" + "ab".repeat(20), R2 = "0x" + "cd".repeat(20);
    private long uxSeq = 10;
    /** A connected wallet's status (C2 run and statusSeq) with large amounts, answering `responses` ({id, method, response}). */
    private Map<String, Object> uxStatus(String appMode, String run, String address, long accepted, List<Object> queued, List<Object> responses) {
        Map<String, Object> st = openStatus(false, false, appMode);
        st.put("address", address); st.put("run", run); st.put("statusSeq", uxSeq++); st.put("networkName", "PoCol test network");
        st.put("balance", "1234567.123456789012345678"); st.put("peers", 3L); st.put("height", 120L); st.put("blocksMined", 4L);
        st.put("bond", "1000"); st.put("bondHeld", "1000.5"); st.put("bondRemaining", "12500.6987765896"); st.put("miningState", "Mining off");
        st.put("activity", new ArrayList<Object>(Arrays.asList(m("kind", "transfer", "amount", "12500.6987765896", "state", "Pending", "hash", "0x" + "12".repeat(32)))));
        st.put("accepted", accepted); st.put("queued", new ArrayList<Object>(queued)); st.put("responses", new ArrayList<Object>(responses));
        return st;
    }
    private void deliver(MainActivity a, Map<String, Object> st) { String raw = Json.write(st); onMain(() -> { a.update(raw, "none", "idle"); return null; }); waitForIdleSync(); }
    private static Map<String, Object> maxReply(String to, String amount) { return m("type", "max_send", "to", to, "amount", amount, "amountWei", weiOf(amount), "maximumFee", "0.0000577775625", "balance", "1234567.123456789012345678", "basisHeight", 120L); }
    /** The exact wei of a canonical PCOL amount, computed here apart from the app's own helpers (exact decimal, no float). */
    static String weiOf(String coins) { return new java.math.BigDecimal(coins).movePointRight(18).toBigIntegerExact().toString(); }
    /** A transfer quote for `amount` (exact sums of the canonical amounts). */
    private static Map<String, Object> quoteReply(String to, String amount) {
        String fee = "0.0000577775625", total = new java.math.BigDecimal(amount).add(new java.math.BigDecimal(fee)).stripTrailingZeros().toPlainString();
        return m("type", "quote", "quoteId", "0xq1", "kind", "transfer", "to", to, "from", ME, "amount", amount, "maximumFee", fee, "maximumTotal", total, "chainId", 777938L, "expiresInSeconds", 60L);
    }
    private static List<Object> answer(long id, String method, Map<String, Object> response) { return new ArrayList<Object>(Arrays.asList(m("id", id, "method", method, "response", response))); }
    private static List<Object> none() { return new ArrayList<>(); }
    private String text(View v) { return onMain(() -> ((TextView) v).getText().toString()); }
    private View tagged(View root, String tag) { return onMain(() -> root.findViewWithTag(tag)); }
    /** Presses MAX and returns the request id the fake service accepted it with (the command must be max_send to `to`). */
    private long pressMax(FakeService fake, Button max, String to) throws Exception {
        int c0 = fake.count(); onMain(() -> { max.performClick(); return null; }); waitForIdleSync();
        check(fake.count() == c0 + 1, "MAX sent " + (fake.count() - c0) + " commands");
        String[] cmd = fake.last(); Map<String, Object> sent = Json.object(cmd[0]);
        check(sent != null && sent.size() == 2 && "max_send".equals(sent.get("method")) && to.equals(sent.get("to")) && cmd[1].equals("max"), "MAX command: " + cmd[0] + " " + cmd[1]);
        return Long.parseLong(cmd[2]);
    }
    private void walletUx() throws Exception {
        Intent intent = new Intent(Intent.ACTION_MAIN).setClassName(ctx().getPackageName(), "org.pocol.node.MainActivity").addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        MainActivity a = (MainActivity) startActivitySync(intent);
        FakeService fake = new FakeService();
        try {
            onMain(() -> { setField(a, "service", fake.messenger); a.showTab("Wallet"); return null; });
            deliver(a, uxStatus("wallet", "ux", ME, 0, none(), none()));
            View root = a.getWindow().getDecorView();
            // UX-01: the balance grouped, every decimal kept; one line (auto-sized), never wrapped or cut.
            View balance = onMain(() -> find(root, v -> v instanceof TextView && "1,234,567.123456789012345678".equals(((TextView) v).getText().toString())));
            check(balance != null, "the balance is not shown grouped");
            check(onMain(() -> { TextView b = (TextView) balance; android.text.Layout l = b.getLayout(); return l != null && b.getLineCount() == 1 && l.getEllipsisCount(0) == 0 && l.getLineEnd(0) == b.getText().length() && Math.ceil(l.getLineWidth(0)) <= b.getWidth() - b.getTotalPaddingLeft() - b.getTotalPaddingRight(); }), "the balance is wrapped or cut");
            screenshot("wallet-balance", root);
            navChecks(a, "wallet");
            onMain(() -> { a.showTab("Activity"); return null; }); waitForIdleSync();
            check(onMain(() -> find(root, v -> v instanceof TextView && "12,500.6987765896 PCOL".equals(((TextView) v).getText().toString()))) != null, "activity amount not grouped");
            screenshot("activity-amounts", root);
            onMain(() -> { a.showTab("Wallet"); return null; }); waitForIdleSync();
            // UX-02: Send PCOL, MAX beside the amount, disabled until a full recipient address is entered.
            View send = onMain(() -> find(root, v -> v instanceof Button && ((Button) v).getText().toString().contains("Send PCOL")));
            onMain(() -> { send.performClick(); return null; }); waitForIdleSync();
            AlertDialog d = onMain(() -> getField(a, "sendDialog")); check(d != null && onMain(d::isShowing), "the Send dialog did not open");
            View dr = d.getWindow().getDecorView();
            EditText to = (EditText) tagged(dr, "send-to"), amount = (EditText) tagged(dr, "send-amount"); Button max = (Button) tagged(dr, "send-max"); TextView note = (TextView) tagged(dr, "send-note");
            check(to != null && amount != null && max != null && note != null, "Send dialog views");
            check(text(note).equals(WalletText.MAX_NOTE) && text(max).equals("MAX"), "the MAX explanation");
            onMain(() -> { to.setText(R1); return null; }); screenshot("send-open", root, dr); onMain(() -> { to.setText(""); return null; });
            check(!onMain(max::isEnabled), "MAX enabled without a recipient");
            int[][] at = onMain(() -> { int[] m1 = new int[2], a1 = new int[2]; max.getLocationOnScreen(m1); amount.getLocationOnScreen(a1); return new int[][]{m1, a1}; });
            int maxW = onMain(max::getWidth), maxH = onMain(max::getHeight), amW = onMain(amount::getWidth), amH = onMain(amount::getHeight);
            check(at[0][0] >= at[1][0] + amW && Math.abs((at[0][1] + maxH / 2) - (at[1][1] + amH / 2)) <= a.dp(4) && maxH >= a.dp(48) && maxW >= a.dp(48), "MAX is not directly beside the amount: " + Arrays.toString(at[0]) + " " + Arrays.toString(at[1]));
            onMain(() -> { to.setText("0x123"); return null; }); check(!onMain(max::isEnabled), "MAX enabled for a partial address");
            onMain(() -> { to.setText(R1); return null; }); check(onMain(max::isEnabled), "MAX disabled for a full address");
            // The engine's MAX fills the field with its canonical amount, the answer's exact wei, with the reserved fee
            // explained. Owner decision 5.1 (2027-01) changed this check: digits and '.' only, no grouping, in every
            // language (the earlier test expected the grouped "1,234,566.123456789012345678" in the field).
            long id = pressMax(fake, max, R1);
            deliver(a, uxStatus("wallet", "ux", ME, id, none(), answer(id, "max_send", maxReply(R1, "1234566.123456789012345678"))));
            check(text(amount).equals("1234566.123456789012345678"), "MAX did not fill the canonical amount: " + text(amount));
            check(weiOf(text(amount)).equals("1234566123456789012345678"), "the field is not the answer's wei: " + text(amount));
            check(text(note).equals(WalletText.maxFilled("0.0000577775625")), "the reserved fee: " + text(note));
            screenshot("send-max", root, dr);
            // Editable after MAX.
            onMain(() -> { amount.setText("10"); return null; }); check(text(amount).equals("10"), "the amount is not editable after MAX");
            // The recipient changed while MAX was outstanding: the answer is dropped.
            id = pressMax(fake, max, R1); onMain(() -> { to.setText(R2); return null; });
            deliver(a, uxStatus("wallet", "ux", ME, id, none(), answer(id, "max_send", maxReply(R1, "5"))));
            check(text(amount).equals("10"), "a MAX answer for another recipient filled the amount");
            // The amount edited while MAX was outstanding: dropped.
            id = pressMax(fake, max, R2); onMain(() -> { amount.setText("11"); return null; });
            deliver(a, uxStatus("wallet", "ux", ME, id, none(), answer(id, "max_send", maxReply(R2, "5"))));
            check(text(amount).equals("11"), "a MAX answer overwrote a manual edit");
            // A newer MAX wins over an older one answered later (the one-request guard lifts after 10 s).
            long older = pressMax(fake, max, R2); Thread.sleep(10500); long newer = pressMax(fake, max, R2);
            deliver(a, uxStatus("wallet", "ux", ME, newer, new ArrayList<Object>(Arrays.asList(older)), answer(newer, "max_send", maxReply(R2, "7"))));
            check(text(amount).equals("7"), "the newest MAX answer: " + text(amount));
            deliver(a, uxStatus("wallet", "ux", ME, newer, none(), answer(older, "max_send", maxReply(R2, "8"))));
            check(text(amount).equals("7"), "an older MAX answer replaced a newer one");
            // An answer whose amount and amountWei disagree fills nothing and says so.
            id = pressMax(fake, max, R2); Map<String, Object> odd = maxReply(R2, "9"); odd.put("amountWei", "9");
            deliver(a, uxStatus("wallet", "ux", ME, id, none(), answer(id, "max_send", odd)));
            check(text(amount).equals("7") && text(note).equals(WalletText.maxInconsistent(PresenceText.arabic())), "an inconsistent MAX answer: " + text(amount) + " / " + text(note));
            // Insufficient funds: the engine's reason in the dialog, the amount untouched.
            id = pressMax(fake, max, R2);
            deliver(a, uxStatus("wallet", "ux", ME, id, none(), answer(id, "max_send", m("type", "error", "message", "Not enough PCOL to send: the maximum network fee (0.0000577775625 PCOL) uses all of the spendable balance (0.00005 PCOL)"))));
            check(text(note).startsWith("Not enough PCOL to send") && text(amount).equals("7"), "insufficient funds: " + text(note));
            // Another account: dropped.
            id = pressMax(fake, max, R2);
            deliver(a, uxStatus("wallet", "ux", OTHER, id, none(), answer(id, "max_send", maxReply(R2, "9"))));
            check(text(amount).equals("7"), "a MAX answer for another account filled the amount");
            deliver(a, uxStatus("wallet", "ux", ME, id, none(), none()));
            // The engine restarted before answering: said in the dialog, nothing filled.
            id = pressMax(fake, max, R2); fake.run = "ux2";
            deliver(a, uxStatus("wallet", "ux2", ME, 0, none(), none()));
            check(text(note).equals(PresenceText.s("restarted")) && text(amount).equals("7"), "an engine restart: " + text(note));
            // No engine: MAX disabled.
            onMain(() -> { setField(a, "service", null); to.setText(R2); return null; }); check(!onMain(max::isEnabled), "MAX enabled without the engine");
            onMain(() -> { setField(a, "service", fake.messenger); to.setText(R2); return null; }); check(onMain(max::isEnabled), "MAX after reconnecting");
            // Closed, then reopened: the old dialog's MAX answer never reaches the new one.
            long closed = pressMax(fake, max, R2); onMain(() -> { d.cancel(); return null; }); waitForIdleSync();
            onMain(() -> { send.performClick(); return null; }); waitForIdleSync();
            AlertDialog d2 = onMain(() -> getField(a, "sendDialog")); check(d2 != null && d2 != d && onMain(d2::isShowing), "the Send dialog did not reopen");
            View dr2 = d2.getWindow().getDecorView(); EditText to2 = (EditText) tagged(dr2, "send-to"), amount2 = (EditText) tagged(dr2, "send-amount"); TextView note2 = (TextView) tagged(dr2, "send-note");
            onMain(() -> { to2.setText(R2); return null; });
            deliver(a, uxStatus("wallet", "ux2", ME, closed, none(), answer(closed, "max_send", maxReply(R2, "9"))));
            check(text(amount2).isEmpty(), "a closed dialog's MAX answer filled the new one: " + text(amount2));
            // Input (owner decision 5.1, 2027-01): a comma is refused with the correction, never converted; before the
            // decision a strictly grouped "1,000.5" was read as 1000.5 (the earlier test sent it), now it is refused too.
            TextView error2 = (TextView) tagged(dr2, "send-error"); check(error2 != null, "no correction view");
            int c0 = fake.count();
            for (String comma : new String[]{"1,00", "1,000.5"}) {
                onMain(() -> { amount2.setText(comma); d2.getButton(AlertDialog.BUTTON_POSITIVE).performClick(); return null; }); waitForIdleSync();
                check(fake.count() == c0 && onMain(d2::isShowing) && text(amount2).equals(comma) && text(error2).equals(WalletText.amountMessage("comma", PresenceText.arabic())) && onMain(error2::getVisibility) == View.VISIBLE, "a comma amount was not refused: " + comma);
            }
            // The digits go to Review as they are; the review shows them grouped and waits for the explicit confirmation.
            onMain(() -> { amount2.setText("1000.5"); return null; }); waitForIdleSync();
            check(onMain(error2::getVisibility) == View.GONE, "a correction stayed for a valid amount");
            onMain(() -> { d2.getButton(AlertDialog.BUTTON_POSITIVE).performClick(); return null; }); waitForIdleSync();
            check(fake.count() == c0 + 1, "Review sent " + (fake.count() - c0));
            String[] q = fake.last(); Map<String, Object> qc = Json.object(q[0]);
            check(qc != null && "quote_send".equals(qc.get("method")) && R2.equals(qc.get("to")) && "1000.5".equals(qc.get("amount")) && q[1].equals("general"), "Review command: " + q[0]);
            check(!onMain(d2::isShowing), "the Send dialog stayed open after Review");
            long qid = Long.parseLong(q[2]);
            deliver(a, uxStatus("wallet", "ux2", ME, qid, none(), answer(qid, "quote_send", m("type", "quote", "quoteId", "0xq1", "kind", "transfer", "to", R2, "from", ME, "amount", "1000.5",
                "maximumFee", "0.0000577775625", "maximumTotal", "1000.5000577775625", "chainId", 777938L, "expiresInSeconds", 60L))));
            AlertDialog rv = onMain(() -> getField(a, "quoteDialog")); check(rv != null && onMain(rv::isShowing), "no review");
            View rr = rv.getWindow().getDecorView();
            for (String shown : new String[]{"1,000.5 PCOL", "0.0000577775625 PCOL", "1,000.5000577775625 PCOL"})
                check(onMain(() -> find(rr, v -> v instanceof TextView && shown.equals(((TextView) v).getText().toString()))) != null, "review does not show " + shown);
            check(onMain(() -> rv.getButton(AlertDialog.BUTTON_POSITIVE).getText().toString()).equals("Confirm & sign"), "the explicit confirmation");
            for (String[] c : fake.commands) check(!c[0].contains("\"confirm\""), "confirmed without the user");
            screenshot("review-transfer", root, rr);
            onMain(() -> { rv.dismiss(); return null; }); waitForIdleSync();
            // Owner decision 5.1 (2027-01): the same amounts in English, Arabic, German and French, right to left, and a
            // language change before the answer (this replaces the comma-decimal locale check of the 2027-01 review).
            numberFormat(a, fake, "ux2", ME, new String[]{"en", "ar", "de", "fr"}, "", true);
            // UX-03 in the miner role (four tabs).
            deliver(a, uxStatus("miner", "ux2", ME, qid, none(), none()));
            navChecks(a, "miner");
        } finally { onMain(() -> { a.finish(); return null; }); waitForIdleSync(); }
        // Larger system font sizes: the navigation still fits, centred, unclipped.
        atFontScales(intent, (f, scale) -> {
            deliver(f, uxStatus("miner", "ux2", ME, 0, none(), none())); navChecks(f, "miner-font" + scale.replace(".", ""));
            // The MAX field and Review in Arabic and German at this font scale.
            // A new service object in the same engine run: its request ids continue past every earlier one (Replies is
            // process-wide), as the engine's do.
            FakeService fs = new FakeService(); fs.run = "ux2"; fs.nextId = scale.equals("1.3") ? 5000 : 6000; onMain(() -> { setField(f, "service", fs.messenger); f.showTab("Wallet"); return null; });
            deliver(f, uxStatus("wallet", "ux2", ME, 0, none(), none()));
            numberFormat(f, fs, "ux2", ME, new String[]{"ar", "de"}, "-font" + scale.replace(".", ""), false);
        });
    }
    /** The UI language (the apps have English and Arabic) and the device locale of `tag`: de and fr keep English texts. */
    private static void language(String tag) {
        PresenceText.lang = tag.equals("ar") ? "ar" : "en";
        java.util.Locale.setDefault(tag.equals("ar") ? new java.util.Locale("ar") : tag.equals("de") ? java.util.Locale.GERMANY : tag.equals("fr") ? java.util.Locale.FRANCE : java.util.Locale.US);
    }
    /** Opens the Send dialog from the Wallet tab: {dialog, to, amount, max, note, error, rule}. */
    private Object[] openSend(MainActivity a) throws Exception {
        View root = a.getWindow().getDecorView();
        onMain(() -> { a.showTab("Wallet"); return null; }); waitForIdleSync();
        View send = onMain(() -> find(root, v -> v instanceof Button && ((Button) v).getText().toString().contains("Send PCOL")));
        check(send != null, "no Send button");
        AlertDialog before = onMain(() -> getField(a, "sendDialog"));
        onMain(() -> { send.performClick(); return null; }); waitForIdleSync();
        AlertDialog d = onMain(() -> getField(a, "sendDialog")); check(d != null && d != before && onMain(d::isShowing), "the Send dialog did not open");
        View dr = d.getWindow().getDecorView();
        Object[] v = {d, tagged(dr, "send-to"), tagged(dr, "send-amount"), tagged(dr, "send-max"), tagged(dr, "send-note"), tagged(dr, "send-error"), tagged(dr, "send-rule")};
        for (Object x : v) check(x != null, "Send dialog views");
        return v;
    }
    /** Owner decision 5.1 (2027-01), one number format in every language: for each language tag (the UI language and the
     *  device locale together; the wallet reads neither for an amount), MAX fills the engine's canonical amount, the
     *  answer's exact wei, which Review sends unchanged and the review shows grouped with the explanation of ',' and '.'
     *  in the UI language (Arabic right to left, the amounts left to right); a comma pasted or typed is refused with the
     *  correction in the UI language, never converted. `full`: also right to left forced on the dialog, digits other
     *  than 0-9, and a language change between the MAX press and its answer. Screenshots max-field-<tag><label> and
     *  review-<tag><label> (and the run's size suffix). */
    private void numberFormat(MainActivity a, FakeService fake, String run, String me, String[] tags, String label, boolean full) throws Exception {
        View root = a.getWindow().getDecorView();
        String lang0 = PresenceText.lang; java.util.Locale locale0 = java.util.Locale.getDefault();
        String big = "1234566.123456789012345678", bigWei = "1234566123456789012345678";
        // Fetched on the main thread: on Android 8 (API 26) ClipboardManager creates a Handler when first got, which a
        // thread without a Looper (the instrumentation thread) cannot do.
        android.content.ClipboardManager clip = onMain(() -> ctx().getSystemService(android.content.ClipboardManager.class));
        try {
            for (String tag : tags) {
                language(tag); boolean ar = tag.equals("ar");
                Object[] v = openSend(a); AlertDialog d = (AlertDialog) v[0]; EditText to = (EditText) v[1], amount = (EditText) v[2]; Button max = (Button) v[3]; TextView note = (TextView) v[4], error = (TextView) v[5], rule = (TextView) v[6];
                View dr = d.getWindow().getDecorView();
                check(text(rule).equals(WalletText.inputRule(ar)), tag + ": the input rule: " + text(rule));
                check(onMain(rule::getLayoutDirection) == (ar ? View.LAYOUT_DIRECTION_RTL : View.LAYOUT_DIRECTION_LTR) && onMain(amount::getTextDirection) == View.TEXT_DIRECTION_LTR, tag + ": directions");
                // A pasted grouped amount: refused with the correction, the text left as pasted, nothing sent.
                int c0 = fake.count();
                boolean pasted = onMain(() -> { clip.setPrimaryClip(android.content.ClipData.newPlainText("amount", "1,234,566.5")); amount.requestFocus(); amount.setText(""); amount.onTextContextMenuItem(android.R.id.paste); return amount.length() > 0; });
                // The platform paste needs clipboard access; where the image refuses it, the same edit a paste makes (one
                // replacement of the field's text), said in the output.
                if (!pasted) { line("measure emulator: " + tag + ": the clipboard paste was refused here; the pasted text is inserted as one edit instead"); onMain(() -> { amount.getText().replace(0, amount.length(), "1,234,566.5"); return null; }); }
                waitForIdleSync();
                check(text(amount).equals("1,234,566.5") && text(error).equals(WalletText.amountMessage("comma", ar)) && onMain(error::getVisibility) == View.VISIBLE, tag + ": a pasted grouped amount: '" + text(amount) + "' / " + text(error));
                onMain(() -> { d.getButton(AlertDialog.BUTTON_POSITIVE).performClick(); return null; }); waitForIdleSync();
                check(fake.count() == c0 && onMain(d::isShowing) && text(amount).equals("1,234,566.5"), tag + ": a grouped amount reached Review");
                // Typed: the same rule, key by key.
                onMain(() -> { amount.setText(""); for (char c : "1500,5".toCharArray()) amount.getText().append(c); return null; }); waitForIdleSync();
                check(text(error).equals(WalletText.amountMessage("comma", ar)), tag + ": a typed comma: " + text(error));
                if (full) {
                    onMain(() -> { amount.setText(""); for (char c : "١٢٣".toCharArray()) amount.getText().append(c); return null; }); waitForIdleSync();
                    check(text(error).equals(WalletText.amountMessage("digits", ar)) && text(amount).equals("١٢٣"), tag + ": other digits: " + text(error));
                    onMain(() -> { amount.setText("0.0000000000000000001"); return null; }); waitForIdleSync();
                    check(text(error).equals(WalletText.amountMessage("decimals", ar)), tag + ": 19 decimals");
                    // Longer than the engine takes (81 characters, 1 PCOL after 80 zeros): the correction, Review sends nothing.
                    int cl = fake.count();
                    onMain(() -> { amount.setText("0".repeat(80) + "1"); d.getButton(AlertDialog.BUTTON_POSITIVE).performClick(); return null; }); waitForIdleSync();
                    check(text(error).equals(WalletText.amountMessage("length", ar)) && fake.count() == cl && onMain(d::isShowing), tag + ": 81 characters: " + text(error));
                }
                onMain(() -> { amount.setText(""); to.setText(R2); return null; }); waitForIdleSync();
                check(onMain(error::getVisibility) == View.GONE, tag + ": a correction for an empty field");
                // MAX: the canonical amount, the answer's exact wei.
                long id = pressMax(fake, max, R2);
                deliver(a, uxStatus("wallet", run, me, id, none(), answer(id, "max_send", maxReply(R2, big))));
                check(text(amount).equals(big) && weiOf(text(amount)).equals(bigWei) && WalletText.wei(text(amount)).equals(bigWei), tag + ": MAX filled " + text(amount));
                check(text(note).equals(WalletText.maxFilled("0.0000577775625")) && onMain(error::getVisibility) == View.GONE, tag + ": after MAX: " + text(note));
                screenshot("max-field-" + tag + label, root, dr);
                if (full && ar) {
                    // Right to left forced on the whole dialog: the amount still reads left to right, unchanged.
                    onMain(() -> { dr.setLayoutDirection(View.LAYOUT_DIRECTION_RTL); return null; }); waitForIdleSync();
                    check(onMain(() -> amount.getLayout() != null && amount.getLayout().getParagraphDirection(0) == android.text.Layout.DIR_LEFT_TO_RIGHT) && text(amount).equals(big), "RTL: the amount does not read left to right");
                    screenshot("max-field-ar-rtl" + label, root, dr);
                    onMain(() -> { dr.setLayoutDirection(View.LAYOUT_DIRECTION_LTR); return null; }); waitForIdleSync();
                }
                // Review sends exactly the field; the review shows it grouped, the fee and total too, and the explanation.
                int c1 = fake.count();
                onMain(() -> { d.getButton(AlertDialog.BUTTON_POSITIVE).performClick(); return null; }); waitForIdleSync();
                String[] q = fake.last(); Map<String, Object> qc = Json.object(q[0]);
                check(fake.count() == c1 + 1 && qc != null && "quote_send".equals(qc.get("method")) && R2.equals(qc.get("to")) && big.equals(qc.get("amount")) && weiOf((String) qc.get("amount")).equals(bigWei) && !onMain(d::isShowing), tag + ": Review command " + q[0]);
                long qid = Long.parseLong(q[2]);
                deliver(a, uxStatus("wallet", run, me, qid, none(), answer(qid, "quote_send", quoteReply(R2, big))));
                AlertDialog rv = onMain(() -> getField(a, "quoteDialog")); check(rv != null && onMain(rv::isShowing), tag + ": no review");
                View rr = rv.getWindow().getDecorView();
                for (String shown : new String[]{"1,234,566.123456789012345678 PCOL", "0.0000577775625 PCOL", "1,234,566.123514566574845678 PCOL"}) {
                    View sv = onMain(() -> find(rr, x -> x instanceof TextView && shown.equals(((TextView) x).getText().toString())));
                    check(sv != null && onMain(sv::getTextDirection) == View.TEXT_DIRECTION_LTR, tag + ": the review does not show " + shown + " left to right");
                }
                View format = tagged(rr, "review-format");
                check(format != null && text(format).equals(WalletText.formatNote(ar)) && onMain(format::getLayoutDirection) == (ar ? View.LAYOUT_DIRECTION_RTL : View.LAYOUT_DIRECTION_LTR), tag + ": the review's explanation");
                for (String[] c : fake.commands) check(!c[0].contains("\"confirm\""), tag + ": confirmed without the user");
                screenshot("review-" + tag + label, root, rr);
                onMain(() -> { rv.dismiss(); return null; }); waitForIdleSync();
            }
            if (!full) return;
            // The language changes between the MAX press and its answer: the field still gets the canonical amount and
            // Review sends it unchanged (English to Arabic, then Arabic to German).
            for (String[] change : new String[][]{{"en", "ar"}, {"ar", "de"}}) {
                language(change[0]);
                Object[] v = openSend(a); AlertDialog d = (AlertDialog) v[0]; EditText to = (EditText) v[1], amount = (EditText) v[2]; Button max = (Button) v[3]; TextView rule = (TextView) v[6];
                onMain(() -> { to.setText(R2); return null; });
                long id = pressMax(fake, max, R2);
                language(change[1]);
                deliver(a, uxStatus("wallet", run, me, id, none(), answer(id, "max_send", maxReply(R2, "0.000000000000000001"))));
                check(text(amount).equals("0.000000000000000001"), change[0] + " to " + change[1] + ": MAX filled " + text(amount));
                boolean now = change[1].equals("ar"); int dir = now ? View.LAYOUT_DIRECTION_RTL : View.LAYOUT_DIRECTION_LTR;
                check(text(rule).equals(WalletText.inputRule(now)) && onMain(rule::getLayoutDirection) == dir, change[0] + " to " + change[1] + ": the input rule after the fill: " + text(rule));
                int c1 = fake.count();
                onMain(() -> { d.getButton(AlertDialog.BUTTON_POSITIVE).performClick(); return null; }); waitForIdleSync();
                Map<String, Object> qc = Json.object(fake.last()[0]);
                check(fake.count() == c1 + 1 && qc != null && "0.000000000000000001".equals(qc.get("amount")) && weiOf((String) qc.get("amount")).equals("1"), change[0] + " to " + change[1] + ": Review " + fake.last()[0]);
                long qid = Long.parseLong(fake.last()[2]);
                deliver(a, uxStatus("wallet", run, me, qid, none(), answer(qid, "quote_send", quoteReply(R2, "0.000000000000000001"))));
                AlertDialog rv = onMain(() -> getField(a, "quoteDialog")); check(rv != null && onMain(rv::isShowing), "no review after a language change");
                View format = tagged(rv.getWindow().getDecorView(), "review-format");
                check(format != null && text(format).equals(WalletText.formatNote(change[1].equals("ar"))), "the review's explanation is not in the new UI language");
                onMain(() -> { rv.dismiss(); return null; }); waitForIdleSync();
            }
            // The language changes while Send is open (the presence prompt has its own language button), then a comma is
            // typed: the correction, the input rule and the direction of both are in the new language, never mixed.
            for (String[] change : new String[][]{{"en", "ar"}, {"ar", "en"}}) {
                language(change[0]); boolean now = change[1].equals("ar"); int dir = now ? View.LAYOUT_DIRECTION_RTL : View.LAYOUT_DIRECTION_LTR;
                Object[] v = openSend(a); AlertDialog d = (AlertDialog) v[0]; EditText amount = (EditText) v[2]; TextView error = (TextView) v[5], rule = (TextView) v[6];
                check(text(rule).equals(WalletText.inputRule(!now)), change[0] + ": the input rule when opened");
                language(change[1]);
                onMain(() -> { amount.setText(""); for (char c : "1,5".toCharArray()) amount.getText().append(c); return null; }); waitForIdleSync();
                check(text(error).equals(WalletText.amountMessage("comma", now)) && onMain(error::getVisibility) == View.VISIBLE && onMain(error::getLayoutDirection) == dir, change[0] + " to " + change[1] + ": the correction " + text(error));
                check(text(rule).equals(WalletText.inputRule(now)) && onMain(rule::getLayoutDirection) == dir, change[0] + " to " + change[1] + ": the input rule " + text(rule));
                onMain(() -> { d.dismiss(); return null; }); waitForIdleSync();
            }
        } finally { PresenceText.lang = lang0; java.util.Locale.setDefault(locale0); }
    }
    interface AtScale { void run(MainActivity a, String scale) throws Exception; }
    /** Runs `body` on a fresh activity at system font scales 1.3 and 2.0 (the setting reaches new activities shortly
     *  after it is written: started again until it has it, bounded), then restores the scale. */
    private void atFontScales(Intent intent, AtScale body) throws Exception {
        String scale0 = shell("settings get system font_scale").trim();
        try {
            for (String scale : new String[]{"1.3", "2.0"}) {
                shell("settings put system font_scale " + scale);
                float want = Float.parseFloat(scale);
                MainActivity f = null;
                for (int attempt = 0; attempt < 8 && f == null; attempt++) {
                    MainActivity t = (MainActivity) startActivitySync(intent);
                    if (Math.abs(t.getResources().getConfiguration().fontScale - want) < 0.01f) f = t;
                    else { onMain(() -> { t.finish(); return null; }); waitForIdleSync(); Thread.sleep(1000); }
                }
                check(f != null, "font scale " + scale + " never reached the activity");
                MainActivity fa = f;
                try { onMain(() -> { fa.showTab("Wallet"); return null; }); body.run(fa, scale); }
                finally { onMain(() -> { fa.finish(); return null; }); waitForIdleSync(); }
            }
        } finally { shell("settings put system font_scale " + (scale0.isEmpty() || scale0.equals("null") ? "1.0" : scale0)); }
    }
    /** The same screens on the app before Wallet UX (the base commit's build), as screenshots only: it uses nothing the
     *  base app lacks (its service field, showTab, update and the Send button). */
    private void walletBaseline() throws Exception {
        Intent intent = new Intent(Intent.ACTION_MAIN).setClassName(ctx().getPackageName(), "org.pocol.node.MainActivity").addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        MainActivity a = (MainActivity) startActivitySync(intent);
        FakeService fake = new FakeService();
        try {
            onMain(() -> { setField(a, "service", fake.messenger); a.showTab("Wallet"); return null; });
            deliver(a, uxStatus("wallet", "ux", ME, 0, none(), none()));
            View root = a.getWindow().getDecorView();
            screenshot("before-wallet-balance", root);
            onMain(() -> { a.showTab("Activity"); return null; }); waitForIdleSync();
            screenshot("before-activity-amounts", root);
            onMain(() -> { a.showTab("Wallet"); return null; }); waitForIdleSync();
            View send = onMain(() -> find(root, v -> v instanceof Button && ((Button) v).getText().toString().contains("Send PCOL")));
            check(send != null, "no Send button");
            onMain(() -> { send.performClick(); return null; }); waitForIdleSync();
            // The recipient typed as a user would (the base dialog has no field to reach it); best effort.
            View to = null; try { to = onMain(() -> { for (View w : rootViews()) { View t = find(w, v -> v instanceof EditText); if (t != null) return t; } return null; }); } catch (RuntimeException ignored) {}
            if (to != null) { View field = to; onMain(() -> { ((EditText) field).setText(R1); return null; }); } else sendStringSync(R1);
            waitForIdleSync();
            screenshot("before-send-open", root);
            sendKeyDownUpSync(android.view.KeyEvent.KEYCODE_BACK); waitForIdleSync();
            // The amount typed in the base app's Send dialog in Arabic and German (it has no MAX): owner decision 5.1's before.
            String lang0 = PresenceText.lang; java.util.Locale locale0 = java.util.Locale.getDefault();
            try {
                for (String tag : new String[]{"ar", "de"}) {
                    language(tag);
                    onMain(() -> { send.performClick(); return null; }); waitForIdleSync();
                    try { onMain(() -> { for (View w : rootViews()) { List<EditText> fields = new ArrayList<>(); collect(w, fields); if (fields.size() >= 2) { fields.get(0).setText(R1); fields.get(1).setText("1234566.5"); return null; } } return null; }); } catch (RuntimeException ignored) {}
                    waitForIdleSync(); screenshot("before-send-amount-" + tag, root);
                    sendKeyDownUpSync(android.view.KeyEvent.KEYCODE_BACK); waitForIdleSync();
                }
            } finally { PresenceText.lang = lang0; java.util.Locale.setDefault(locale0); }
            deliver(a, uxStatus("miner", "ux", ME, 0, none(), none()));
            screenshot("before-nav-miner", root);
            deliver(a, uxStatus("wallet", "ux", ME, 0, none(), none()));
            screenshot("before-nav-wallet", root);
        } finally { onMain(() -> { a.finish(); return null; }); waitForIdleSync(); }
        atFontScales(intent, (f, scale) -> { deliver(f, uxStatus("miner", "ux", ME, 0, none(), none())); screenshot("before-nav-miner-font" + scale.replace(".", ""), f.getWindow().getDecorView()); });
    }
    private static void collect(View v, List<EditText> out) { if (v instanceof EditText) out.add((EditText) v); if (v instanceof ViewGroup) for (int i = 0; i < ((ViewGroup) v).getChildCount(); i++) collect(((ViewGroup) v).getChildAt(i), out); }
    /** Owner decision 5.1's before (evidence only): the MAX field and Review of this pull request's build from before the
     *  decision, in Arabic, German and English, using only what that build has (the service field, showTab, update, the
     *  Send dialog and its tagged views). Review there may refuse the field (then the dialog with its note is shown). */
    private void walletPrevious() throws Exception {
        Intent intent = new Intent(Intent.ACTION_MAIN).setClassName(ctx().getPackageName(), "org.pocol.node.MainActivity").addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        MainActivity a = (MainActivity) startActivitySync(intent);
        FakeService fake = new FakeService();
        String lang0 = PresenceText.lang; java.util.Locale locale0 = java.util.Locale.getDefault();
        try {
            onMain(() -> { setField(a, "service", fake.messenger); a.showTab("Wallet"); return null; });
            deliver(a, uxStatus("wallet", "ux", ME, 0, none(), none()));
            View root = a.getWindow().getDecorView();
            for (String tag : new String[]{"ar", "de", "en"}) {
                language(tag);
                View send = onMain(() -> find(root, v -> v instanceof Button && ((Button) v).getText().toString().contains("Send PCOL")));
                check(send != null, "no Send button");
                onMain(() -> { send.performClick(); return null; }); waitForIdleSync();
                AlertDialog d = onMain(() -> getField(a, "sendDialog")); check(d != null && onMain(d::isShowing), "no Send dialog");
                View dr = d.getWindow().getDecorView();
                EditText to = (EditText) tagged(dr, "send-to"); Button max = (Button) tagged(dr, "send-max"); check(to != null && max != null, "no MAX in this build");
                onMain(() -> { to.setText(R2); return null; });
                long id = pressMax(fake, max, R2);
                deliver(a, uxStatus("wallet", "ux", ME, id, none(), answer(id, "max_send", maxReply(R2, "1234566.123456789012345678"))));
                screenshot("previous-max-field-" + tag, root, dr);
                int c = fake.count();
                onMain(() -> { d.getButton(AlertDialog.BUTTON_POSITIVE).performClick(); return null; }); waitForIdleSync();
                if (fake.count() == c) { screenshot("previous-review-refused-" + tag, root, dr); onMain(() -> { d.dismiss(); return null; }); waitForIdleSync(); continue; }
                long qid = Long.parseLong(fake.last()[2]);
                deliver(a, uxStatus("wallet", "ux", ME, qid, none(), answer(qid, "quote_send", quoteReply(R2, "1234566.123456789012345678"))));
                AlertDialog rv = onMain(() -> getField(a, "quoteDialog")); check(rv != null && onMain(rv::isShowing), "no review");
                screenshot("previous-review-" + tag, root, rv.getWindow().getDecorView());
                onMain(() -> { rv.dismiss(); return null; }); waitForIdleSync();
            }
        } finally { PresenceText.lang = lang0; java.util.Locale.setDefault(locale0); onMain(() -> { a.finish(); return null; }); waitForIdleSync(); }
    }
    /** Every window's root view in this process (the dialogs the base app opens without a field to reach them). */
    @SuppressWarnings("unchecked") private static List<View> rootViews() throws Exception {
        Class<?> g = Class.forName("android.view.WindowManagerGlobal"); Object global = g.getMethod("getInstance").invoke(null);
        java.lang.reflect.Field f = g.getDeclaredField("mViews"); f.setAccessible(true); return new ArrayList<>((List<View>) f.get(global));
    }
    /** UX-03: equal-width items of one height; icon and label each centred across the item, the pair centred in it; the
     *  label on one line and never cut; the selected item marked; then a screenshot `nav-<name>`. */
    private void navChecks(MainActivity a, String name) throws Exception {
        boolean miner = name.startsWith("miner");
        String[] tabs = WalletText.navTabs(miner);
        View root = a.getWindow().getDecorView();
        int tol = Math.max(2, a.dp(1));
        int w0 = -1, h0 = -1;
        for (String tab : tabs) {
            View item = onMain(() -> root.findViewWithTag("nav:" + tab)); check(item instanceof ViewGroup && ((ViewGroup) item).getChildCount() == 2, name + ": nav item " + tab);
            ViewGroup g = (ViewGroup) item; TextView icon = (TextView) g.getChildAt(0), label = (TextView) g.getChildAt(1);
            int[] r = onMain(() -> { int[] l = new int[2], i = new int[2], b = new int[2]; item.getLocationOnScreen(l); icon.getLocationOnScreen(i); label.getLocationOnScreen(b);
                android.text.Layout il = icon.getLayout(), ll = label.getLayout();
                return new int[]{l[0], l[1], item.getWidth(), item.getHeight(), i[0], i[1], icon.getWidth(), icon.getHeight(), b[0], b[1], label.getWidth(), label.getHeight(),
                    ll == null ? -1 : ll.getLineCount(), ll == null ? -1 : ll.getEllipsisCount(0), ll == null ? Integer.MAX_VALUE : (int) Math.ceil(ll.getLineWidth(0)), il == null ? Integer.MAX_VALUE : (int) Math.ceil(il.getLineWidth(0)),
                    ll == null ? -1 : ll.getLineEnd(0), label.getText().length()}; });
            if (w0 < 0) { w0 = r[2]; h0 = r[3]; }
            check(Math.abs(r[2] - w0) <= 1 && r[3] == h0, name + ": items differ in size: " + tab + " " + r[2] + "x" + r[3] + " vs " + w0 + "x" + h0);
            check(r[3] >= a.dp(64) - 1, name + ": item under 64 dp");
            int itemCx = r[0] + r[2] / 2;
            check(Math.abs((r[4] + r[6] / 2) - itemCx) <= tol && Math.abs((r[8] + r[10] / 2) - itemCx) <= tol, name + ": " + tab + " icon or label not centred across the item");
            check(r[14] <= r[6] && r[15] <= r[6], name + ": " + tab + " wider than its item");
            int above = r[5] - r[1], below = (r[1] + r[3]) - (r[9] + r[11]);
            check(Math.abs(above - below) <= tol, name + ": " + tab + " icon and label not centred vertically: " + above + " above, " + below + " below");
            check(r[12] == 1 && r[13] == 0 && r[14] <= r[10] && r[16] == r[17], name + ": " + tab + " label wrapped or cut: lines " + r[12] + ", ellipsis " + r[13] + ", " + r[14] + " of " + r[10] + ", " + r[16] + " of " + r[17] + " characters");
            boolean selected = onMain(item::isSelected);
            check(selected == onMain(() -> String.valueOf(item.getContentDescription()).equals(tab + ", selected")) && onMain(() -> String.valueOf(item.getContentDescription()).startsWith(tab)), name + ": " + tab + " accessibility");
        }
        screenshot("nav-" + name, root);
    }
}
