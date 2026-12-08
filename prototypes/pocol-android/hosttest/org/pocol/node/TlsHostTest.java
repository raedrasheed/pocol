package org.pocol.node;

import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.URL;
import java.security.KeyStore;
import java.security.cert.CertificateFactory;
import java.util.concurrent.atomic.AtomicBoolean;
import javax.net.ssl.HttpsURLConnection;
import javax.net.ssl.SSLContext;
import javax.net.ssl.SSLSocketFactory;
import javax.net.ssl.TrustManagerFactory;

/** Stage 4 PR C2: PresenceTls (the download's TLS sockets) through the JDK's HttpsURLConnection against the local TLS
 *  test server (deploy/standalone/android_tls_test_server.py, test certificates generated per run). HOST JVM: the JDK
 *  TLS stack stands in for Android's Conscrypt and OkHttp (it creates and connects the socket itself and sets SNI through
 *  SSLParameters, where Android wraps a connected socket and sets SNI reflectively): the emulator job runs that path.
 *  Args: the trusted, untrusted and other-host ports, the test CA path. */
public final class TlsHostTest {
    static void check(boolean c, String m) { if (!c) throw new AssertionError(m); }
    static SSLSocketFactory trusting(String ca) throws Exception {
        KeyStore ks = KeyStore.getInstance(KeyStore.getDefaultType()); ks.load(null, null);
        try (FileInputStream in = new FileInputStream(ca)) { ks.setCertificateEntry("test", CertificateFactory.getInstance("X.509").generateCertificate(in)); }
        TrustManagerFactory tmf = TrustManagerFactory.getInstance(TrustManagerFactory.getDefaultAlgorithm()); tmf.init(ks);
        SSLContext ctx = SSLContext.getInstance("TLS"); ctx.init(null, tmf.getTrustManagers(), null); return ctx.getSocketFactory();
    }
    /** The body, or the exception's text. */
    static String get(int port, String path, PresenceTls.ModernTls tls) {
        try {
            HttpsURLConnection c = (HttpsURLConnection) new URL("https://localhost:" + port + path).openConnection();
            c.setSSLSocketFactory(tls); c.setInstanceFollowRedirects(false); c.setUseCaches(false); c.setConnectTimeout(10000); c.setReadTimeout(10000);
            c.setRequestProperty("Connection", "close");
            int code = c.getResponseCode();
            try (InputStream in = c.getInputStream()) { byte[] b = in.readAllBytes(); return code + ":" + b.length; }
        } catch (IOException | RuntimeException e) { String m = e.toString(); for (Throwable t = e.getCause(); t != null; t = t.getCause()) m += " / " + t; return "ERR " + m; }
    }
    public static void main(String[] a) throws Exception {
        int ok = Integer.parseInt(a[0]), untrusted = Integer.parseInt(a[1]), wrong = Integer.parseInt(a[2]); SSLSocketFactory f = trusting(a[3]);
        System.gc(); long heap0 = Runtime.getRuntime().totalMemory() - Runtime.getRuntime().freeMemory();
        String r = get(ok, "/ok", new PresenceTls.ModernTls(f, null));
        check(r.equals("200:2"), "a normal response through the wrapper: " + r);
        // Over the bound: a ProtocolException, and no further socket for the request (the JDK client retries once; that
        // retry is refused, as Android's would be).
        PresenceTls.ModernTls h = new PresenceTls.ModernTls(f, null);
        r = get(ok, "/hugeheader", h);
        check(r.startsWith("ERR") && h.overflowed() && (r.contains("response over " + PresenceTls.MAX_RESPONSE_BYTES) || r.contains("cancelled")), "a 2 MiB header was read: " + r);
        PresenceTls.ModernTls b = new PresenceTls.ModernTls(f, null);
        r = get(ok, "/hugebody", b);
        check(r.startsWith("ERR") && b.overflowed(), "a 10 MiB body was read past the bound: " + r);
        long heap = (Runtime.getRuntime().totalMemory() - Runtime.getRuntime().freeMemory() - heap0) / 1024;
        System.out.println("measure host-JVM: a 2 MiB header and a 10 MiB body each refused at " + PresenceTls.MAX_RESPONSE_BYTES / 1024 + " KiB read; heap growth " + heap + " KiB");
        AtomicBoolean stop = new AtomicBoolean(true);
        r = get(ok, "/ok", new PresenceTls.ModernTls(f, stop::get));
        check(r.startsWith("ERR") && r.contains("cancelled"), "a stopped request opened a TLS connection: " + r);
        r = get(untrusted, "/ok", new PresenceTls.ModernTls(f, null));
        check(r.startsWith("ERR") && (r.contains("Certificate") || r.contains("certification") || r.contains("PKIX")), "an untrusted certificate was accepted: " + r);
        r = get(wrong, "/ok", new PresenceTls.ModernTls(f, null));
        check(r.startsWith("ERR") && (r.contains("No subject alternative DNS name") || r.contains("No name matching") || r.contains("CertificateException")), "a certificate for another host: " + r);
        try { new PresenceTls.Bounded(null, 1).setEnabledProtocols(new String[]{"TLSv1.1"}); check(false, "TLS 1.1 accepted"); } catch (IllegalArgumentException expected) { }
        System.out.println("PASS TLS host checks: the socket wrapper works with a real HTTPS stack, bounds the whole response at " + PresenceTls.MAX_RESPONSE_BYTES + " bytes, refuses to open once stopped, never enables TLS below 1.2, and keeps certificate and host-name validation");
    }
}
