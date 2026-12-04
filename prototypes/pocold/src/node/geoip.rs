//! The GeoIP reader of the presence observer (Stage 4 PR B4; revision 4 §8, revision 5 §2.6, VA-SPEC §8.20).
//! Node-local, never consensus; nothing calls it until the observer (B5).
//!
//! It reads the `POCOLGEO` database that the Stage 3 tool `deploy/rewards/pocol_geoip.py` builds from DB-IP "IP to
//! Country Lite", format version 1, all integers big-endian:
//! - a 96-byte header: magic `POCOLGEO`, u16 version (1), u16 flags (0), the release `YYYY-MM` plus one NUL, the
//!   SHA-256 of the source CSV, the SHA-256 of the records that follow, u32 IPv4 count, u32 IPv6 count, 4 zero bytes;
//! - IPv4 records of 10 bytes (u32 first, u32 last, 2-letter country), then IPv6 records of 34 bytes (16-byte first,
//!   16-byte last, 2-letter country). Each family is sorted, without overlaps; DB-IP's `ZZ` rows are left out.
//!
//! - **Validated in full when opened**, so a lookup can never meet a bad record: the size before anything is read
//!   (at most [`MAX_BYTES`]), the header, the exact size the counts give, the records' SHA-256, and every record (first
//!   ≤ last, strictly after the previous one of its family, two upper-case ASCII letters, not `ZZ`). Anything else is
//!   refused with a [`Refused`] code, and the reader never panics on any input.
//! - **Bounded memory.** The validated file is held in one buffer of its own size (a DB-IP Lite country release is
//!   about 10 to 15 MB); nothing else is allocated per database, and a lookup allocates nothing. Lookups are binary
//!   searches, O(log n).
//! - **Country only.** A lookup returns a two-letter code or nothing. [`public`] is the only filter for what may be
//!   looked up (public unicast, the same tables as the Python reader's `public_address`); [`Database::locate`] applies
//!   it. Nothing here keeps, formats, logs or returns an address: refusals name the file and a record index, and the
//!   `Debug` form shows only the release and the counts. The database itself names no person or address.
//! - **The release** is the header's `YYYY-MM`; [`Database::check_release`] applies revision 5 §2.6 for an observer
//!   (at least `geoip.minRelease`, at most two calendar months older than the current UTC month, not later than it),
//!   with the aggregator's codes of VA-SPEC §8.12.
use sha2::{Digest, Sha256};
use std::fmt;
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;

pub const MAGIC: &[u8; 8] = b"POCOLGEO";
pub const FORMAT_VERSION: u16 = 1;
pub const HEADER_BYTES: usize = 96;
pub const V4_RECORD: usize = 10;
pub const V6_RECORD: usize = 34;
/// The largest database opened: about four times a DB-IP Lite country release. A larger file is refused before it is
/// read.
pub const MAX_BYTES: u64 = 64 << 20;
/// DB-IP's code for an unknown country, which the builder leaves out.
pub const UNKNOWN: [u8; 2] = *b"ZZ";

/// Why a database was refused. `code` is stable; `detail` names the file or the record (never an address).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub code: &'static str,
    pub detail: String,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.detail)
    }
}

impl std::error::Error for Refused {}

fn refused(code: &'static str, detail: impl Into<String>) -> Refused {
    Refused { code, detail: detail.into() }
}

/// A validated `POCOLGEO` database.
pub struct Database {
    raw: Vec<u8>,
    release: String,
    source_sha256: [u8; 32],
    records_sha256: [u8; 32],
    v4: usize,
    v6: usize,
}

impl fmt::Debug for Database {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Database").field("release", &self.release).field("ipv4Ranges", &self.v4).field("ipv6Ranges", &self.v6).finish()
    }
}

impl Database {
    /// Opens and validates the database at `path`. Codes: `io` (cannot be read), `size` (too large, too short, or not
    /// the size its counts give), `magic`, `version` (another format version, flags or reserved bytes), `release`,
    /// `digest` (the records do not match the header's SHA-256), `record` (order, bounds or country code).
    /// Only a regular file is read (a device, a FIFO or a directory is refused, `io`), and no more than the size it had
    /// when checked: the buffer never grows past that size (review). The path is checked first; then, because it can
    /// be replaced in between, it is opened without blocking (Unix: `O_NONBLOCK`, so a FIFO raced in cannot block the
    /// open) and the opened descriptor itself is checked before anything is read (Codex review, PR #133).
    pub fn open(path: &Path) -> Result<Database, Refused> {
        Database::open_checked(path, &|_| Ok(()))
    }

    /// [`Database::open`], with `trusted` also applied to the opened descriptor's metadata before anything is read
    /// (B5: the observer's provenance rule, D5); a refusal is code `provenance`.
    pub fn open_checked(path: &Path, trusted: &dyn Fn(&std::fs::Metadata) -> Result<(), String>) -> Result<Database, Refused> {
        let name = path.display();
        let io = |e: std::io::Error| refused("io", format!("{name}: {e}"));
        let regular = |m: &std::fs::Metadata| {
            if !m.is_file() {
                return Err(refused("io", format!("{name}: not a regular file")));
            }
            if m.len() > MAX_BYTES {
                return Err(refused("size", format!("{name}: {} bytes, above the {MAX_BYTES}-byte bound", m.len())));
            }
            Ok(m.len())
        };
        regular(&std::fs::metadata(path).map_err(io)?)?;
        let file = open_nonblocking(path).map_err(io)?;
        let meta = file.metadata().map_err(io)?;
        let len = regular(&meta)?;
        trusted(&meta).map_err(|e| refused("provenance", format!("{name}: {e}")))?;
        let mut raw = Vec::with_capacity(len as usize);
        file.take(len).read_to_end(&mut raw).map_err(io)?;
        if raw.len() as u64 != len {
            return Err(refused("size", format!("{name}: changed while it was read")));
        }
        Database::from_bytes(raw).map_err(|e| refused(e.code, format!("{name}: {}", e.detail)))
    }

    /// Validates a database held in memory (the same checks as [`Database::open`]).
    pub fn from_bytes(raw: Vec<u8>) -> Result<Database, Refused> {
        if raw.len() as u64 > MAX_BYTES {
            return Err(refused("size", format!("{} bytes, above the {MAX_BYTES}-byte bound", raw.len())));
        }
        if raw.len() < HEADER_BYTES {
            return Err(refused("size", "shorter than the header: not a PoCol GeoIP database"));
        }
        if &raw[..8] != MAGIC {
            return Err(refused("magic", "not a PoCol GeoIP database"));
        }
        let u16_at = |i: usize| u16::from_be_bytes([raw[i], raw[i + 1]]);
        let u32_at = |i: usize| u32::from_be_bytes([raw[i], raw[i + 1], raw[i + 2], raw[i + 3]]);
        let (version, flags) = (u16_at(8), u16_at(10));
        if version != FORMAT_VERSION || flags != 0 || raw[92..96] != [0; 4] {
            return Err(refused("version", format!("unsupported database format version {version} (flags {flags})")));
        }
        let release = release_of(&raw[12..20]).ok_or_else(|| refused("release", "invalid release in the header"))?;
        let mut source_sha256 = [0; 32];
        source_sha256.copy_from_slice(&raw[20..52]);
        let mut records_sha256 = [0; 32];
        records_sha256.copy_from_slice(&raw[52..84]);
        let (v4, v6) = (u32_at(84) as u64, u32_at(88) as u64);
        let want = HEADER_BYTES as u64 + v4 * V4_RECORD as u64 + v6 * V6_RECORD as u64;
        if want != raw.len() as u64 {
            return Err(refused("size", format!("{} bytes, but the record counts ({v4} IPv4, {v6} IPv6) give {want}", raw.len())));
        }
        if <[u8; 32]>::from(Sha256::digest(&raw[HEADER_BYTES..])) != records_sha256 {
            return Err(refused("digest", "the records do not match the header digest (damaged file)"));
        }
        let db = Database { raw, release, source_sha256, records_sha256, v4: v4 as usize, v6: v6 as usize };
        db.check_records()?;
        Ok(db)
    }

    /// Every record: first ≤ last, strictly after the previous record of its family, and a country of two
    /// upper-case ASCII letters that is not `ZZ`.
    fn check_records(&self) -> Result<(), Refused> {
        let mut previous: Option<u32> = None;
        for i in 0..self.v4 {
            let (first, last, country) = self.v4_at(i);
            if first > last || previous.is_some_and(|p| first <= p) || !country_ok(country) {
                return Err(refused("record", format!("IPv4 record {i} is invalid")));
            }
            previous = Some(last);
        }
        let mut previous: Option<u128> = None;
        for i in 0..self.v6 {
            let (first, last, country) = self.v6_at(i);
            if first > last || previous.is_some_and(|p| first <= p) || !country_ok(country) {
                return Err(refused("record", format!("IPv6 record {i} is invalid")));
            }
            previous = Some(last);
        }
        Ok(())
    }

    fn v4_at(&self, i: usize) -> (u32, u32, [u8; 2]) {
        let r = &self.raw[HEADER_BYTES + i * V4_RECORD..][..V4_RECORD];
        (u32::from_be_bytes([r[0], r[1], r[2], r[3]]), u32::from_be_bytes([r[4], r[5], r[6], r[7]]), [r[8], r[9]])
    }

    fn v6_at(&self, i: usize) -> (u128, u128, [u8; 2]) {
        let r = &self.raw[HEADER_BYTES + self.v4 * V4_RECORD + i * V6_RECORD..][..V6_RECORD];
        let word = |b: &[u8]| u128::from_be_bytes(b.try_into().unwrap_or([0; 16]));
        (word(&r[..16]), word(&r[16..32]), [r[32], r[33]])
    }

    /// The country of an address, IPv4-mapped IPv6 searched as IPv4 (as the Python reader does), or None when no
    /// record holds it. It applies no filter: callers look up only [`public`] addresses, or use [`Database::locate`].
    pub fn lookup(&self, ip: IpAddr) -> Option<[u8; 2]> {
        match normalize(ip) {
            IpAddr::V4(a) => {
                let key = u32::from(a);
                // The number of records whose first address is at most the key; the last of them may hold it.
                let n = partition(self.v4, |i| self.v4_at(i).0 <= key);
                let (_, last, country) = self.v4_at(n.checked_sub(1)?);
                (key <= last).then_some(country)
            }
            IpAddr::V6(a) => {
                let key = u128::from(a);
                let n = partition(self.v6, |i| self.v6_at(i).0 <= key);
                let (_, last, country) = self.v6_at(n.checked_sub(1)?);
                (key <= last).then_some(country)
            }
        }
    }

    /// The observer's answer for an address: None when it is not public unicast (never looked up), else
    /// Some(the country, or None when the database has none: "not locatable").
    pub fn locate(&self, ip: IpAddr) -> Option<Option<[u8; 2]>> {
        public(ip).map(|a| self.lookup(a))
    }

    /// The release, `YYYY-MM`.
    pub fn release(&self) -> &str {
        &self.release
    }
    /// The SHA-256 of the DB-IP file it was built from (the Stage 3 tools check it against DB-IP's published one).
    pub fn source_sha256(&self) -> [u8; 32] {
        self.source_sha256
    }
    /// The SHA-256 of its records (checked when opened).
    pub fn records_sha256(&self) -> [u8; 32] {
        self.records_sha256
    }
    /// The IPv4 and IPv6 record counts.
    pub fn ranges(&self) -> (usize, usize) {
        (self.v4, self.v6)
    }
    /// The bytes held in memory (the file's size).
    pub fn bytes(&self) -> usize {
        self.raw.len()
    }

    /// Revision 5 §2.6 for an observer at Unix time `now`: the release is at least `min_release` (`geoip.minRelease`,
    /// when the adopted configuration sets one), at most two calendar months older than the current UTC month, and
    /// not later than it. Codes and month rule as the aggregator's (VA-SPEC §8.12, `config::month_index`: years 2020
    /// to 2099): `db-format` for a release or `min_release` outside it, `db-below-min`, `db-too-old`, `db-future`.
    pub fn check_release(&self, min_release: Option<&str>, now: u64) -> Result<(), &'static str> {
        use super::presence::config::month_index;
        let ours = month_index(&self.release).ok_or("db-format")?;
        if let Some(min) = min_release {
            if ours < month_index(min).ok_or("db-format")? {
                return Err("db-below-min");
            }
        }
        let current = utc_month_index(now);
        if ours > current {
            return Err("db-future");
        }
        if current - ours > 2 {
            return Err("db-too-old");
        }
        Ok(())
    }
}

/// Opens `path` for reading without blocking on a FIFO or a device: on Unix (Linux and Android included) with
/// `O_NONBLOCK` and `O_NOCTTY`, which change nothing for a regular file; elsewhere as usual (a Windows path names no
/// FIFO). The caller checks the opened descriptor before it reads.
fn open_nonblocking(path: &Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    o.open(path)
}

/// The number of leading indices in 0..n for which `below` holds (it holds for a prefix: records are sorted).
fn partition(n: usize, below: impl Fn(usize) -> bool) -> usize {
    let (mut lo, mut hi) = (0, n);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if below(mid) {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

fn country_ok(c: [u8; 2]) -> bool {
    c.iter().all(u8::is_ascii_uppercase) && c != UNKNOWN
}

/// The release of a header field: `YYYY-MM` (2000-2099, month 01-12) followed by one NUL, as the Python reader
/// accepts it.
fn release_of(field: &[u8]) -> Option<String> {
    if field.len() != 8 || field[7] != 0 {
        return None;
    }
    let text = std::str::from_utf8(&field[..7]).ok()?;
    header_month(text)?;
    Some(text.to_string())
}

/// `YYYY-MM` (20YY, 01-12) as a count of months, else None: the Python builder's release grammar, for the header
/// only (the release rules use the aggregator's, `config::month_index`).
fn header_month(text: &str) -> Option<u64> {
    let b = text.as_bytes();
    if b.len() != 7 || &b[..2] != b"20" || b[4] != b'-' || !b.iter().enumerate().all(|(i, c)| i == 4 || c.is_ascii_digit()) {
        return None;
    }
    let year = u64::from(b[2] - b'0') * 10 + u64::from(b[3] - b'0') + 2000;
    let month = u64::from(b[5] - b'0') * 10 + u64::from(b[6] - b'0');
    (1..=12).contains(&month).then_some(year * 12 + month - 1)
}

/// The month count of the UTC month holding Unix time `t` (the civil calendar, as `config::month_index`).
pub fn utc_month_index(t: u64) -> u64 {
    // Howard Hinnant's days-to-civil, for days since 1970-01-01.
    let z = (t / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year * 12 + month - 1) as u64
}

/// An IPv4-mapped IPv6 address as the IPv4 address it maps (`::ffff:a.b.c.d`); anything else unchanged.
pub fn normalize(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(a) => a.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        v4 => v4,
    }
}

/// IPv4 ranges never looked up (the Python reader's `_V4_EXCLUDED`): (network, prefix length).
const V4_EXCLUDED: [([u8; 4], u8); 15] = [
    ([0, 0, 0, 0], 8),        // "this network"
    ([10, 0, 0, 0], 8),       // private
    ([100, 64, 0, 0], 10),    // shared address space (CGNAT)
    ([127, 0, 0, 0], 8),      // loopback
    ([169, 254, 0, 0], 16),   // link-local
    ([172, 16, 0, 0], 12),    // private
    ([192, 0, 0, 0], 24),     // IETF protocol assignments
    ([192, 0, 2, 0], 24),     // documentation (TEST-NET-1)
    ([192, 88, 99, 0], 24),   // 6to4 relay anycast (deprecated)
    ([192, 168, 0, 0], 16),   // private
    ([198, 18, 0, 0], 15),    // benchmarking
    ([198, 51, 100, 0], 24),  // documentation (TEST-NET-2)
    ([203, 0, 113, 0], 24),   // documentation (TEST-NET-3)
    ([224, 0, 0, 0], 4),      // multicast
    ([240, 0, 0, 0], 4),      // reserved, and 255.255.255.255 broadcast
];

/// IPv6 ranges inside global unicast never looked up (the Python reader's `_V6_EXCLUDED`).
const V6_EXCLUDED: [(u128, u8); 4] = [
    (0x2001_0000_0000_0000_0000_0000_0000_0000, 23), // IETF protocol assignments, Teredo included
    (0x2001_0db8_0000_0000_0000_0000_0000_0000, 32), // documentation
    (0x2002_0000_0000_0000_0000_0000_0000_0000, 16), // 6to4
    (0x3fff_0000_0000_0000_0000_0000_0000_0000, 20), // documentation (RFC 9637)
];

/// The address (IPv4-mapped IPv6 as IPv4) when it is public unicast and so may be looked up, else None: the Python
/// reader's `public_address`. IPv4: outside the special ranges above. IPv6: inside 2000::/3 and outside the ranges
/// above, so loopback, unspecified, ULA, link-local, site-local, multicast, NAT64 and discard prefixes are excluded.
pub fn public(ip: IpAddr) -> Option<IpAddr> {
    let ip = normalize(ip);
    let inside4 = |a: Ipv4Addr, (net, len): ([u8; 4], u8)| (u32::from(a) ^ u32::from_be_bytes(net)) >> (32 - u32::from(len)) == 0;
    let inside6 = |a: Ipv6Addr, (net, len): (u128, u8)| (u128::from(a) ^ net) >> (128 - u32::from(len)) == 0;
    let ok = match ip {
        IpAddr::V4(a) => !V4_EXCLUDED.iter().any(|n| inside4(a, *n)),
        IpAddr::V6(a) => inside6(a, (0x2000 << 112, 3)) && !V6_EXCLUDED.iter().any(|n| inside6(a, *n)),
    };
    ok.then_some(ip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn months_follow_the_utc_calendar() {
        assert_eq!(header_month("2026-12"), Some(2026 * 12 + 11));
        assert_eq!(header_month("2019-12"), Some(2019 * 12 + 11), "the builder's grammar: 20YY");
        for bad in ["2026-13", "2026-00", "1999-12", "2100-01", "2026-1", "2026_11", "２026-11", "2026-11\0"] {
            assert_eq!(header_month(bad), None, "{bad:?}");
        }
        // 2026-12-04T00:00:00Z, 2024-02-29T23:59:59Z, 2000-03-01T00:00:00Z, 1970-01-01.
        assert_eq!(utc_month_index(1_796_342_400), 2026 * 12 + 11);
        assert_eq!(utc_month_index(1_709_251_199), 2024 * 12 + 1);
        assert_eq!(utc_month_index(951_868_800), 2000 * 12 + 2);
        assert_eq!(utc_month_index(0), 1970 * 12);
    }

    /// The step after the path check, on a FIFO raced in (Codex review, PR #133): the open returns at once, with no
    /// writer, and the opened descriptor is refused as not a regular file.
    #[cfg(unix)]
    #[test]
    fn a_fifo_raced_in_after_the_path_check_neither_blocks_the_open_nor_is_read() {
        let dir = std::env::temp_dir().join(format!("pocol-geoip-fifo-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("db.bin");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        // SAFETY: a NUL-terminated path that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0, "{}", std::io::Error::last_os_error());
        let (tx, rx) = std::sync::mpsc::channel();
        let p = fifo.clone();
        std::thread::spawn(move || {
            let r = open_nonblocking(&p).map(|f| f.metadata().map(|m| m.is_file()));
            let _ = tx.send(r.map_err(|e| e.to_string()).and_then(|m| m.map_err(|e| e.to_string())));
        });
        let opened = rx.recv_timeout(std::time::Duration::from_secs(10)).expect("the open of a FIFO must not block");
        assert_eq!(opened, Ok(false), "opened at once, and seen as not a regular file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_public_filter_matches_its_tables_at_their_edges() {
        let v4 = |s: &str| s.parse::<IpAddr>().unwrap();
        for (a, ok) in [("9.255.255.255", true), ("10.0.0.0", false), ("11.0.0.0", true), ("100.63.255.255", true), ("100.64.0.0", false),
            ("100.127.255.255", false), ("100.128.0.0", true), ("223.255.255.255", true), ("224.0.0.0", false), ("255.255.255.255", false),
            ("1.1.1.1", true), ("::ffff:1.1.1.1", true), ("::ffff:10.0.0.1", false), ("2000::", true), ("1fff:ffff::", false),
            ("2001:1ff:ffff:ffff:ffff:ffff:ffff:ffff", false), ("2001:200::", true), ("2001:db8::1", false), ("2002::1", false),
            ("3fff:fff::", false), ("3fff:1000::", true), ("4000::", false), ("::1", false), ("::", false), ("fe80::1", false), ("fc00::1", false),
            ("64:ff9b::1.1.1.1", false)] {
            assert_eq!(public(v4(a)).is_some(), ok, "{a}");
        }
        assert_eq!(public(v4("::ffff:8.8.8.8")), Some(v4("8.8.8.8")));
    }
}
