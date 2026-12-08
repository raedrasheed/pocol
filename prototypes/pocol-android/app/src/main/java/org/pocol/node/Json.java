package org.pocol.node;

import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/** Stage 4 PR C2: a strict JSON reader for the engine's status and the presence files, with no Android types so that the
 *  host JVM tests run the same code. Objects are LinkedHashMaps (a repeated key is an error), arrays Lists, integers
 *  Longs (out of range: an error), other numbers Doubles, null {@link #NULL}. Depth is limited; the caller bounds the
 *  size. Any deviation from RFC 8259 throws {@link IllegalArgumentException}. */
final class Json {
    static final Object NULL = new Object() { @Override public String toString() { return "null"; } };
    private static final int MAX_DEPTH = 64;
    private final String s;
    private int i;
    private Json(String s) { this.s = s; }

    static Object parse(String text) {
        if (text == null) throw new IllegalArgumentException("no text");
        Json p = new Json(text);
        p.ws();
        Object v = p.value(0);
        p.ws();
        if (p.i != text.length()) throw new IllegalArgumentException("trailing data");
        return v;
    }
    /** The text parsed as an object, or null for anything else (malformed included). */
    static Map<String, Object> object(String text) {
        try { Object v = parse(text); return v instanceof Map ? cast(v) : null; } catch (RuntimeException e) { return null; }
    }
    @SuppressWarnings("unchecked") static Map<String, Object> cast(Object o) { return (Map<String, Object>) o; }
    static Map<String, Object> obj(Map<String, Object> m, String k) { Object v = m == null ? null : m.get(k); return v instanceof Map ? cast(v) : null; }
    static boolean flag(Map<String, Object> m, String k) { return m != null && Boolean.TRUE.equals(m.get(k)); }
    static String str(Map<String, Object> m, String k) { Object v = m == null ? null : m.get(k); return v instanceof String ? (String) v : ""; }
    /** An integer field, or `dflt` when it is missing or not an integer. */
    static long num(Map<String, Object> m, String k, long dflt) { Object v = m == null ? null : m.get(k); return v instanceof Long ? (Long) v : dflt; }

    /** The value as JSON text (Maps, Lists, Strings, Longs, Doubles, Booleans, NULL). */
    static String write(Object o) {
        if (o == null || o == NULL) return "null";
        if (o instanceof String) {
            StringBuilder b = new StringBuilder("\"");
            for (char c : ((String) o).toCharArray()) {
                if (c == '"' || c == '\\') b.append('\\').append(c);
                else if (c < 0x20) b.append(String.format(java.util.Locale.ROOT, "\\u%04x", (int) c));
                else b.append(c);
            }
            return b.append('"').toString();
        }
        if (o instanceof Map) {
            StringBuilder b = new StringBuilder("{"); boolean first = true;
            for (Map.Entry<?, ?> e : ((Map<?, ?>) o).entrySet()) { if (!first) b.append(','); first = false; b.append(write(String.valueOf(e.getKey()))).append(':').append(write(e.getValue())); }
            return b.append('}').toString();
        }
        if (o instanceof List) {
            StringBuilder b = new StringBuilder("["); boolean first = true;
            for (Object x : (List<?>) o) { if (!first) b.append(','); first = false; b.append(write(x)); }
            return b.append(']').toString();
        }
        return String.valueOf(o);
    }
    private void ws() { while (i < s.length()) { char c = s.charAt(i); if (c == ' ' || c == '\t' || c == '\n' || c == '\r') i++; else break; } }
    private char peek() { if (i >= s.length()) throw new IllegalArgumentException("end of text"); return s.charAt(i); }
    private void expect(String word) { if (!s.startsWith(word, i)) throw new IllegalArgumentException("bad literal"); i += word.length(); }
    private Object value(int depth) {
        if (depth > MAX_DEPTH) throw new IllegalArgumentException("too deep");
        char c = peek();
        switch (c) {
            case '{': return object(depth);
            case '[': return array(depth);
            case '"': return string();
            case 't': expect("true"); return Boolean.TRUE;
            case 'f': expect("false"); return Boolean.FALSE;
            case 'n': expect("null"); return NULL;
            default: return number();
        }
    }
    private Map<String, Object> object(int depth) {
        Map<String, Object> m = new LinkedHashMap<>();
        i++; ws();
        if (peek() == '}') { i++; return m; }
        while (true) {
            ws();
            if (peek() != '"') throw new IllegalArgumentException("key");
            String k = string();
            ws();
            if (peek() != ':') throw new IllegalArgumentException("colon");
            i++; ws();
            if (m.containsKey(k)) throw new IllegalArgumentException("repeated key");
            m.put(k, value(depth + 1));
            ws();
            char c = peek(); i++;
            if (c == '}') return m;
            if (c != ',') throw new IllegalArgumentException("comma");
        }
    }
    private List<Object> array(int depth) {
        List<Object> l = new ArrayList<>();
        i++; ws();
        if (peek() == ']') { i++; return l; }
        while (true) {
            ws();
            l.add(value(depth + 1));
            ws();
            char c = peek(); i++;
            if (c == ']') return l;
            if (c != ',') throw new IllegalArgumentException("comma");
        }
    }
    private String string() {
        StringBuilder b = new StringBuilder();
        i++;
        while (true) {
            char c = peek(); i++;
            if (c == '"') return b.toString();
            if (c < 0x20) throw new IllegalArgumentException("control character");
            if (c != '\\') { b.append(c); continue; }
            char e = peek(); i++;
            switch (e) {
                case '"': b.append('"'); break;
                case '\\': b.append('\\'); break;
                case '/': b.append('/'); break;
                case 'b': b.append('\b'); break;
                case 'f': b.append('\f'); break;
                case 'n': b.append('\n'); break;
                case 'r': b.append('\r'); break;
                case 't': b.append('\t'); break;
                case 'u':
                    if (i + 4 > s.length()) throw new IllegalArgumentException("escape");
                    int v = 0;
                    for (int k = 0; k < 4; k++) { char h = s.charAt(i + k); int d = h < 128 ? Character.digit(h, 16) : -1; if (d < 0) throw new IllegalArgumentException("escape"); v = v * 16 + d; }
                    i += 4; b.append((char) v); break;
                default: throw new IllegalArgumentException("escape");
            }
        }
    }
    private Object number() {
        int start = i;
        if (peek() == '-') i++;
        if (peek() == '0') i++;
        else if (peek() >= '1' && peek() <= '9') while (i < s.length() && Character.isDigit(s.charAt(i)) && s.charAt(i) < 128) i++;
        else throw new IllegalArgumentException("number");
        boolean integer = true;
        if (i < s.length() && s.charAt(i) == '.') { integer = false; i++; digits(); }
        if (i < s.length() && (s.charAt(i) == 'e' || s.charAt(i) == 'E')) { integer = false; i++; if (peek() == '+' || peek() == '-') i++; digits(); }
        String t = s.substring(start, i);
        if (integer) { try { return Long.parseLong(t); } catch (NumberFormatException e) { throw new IllegalArgumentException("integer out of range"); } }
        return Double.parseDouble(t);
    }
    private void digits() { int n = 0; while (i < s.length() && s.charAt(i) >= '0' && s.charAt(i) <= '9') { i++; n++; } if (n == 0) throw new IllegalArgumentException("digits"); }
}
