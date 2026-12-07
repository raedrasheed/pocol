package org.pocol.node;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.net.ConnectivityManager;
import android.os.FileObserver;
import android.os.ParcelFileDescriptor;
import android.os.PowerManager;
import android.os.SystemClock;
import android.system.ErrnoException;
import android.system.Os;
import android.system.OsConstants;
import android.system.StructStat;
import java.io.FileDescriptor;
import java.io.IOException;
import java.io.InputStream;
import java.net.CookieHandler;
import java.net.HttpURLConnection;
import java.net.InetAddress;
import java.net.Socket;
import java.net.SocketTimeoutException;
import java.net.URL;
import java.net.UnknownHostException;
import java.nio.file.Path;
import java.security.SecureRandom;
import java.security.cert.CertificateException;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.function.BooleanSupplier;
import javax.net.ssl.HttpsURLConnection;
import javax.net.ssl.SSLHandshakeException;
import javax.net.ssl.SSLPeerUnverifiedException;
import javax.net.ssl.SSLSocket;
import javax.net.ssl.SSLSocketFactory;

/** Stage 4 PR C2: the Android platform parts of the configuration downloader (owner decisions C2 A3-A6). It runs in the
 *  node service's process (:node) next to the engine, never in the activity, and never on a main thread. */
final class PresenceAndroid {
    private PresenceAndroid() {}
    /** O_CLOEXEC where Android names it (API 27); this process never runs another program, so on API 26 nothing leaks. */
    static final int CLOEXEC = android.os.Build.VERSION.SDK_INT >= 27 ? OsConstants.O_CLOEXEC : 0;

    /** The production downloader for the engine home `home`: real HTTPS, private publication, the device clock, power and
     *  data-saver checks; the status is the engine's own (Native.status, in this process). */
    static PresenceCore.Downloader create(Context context, java.io.File home) {
        Path h = home.toPath();
        return new PresenceCore.Downloader(h, new Https(), new OsIncoming(home.getAbsolutePath() + "/" + PresenceCore.Files2.INCOMING),
            new DeviceClock(), new PresenceCore.Tune(), Native::status, new DeviceEnergy(context), PresenceAndroid::syncDir);
    }

    /** Wall time and SystemClock.elapsedRealtime (C2: monotonic, counting deep sleep). */
    static final class DeviceClock implements PresenceCore.Clock {
        public long wallSeconds() { return System.currentTimeMillis() / 1000; }
        public double monoSeconds() { return SystemClock.elapsedRealtime() / 1000.0; }
    }

    /** fsync of a directory, opened without following a link (O_DIRECTORY is not in Android's public OsConstants: the
     *  open is non-blocking, so a FIFO cannot stall it, and the result is checked to be a directory). */
    static void syncDir(Path dir) throws IOException {
        FileDescriptor fd = null;
        try {
            fd = Os.open(dir.toString(), OsConstants.O_RDONLY | OsConstants.O_NOFOLLOW | OsConstants.O_NONBLOCK | CLOEXEC, 0);
            if (!OsConstants.S_ISDIR(Os.fstat(fd).st_mode)) throw new IOException("not a directory");
            Os.fsync(fd);
        }
        catch (ErrnoException e) { throw new IOException(e); }
        finally { close(fd); }
    }
    static void close(FileDescriptor fd) { if (fd != null) try { Os.close(fd); } catch (ErrnoException ignored) {} }

    /** Owner decision C2 A4: background downloads wait while Battery Saver is on, while Data Saver restricts this app, and
     *  while the device idles (Doze). None of these checks needs a permission. Whether the network is up or metered would
     *  need ACCESS_NETWORK_STATE, which this app does not hold (not added: it needs the owner's approval); without it a
     *  request with no network fails at once and counts as a failed pass, and Data Saver on holds every download, metered
     *  or not (fewer downloads, never more). */
    static final class DeviceEnergy implements PresenceCore.Energy {
        private final PowerManager power; private final ConnectivityManager net;
        DeviceEnergy(Context c) { power = c.getSystemService(PowerManager.class); net = c.getSystemService(ConnectivityManager.class); }
        public String restriction() {
            try {
                if (power != null && power.isPowerSaveMode()) return "battery-saver";
                if (power != null && power.isDeviceIdleMode()) return "doze";
                if (net != null && net.getRestrictBackgroundStatus() == ConnectivityManager.RESTRICT_BACKGROUND_STATUS_ENABLED) return "data-saver";
                return null;
            } catch (RuntimeException e) { return "unknown"; }
        }
        /** The broadcasts that tell a restriction changed (no permission; registered by the service while it runs). */
        static IntentFilter changes() {
            IntentFilter f = new IntentFilter();
            f.addAction(PowerManager.ACTION_POWER_SAVE_MODE_CHANGED);
            f.addAction(PowerManager.ACTION_DEVICE_IDLE_MODE_CHANGED);
            f.addAction(ConnectivityManager.ACTION_RESTRICT_BACKGROUND_CHANGED);
            return f;
        }
        static BroadcastReceiver receiver(PresenceCore.Downloader dl) {
            return new BroadcastReceiver() { @Override public void onReceive(Context c, Intent i) { dl.onEnvironmentChanged(); } };
        }
    }

    /** Owner decision C2 A3: the engine home watched for the presence files (the marker appearing or going, the consent
     *  and withdrawal files); inotify, no polling. Events go to the downloader's control thread; an overflow or the
     *  directory itself going makes a full re-check (and the watch is renewed). */
    static final class Watcher {
        private static final int MASK = FileObserver.CREATE | FileObserver.MOVED_TO | FileObserver.CLOSE_WRITE | FileObserver.DELETE
            | FileObserver.MOVED_FROM | FileObserver.DELETE_SELF | FileObserver.MOVE_SELF | FileObserver.ATTRIB;
        private static final int Q_OVERFLOW = 0x00004000, IGNORED = 0x00008000;
        private final String dir; private final PresenceCore.Downloader dl; private FileObserver observer; private boolean stopped;
        /** Re-watches so far (the home going and coming back); bounded, so a directory that keeps vanishing cannot loop. */
        private int rewatches;
        Watcher(String dir, PresenceCore.Downloader dl) { this.dir = dir; this.dl = dl; }
        synchronized void start() {
            if (stopped) return;
            FileObserver old = observer; observer = null;
            if (old != null) old.stopWatching();
            observer = observer();
            observer.startWatching();
        }
        synchronized void stop() { stopped = true; FileObserver o = observer; observer = null; if (o != null) o.stopWatching(); }
        private synchronized boolean current(FileObserver o) { return !stopped && o == observer; }
        /** The watch ended (the home was deleted or moved): renew it once the directory exists again, at most 16 times. */
        private synchronized void renew(FileObserver o) {
            if (!current(o) || ++rewatches > 16) return;
            if (new java.io.File(dir).isDirectory()) start();
        }
        @SuppressWarnings("deprecation")
        private FileObserver observer() {
            return new FileObserver(dir, MASK) {
                @Override public void onEvent(int event, String path) {
                    // Events of a watch already replaced or stopped (its own IN_IGNORED included) are dropped: no loop.
                    if (!current(this)) return;
                    int e = event & FileObserver.ALL_EVENTS;
                    boolean gone = (e & (FileObserver.DELETE_SELF | FileObserver.MOVE_SELF)) != 0 || (event & IGNORED) != 0;
                    if ((event & Q_OVERFLOW) != 0 || gone) {
                        dl.onFileEvent(null, false);
                        if (gone) { FileObserver self = this; dl.post(() -> renew(self)); }
                        return;
                    }
                    if (path == null) return;
                    dl.onFileEvent(path, (e & (FileObserver.DELETE | FileObserver.MOVED_FROM)) != 0);
                }
            };
        }
    }

    // ---------------------------------------------------------------------------------------------------------------
    // HTTPS (owner decision C2 A5).
    // ---------------------------------------------------------------------------------------------------------------
    /** HttpsURLConnection over the platform TLS stack: TLS 1.2 or 1.3 only (enforced on every socket, and the negotiated
     *  protocol checked), the platform's certificate and hostname validation (no trust manager, hostname verifier or
     *  certificate exception is ever installed; the release build trusts the system store only), no redirects, no
     *  cookies, caches or credentials, a fixed User-Agent and no other identifier, identity encoding, a hard deadline
     *  and a 65,536-byte limit read as the body arrives. Each request has its own TLS context, so no session or ticket
     *  links one download to the next (review C2), and its own sockets: none opens once the request is cancelled or past
     *  its deadline, and those open are closed then. Two limits remain: a DNS lookup in progress cannot be interrupted,
     *  and if the cancellation lands during it the platform may still open the TCP connection afterwards, but no TLS
     *  handshake or request follows (the TLS layer refuses the socket). */
    static final class Https implements PresenceCore.Fetch {
        public byte[] fetch(String url, PresenceCore.Cancel cancel, double deadlineSeconds, String[] error) {
            if (!PresenceCore.Files2.urlOk(url)) { error[0] = "bad-url"; return null; }
            return fetchUrl(url, null, cancel, deadlineSeconds, error);
        }
        /** A new TLS context with the platform's default trust and key managers (the app's network security
         *  configuration applies) and an empty session cache. */
        static SSLSocketFactory freshTls() throws java.security.GeneralSecurityException {
            javax.net.ssl.SSLContext ctx = javax.net.ssl.SSLContext.getInstance("TLS");
            ctx.init(null, null, null);
            ctx.getClientSessionContext().setSessionCacheSize(1);
            return ctx.getSocketFactory();
        }
        /** The request itself, for a URL that passed the policy above (the emulator tests call it for a local test
         *  server, with the same rules); `base` null: a fresh TLS context. */
        static byte[] fetchUrl(String url, SSLSocketFactory base, PresenceCore.Cancel cancel, double deadlineSeconds, String[] error) {
            if (CookieHandler.getDefault() != null) { error[0] = "cookie-handler"; return null; }
            final HttpsURLConnection c;
            try {
                java.net.URLConnection u = new URL(url).openConnection();
                if (!(u instanceof HttpsURLConnection)) { error[0] = "not-https"; return null; }
                c = (HttpsURLConnection) u;
            } catch (IOException | RuntimeException e) { error[0] = "bad-url"; return null; }
            int ms = (int) Math.max(1000, deadlineSeconds * 1000);
            long start = SystemClock.elapsedRealtime();
            java.util.concurrent.atomic.AtomicBoolean expired = new java.util.concurrent.atomic.AtomicBoolean();
            final ModernTls tls;
            try { tls = new ModernTls(base != null ? base : freshTls(), () -> expired.get() || (cancel != null && cancel.cancelled())); }
            catch (java.security.GeneralSecurityException | RuntimeException e) { error[0] = "tls"; return null; }
            c.setSSLSocketFactory(tls);
            c.setInstanceFollowRedirects(false); c.setUseCaches(false); c.setAllowUserInteraction(false); c.setDoOutput(false);
            c.setConnectTimeout(ms); c.setReadTimeout(ms);
            c.setRequestProperty("User-Agent", "PoCol"); c.setRequestProperty("Accept", "application/json");
            c.setRequestProperty("Accept-Encoding", "identity"); c.setRequestProperty("Connection", "close");
            // The hard deadline and the gate both abort the request wherever it is (headers, TLS, body); the abort runs
            // on the cancellation executor or the deadline timer, never on the caller's thread.
            Runnable abort = () -> { tls.closeAll(); try { c.disconnect(); } catch (Throwable ignored) {} };
            Runnable unregister = cancel == null ? () -> {} : cancel.onCancel(abort);
            java.util.Timer timer = new java.util.Timer("presence-deadline", true);
            timer.schedule(new java.util.TimerTask() { public void run() { expired.set(true); try { abort.run(); } catch (Throwable ignored) {} } }, ms);
            try {
                if (cancel != null && cancel.cancelled()) { error[0] = "cancelled"; return null; }
                int code = c.getResponseCode();
                if (code >= 300 && code < 400) { error[0] = "redirect"; return null; }
                if (code != 200) { error[0] = "http-" + code; return null; }
                if (!ModernTls.ok(c.getCipherSuite())) { error[0] = "weak-tls"; return null; }
                if (c.getContentLengthLong() > PresenceCore.Tune.MAX_DOCUMENT) { error[0] = "too-large"; return null; }
                String enc = c.getContentEncoding();
                if (enc != null && !enc.equalsIgnoreCase("identity")) { error[0] = "encoded"; return null; }
                try (InputStream in = c.getInputStream()) { return PresenceCore.readBounded(in, PresenceCore.Tune.MAX_DOCUMENT, cancel, error); }
            } catch (SSLPeerUnverifiedException e) { error[0] = "hostname"; return null; }
            catch (SSLHandshakeException e) { error[0] = cause(e, CertificateException.class) ? "certificate" : "tls"; return null; }
            catch (UnknownHostException e) { error[0] = "dns"; return null; }
            catch (IOException | RuntimeException e) {
                error[0] = cancel != null && cancel.cancelled() ? "cancelled" : expired.get() || e instanceof SocketTimeoutException || SystemClock.elapsedRealtime() - start >= ms ? "deadline" : "network";
                return null;
            } finally {
                timer.cancel(); unregister.run();
                if (cancel != null && cancel.cancelled() && error[0].isEmpty()) error[0] = "cancelled";
                abort.run();
            }
        }
        private static boolean cause(Throwable t, Class<?> k) { for (int i = 0; t != null && i < 10; t = t.getCause(), i++) if (k.isInstance(t)) return true; return false; }
    }

    /** Every TLS socket with TLS 1.2 and 1.3 enabled only (refused when neither is supported); the negotiated protocol is
     *  checked again after the handshake. With `stop`, no socket opens once it holds, and `closeAll` closes the open
     *  ones (one request's sockets). */
    static final class ModernTls extends SSLSocketFactory {
        static final List<String> ALLOWED = Arrays.asList("TLSv1.3", "TLSv1.2");
        private final SSLSocketFactory d; private final java.util.function.BooleanSupplier stop;
        private final List<Socket> open = new ArrayList<>(); private boolean closed;
        ModernTls(SSLSocketFactory delegate) { this(delegate, null); }
        ModernTls(SSLSocketFactory delegate, java.util.function.BooleanSupplier stop) { d = delegate; this.stop = stop; }
        /** A cipher suite was negotiated (the connection is TLS; its protocol was checked at the handshake). */
        static boolean ok(String suite) { return suite != null && !suite.isEmpty() && !suite.contains("NULL") && !suite.contains("anon") && !suite.contains("EXPORT"); }
        void closeAll() {
            List<Socket> l; synchronized (open) { closed = true; l = new ArrayList<>(open); open.clear(); }
            for (Socket s : l) try { s.close(); } catch (IOException | RuntimeException ignored) {}
        }
        private Socket modern(Socket s) throws IOException {
            if (!(s instanceof SSLSocket)) { s.close(); throw new IOException("not TLS"); }
            SSLSocket t = (SSLSocket) s;
            synchronized (open) {
                if (closed || (stop != null && stop.getAsBoolean())) { t.close(); throw new IOException("cancelled"); }
                open.add(t);
            }
            List<String> on = new ArrayList<>();
            for (String p : t.getSupportedProtocols()) if (ALLOWED.contains(p)) on.add(p);
            if (on.isEmpty()) { t.close(); throw new IOException("no TLS 1.2 or 1.3"); }
            t.setEnabledProtocols(on.toArray(new String[0]));
            t.addHandshakeCompletedListener(ev -> { if (!ALLOWED.contains(ev.getSession().getProtocol())) try { ev.getSocket().close(); } catch (IOException ignored) {} });
            return t;
        }
        private void check() throws IOException { synchronized (open) { if (closed || (stop != null && stop.getAsBoolean())) throw new IOException("cancelled"); } }
        @Override public String[] getDefaultCipherSuites() { return d.getDefaultCipherSuites(); }
        @Override public String[] getSupportedCipherSuites() { return d.getSupportedCipherSuites(); }
        @Override public Socket createSocket() throws IOException { check(); return modern(d.createSocket()); }
        @Override public Socket createSocket(Socket s, String host, int port, boolean autoClose) throws IOException {
            if (closed || (stop != null && stop.getAsBoolean())) { if (autoClose) s.close(); throw new IOException("cancelled"); }
            return modern(d.createSocket(s, host, port, autoClose));
        }
        @Override public Socket createSocket(String host, int port) throws IOException { check(); return modern(d.createSocket(host, port)); }
        @Override public Socket createSocket(String host, int port, InetAddress local, int localPort) throws IOException { check(); return modern(d.createSocket(host, port, local, localPort)); }
        @Override public Socket createSocket(InetAddress host, int port) throws IOException { check(); return modern(d.createSocket(host, port)); }
        @Override public Socket createSocket(InetAddress a, int port, InetAddress local, int localPort) throws IOException { check(); return modern(d.createSocket(a, port, local, localPort)); }
    }

    // ---------------------------------------------------------------------------------------------------------------
    // Publication into incoming/ (owner decision C2 A6).
    // ---------------------------------------------------------------------------------------------------------------
    /** The engine's incoming/ in app-private storage. The directory is opened once without following a link and must be a
     *  directory owned by this app's user with no group or other access (the engine's own rule); it is then pinned: every
     *  later path goes through /proc/self/fd/<fd>, so a rename or swap of incoming/ cannot redirect the write. The
     *  document goes to a new private temporary file (exclusive creation, no link followed, mode 0600), synced, and is
     *  published by a hard link to its final name, which never replaces an existing name; the temporary name is then
     *  removed and the directory synced. Just before the link, the gate is asked again and the path is checked to still
     *  name the pinned directory (a replaced directory is refused, not written into). Only this app's own temporary
     *  files are ever cleaned up. */
    static final class OsIncoming implements PresenceCore.Incoming {
        static final String TEMP_PREFIX = ".pocol-dl-";
        private final String dir; private final SecureRandom rng = new SecureRandom();
        /** One publication at a time in this process (the downloader and a manual import). */
        private static final Object ONE = new Object();
        /** Test hook: called with the pinned path between writing the temporary file and linking it. */
        volatile java.util.function.Consumer<String> beforeLink;
        OsIncoming(String dir) { this.dir = dir; }
        public String publish(byte[] doc, String prefix, BooleanSupplier stillOpen, String[] error) {
            if (doc == null || doc.length > PresenceCore.Tune.MAX_DOCUMENT) { error[0] = "too-large"; return null; }
            synchronized (ONE) { return publishLocked(doc, prefix, stillOpen, error); }
        }
        private String publishLocked(byte[] doc, String prefix, BooleanSupplier stillOpen, String[] error) {
            FileDescriptor d = null; ParcelFileDescriptor pin = null; String tmp = null;
            try {
                try { d = Os.open(dir, OsConstants.O_RDONLY | OsConstants.O_NOFOLLOW | OsConstants.O_NONBLOCK | CLOEXEC, 0); }
                catch (ErrnoException e) { error[0] = e.errno == OsConstants.ENOENT ? "incoming-missing" : "incoming-not-plain"; return null; }
                StructStat st = Os.fstat(d);
                String why = privateDir(st); if (why != null) { error[0] = "incoming-" + why; return null; }
                pin = ParcelFileDescriptor.dup(d);
                String root = "/proc/self/fd/" + pin.getFd();
                if (!same(Os.stat(root), st)) { error[0] = "incoming-path"; return null; }
                String[] names = new java.io.File(root).list();
                if (names == null) { error[0] = "incoming-unreadable"; return null; }
                cleanup(root, names);
                long n = nextIndex(names, prefix); if (n < 0) { error[0] = "incoming-full"; return null; }
                tmp = root + "/" + TEMP_PREFIX + hex(8) + ".tmp";
                FileDescriptor f = Os.open(tmp, OsConstants.O_WRONLY | OsConstants.O_CREAT | OsConstants.O_EXCL | OsConstants.O_NOFOLLOW | CLOEXEC, 0600);
                try {
                    StructStat fs = Os.fstat(f);
                    if (!OsConstants.S_ISREG(fs.st_mode) || fs.st_uid != Os.getuid() || fs.st_nlink != 1 || (fs.st_mode & 0077) != 0) { error[0] = "temp-not-private"; return null; }
                    int off = 0; while (off < doc.length) off += Os.write(f, doc, off, doc.length - off);
                    Os.fsync(f);
                } finally { close(f); }
                java.util.function.Consumer<String> hook = beforeLink; if (hook != null) hook.accept(root);
                // Last: the directory (by its pinned handle, and its path still naming it), then the gate.
                StructStat again = Os.fstat(d);
                if (privateDir(again) != null || !same(again, st)) { error[0] = "incoming-changed"; return null; }
                try { if (!same(Os.lstat(dir), st)) { error[0] = "incoming-changed"; return null; } }
                catch (ErrnoException e) { error[0] = "incoming-changed"; return null; }
                if (stillOpen != null && !stillOpen.getAsBoolean()) { error[0] = "gate-closed"; return null; }
                for (int k = 0; k < 8; k++, n++) {
                    if (n > PresenceCore.MAX_INDEX) { error[0] = "incoming-full"; return null; }
                    String name = prefix + n + ".json";
                    try {
                        Os.link(tmp, root + "/" + name); Os.fsync(d);
                        // Replaced at the last moment: the file went into the pinned (now unnamed) directory, which the
                        // engine no longer reads; reported, never written anywhere else.
                        try { if (!same(Os.lstat(dir), st)) { error[0] = "incoming-changed"; return null; } }
                        catch (ErrnoException e) { error[0] = "incoming-changed"; return null; }
                        return name;
                    }
                    catch (ErrnoException e) {
                        if (e.errno == OsConstants.EEXIST) continue;
                        error[0] = e.errno == OsConstants.EACCES || e.errno == OsConstants.EPERM ? "link-denied" : "link"; return null;
                    }
                }
                error[0] = "rename"; return null;
            } catch (ErrnoException | IOException | RuntimeException e) {
                if (error[0].isEmpty()) error[0] = "io";
                return null;
            } finally {
                if (tmp != null) try { Os.remove(tmp); } catch (ErrnoException ignored) {}
                if (d != null) try { Os.fsync(d); } catch (ErrnoException ignored) {}
                if (pin != null) try { pin.close(); } catch (IOException ignored) {}
                close(d);
            }
        }
        /** Null when `st` is a directory owned by this user with no group or other access; else why not. */
        static String privateDir(StructStat st) {
            if (!OsConstants.S_ISDIR(st.st_mode)) return "not-plain";
            if (st.st_uid != Os.getuid()) return "other-owner";
            if ((st.st_mode & 0077) != 0) return "not-private";
            return null;
        }
        static boolean same(StructStat a, StructStat b) { return a.st_dev == b.st_dev && a.st_ino == b.st_ino; }
        private String hex(int bytes) { byte[] b = new byte[bytes]; rng.nextBytes(b); StringBuilder s = new StringBuilder(); for (byte x : b) s.append(String.format(java.util.Locale.ROOT, "%02x", x & 0xff)); return s.toString(); }
        /** The next free index for `prefix` (one past the highest among at most 256 entries), or -1. */
        static long nextIndex(String[] names, String prefix) {
            long max = 0; int seen = 0;
            for (String nm : names) { if (++seen > 256) break; max = Math.max(max, PresenceCore.incomingIndex(nm, prefix)); }
            return max + 1 > PresenceCore.MAX_INDEX ? -1 : max + 1;
        }
        /** At most 16 of this app's own stale temporary files (regular files only), never anything else. */
        private static void cleanup(String root, String[] names) {
            int k = 0;
            for (String nm : names) {
                if (!nm.startsWith(TEMP_PREFIX) || !nm.endsWith(".tmp")) continue;
                if (++k > 16) break;
                try { if (OsConstants.S_ISREG(Os.lstat(root + "/" + nm).st_mode)) Os.remove(root + "/" + nm); } catch (ErrnoException ignored) {}
            }
        }
    }
}
