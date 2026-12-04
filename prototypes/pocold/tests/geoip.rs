//! PR B4: the Rust GeoIP reader (`pocold::node::geoip`, VA-SPEC §8.20) against the Python reader the explorer runs
//! (`deploy/rewards/pocol_geoip.py`), through `tests/data/geoip-vectors.json` (`tests/geoip_vectors.py`): every header,
//! lookup and public-filter answer, and every damaged database refused exactly when Python refuses it. Then a
//! differential fuzz against a linear-scan reference, the memory bound, the release rules of revision 5 §2.6, no
//! address in any refusal or debug output, and the cost of opening and looking up at a DB-IP Lite size.
use pocold::node::geoip::{self, Database, MAX_BYTES};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Instant;

struct Counting;
thread_local! {
    static CUR: Cell<i64> = const { Cell::new(0) };
    static PEAK: Cell<i64> = const { Cell::new(0) };
}
fn track(d: i64) {
    let _ = CUR.try_with(|c| {
        let v = c.get() + d;
        c.set(v);
        let _ = PEAK.try_with(|p| p.set(p.get().max(v)));
    });
}
unsafe impl std::alloc::GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: std::alloc::Layout) -> *mut u8 {
        track(l.size() as i64);
        unsafe { std::alloc::System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: std::alloc::Layout) {
        track(-(l.size() as i64));
        unsafe { std::alloc::System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: std::alloc::Layout, n: usize) -> *mut u8 {
        track(n as i64 - l.size() as i64);
        unsafe { std::alloc::System.realloc(p, l, n) }
    }
}
#[global_allocator]
static ALLOC: Counting = Counting;

const VECTORS: &str = include_str!("data/geoip-vectors.json");

fn vectors() -> Value {
    serde_json::from_str(VECTORS).unwrap()
}
fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
fn ip(s: &str) -> IpAddr {
    s.parse().unwrap_or_else(|e| panic!("{s}: {e}"))
}
fn country(c: Option<[u8; 2]>) -> String {
    c.map(|c| String::from_utf8(c.to_vec()).unwrap()).unwrap_or_default()
}

struct Tmp(PathBuf);
impl Tmp {
    fn new(tag: &str) -> Tmp {
        let d = std::env::temp_dir().join(format!("pocol-geoip-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Tmp(d)
    }
    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let p = self.0.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The Python reader's answers, from its own builds: header fields, every lookup (record edges, the public filter's
/// edges, random and IPv4-mapped addresses) and the public filter, through `Database::open` on a real file.
#[test]
fn every_python_answer_is_the_rust_answer() {
    let v = vectors();
    let tmp = Tmp::new("vectors");
    let mut lookups = 0;
    for d in v["databases"].as_array().unwrap() {
        let name = d["name"].as_str().unwrap();
        let path = tmp.file(name, &unhex(d["database"].as_str().unwrap()));
        let db = Database::open(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let h = &d["header"];
        assert_eq!(db.release(), h["release"].as_str().unwrap(), "{name}");
        assert_eq!(hex(&db.source_sha256()), h["sourceSha256"].as_str().unwrap(), "{name}");
        assert_eq!(hex(&db.records_sha256()), h["recordsSha256"].as_str().unwrap(), "{name}");
        assert_eq!(db.ranges(), (h["ipv4Ranges"].as_u64().unwrap() as usize, h["ipv6Ranges"].as_u64().unwrap() as usize), "{name}");
        assert_eq!(db.bytes() as u64, h["bytes"].as_u64().unwrap(), "{name}");
        for q in d["lookups"].as_array().unwrap() {
            let (addr, want, public) = (q[0].as_str().unwrap(), q[1].as_str().unwrap(), q[2].as_u64().unwrap() == 1);
            let a = ip(addr);
            assert_eq!(country(db.lookup(a)), want, "{name}: lookup {addr}");
            assert_eq!(geoip::public(a).is_some(), public, "public {addr}");
            assert_eq!(db.locate(a), public.then(|| db.lookup(a)), "{name}: locate {addr}");
            lookups += 1;
        }
    }
    assert!(lookups > 6000, "{lookups}");
}

/// Every damaged database the Python reader refuses (open, then verify) is refused by the Rust reader with the code
/// the vector names, and the two it accepts are accepted; no refusal names an address.
#[test]
fn damaged_databases_are_refused_exactly_as_the_python_reader_refuses_them() {
    let v = vectors();
    let tmp = Tmp::new("damaged");
    let addresses: Vec<String> = v["databases"][0]["lookups"].as_array().unwrap().iter().map(|q| q[0].as_str().unwrap().to_string()).collect();
    let damaged = v["damaged"].as_array().unwrap();
    assert!(damaged.len() >= 25);
    for (i, d) in damaged.iter().enumerate() {
        let (name, code) = (d["name"].as_str().unwrap(), d["rust"].as_str().unwrap());
        assert_eq!(d["python"] == "ok", code == "ok", "{name}");
        let raw = unhex(d["database"].as_str().unwrap());
        let r = Database::open(&tmp.file(&format!("d{i}"), &raw));
        match (code, r) {
            ("ok", Ok(_)) => {}
            ("ok", Err(e)) => panic!("{name}: refused, but the Python reader accepts it: {e}"),
            (_, Ok(_)) => panic!("{name}: accepted, but the Python reader refuses it"),
            (_, Err(e)) => {
                assert_eq!(e.code, code, "{name}: {e}");
                let text = format!("{e} {e:?}");
                assert!(!addresses.iter().any(|a| a.contains('.') && a.len() > 6 && text.contains(a.as_str())), "{name}: {text}");
            }
        }
        // The same bytes from memory: the same verdict.
        assert_eq!(Database::from_bytes(raw).err().map(|e| e.code), (code != "ok").then_some(code), "{name}");
    }
    // A missing file and a directory: io.
    assert_eq!(Database::open(&tmp.0.join("missing")).unwrap_err().code, "io");
    assert_eq!(Database::open(&tmp.0).unwrap_err().code, "io");
}

/// One record per line of the database, read naively: the reference the binary search is compared with.
fn linear(raw: &[u8], a: IpAddr) -> Option<[u8; 2]> {
    let n4 = u32::from_be_bytes(raw[84..88].try_into().unwrap()) as usize;
    let n6 = u32::from_be_bytes(raw[88..92].try_into().unwrap()) as usize;
    match geoip::normalize(a) {
        IpAddr::V4(x) => (0..n4).map(|i| &raw[96 + i * 10..96 + i * 10 + 10]).find_map(|r| {
            let (f, l) = (u32::from_be_bytes(r[..4].try_into().unwrap()), u32::from_be_bytes(r[4..8].try_into().unwrap()));
            (f <= u32::from(x) && u32::from(x) <= l).then(|| [r[8], r[9]])
        }),
        IpAddr::V6(x) => (0..n6).map(|i| &raw[96 + n4 * 10 + i * 34..96 + n4 * 10 + i * 34 + 34]).find_map(|r| {
            let (f, l) = (u128::from_be_bytes(r[..16].try_into().unwrap()), u128::from_be_bytes(r[16..32].try_into().unwrap()));
            (f <= u128::from(x) && u128::from(x) <= l).then(|| [r[32], r[33]])
        }),
    }
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// Adversarial inputs: 30,000 random mutations of the vectors' databases (bytes changed, inserted, removed, the file
/// cut or extended, header fields rewritten), half of them with the records digest recomputed so the record checks
/// are reached. The reader never panics; whatever it accepts answers every lookup as the linear reference does.
#[test]
fn mutated_databases_never_panic_and_what_is_accepted_answers_like_a_linear_scan() {
    let v = vectors();
    let bases: Vec<Vec<u8>> = v["databases"].as_array().unwrap().iter().map(|d| unhex(d["database"].as_str().unwrap())).collect();
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let (mut accepted, mut codes) = (0u64, std::collections::BTreeMap::<&str, u64>::new());
    for round in 0..30_000u64 {
        let mut m = bases[rng.below(bases.len())].clone();
        for _ in 0..1 + rng.below(3) {
            let i = rng.below(m.len().max(1));
            match rng.below(7) {
                0 if !m.is_empty() => m[i] = rng.next() as u8,
                1 => m.insert(i.min(m.len()), rng.next() as u8),
                2 if !m.is_empty() => _ = m.remove(i),
                3 => m.truncate(rng.below(m.len() + 1)),
                4 => m.extend((0..1 + rng.below(40)).map(|_| rng.next() as u8)),
                5 if m.len() >= 96 => {
                    // A header field: version, flags, release byte, counts.
                    let at = [9, 11, 12 + rng.below(8), 84 + rng.below(8), 92 + rng.below(4)][rng.below(5)];
                    m[at] = rng.next() as u8;
                }
                _ if m.len() > 96 => {
                    let at = 96 + rng.below(m.len() - 96);
                    m[at] = [b'A', b'Z', b'a', 0, 0xff][rng.below(5)];
                }
                _ => {}
            }
        }
        if round % 2 == 0 && m.len() >= 96 {
            let digest = Sha256::digest(&m[96..]);
            m[52..84].copy_from_slice(&digest);
        }
        let raw = m.clone();
        match std::panic::catch_unwind(|| Database::from_bytes(m)).expect("the reader never panics") {
            Err(e) => *codes.entry(e.code).or_default() += 1,
            Ok(db) => {
                accepted += 1;
                for _ in 0..20 {
                    let a = if rng.below(2) == 0 {
                        IpAddr::from(std::net::Ipv4Addr::from(rng.next() as u32))
                    } else {
                        IpAddr::from(std::net::Ipv6Addr::from((u128::from(rng.next()) << 64) | u128::from(rng.next())))
                    };
                    assert_eq!(db.lookup(a), linear(&raw, a), "round {round}");
                }
            }
        }
    }
    println!("GEOIP-FUZZ {}", serde_json::json!({"mutants": 30_000, "accepted": accepted, "refused": codes}));
    assert!(accepted > 0 && codes.contains_key("record") && codes.contains_key("digest") && codes.contains_key("size"));
}

/// The memory bound: a file larger than MAX_BYTES is refused from its size alone (nothing is read), and a database is
/// held in one buffer of its own size.
#[test]
fn memory_is_bounded_by_the_file_size_and_max_bytes() {
    let tmp = Tmp::new("bound");
    let big = tmp.0.join("big.bin");
    let f = std::fs::File::create(&big).unwrap();
    f.set_len(MAX_BYTES + 1).unwrap();
    drop(f);
    let before = CUR.with(Cell::get);
    PEAK.with(|p| p.set(before));
    assert_eq!(Database::open(&big).unwrap_err().code, "size");
    let peak = PEAK.with(Cell::get) - before;
    assert!(peak < 64 << 10, "refused from its size alone, but {peak} bytes were allocated");
    let raw = unhex(vectors()["databases"][1]["database"].as_str().unwrap());
    let path = tmp.file("random.bin", &raw);
    let before = CUR.with(Cell::get);
    PEAK.with(|p| p.set(before));
    let db = Database::open(&path).unwrap();
    let (peak, held) = (PEAK.with(Cell::get) - before, CUR.with(Cell::get) - before);
    assert!(peak as usize <= raw.len() + (64 << 10), "open peaked at {peak} bytes for a {}-byte file", raw.len());
    assert!(held as usize <= raw.len() + 1024, "{held}");
    let before = CUR.with(Cell::get);
    PEAK.with(|p| p.set(before));
    for i in 0..10_000u32 {
        let _ = db.lookup(IpAddr::from(std::net::Ipv4Addr::from(i.wrapping_mul(2_654_435_761))));
    }
    assert_eq!(PEAK.with(Cell::get) - before, 0, "a lookup allocates nothing");
}

/// Revision 5 §2.6 for an observer: at least `geoip.minRelease`, at most two calendar months older than the current
/// UTC month, not later than it.
#[test]
fn the_release_rules_of_revision_5_hold_at_their_month_edges() {
    let db = Database::from_bytes(unhex(vectors()["databases"][0]["database"].as_str().unwrap())).unwrap();
    assert_eq!(db.release(), "2026-11");
    // 2026-11-01T00:00:00Z, 2026-12-31T23:59:59Z, 2027-01-31T23:59:59Z, 2027-02-01T00:00:00Z, 2026-10-31T23:59:59Z.
    let (nov1, dec31, jan31, feb1, oct31) = (1_793_491_200, 1_798_761_599, 1_801_439_999, 1_801_440_000, 1_793_491_199);
    assert_eq!(db.check_release(None, nov1), Ok(()));
    assert_eq!(db.check_release(None, dec31), Ok(()));
    assert_eq!(db.check_release(None, jan31), Ok(()), "two months older: still accepted");
    assert_eq!(db.check_release(None, feb1), Err("db-too-old"));
    assert_eq!(db.check_release(None, oct31), Err("db-future"));
    assert_eq!(db.check_release(Some("2026-11"), nov1), Ok(()));
    assert_eq!(db.check_release(Some("2026-12"), dec31), Err("db-below-min"));
    assert_eq!(db.check_release(Some("2026-1"), nov1), Err("db-format"));
    assert_eq!(db.check_release(Some("2019-12"), nov1), Err("db-format"), "the aggregator's years: 2020 to 2099");
    // A database the builder accepts (20YY) but the aggregator would not (before 2020): db-format, never accepted.
    let v = vectors();
    let mut raw = unhex(v["databases"][0]["database"].as_str().unwrap());
    raw[12..20].copy_from_slice(b"2019-12\0");
    let old = Database::from_bytes(raw).unwrap();
    assert_eq!(old.check_release(None, 1_575_158_400), Err("db-format"), "2019-12-01: a 2019 release is never attested");
}

/// Codex review (PR #133): the path is replaced again and again, atomically, by a FIFO (no writer) or a valid
/// database while it is opened, so a FIFO lands after the path check as well. Every open returns promptly: a FIFO is
/// refused (`io`, not a regular file), never blocked on or read, and a database opens.
#[cfg(unix)]
#[test]
fn a_fifo_swapped_in_while_the_database_is_opened_never_blocks_it() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    let tmp = Tmp::new("fifo-race");
    let raw = unhex(vectors()["databases"][0]["database"].as_str().unwrap());
    let path = tmp.0.join("geoip-country.bin");
    std::fs::write(&path, &raw).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let swapper = {
        let (dir, path, stop) = (tmp.0.clone(), path.clone(), stop.clone());
        std::thread::spawn(move || {
            let (fifo, regular) = (dir.join("next.fifo"), dir.join("next.bin"));
            let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
            let mut swaps = 0u64;
            while !stop.load(Ordering::SeqCst) {
                // SAFETY: a NUL-terminated path that outlives the call.
                assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0, "{}", std::io::Error::last_os_error());
                std::fs::rename(&fifo, &path).unwrap();
                std::fs::write(&regular, &raw).unwrap();
                std::fs::rename(&regular, &path).unwrap();
                swaps += 1;
            }
            swaps
        })
    };
    let (mut ok, mut fifo) = (0u64, 0u64);
    for _ in 0..3000 {
        let (tx, rx) = std::sync::mpsc::channel();
        let p = path.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Database::open(&p).map(|_| ()).map_err(|e| (e.code, e.detail)));
        });
        match rx.recv_timeout(std::time::Duration::from_secs(10)).expect("an open never blocks") {
            Ok(()) => ok += 1,
            Err(("io", d)) if d.contains("not a regular file") => fifo += 1,
            Err(e) => panic!("{e:?}"),
        }
    }
    stop.store(true, Ordering::SeqCst);
    let swaps = swapper.join().unwrap();
    println!("GEOIP-FIFO-RACE {}", serde_json::json!({"opens": 3000, "opened": ok, "fifoRefused": fifo, "swaps": swaps}));
    assert!(ok > 0 && fifo > 0, "both cases were met: {ok} opened, {fifo} refused");
}

/// Only a regular file is opened, and no more than its checked size is read (review): a device or a directory is
/// refused before anything is read.
#[test]
fn only_regular_files_are_opened_and_never_read_past_their_checked_size() {
    let tmp = Tmp::new("special");
    assert_eq!(Database::open(&tmp.0).unwrap_err().code, "io", "a directory");
    #[cfg(unix)]
    {
        let before = CUR.with(Cell::get);
        PEAK.with(|p| p.set(before));
        let e = Database::open(std::path::Path::new("/dev/zero")).unwrap_err();
        assert_eq!((e.code, e.detail.contains("not a regular file")), ("io", true), "{e}");
        assert!(PEAK.with(Cell::get) - before < 64 << 10, "nothing read from a device");
    }
}

/// Nothing in the reader's output carries an address: its `Debug` form is the release and the counts.
#[test]
fn the_debug_form_names_no_address() {
    let db = Database::from_bytes(unhex(vectors()["databases"][0]["database"].as_str().unwrap())).unwrap();
    assert_eq!(format!("{db:?}"), "Database { release: \"2026-11\", ipv4Ranges: 11, ipv6Ranges: 5 }");
    fn shared<T: Send + Sync>(_: &T) {}
    shared(&db);
}

/// Cost at a DB-IP Lite size (300,000 IPv4 and 350,000 IPv6 ranges, about 14.9 MB): opening (read, SHA-256, every
/// record checked) and lookups. Printed; the bounds only catch a gross regression.
#[test]
fn opening_and_lookups_cost_little_at_a_db_ip_lite_size() {
    let (n4, n6) = (300_000u32, 350_000u32);
    let mut body = Vec::with_capacity(n4 as usize * 10 + n6 as usize * 34);
    let countries = [*b"DE", *b"US", *b"JP", *b"BR", *b"FR"];
    for i in 0..n4 {
        let first = i * 14_000;
        body.extend_from_slice(&first.to_be_bytes());
        body.extend_from_slice(&(first + 9_999).to_be_bytes());
        body.extend_from_slice(&countries[i as usize % 5]);
    }
    for i in 0..u128::from(n6) {
        let first = (0x2000u128 << 112) + i * (1 << 100);
        body.extend_from_slice(&first.to_be_bytes());
        body.extend_from_slice(&(first + (1 << 99)).to_be_bytes());
        body.extend_from_slice(&countries[i as usize % 5]);
    }
    let mut raw = Vec::with_capacity(96 + body.len());
    raw.extend_from_slice(b"POCOLGEO\x00\x01\x00\x002026-11\x00");
    raw.extend_from_slice(&[0x11; 32]);
    raw.extend_from_slice(&Sha256::digest(&body));
    raw.extend_from_slice(&n4.to_be_bytes());
    raw.extend_from_slice(&n6.to_be_bytes());
    raw.extend_from_slice(&[0; 4]);
    raw.extend_from_slice(&body);
    let tmp = Tmp::new("cost");
    let path = tmp.file("dbip-size.bin", &raw);
    let before = CUR.with(Cell::get);
    PEAK.with(|p| p.set(before));
    let t = Instant::now();
    let db = Database::open(&path).unwrap();
    let open_ms = t.elapsed().as_secs_f64() * 1000.0;
    let open_peak = PEAK.with(Cell::get) - before;
    assert!(open_peak as usize <= raw.len() + (64 << 10), "{open_peak}");
    let mut rng = Rng(7);
    let queries: Vec<IpAddr> = (0..1_000_000)
        .map(|i| {
            if i % 2 == 0 {
                IpAddr::from(std::net::Ipv4Addr::from(rng.next() as u32))
            } else {
                IpAddr::from(std::net::Ipv6Addr::from((0x2000u128 << 112) | (u128::from(rng.next()) << 60)))
            }
        })
        .collect();
    let t = Instant::now();
    let found = queries.iter().filter(|a| db.lookup(**a).is_some()).count();
    let lookup_ns = t.elapsed().as_nanos() as f64 / queries.len() as f64;
    println!(
        "GEOIP-PERF {}",
        serde_json::json!({"bytes": db.bytes(), "ipv4Ranges": n4, "ipv6Ranges": n6, "openMs": open_ms, "lookups": queries.len(),
            "found": found, "nsPerLookup": lookup_ns, "openPeakHeapBytes": open_peak})
    );
    assert!(found > 0);
    assert!(open_ms < 10_000.0, "{open_ms}");
    assert!(lookup_ns < 20_000.0, "{lookup_ns}");
}
