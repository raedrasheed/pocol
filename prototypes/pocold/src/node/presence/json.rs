//! Canonical JSON (VA-SPEC §8.3) and the signed envelope (§8.4), a port of `strict_json`, `cjson`,
//! `parse_canonical`, `envelope_bytes` and `parse_envelope` of `tests/presence_vectors.py`.
//!
//! The parser accepts the JSON grammar (RFC 8259), so that every refusal carries the code the reference checker gives
//! it. It refuses non-ASCII bytes, duplicate keys (after unescaping), numbers with a sign, fraction or exponent,
//! integers above 2^53 − 1 and `null`: values the canonical form cannot hold, so refusing them while parsing gives the
//! code the reference checker gives them later (its callers map both to one code). It also refuses nesting deeper than
//! [`MAX_DEPTH`], the library's own bound (see there). Strings are kept unescaped; a lone surrogate escape becomes
//! U+FFFD, which no check accepts either (every accepted string is printable ASCII).
use super::Refused;
use std::collections::BTreeMap;

/// The largest integer of the canonical form (the same value in every language, JavaScript included).
pub const MAX_JSON_INT: u64 = (1 << 53) - 1;
/// A configuration or revocation document, on every path (check-in, HTTPS, import, beacon).
pub const MAX_DOCUMENT: usize = 65_536;
/// Nesting bound of the parser. A valid body nests 6 levels where it is constrained (a rotation statement's root keys),
/// but the signature list of a rotation statement that the walk does not reach is not constrained (§8.5 step 6), so
/// any bound is observable. The reference checker has no explicit bound: Python's recursion limit stops it, at a depth
/// that depends on the interpreter (a body: about 330 levels on Python 3.11, about 500 on 3.12 and later; an
/// envelope: about 990 on 3.11, about 9,997 on 3.12 and later), past which it raises a recursion error. Where the
/// reference decides a document the library gives the same code: it decides alone the bodies nested between the
/// reference's limit and 1,000 levels, and refuses an envelope nested deeper than 1,000 levels with `envelope`, as
/// the reference does on 3.12 and later up to its limit. 1,000 levels need
/// about 0.4 MB of stack in a release build and about 1.5 MB in a debug build (`deep_documents_fit_a_small_stack`).
pub const MAX_DEPTH: usize = 1000;

/// A parsed value. Objects keep their keys sorted by byte value, which is the canonical order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Json {
    Bool(bool),
    Int(u64),
    Str(String),
    Arr(Vec<Json>),
    Obj(BTreeMap<String, Json>),
}

impl Json {
    pub fn obj(&self) -> Option<&BTreeMap<String, Json>> {
        match self {
            Json::Obj(m) => Some(m),
            _ => None,
        }
    }
    pub fn arr(&self) -> Option<&Vec<Json>> {
        match self {
            Json::Arr(a) => Some(a),
            _ => None,
        }
    }
    pub fn str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }
    /// An integer (`true` is not 1).
    pub fn int(&self) -> Option<u64> {
        match self {
            Json::Int(v) => Some(*v),
            _ => None,
        }
    }
    pub fn bool(&self) -> Option<bool> {
        match self {
            Json::Bool(v) => Some(*v),
            _ => None,
        }
    }
    /// The object's keys equal `keys` exactly (no missing and no other key).
    pub fn has_exactly(&self, keys: &[&str]) -> bool {
        match self {
            Json::Obj(m) => m.len() == keys.len() && keys.iter().all(|k| m.contains_key(*k)),
            _ => false,
        }
    }
    /// `self[key]` of an object, or None.
    pub fn get(&self, key: &str) -> Option<&Json> {
        self.obj().and_then(|m| m.get(key))
    }
}

/// Strict parse of a whole document (whitespace allowed only where JSON allows it, as `json.loads`); the detail of
/// an error names the first fault.
pub fn parse(raw: &[u8]) -> Result<Json, &'static str> {
    if !raw.is_ascii() {
        return Err("non-ASCII byte");
    }
    let mut p = Parser { b: raw, i: 0 };
    p.ws();
    let v = p.value(0)?;
    p.ws();
    if p.i != raw.len() {
        return Err("extra data");
    }
    Ok(v)
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }
    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }
    fn lit(&mut self, word: &[u8]) -> bool {
        if self.b[self.i..].starts_with(word) {
            self.i += word.len();
            true
        } else {
            false
        }
    }
    fn value(&mut self, depth: usize) -> Result<Json, &'static str> {
        match self.peek() {
            Some(b'{') => self.object(depth + 1),
            Some(b'[') => self.array(depth + 1),
            Some(b'"') => Ok(Json::Str(self.string()?)),
            Some(b't') if self.lit(b"true") => Ok(Json::Bool(true)),
            Some(b'f') if self.lit(b"false") => Ok(Json::Bool(false)),
            Some(b'n') if self.lit(b"null") => Err("null"),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => Err("expecting a value"),
        }
    }
    fn number(&mut self) -> Result<Json, &'static str> {
        let negative = self.peek() == Some(b'-');
        if negative {
            self.i += 1;
        }
        let start = self.i;
        match self.peek() {
            Some(b'0') => self.i += 1,
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.i += 1;
                }
            }
            _ => return Err("expecting a value"),
        }
        let digits = &self.b[start..self.i];
        if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return Err("float");
        }
        if negative {
            return Err("negative integer");
        }
        if digits.len() > 16 {
            return Err("integer range");
        }
        let v = digits.iter().fold(0u64, |a, d| a * 10 + u64::from(d - b'0'));
        if v > MAX_JSON_INT {
            return Err("integer range");
        }
        Ok(Json::Int(v))
    }
    fn hex4(&mut self) -> Result<u32, &'static str> {
        let h = self.b.get(self.i..self.i + 4).ok_or("invalid \\u escape")?;
        let mut v = 0u32;
        for &c in h {
            v = v * 16 + (c as char).to_digit(16).ok_or("invalid \\u escape")?;
        }
        self.i += 4;
        Ok(v)
    }
    fn string(&mut self) -> Result<String, &'static str> {
        self.i += 1;
        let mut out = String::new();
        loop {
            let c = self.peek().ok_or("unterminated string")?;
            self.i += 1;
            match c {
                b'"' => return Ok(out),
                b'\\' => {
                    let e = self.peek().ok_or("unterminated string")?;
                    self.i += 1;
                    match e {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hi = self.hex4()?;
                            let cp = if (0xd800..0xdc00).contains(&hi) && self.b[self.i..].starts_with(b"\\u") {
                                let save = self.i;
                                self.i += 2;
                                let lo = self.hex4()?;
                                if (0xdc00..0xe000).contains(&lo) {
                                    0x10000 + ((hi - 0xd800) << 10) + (lo - 0xdc00)
                                } else {
                                    self.i = save;
                                    hi
                                }
                            } else {
                                hi
                            };
                            out.push(char::from_u32(cp).unwrap_or('\u{fffd}'));
                        }
                        _ => return Err("invalid escape"),
                    }
                }
                0x00..=0x1f => return Err("control character in a string"),
                _ => out.push(c as char),
            }
        }
    }
    fn array(&mut self, depth: usize) -> Result<Json, &'static str> {
        if depth > MAX_DEPTH {
            return Err("nesting depth");
        }
        self.i += 1;
        let mut out = Vec::new();
        self.ws();
        if self.peek() == Some(b']') {
            self.i += 1;
            return Ok(Json::Arr(out));
        }
        loop {
            self.ws();
            out.push(self.value(depth)?);
            self.ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b']') => {
                    self.i += 1;
                    return Ok(Json::Arr(out));
                }
                _ => return Err("expecting ',' or ']'"),
            }
        }
    }
    fn object(&mut self, depth: usize) -> Result<Json, &'static str> {
        if depth > MAX_DEPTH {
            return Err("nesting depth");
        }
        self.i += 1;
        let mut out = BTreeMap::new();
        self.ws();
        if self.peek() == Some(b'}') {
            self.i += 1;
            return Ok(Json::Obj(out));
        }
        loop {
            self.ws();
            if self.peek() != Some(b'"') {
                return Err("expecting a property name");
            }
            let k = self.string()?;
            self.ws();
            if self.peek() != Some(b':') {
                return Err("expecting ':'");
            }
            self.i += 1;
            self.ws();
            let v = self.value(depth)?;
            if out.insert(k, v).is_some() {
                return Err("duplicate key");
            }
            self.ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b'}') => {
                    self.i += 1;
                    return Ok(Json::Obj(out));
                }
                _ => return Err("expecting ',' or '}'"),
            }
        }
    }
}

/// A string the canonical form can hold: printable ASCII without `"` or `\`.
pub fn cstr_ok(s: &str) -> bool {
    s.bytes().all(|c| (0x20..=0x7e).contains(&c) && c != b'"' && c != b'\\')
}

/// The canonical serialization: sorted keys, no whitespace, printable-ASCII strings without quote or backslash,
/// integers ≤ 2^53 − 1, true/false.
pub fn cjson(v: &Json) -> Result<Vec<u8>, &'static str> {
    let mut out = Vec::new();
    write(v, &mut out)?;
    Ok(out)
}

fn write(v: &Json, out: &mut Vec<u8>) -> Result<(), &'static str> {
    match v {
        Json::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Json::Int(i) => {
            if *i > MAX_JSON_INT {
                return Err("integer range");
            }
            out.extend_from_slice(i.to_string().as_bytes())
        }
        Json::Str(s) => write_str(s, out)?,
        Json::Arr(a) => {
            out.push(b'[');
            for (n, x) in a.iter().enumerate() {
                if n > 0 {
                    out.push(b',');
                }
                write(x, out)?;
            }
            out.push(b']');
        }
        Json::Obj(m) => {
            out.push(b'{');
            for (n, (k, x)) in m.iter().enumerate() {
                if n > 0 {
                    out.push(b',');
                }
                write_str(k, out)?;
                out.push(b':');
                write(x, out)?;
            }
            out.push(b'}');
        }
    }
    Ok(())
}

fn write_str(s: &str, out: &mut Vec<u8>) -> Result<(), &'static str> {
    if !cstr_ok(s) {
        return Err("string characters");
    }
    out.push(b'"');
    out.extend_from_slice(s.as_bytes());
    out.push(b'"');
    Ok(())
}

/// The value of `raw`, which must be its own canonical form; every fault is refused with `code`.
pub fn parse_canonical(raw: &[u8], code: &'static str) -> Result<Json, Refused> {
    let v = parse(raw).map_err(|d| Refused::with(code, d))?;
    let again = cjson(&v).map_err(|d| Refused::with(code, d))?;
    if again != raw {
        return Err(Refused::with(code, "not the canonical form"));
    }
    Ok(v)
}

/// One signature entry of an envelope or rotation statement.
pub type SigEntry = ([u8; 20], [u8; 65]);

/// `{"body":"<body with each quote escaped>","signatures":[{"root":..,"sig":..},...]}` (VA-SPEC §8.4).
pub fn envelope_bytes(body: &[u8], sigs: &[SigEntry]) -> Vec<u8> {
    debug_assert!(!body.contains(&b'\\'));
    let mut out = b"{\"body\":\"".to_vec();
    for &c in body {
        if c == b'"' {
            out.push(b'\\');
        }
        out.push(c);
    }
    out.extend_from_slice(b"\",\"signatures\":[");
    for (n, (root, sig)) in sigs.iter().enumerate() {
        if n > 0 {
            out.push(b',');
        }
        out.extend_from_slice(b"{\"root\":\"");
        out.extend_from_slice(hex(root).as_bytes());
        out.extend_from_slice(b"\",\"sig\":\"");
        out.extend_from_slice(hex(sig).as_bytes());
        out.extend_from_slice(b"\"}");
    }
    out.extend_from_slice(b"]}");
    out
}

/// `0x` and lowercase hex digits.
pub fn hex(b: &[u8]) -> String {
    const D: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(2 + 2 * b.len());
    s.push_str("0x");
    for &x in b {
        s.push(D[usize::from(x >> 4)] as char);
        s.push(D[usize::from(x & 15)] as char);
    }
    s
}

/// The `n` bytes of a `0x`-prefixed lowercase hex string of exactly that length, or None.
pub fn unhex_exact<const N: usize>(s: &str) -> Option<[u8; N]> {
    let d = s.strip_prefix("0x")?.as_bytes();
    if d.len() != 2 * N || !d.iter().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c)) {
        return None;
    }
    let mut out = [0u8; N];
    for (i, o) in out.iter_mut().enumerate() {
        let v = |c: u8| if c.is_ascii_digit() { c - b'0' } else { c - b'a' + 10 };
        *o = v(d[2 * i]) << 4 | v(d[2 * i + 1]);
    }
    Some(out)
}

/// A JSON value that is a `0x`-prefixed lowercase hex string of exactly `N` bytes.
pub fn hex_of<const N: usize>(v: &Json) -> Option<[u8; N]> {
    v.str().and_then(unhex_exact::<N>)
}

/// The signed document `raw`: its body bytes and signature entries. Codes: `size`, `envelope`, `body-canonical`
/// (a non-ASCII character or a backslash in the body), `envelope-canonical` (any other byte form).
pub fn parse_envelope(raw: &[u8]) -> Result<(Vec<u8>, Vec<SigEntry>), Refused> {
    if raw.is_empty() || raw.len() > MAX_DOCUMENT {
        return Err(Refused::new("size"));
    }
    let v = parse(raw).map_err(|d| Refused::with("envelope", d))?;
    let (body, list) = match (v.has_exactly(&["body", "signatures"]), v.get("body"), v.get("signatures")) {
        (true, Some(Json::Str(b)), Some(Json::Arr(l))) => (b, l),
        _ => return Err(Refused::with("envelope", "shape")),
    };
    let mut sigs = Vec::with_capacity(list.len());
    for e in list {
        match (e.has_exactly(&["root", "sig"]), e.get("root").and_then(hex_of::<20>), e.get("sig").and_then(hex_of::<65>)) {
            (true, Some(r), Some(s)) => sigs.push((r, s)),
            _ => return Err(Refused::with("envelope", "signature entry")),
        }
    }
    if !body.is_ascii() || body.contains('\\') {
        return Err(Refused::with("body-canonical", "non-ASCII character or backslash in the body"));
    }
    let body = body.as_bytes().to_vec();
    if envelope_bytes(&body, &sigs) != raw {
        return Err(Refused::new("envelope-canonical"));
    }
    Ok((body, sigs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parser_refuses_what_the_canonical_form_cannot_hold() {
        for (raw, why) in [
            (&b"{\"a\":1,\"a\":2}"[..], "duplicate key"),
            (b"{\"a\":1,\"\\u0061\":2}", "duplicate key"),
            (b"1.0", "float"),
            (b"1e5", "float"),
            (b"-1", "negative integer"),
            (b"-0", "negative integer"),
            (b"9007199254740992", "integer range"),
            (b"null", "null"),
            (b"NaN", "expecting a value"),
            (b"01", "extra data"),
            (b"\"\x01\"", "control character in a string"),
            (b"\"\xc3\xa9\"", "non-ASCII byte"),
            (b"[1,]", "expecting a value"),
            (b"{\"a\":1,}", "expecting a property name"),
            (b"\"\\x\"", "invalid escape"),
            (b"\"\\u12\"", "invalid \\u escape"),
        ] {
            assert_eq!(parse(raw), Err(why), "{}", String::from_utf8_lossy(raw));
        }
        assert_eq!(parse(b"9007199254740991"), Ok(Json::Int(MAX_JSON_INT)));
        assert_eq!(parse(b" [true , false]\n"), Ok(Json::Arr(vec![Json::Bool(true), Json::Bool(false)])));
        assert_eq!(parse(b"\"\\ud83d\\ude00\\ud800\""), Ok(Json::Str("\u{1f600}\u{fffd}".into())));
        let deep = [b"[".repeat(MAX_DEPTH), b"]".repeat(MAX_DEPTH)].concat();
        assert!(parse(&deep).is_ok());
        let deeper = [b"[".repeat(MAX_DEPTH + 1), b"]".repeat(MAX_DEPTH + 1)].concat();
        assert_eq!(parse(&deeper), Err("nesting depth"));
        // 64 KiB of brackets: refused at the bound, without deeper recursion.
        assert_eq!(parse(&b"["[..].repeat(MAX_DOCUMENT)), Err("nesting depth"));
    }

    /// Parsing, re-serializing, comparing, cloning and dropping a value at the nesting bound stay within a 512 KiB
    /// thread stack (a presence worker may run on a small one).
    #[test]
    fn deep_documents_fit_a_small_stack() {
        // The release figure is what the node runs; a debug build needs about three times as much.
        let stack = if cfg!(debug_assertions) { 4 << 20 } else { 512 << 10 };
        let t = std::thread::Builder::new().stack_size(stack).spawn(|| {
            let raw = [b"{\"a\":".repeat(MAX_DEPTH - 1), b"[]".to_vec(), b"}".repeat(MAX_DEPTH - 1)].concat();
            let v = parse(&raw).unwrap();
            assert_eq!(cjson(&v).unwrap(), raw);
            assert_eq!(v.clone(), v);
            let over = [b"[".repeat(MAX_DEPTH + 1), b"]".repeat(MAX_DEPTH + 1)].concat();
            assert_eq!(parse(&over), Err("nesting depth"));
        });
        t.unwrap().join().unwrap();
    }

    #[test]
    fn canonical_round_trip_and_envelope_form() {
        let body = br#"{"a":[1,2],"b":"x y","c":true}"#;
        assert_eq!(parse_canonical(body, "c").unwrap().get("b"), Some(&Json::Str("x y".into())));
        for bad in [&br#"{"b":1,"a":2}"#[..], br#"{"a": 1}"#, br#"{"a":"\u0041"}"#, br#"{"a":"\/"}"#] {
            assert_eq!(parse_canonical(bad, "c").unwrap_err().code, "c");
        }
        let sigs = vec![([1u8; 20], [2u8; 65])];
        let env = envelope_bytes(body, &sigs);
        assert_eq!(parse_envelope(&env).unwrap(), (body.to_vec(), sigs));
        assert_eq!(parse_envelope(b"").unwrap_err().code, "size");
        assert_eq!(parse_envelope(&vec![b' '; MAX_DOCUMENT + 1]).unwrap_err().code, "size");
        let spaced = [&env[..], b" "].concat();
        assert_eq!(parse_envelope(&spaced).unwrap_err().code, "envelope-canonical");
        assert_eq!(parse_envelope(br#"{"body":"\\","signatures":[]}"#).unwrap_err().code, "body-canonical");
        assert_eq!(parse_envelope(br#"{"body":"\u00e9","signatures":[]}"#).unwrap_err().code, "body-canonical");
        assert_eq!(parse_envelope(br#"{"body":"x","signatures":[],"x":1}"#).unwrap_err().code, "envelope");
        assert_eq!(parse_envelope(br#"{"body":"x","signatures":[{"root":"0xAB","sig":"0x"}]}"#).unwrap_err().code, "envelope");
    }

    #[test]
    fn hex_helpers() {
        assert_eq!(hex(&[0, 0xab]), "0x00ab");
        assert_eq!(unhex_exact::<2>("0x00ab"), Some([0, 0xab]));
        assert_eq!(unhex_exact::<2>("0x00AB"), None);
        assert_eq!(unhex_exact::<2>("0x00a"), None);
        assert_eq!(unhex_exact::<2>("00ab"), None);
    }
}
