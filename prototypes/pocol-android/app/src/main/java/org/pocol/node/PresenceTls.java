package org.pocol.node;

import java.io.FilterInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.Socket;
import java.net.SocketAddress;
import java.net.SocketException;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.function.BooleanSupplier;
import javax.net.ssl.HandshakeCompletedListener;
import javax.net.ssl.SSLParameters;
import javax.net.ssl.SSLSession;
import javax.net.ssl.SSLSocket;
import javax.net.ssl.SSLSocketFactory;

/** Stage 4 PR C2 (owner decision C2 A5): the TLS sockets of one configuration download. No Android types: the host JVM
 *  tests run this class against a local TLS server through the JDK's HttpsURLConnection. */
final class PresenceTls {
    private PresenceTls() {}
    static final List<String> ALLOWED = Arrays.asList("TLSv1.3", "TLSv1.2");
    /** Everything one request may read from its connection (status line, headers, body and chunk framing): the body is
     *  at most 65,536 bytes (65,537 read), so 256 KiB leaves room for headers while no server can make this process
     *  buffer more (review C2: the platform's HTTP stack does not bound response headers). */
    static final int MAX_RESPONSE_BYTES = 256 * 1024;

    /** A cipher suite was negotiated (the connection is TLS; its protocol was checked at the handshake). */
    static boolean ok(String suite) { return suite != null && !suite.isEmpty() && !suite.contains("NULL") && !suite.contains("anon") && !suite.contains("EXPORT"); }

    /** Every TLS socket with TLS 1.2 and 1.3 enabled only (refused when neither is supported); the negotiated protocol is
     *  checked again after the handshake; at most MAX_RESPONSE_BYTES read from it. With `stop`, no socket opens once it
     *  holds, and `closeAll` closes the open ones (one request's sockets). */
    static final class ModernTls extends SSLSocketFactory {
        private final SSLSocketFactory d; private final BooleanSupplier stop;
        private final List<Socket> open = new ArrayList<>(); private boolean closed;
        /** A socket of this request hit the bound; no further socket opens (the HTTP stack must not retry elsewhere). */
        private volatile boolean overflowed;
        ModernTls(SSLSocketFactory delegate, BooleanSupplier stop) { d = delegate; this.stop = stop; }
        boolean overflowed() { return overflowed; }
        void closeAll() {
            List<Socket> l; synchronized (open) { closed = true; l = new ArrayList<>(open); open.clear(); }
            for (Socket s : l) try { s.close(); } catch (IOException | RuntimeException ignored) {}
        }
        private boolean stopped() { return closed || overflowed || (stop != null && stop.getAsBoolean()); }
        private Socket modern(Socket s) throws IOException {
            if (!(s instanceof SSLSocket)) { s.close(); throw new IOException("not TLS"); }
            SSLSocket t = (SSLSocket) s;
            synchronized (open) {
                if (stopped()) { t.close(); throw new IOException("cancelled"); }
                open.add(t);
            }
            List<String> on = new ArrayList<>();
            for (String p : t.getSupportedProtocols()) if (ALLOWED.contains(p)) on.add(p);
            if (on.isEmpty()) { t.close(); throw new IOException("no TLS 1.2 or 1.3"); }
            t.setEnabledProtocols(on.toArray(new String[0]));
            t.addHandshakeCompletedListener(ev -> { if (!ALLOWED.contains(ev.getSession().getProtocol())) try { ev.getSocket().close(); } catch (IOException ignored) {} });
            return new Bounded(t, MAX_RESPONSE_BYTES, () -> overflowed = true);
        }
        private void check() throws IOException { synchronized (open) { if (stopped()) throw new IOException("cancelled"); } }
        @Override public String[] getDefaultCipherSuites() { return d.getDefaultCipherSuites(); }
        @Override public String[] getSupportedCipherSuites() { return d.getSupportedCipherSuites(); }
        @Override public Socket createSocket() throws IOException { check(); return modern(d.createSocket()); }
        @Override public Socket createSocket(Socket s, String host, int port, boolean autoClose) throws IOException {
            if (stopped()) { if (autoClose) s.close(); throw new IOException("cancelled"); }
            return modern(d.createSocket(s, host, port, autoClose));
        }
        @Override public Socket createSocket(String host, int port) throws IOException { check(); return modern(d.createSocket(host, port)); }
        @Override public Socket createSocket(String host, int port, InetAddress local, int localPort) throws IOException { check(); return modern(d.createSocket(host, port, local, localPort)); }
        @Override public Socket createSocket(InetAddress host, int port) throws IOException { check(); return modern(d.createSocket(host, port)); }
        @Override public Socket createSocket(InetAddress a, int port, InetAddress local, int localPort) throws IOException { check(); return modern(d.createSocket(a, port, local, localPort)); }
    }

    /** A TLS socket whose input ends in an error once `max` bytes were read; everything else is the wrapped socket's. */
    static final class Bounded extends SSLSocket {
        private final SSLSocket s; private final int max; private final Runnable onOverflow; private InputStream in;
        Bounded(SSLSocket s, int max) { this(s, max, null); }
        Bounded(SSLSocket s, int max, Runnable onOverflow) { this.s = s; this.max = max; this.onOverflow = onOverflow; }
        @Override public synchronized InputStream getInputStream() throws IOException {
            if (in == null) {
                in = new FilterInputStream(s.getInputStream()) {
                    long n;
                    // A ProtocolException: the platform's HTTP stack never retries it on another address (review C2).
                    private int count(int r) throws IOException {
                        if (r > 0 && (n += r) > max) {
                            if (onOverflow != null) onOverflow.run();
                            try { s.close(); } catch (IOException ignored) {}
                            throw new java.net.ProtocolException("response over " + max + " bytes");
                        }
                        return r;
                    }
                    @Override public int read() throws IOException { int b = super.read(); if (b >= 0) count(1); return b; }
                    @Override public int read(byte[] b, int off, int len) throws IOException { return count(super.read(b, off, len)); }
                    @Override public long skip(long k) throws IOException { long r = super.skip(k); count((int) Math.min(r, Integer.MAX_VALUE)); return r; }
                };
            }
            return in;
        }
        @Override public OutputStream getOutputStream() throws IOException { return s.getOutputStream(); }
        @Override public String[] getSupportedCipherSuites() { return s.getSupportedCipherSuites(); }
        @Override public String[] getEnabledCipherSuites() { return s.getEnabledCipherSuites(); }
        @Override public void setEnabledCipherSuites(String[] v) { s.setEnabledCipherSuites(v); }
        @Override public String[] getSupportedProtocols() { return s.getSupportedProtocols(); }
        @Override public String[] getEnabledProtocols() { return s.getEnabledProtocols(); }
        /** Only TLS 1.2 and 1.3 may be enabled, whoever asks (the HTTP stack intersects its own list with these). */
        @Override public void setEnabledProtocols(String[] v) {
            List<String> on = new ArrayList<>(); for (String p : v) if (ALLOWED.contains(p)) on.add(p);
            if (on.isEmpty()) throw new IllegalArgumentException("no TLS 1.2 or 1.3");
            s.setEnabledProtocols(on.toArray(new String[0]));
        }
        @Override public SSLSession getSession() { return s.getSession(); }
        @Override public SSLSession getHandshakeSession() { return s.getHandshakeSession(); }
        @Override public SSLParameters getSSLParameters() { return s.getSSLParameters(); }
        @Override public void setSSLParameters(SSLParameters p) {
            if (p.getProtocols() != null) for (String x : p.getProtocols()) if (!ALLOWED.contains(x)) throw new IllegalArgumentException("protocol " + x);
            s.setSSLParameters(p);
        }
        @Override public void addHandshakeCompletedListener(HandshakeCompletedListener l) { s.addHandshakeCompletedListener(l); }
        @Override public void removeHandshakeCompletedListener(HandshakeCompletedListener l) { s.removeHandshakeCompletedListener(l); }
        @Override public void startHandshake() throws IOException { s.startHandshake(); }
        @Override public void setUseClientMode(boolean m) { s.setUseClientMode(m); }
        @Override public boolean getUseClientMode() { return s.getUseClientMode(); }
        @Override public void setNeedClientAuth(boolean v) { s.setNeedClientAuth(v); }
        @Override public boolean getNeedClientAuth() { return s.getNeedClientAuth(); }
        @Override public void setWantClientAuth(boolean v) { s.setWantClientAuth(v); }
        @Override public boolean getWantClientAuth() { return s.getWantClientAuth(); }
        @Override public void setEnableSessionCreation(boolean v) { s.setEnableSessionCreation(v); }
        @Override public boolean getEnableSessionCreation() { return s.getEnableSessionCreation(); }
        // The plain socket's state and options are the wrapped socket's.
        @Override public void connect(SocketAddress a) throws IOException { s.connect(a); }
        @Override public void connect(SocketAddress a, int timeout) throws IOException { s.connect(a, timeout); }
        @Override public void bind(SocketAddress a) throws IOException { s.bind(a); }
        @Override public synchronized void close() throws IOException { s.close(); }
        @Override public boolean isClosed() { return s.isClosed(); }
        @Override public boolean isConnected() { return s.isConnected(); }
        @Override public boolean isBound() { return s.isBound(); }
        @Override public void shutdownInput() throws IOException { s.shutdownInput(); }
        @Override public void shutdownOutput() throws IOException { s.shutdownOutput(); }
        @Override public boolean isInputShutdown() { return s.isInputShutdown(); }
        @Override public boolean isOutputShutdown() { return s.isOutputShutdown(); }
        @Override public InetAddress getInetAddress() { return s.getInetAddress(); }
        @Override public InetAddress getLocalAddress() { return s.getLocalAddress(); }
        @Override public int getPort() { return s.getPort(); }
        @Override public int getLocalPort() { return s.getLocalPort(); }
        @Override public SocketAddress getRemoteSocketAddress() { return s.getRemoteSocketAddress(); }
        @Override public SocketAddress getLocalSocketAddress() { return s.getLocalSocketAddress(); }
        @Override public synchronized void setSoTimeout(int t) throws SocketException { s.setSoTimeout(t); }
        @Override public synchronized int getSoTimeout() throws SocketException { return s.getSoTimeout(); }
        @Override public void setTcpNoDelay(boolean on) throws SocketException { s.setTcpNoDelay(on); }
        @Override public boolean getTcpNoDelay() throws SocketException { return s.getTcpNoDelay(); }
        @Override public void setKeepAlive(boolean on) throws SocketException { s.setKeepAlive(on); }
        @Override public boolean getKeepAlive() throws SocketException { return s.getKeepAlive(); }
        @Override public void setSoLinger(boolean on, int linger) throws SocketException { s.setSoLinger(on, linger); }
        @Override public int getSoLinger() throws SocketException { return s.getSoLinger(); }
        @Override public synchronized void setReceiveBufferSize(int n) throws SocketException { s.setReceiveBufferSize(n); }
        @Override public synchronized int getReceiveBufferSize() throws SocketException { return s.getReceiveBufferSize(); }
        @Override public synchronized void setSendBufferSize(int n) throws SocketException { s.setSendBufferSize(n); }
        @Override public synchronized int getSendBufferSize() throws SocketException { return s.getSendBufferSize(); }
        @Override public void sendUrgentData(int data) throws IOException { s.sendUrgentData(data); }
        @Override public String toString() { return "Bounded(" + s + ")"; }
        // The platform's HTTP stack sets SNI and session tickets through these optional methods, looked up by name on the
        // socket's class; they are forwarded so the wrapper loses neither (no ALPN: HTTP/1.1 only).
        public void setHostname(String host) { forward("setHostname", String.class, host); }
        public void setUseSessionTickets(boolean use) { forward("setUseSessionTickets", boolean.class, use); }
        private void forward(String name, Class<?> type, Object arg) {
            try { s.getClass().getMethod(name, type).invoke(s, arg); } catch (ReflectiveOperationException | RuntimeException ignored) {}
        }
    }
}
