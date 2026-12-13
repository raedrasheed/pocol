//! PR B5: observer mode (`pocold::node::observer`, VA-SPEC §8.10–§8.12, §8.21) on an in-process devnet node with the
//! B3 beacon reader: a miner checking in end to end over TCP (Challenge checked as a miner checks it, Presence,
//! Result and ticket), attestations batched by `pocol_presence` with the acknowledgement rules of D2 and verified by
//! `pocol_presenceVerify` (D3), replay, relay and impersonation, revocation races, the GeoIP manager (provenance,
//! stale and replaced databases, D5 and D6), the notice archive (D7), admission under floods (places, groups, budget,
//! tickets), privacy, restarts and isolation, with measurements of CPU, memory, threads, fairness and latency.
//! Test keys only (the B1 vectors' public labels).
#![cfg(unix)]
#[path = "support/members.rs"]
mod members_sweep;
#[path = "support/ten_thousand.rs"]
mod ten_thousand;

use pocol_lp4_execution::devnet::{self, DevnetConfig};
use pocol_lp4_execution::txsign::{Key, Tx};
use pocold::chain::{Chain, Spec};
use pocold::node::beacon::{self, Settings as BeaconSettings};
use pocold::node::observer::{self, wire, wire::Msg, Settings, Tune};
use pocold::node::presence::config::{self, Roots};
use pocold::node::presence::json::{self, cjson, hex, Json};
use pocold::node::presence::store::Compiled;
use pocold::node::{Config, Limits, Node};
use pocold::types::Block;
use revm::primitives::{Address, B256, U256};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::os::unix::io::FromRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------------------------------------------
// A13 measurement: a process-wide allocation counter (the observer's threads allocate, not the test's).
// ---------------------------------------------------------------------------------------------------------------

struct Counting;
static CUR: AtomicI64 = AtomicI64::new(0);
static PEAK: AtomicI64 = AtomicI64::new(0);
fn track(d: i64) {
    let c = CUR.fetch_add(d, Ordering::Relaxed) + d;
    PEAK.fetch_max(c, Ordering::Relaxed);
}
unsafe impl std::alloc::GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: std::alloc::Layout) -> *mut u8 {
        track(l.size() as i64);
        std::alloc::System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: std::alloc::Layout) {
        track(-(l.size() as i64));
        std::alloc::System.dealloc(p, l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: std::alloc::Layout, n: usize) -> *mut u8 {
        track(n as i64 - l.size() as i64);
        std::alloc::System.realloc(p, l, n)
    }
}
#[global_allocator]
static A: Counting = Counting;

// ---------------------------------------------------------------------------------------------------------------
// Documents signed with the vectors' public test keys, for this devnet.
// ---------------------------------------------------------------------------------------------------------------

const FILE: &str = include_str!("data/presence-vectors.json");
const CHAIN: u64 = 777_962;
const DAY: u64 = 86_400;
const ROOTS: [&str; 3] = ["root-a", "root-b", "root-c"];
const SIGNERS: [&str; 2] = ["root-a", "root-b"];
const MINER: &str = "observed";

fn h32(s: &str) -> [u8; 32] {
    json::unhex_exact::<32>(s).unwrap()
}
fn a20(s: &str) -> [u8; 20] {
    json::unhex_exact::<20>(s).unwrap()
}
fn set(v: &mut Json, k: &str, x: Json) {
    if let Json::Obj(m) = v {
        m.insert(k.to_string(), x);
    }
}
fn now() -> u64 {
    pocold::node::now_s()
}

struct Docs {
    keys: BTreeMap<String, ([u8; 32], [u8; 20])>,
    base: Json,
    genesis: [u8; 32],
}

impl Docs {
    fn new(genesis: [u8; 32]) -> Docs {
        let v: Value = serde_json::from_str(FILE).unwrap();
        let keys = v["keys"]
            .as_array()
            .unwrap()
            .iter()
            .map(|k| (k["name"].as_str().unwrap().to_string(), (h32(k["secret"].as_str().unwrap()), a20(k["address"].as_str().unwrap()))))
            .collect();
        let valid = v["configs"].as_array().unwrap().iter().find(|e| e["name"] == "valid").unwrap();
        let (body, _) = json::parse_envelope(valid["document"].as_str().unwrap().as_bytes()).unwrap();
        let mut base = json::parse(&body).unwrap();
        let t = now();
        set(&mut base, "chainId", Json::Int(CHAIN));
        set(&mut base, "genesisHash", Json::Str(hex(&genesis)));
        set(&mut base, "issuedAt", Json::Int(t - DAY));
        set(&mut base, "notAfter", Json::Int(t + 150 * DAY));
        // Six months back as the minimum release (the base's 2026-11 may be long ago when this runs; a database three
        // months old is then refused as db-too-old, not as below the minimum).
        let month = month_back(t, 6);
        set(&mut base, "geoip", Json::Obj([("minRelease".to_string(), Json::Str(month))].into()));
        Docs { keys, base, genesis }
    }
    fn key(&self, n: &str) -> Key {
        Key::from_secret(&self.keys[n].0).unwrap()
    }
    fn addr(&self, n: &str) -> [u8; 20] {
        self.keys[n].1
    }
    fn roots(&self) -> Roots {
        let mut keys: Vec<_> = ROOTS.iter().map(|n| self.addr(n)).collect();
        keys.sort();
        Roots { keys, threshold: 2 }
    }
    fn envelope(&self, tag: &str, body: &Json) -> Vec<u8> {
        let raw = cjson(body).unwrap();
        let d = config::digest(tag, &raw);
        let mut sigs: Vec<_> = SIGNERS.iter().map(|n| (self.keys[*n].1, self.key(n).sign_hash(&B256::from(d)))).collect();
        sigs.sort();
        json::envelope_bytes(&raw, &sigs)
    }
    fn config(&self, sequence: u64) -> Vec<u8> {
        let mut b = self.base.clone();
        set(&mut b, "sequence", Json::Int(sequence));
        self.envelope(config::TAG_CONFIG, &b)
    }
    fn notice(&self, key: [u8; 20]) -> Vec<u8> {
        let v = Json::Obj(
            [
                ("chainId".to_string(), Json::Int(CHAIN)),
                ("genesisHash".to_string(), Json::Str(hex(&self.genesis))),
                ("key".to_string(), Json::Str(hex(&key))),
                ("rootEpoch".to_string(), Json::Int(1)),
                ("rootSetHash".to_string(), Json::Str(hex(&self.roots().hash()))),
                ("schema".to_string(), Json::Str(config::SCHEMA_REVOCATION.into())),
            ]
            .into(),
        );
        self.envelope(config::TAG_REVOCATION, &v)
    }
    fn entry(&self) -> config::Observer {
        config::check_structure(&self.base).unwrap().observers[0].clone()
    }
}

fn month_text(t: u64) -> String {
    let m = pocold::node::geoip::utc_month_index(t);
    format!("{}-{:02}", m / 12, m % 12 + 1)
}
fn month_back(t: u64, back: u64) -> String {
    let m = pocold::node::geoip::utc_month_index(t) - back;
    format!("{}-{:02}", m / 12, m % 12 + 1)
}

// ---------------------------------------------------------------------------------------------------------------
// GeoIP databases (POCOLGEO, B4).
// ---------------------------------------------------------------------------------------------------------------

/// 1.1.1.0/24 AU, 8.8.8.0/24 US, 2001:4860::/32 US; `filler` pads to a size (more AU ranges above 100.0.0.0).
fn geodb(release: &str, filler: u32) -> Vec<u8> {
    geodb_v6(release, filler, *b"US")
}
fn geodb_v6(release: &str, filler: u32, v6: [u8; 2]) -> Vec<u8> {
    let mut v4: Vec<(u32, u32, [u8; 2])> = vec![(0x0101_0100, 0x0101_01ff, *b"AU"), (0x0808_0800, 0x0808_08ff, *b"US")];
    for i in 0..filler {
        let f = 0x6400_0000 + i * 16;
        v4.push((f, f + 15, *b"AU"));
    }
    let mut body = Vec::new();
    for (f, l, c) in &v4 {
        body.extend_from_slice(&f.to_be_bytes());
        body.extend_from_slice(&l.to_be_bytes());
        body.extend_from_slice(c);
    }
    let f6: u128 = 0x2001_4860u128 << 96;
    body.extend_from_slice(&f6.to_be_bytes());
    body.extend_from_slice(&(f6 | ((1u128 << 96) - 1)).to_be_bytes());
    body.extend_from_slice(&v6);
    let mut raw = Vec::new();
    raw.extend_from_slice(b"POCOLGEO\x00\x01\x00\x00");
    raw.extend_from_slice(release.as_bytes());
    raw.push(0);
    raw.extend_from_slice(&[0x5a; 32]);
    raw.extend_from_slice(&Sha256::digest(&body));
    raw.extend_from_slice(&(v4.len() as u32).to_be_bytes());
    raw.extend_from_slice(&1u32.to_be_bytes());
    raw.extend_from_slice(&[0; 4]);
    raw.extend_from_slice(&body);
    raw
}

/// Replaces `path` atomically (a new inode) with `raw` at `mode`.
fn publish(path: &Path, raw: &[u8], mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let tmp = path.with_extension("new");
    std::fs::write(&tmp, raw).unwrap();
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode)).unwrap();
    std::fs::rename(&tmp, path).unwrap();
}

// ---------------------------------------------------------------------------------------------------------------
// The devnet, a branch built on a bare chain, and the node under test.
// ---------------------------------------------------------------------------------------------------------------

fn devnet_cfg() -> DevnetConfig {
    members_sweep::oracle();
    let mut c = DevnetConfig::new(CHAIN, now() - 60, &[MINER]);
    c.nonce_mode = 1;
    c.hash_rate = 16;
    c.c = 8;
    c.d_att = 91;
    c.r_max = 1;
    c
}
fn spec_of(c: &DevnetConfig) -> Spec {
    Spec::new(devnet::build(c).unwrap().admit(&pocold::single_host_local()).unwrap().0)
}

struct Branch {
    chain: Chain,
    nonce: u64,
    ts: u64,
    /// The members' labels (any of them may be drawn as proposer).
    labels: Vec<String>,
}

impl Branch {
    fn new(c: &DevnetConfig) -> Branch {
        Branch { chain: Chain::new(spec_of(c)), nonce: 0, ts: c.g_ts, labels: c.miners.clone() }
    }
    fn beacon(&mut self, kind: u8, doc: &[u8]) -> Vec<u8> {
        let data = config::beacon_calldata(kind, doc);
        let head = self.chain.full_entry(&self.chain.head).unwrap();
        let base = self.chain.child_ctx(&head, 0).unwrap().base_fee;
        let tx = Tx {
            chain_id: CHAIN,
            nonce: self.nonce,
            max_priority: U256::from(7),
            max_fee: base * U256::from(2) + U256::from(7),
            gas: config::intrinsic_gas(&data),
            to: Some(Address::from(*beacon::address())),
            value: U256::ZERO,
            data: data.into(),
        }
        .sign_1559(&devnet::account_key("alice"));
        self.nonce += 1;
        tx
    }
    /// A block as recent as the signed proposer's window allows (parent + 1 ..= parent + d_att): a few seconds old
    /// when the branch is current, so the head is a fresh anchor.
    fn extend(&mut self, txs: Vec<Vec<u8>>) -> Block {
        let labels = self.labels.clone();
        let refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
        self.extend_by(txs, &refs)
    }
    /// `extend`, proposed by whichever of `labels` is drawn.
    fn extend_by(&mut self, txs: Vec<Vec<u8>>, labels: &[&str]) -> Block {
        use pocold::types::*;
        while self.ts + 2 > now() {
            std::thread::sleep(Duration::from_millis(100));
        }
        self.ts = (self.ts + 90).min(now() - 1);
        let p = self.chain.full_entry(&self.chain.head).unwrap();
        let body = Body { txs, evidence: vec![] };
        let (key, (mut h, _, ctx)) = labels
            .iter()
            .map(|l| devnet::miner_identity(l).key)
            .find_map(|k| self.chain.build_signed(&p, &k, self.ts, body.clone(), vec![]).ok().map(|r| (k, r)))
            .expect("a drawn proposer");
        let tid = template_id(&h.ut_raw);
        let (lo, hi) = pocold::chain::assignment_range(&ctx, key.address()).unwrap();
        for nonce in lo..=hi.min(lo.saturating_add(1_000_000)) {
            if le_target(&pow_hash(&tid, nonce), &ctx.target) {
                h.nonce = nonce;
                reseal(&mut h);
                h.winner_sig = key.sign_hash(&B256::from(pocold::hashes::win_msg(&tid, nonce, &share_root(&h))));
                reseal(&mut h);
                let b = Block { header: h, body };
                let (e, _) = self.chain.validate(&b, None, 0).unwrap();
                self.chain.insert(e);
                return b;
            }
        }
        panic!("no solution");
    }
}

struct Dirs(PathBuf);
impl Dirs {
    fn new(tag: &str) -> Dirs {
        let d = std::env::temp_dir().join(format!("pocol-observer-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("home")).unwrap();
        std::fs::create_dir_all(d.join("geo")).unwrap();
        use std::os::unix::fs::PermissionsExt;
        for p in [d.clone(), d.join("home"), d.join("geo")] {
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        Dirs(d)
    }
    fn home(&self) -> PathBuf {
        self.0.join("home")
    }
    fn geo(&self) -> PathBuf {
        self.0.join("geo").join("country.bin")
    }
}
impl Drop for Dirs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The tests run one at a time: the measurements count the observer's threads in the process, and each node's
/// listener and timings are clearer alone.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

struct World {
    c: DevnetConfig,
    dirs: Dirs,
    d: Docs,
    br: Branch,
    n: Node,
    compiled: Compiled,
    port: u16,
    x: [u8; 18],
    miner: Key,
    obs_key: Key,
    tune: Tune,
    _serial: Option<std::sync::MutexGuard<'static, ()>>,
}

fn settings(w_port: u16, d: &Docs, dirs: &Dirs, c: &DevnetConfig, genesis: [u8; 32], tune: Tune) -> Settings {
    settings_as(w_port, d, dirs, c, genesis, tune, "obs-1-active")
}
/// `settings` with the observer key `key` (a test key name of the vectors).
fn settings_as(w_port: u16, d: &Docs, dirs: &Dirs, c: &DevnetConfig, genesis: [u8; 32], tune: Tune, key: &str) -> Settings {
    let a: SocketAddr = format!("127.0.0.1:{w_port}").parse().unwrap();
    let _ = c;
    Settings {
        home: dirs.home(),
        key: std::sync::Arc::new(d.key(key)),
        id: "obs-1".into(),
        listen: a,
        public: vec![a],
        geoip: dirs.geo(),
        chain_id: CHAIN,
        genesis_hash: genesis,
        tune,
    }
}

fn open_node(c: &DevnetConfig, dirs: &Dirs, compiled: &Compiled, obs: Option<Settings>, work: Option<SocketAddr>) -> Node {
    open_node_rpc(c, dirs, compiled, obs, work, None)
}
fn open_node_rpc(c: &DevnetConfig, dirs: &Dirs, compiled: &Compiled, obs: Option<Settings>, work: Option<SocketAddr>, rpc: Option<SocketAddr>) -> Node {
    let cfg = Config {
        dir: dirs.0.join("data"),
        name: "observer-test".into(),
        miner: None,
        listen: None,
        rpc,
        peers: vec![],
        stop_at: None,
        log: false,
        limits: Limits {
            r_keep: 8,
            side_cap: 8,
            history_window: Some(2),
            slim_depth: Some(4),
            beacon: Some(BeaconSettings { home: dirs.home(), compiled: compiled.clone(), start_height: 1 }),
            observer: obs,
            work_rpc: work,
            ..Default::default()
        },
    };
    Node::open(cfg, spec_of(c)).unwrap()
}

/// Serves the beacon reader until `want` holds of its view.
fn settle(n: &mut Node, want: impl Fn(&beacon::View) -> bool) {
    let by = Instant::now() + Duration::from_secs(60);
    loop {
        n.handle_queued();
        if n.beacon().unwrap().view().is_some_and(|v| want(&v)) && n.beacon().unwrap().at_head() {
            return;
        }
        assert!(Instant::now() < by, "the reader did not settle: {}", n.beacon().unwrap().status());
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn obs_status(n: &Node) -> Value {
    n.observer().unwrap().status()
}

/// Waits (serving the node) until the observer's status satisfies `want`.
fn wait_status(n: &mut Node, what: &str, want: impl Fn(&Value) -> bool) -> Value {
    let by = Instant::now() + Duration::from_secs(30);
    loop {
        n.handle_queued();
        let s = obs_status(n);
        if want(&s) {
            return s;
        }
        assert!(Instant::now() < by, "{what}: {s}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A node with an adopted configuration (sequence 12 through the beacon, the hold ended by a round), a fresh head,
/// an eligible current-month GeoIP database and the observer listening.
fn world(tag: &str, edit: impl FnOnce(&mut Tune), db: bool) -> World {
    world_with(tag, edit, db, None, None)
}
fn world_with(tag: &str, edit: impl FnOnce(&mut Tune), db: bool, work: Option<SocketAddr>, rpc: Option<SocketAddr>) -> World {
    world_of(tag, devnet_cfg, edit, db, work, rpc)
}
/// The devnet with `n` members (MINER and `m0` ..), every one eligible.
fn devnet_members(n: usize) -> DevnetConfig {
    let mut c = devnet_cfg();
    c.miners = std::iter::once(MINER.to_string()).chain((0..n - 1).map(|i| format!("m{i}"))).collect();
    c.m_max = n as u16;
    c
}
/// `cfg` is called once the serial lock is held (the genesis time is taken then, so the first blocks are fresh).
fn world_of(tag: &str, cfg: impl FnOnce() -> DevnetConfig, edit: impl FnOnce(&mut Tune), db: bool, work: Option<SocketAddr>, rpc: Option<SocketAddr>) -> World {
    let guard = serial();
    let c = cfg();
    let spec = spec_of(&c);
    let genesis = spec.genesis_hash();
    let d = Docs::new(genesis);
    let dirs = Dirs::new(tag);
    if db {
        publish(&dirs.geo(), &geodb(&month_text(now()), 0), 0o644);
    }
    let compiled = Compiled::new(CHAIN, genesis, 1, d.roots(), Some(&d.config(11))).unwrap();
    let port = free_port();
    // No record gap and no ticket gap by default (these tests check one record in again and again); their own tests
    // set them.
    let mut tune = Tune { allow_local: true, reload: Duration::from_millis(200), record_gap: 0, ticket_gap: 0, ..Default::default() };
    edit(&mut tune);
    let s = settings(port, &d, &dirs, &c, genesis, tune.clone());
    let mut n = open_node_rpc(&c, &dirs, &compiled, Some(s), work, rpc);
    let mut br = Branch::new(&c);
    let call = br.beacon(config::KIND_CONFIG, &d.config(12));
    let b = br.extend(vec![call]);
    n.import(b, None).unwrap();
    settle(&mut n, |_| true);
    n.beacon().unwrap().round_succeeded();
    settle(&mut n, |v| v.adopted.as_ref().is_some_and(|a| a.sequence == 12));
    let b = br.extend(vec![]);
    n.import(b, None).unwrap();
    let x = wire::x_bytes(&format!("127.0.0.1:{port}").parse().unwrap());
    let miner = devnet::miner_identity(MINER).key;
    let obs_key = d.key("obs-1-active");
    let mut w = World { c, dirs, d, br, n, compiled, port, x, miner, obs_key, tune, _serial: Some(guard) };
    wait_status(&mut w.n, "listening", |s| s["state"] == "listening" && s["keyRole"] == "active");
    if db {
        wait_status(&mut w.n, "eligible database", |s| s["geoip"]["state"] == "eligible");
    }
    w
}

/// Stops the node, runs `edit` on the directories, and opens it again on a new check-in port (same branch, keys and
/// knobs); the beacon state is settled, the observer's own state is not waited for.
fn restart(w: World, edit: impl FnOnce(&Dirs)) -> World {
    restart_with(w, edit, true)
}
fn restart_with(w: World, edit: impl FnOnce(&Dirs), settle_beacon: bool) -> World {
    restart_as(w, "obs-1-active", edit, settle_beacon)
}
/// `restart_with`, the observer now configured with the key `key` (a key rotation on the observer's side).
fn restart_as(w: World, key: &str, edit: impl FnOnce(&Dirs), settle_beacon: bool) -> World {
    let World { c, dirs, d, br, n, compiled, miner, obs_key, tune, _serial, .. } = w;
    drop(n);
    edit(&dirs);
    let port = free_port();
    let s = settings_as(port, &d, &dirs, &c, d.genesis, tune.clone(), key);
    let mut n = open_node(&c, &dirs, &compiled, Some(s), None);
    if settle_beacon {
        settle(&mut n, |v| v.sequence >= 12);
    }
    let x = wire::x_bytes(&format!("127.0.0.1:{port}").parse().unwrap());
    World { c, dirs, d, br, n, compiled, port, x, miner, obs_key, tune, _serial }
}

impl World {
    /// A fresh head (the anchor must be younger than about 238 s): blocks until the head is at most 30 s old.
    fn tick(&mut self) {
        loop {
            let b = self.br.extend(vec![]);
            self.n.import(b, None).unwrap();
            if self.br.ts + 30 >= now() {
                return;
            }
        }
    }
    fn rpc(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
        observer::rpc(&self.n.observer().unwrap().handle(), method, &params)
    }
    fn poll(&self, ack: Option<u64>) -> Value {
        self.rpc("pocol_presence", ack.map_or(json!({}), |a| json!({ "ackThrough": a }))).unwrap()
    }
    fn verify(&self, batch: &str, last: Option<u64>, accepted: &[String]) -> Value {
        self.rpc("pocol_presenceVerify", json!({"batch":batch,"lastBatchSeq":last,"acceptedSNonces":accepted})).unwrap()
    }
    fn import_notice(&mut self, key: [u8; 20]) {
        let call = self.br.beacon(config::KIND_REVOCATION, &self.d.notice(key));
        let b = self.br.extend(vec![call]);
        self.n.import(b, None).unwrap();
        settle(&mut self.n, |v| v.revoked.contains_key(&key));
    }
}

// ---------------------------------------------------------------------------------------------------------------
// A miner client (what B6 will do), over TCP.
// ---------------------------------------------------------------------------------------------------------------

/// A connection from `from` (any 127.x.y.z, so tests reach several source groups) to the observer.
fn dial(port: u16, from: Option<Ipv4Addr>) -> TcpStream {
    let s = match from {
        None => TcpStream::connect(("127.0.0.1", port)).unwrap(),
        Some(ip) => unsafe {
            let fd = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
            assert!(fd >= 0);
            let mut a: libc::sockaddr_in = std::mem::zeroed();
            a.sin_family = libc::AF_INET as libc::sa_family_t;
            a.sin_addr.s_addr = u32::from_ne_bytes(ip.octets());
            assert_eq!(libc::bind(fd, &a as *const _ as *const libc::sockaddr, std::mem::size_of::<libc::sockaddr_in>() as u32), 0, "bind {ip}");
            a.sin_port = port.to_be();
            a.sin_addr.s_addr = u32::from_ne_bytes([127, 0, 0, 1]);
            assert_eq!(libc::connect(fd, &a as *const _ as *const libc::sockaddr, std::mem::size_of::<libc::sockaddr_in>() as u32), 0, "connect");
            TcpStream::from_raw_fd(fd)
        },
    };
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.set_nodelay(true).unwrap();
    s
}

/// The flood clients' dial (2026-12-13, CI job 151044959269): as `dial` from `from`, but the connect gives up at
/// `deadline` (None) instead of blocking through the kernel's whole SYN retry schedule. On that runner netfilter's
/// connection-tracking table (262,144 entries, each closed connection held 120 s) filled after about 300,000 of the
/// flood's connections and dropped every further SYN below TCP (no ListenDrops): each client's blocking connect then
/// took 67-134 s, after the 20 s phase, so the flood offered nothing from its 8th second and the rate assertion
/// measured the missing demand, not the server. With a deadline at the phase's end no client outlives its phase, and
/// a connect that reaches it is counted (`Flood::stalled`).
fn dial_by(port: u16, from: Ipv4Addr, deadline: Instant) -> Option<TcpStream> {
    use std::os::unix::io::{AsRawFd, FromRawFd};
    // SAFETY: a fresh socket owned by `s` (closed on drop); `a` is a valid sockaddr_in for both calls.
    let s = unsafe {
        let fd = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
        assert!(fd >= 0);
        TcpStream::from_raw_fd(fd)
    };
    let fd = s.as_raw_fd();
    let mut a: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    a.sin_family = libc::AF_INET as libc::sa_family_t;
    a.sin_addr.s_addr = u32::from_ne_bytes(from.octets());
    let len = std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t;
    assert_eq!(unsafe { libc::bind(fd, &a as *const _ as *const libc::sockaddr, len) }, 0, "bind {from}");
    s.set_nonblocking(true).unwrap();
    a.sin_port = port.to_be();
    a.sin_addr.s_addr = u32::from_ne_bytes([127, 0, 0, 1]);
    if unsafe { libc::connect(fd, &a as *const _ as *const libc::sockaddr, len) } != 0 {
        let e = std::io::Error::last_os_error();
        assert_eq!(e.raw_os_error(), Some(libc::EINPROGRESS), "connect: {e}");
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            let mut p = libc::pollfd { fd, events: libc::POLLOUT, revents: 0 };
            // SAFETY: one valid pollfd.
            let n = unsafe { libc::poll(&mut p, 1, left.as_millis().clamp(1, 60_000) as libc::c_int) };
            if n > 0 {
                break;
            }
            assert!(n == 0 || std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted, "poll: {}", std::io::Error::last_os_error());
        }
        assert_eq!(s.take_error().unwrap().map(|e| e.to_string()), None, "connect");
    }
    s.set_nonblocking(false).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.set_nodelay(true).unwrap();
    Some(s)
}

/// The first second in `from..to` in which the flood offered no Hello (None: demand in every second). The sustained
/// rate is a measurement of the server only while the clients offer Hellos every second.
fn first_silent_second(offered: &[u64], from: usize, to: usize) -> Option<usize> {
    (from..to.min(offered.len())).find(|&i| offered[i] == 0)
}

/// Netfilter connection tracking (Linux; None without it): entries, the table's limit, and drops, early drops and
/// failed inserts summed over CPUs (/proc/net/stat/nf_conntrack, hexadecimal columns).
fn conntrack() -> Option<(u64, u64, u64, u64, u64)> {
    let read = |f: &str| std::fs::read_to_string(f).ok()?.trim().parse::<u64>().ok();
    let (count, max) = (read("/proc/sys/net/netfilter/nf_conntrack_count")?, read("/proc/sys/net/netfilter/nf_conntrack_max")?);
    let (mut drop, mut early, mut failed) = (0, 0, 0);
    if let Ok(t) = std::fs::read_to_string("/proc/net/stat/nf_conntrack") {
        let mut lines = t.lines();
        let head: Vec<&str> = lines.next().unwrap_or("").split_whitespace().collect();
        let col = |name: &str| head.iter().position(|h| *h == name);
        for l in lines {
            let v: Vec<u64> = l.split_whitespace().map(|x| u64::from_str_radix(x, 16).unwrap_or(0)).collect();
            let at = |c: Option<usize>| c.and_then(|i| v.get(i)).copied().unwrap_or(0);
            drop += at(col("drop"));
            early += at(col("early_drop"));
            failed += at(col("insert_failed"));
        }
    }
    Some((count, max, drop, early, failed))
}

fn send(s: &mut TcpStream, m: &Msg) {
    s.write_all(&wire::encode(m)).unwrap();
}

/// The next frame, decoded (any type); Err("closed") at EOF.
fn recv(s: &mut TcpStream) -> Result<Msg, String> {
    let mut len = [0u8; 4];
    match s.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof || e.kind() == std::io::ErrorKind::ConnectionReset => return Err("closed".into()),
        Err(e) => return Err(e.to_string()),
    }
    let n = u32::from_be_bytes(len) as usize;
    let mut f = len.to_vec();
    f.resize(4 + n, 0);
    s.read_exact(&mut f[4..]).map_err(|e| e.to_string())?;
    // A Config frame may be longer than the 512-byte bound of the other messages (the miner expects it after
    // GetConfig).
    let expect: &[u64] = if n > wire::MAX_FRAME_MESSAGE { &[wire::MSG_CONFIG] } else { &[1, 2, 3, 4, 5, 6] };
    wire::decode(&f, expect).map_err(|e| e.to_string())
}

fn hello(s: &mut TcpStream, x: [u8; 18], ticket: Vec<u8>) -> [u8; 32] {
    let mut c_nonce = [0u8; 32];
    getrandom::getrandom(&mut c_nonce).unwrap();
    send(s, &Msg::Hello { c_nonce, x, ticket });
    c_nonce
}

fn presence_sig(miner: &Key, c: &wire::Challenge) -> [u8; 65] {
    miner.sign_hash(&B256::from(wire::presence_digest(c.chain_id, &c.genesis_hash, &c.digest(), &miner.address().0 .0)))
}

/// One check-in as a miner does it: Hello, the Challenge checked under the entry (§8.11), Presence. Returns the
/// Challenge and the observer's Result (status, ticket).
fn checkin(w: &World, from: Option<Ipv4Addr>, ticket: Vec<u8>) -> Result<(wire::Challenge, u64, Vec<u8>), String> {
    let mut s = dial(w.port, from);
    let c_nonce = hello(&mut s, w.x, ticket);
    let c = match recv(&mut s)? {
        Msg::Challenge(c) => *c,
        Msg::Result { status, .. } => return Err(format!("result {status}")),
        m => return Err(format!("{m:?}")),
    };
    let entry = w.d.entry();
    let view = w.n.beacon().unwrap().view().unwrap();
    let revoked = |k: &[u8; 20]| view.revoked.contains_key(k);
    let mc = wire::MinerContext { chain_id: CHAIN, genesis_hash: w.d.genesis, entry: &entry, revoked: &revoked, now: now(), c_nonce, x: w.x, accept_standby: false, skip_window: false };
    wire::miner_check_challenge(&c, &mc).map_err(|e| format!("miner check: {e}"))?;
    send(&mut s, &Msg::Presence { record: w.miner.address().0 .0, sig: presence_sig(&w.miner, &c) });
    match recv(&mut s)? {
        Msg::Result { status, ticket, .. } => Ok((c, status, ticket)),
        m => Err(format!("{m:?}")),
    }
}

/// The batch handed out now (hex), polling until one is outstanding.
fn batch_of(w: &World, ack: Option<u64>) -> Value {
    w.poll(ack)
}

fn no_ip_text(v: &str) {
    for ip in ["127.1.0.1", "8.8.8.8", "7f010001", "08080808"] {
        assert!(!v.contains(ip), "{ip} leaked: {}", &v[..v.len().min(400)]);
    }
}

// ---------------------------------------------------------------------------------------------------------------
// End to end.
// ---------------------------------------------------------------------------------------------------------------

/// A miner checks in over TCP (its Challenge passes the miner's checks of §8.11), gets Result 0 and a 56-byte ticket,
/// and checks in again with it (honoured); `pocol_presence` hands out one batch whose batchSeq was persisted first;
/// `pocol_presenceVerify` accepts it (`located`, the country from `locate`); the acknowledgement rules of D2 hold
/// (never above what was handed out, idempotent, deletion), and D3's replay and duplicate rules come from the caller's
/// state. No address appears in status, batches, verify answers or the observer's files.
#[test]
fn a_miner_checks_in_end_to_end_and_its_batch_verifies() {
    let mut w = world("e2e", |t| t.test_source = Some("8.8.8.8".parse().unwrap()), true);
    let s = obs_status(&w.n);
    assert!(s["head"]["eligibleRecords"].as_u64().unwrap() >= 1, "{s}");
    // The miner's real source is 127.1.0.1; `locate` is asked about 8.8.8.8 (test_source). Neither may appear anywhere.
    let (c1, status, ticket) = checkin(&w, from(1, 0), vec![]).unwrap();
    assert_eq!(status, wire::RESULT_ACCEPTED);
    assert_eq!(ticket.len(), wire::TICKET_LEN);
    assert_eq!(c1.key, w.obs_key.address().0 .0);
    assert_eq!(c1.config_sequence, 12);
    assert_eq!(c1.anchor_hash, w.n.chain.head().hash);
    let (_, status, ticket2) = checkin(&w, from(1, 0), ticket.clone()).unwrap();
    assert_eq!(status, wire::RESULT_ACCEPTED);
    assert_ne!(ticket2, ticket);
    // The same ticket again: consumed at its first Hello, so not honoured (the check-in proceeds without priority).
    let (_, status, _) = checkin(&w, from(1, 0), ticket).unwrap();
    assert_eq!(status, wire::RESULT_ACCEPTED);
    let s = obs_status(&w.n);
    assert_eq!((s["counters"]["ticketsHonoured"].as_u64(), s["counters"]["ticketsRefused"].as_u64()), (Some(1), Some(1)), "{s}");
    assert_eq!(s["counters"]["located"], 3);
    // The batch: three attestations, persisted before it was handed out.
    let p = batch_of(&w, None);
    let seq = p["batchSeq"].as_u64().unwrap();
    assert_eq!(p["attestations"], 3, "{p}");
    let file: Value = serde_json::from_slice(&std::fs::read(w.dirs.home().join(observer::FILE_BATCHES)).unwrap()).unwrap();
    assert_eq!(file["lastBatchSeq"], seq);
    assert_eq!(file["outstanding"], p["batch"]);
    // The same batch until acknowledged (one outstanding).
    assert_eq!(batch_of(&w, None)["batchSeq"], seq);
    let raw = p["batch"].as_str().unwrap().to_string();
    let v = w.verify(&raw, None, &[]);
    assert_eq!(v["ok"], true, "{v}");
    let verdicts: Vec<&str> = v["attestations"].as_array().unwrap().iter().map(|a| a["verdict"].as_str().unwrap()).collect();
    assert_eq!(verdicts, ["located", "located", "located"], "{v}");
    assert_eq!(v["attestations"][0]["country"], "US");
    // Informational eligibility (owner review of D3): the entry is active, the record eligible at the head.
    assert_eq!((v["entryActive"].clone(), v["attestations"][0]["recordEligibleAtHead"].clone()), (json!(true), json!(true)), "{v}");
    assert_eq!(v["attestations"][0]["record"], hex(&w.miner.address().0 .0));
    // D3: the caller's state decides replay and duplicates.
    assert_eq!(w.verify(&raw, Some(seq), &[])["code"], "batch-replay");
    let first = v["attestations"][0]["sNonce"].as_str().unwrap().to_string();
    let v2 = w.verify(&raw, Some(seq - 1), &[first]);
    assert_eq!(v2["attestations"][0]["verdict"], "duplicate", "{v2}");
    // D2: an ack above what was handed out is refused; at it, the batch goes; again, nothing changes.
    let e = w.rpc("pocol_presence", json!({"ackThrough": seq + 1})).unwrap_err();
    assert_eq!(e.0, -32602, "{e:?}");
    let a = w.poll(Some(seq));
    assert_eq!(a["batch"], Value::Null, "deleted, and no heartbeat is due yet: {a}");
    assert_eq!(a["ackedThrough"], seq);
    let a2 = w.poll(Some(seq));
    assert_eq!((a2["batch"].clone(), a2["ackedThrough"].clone()), (Value::Null, json!(seq)), "idempotent");
    assert!(w.rpc("pocol_presence", json!({"ackThrough": -1})).is_err());
    assert!(w.rpc("pocol_presence", json!({"other": 1})).is_err());
    let file: Value = serde_json::from_slice(&std::fs::read(w.dirs.home().join(observer::FILE_BATCHES)).unwrap()).unwrap();
    assert_eq!((file["lastBatchSeq"].clone(), file["outstanding"].clone()), (json!(seq), Value::Null));
    // A new check-in makes the next batch under a higher sequence.
    w.tick();
    checkin(&w, from(1, 0), vec![]).unwrap();
    let p2 = batch_of(&w, None);
    assert!(p2["batchSeq"].as_u64().unwrap() > seq);
    // Privacy: nothing names an address.
    let st = obs_status(&w.n).to_string();
    no_ip_text(&st);
    no_ip_text(&w.n.status_json().to_string());
    no_ip_text(&String::from_utf8_lossy(&std::fs::read(w.dirs.home().join(observer::FILE_BATCHES)).unwrap()));
    for f in std::fs::read_dir(w.dirs.home()).unwrap() {
        let f = f.unwrap().path();
        let b = std::fs::read(&f).unwrap();
        assert!(!b.windows(4).any(|x| x == [8, 8, 8, 8] || x == [127, 1, 0, 1]), "raw address bytes in {}", f.display());
        no_ip_text(&String::from_utf8_lossy(&b));
    }
    // The batch names the observer's own X, never the miner's address.
    no_ip_text(p2["batch"].as_str().unwrap());
    // The consensus path never serves the observer's methods.
    let r: Value = serde_json::from_str(&pocold::rpc::handle(&mut w.n, br#"{"jsonrpc":"2.0","id":1,"method":"pocol_presence","params":[{}]}"#)).unwrap();
    assert_eq!(r["error"]["code"], -32601, "{r}");
}

/// The eligible set the head hook publishes is pocol_getMiners filtered by status 1, not a tomb and bond held or
/// accruing.
#[test]
fn the_eligible_snapshot_matches_the_registry() {
    let mut w = world("eligible", |_| {}, true);
    let r: Value = serde_json::from_str(&pocold::rpc::handle(&mut w.n, br#"{"jsonrpc":"2.0","id":1,"method":"pocol_getMiners","params":[]}"#)).unwrap();
    let want: Vec<String> = r["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["status"] == 1 && m["tomb"] == false && (m["bondState"] == 1 || m["bondState"] == 4))
        .map(|m| m["id"].as_str().unwrap().to_lowercase())
        .collect();
    assert!(!want.is_empty(), "{r}");
    assert_eq!(obs_status(&w.n)["head"]["eligibleRecords"].as_u64(), Some(want.len() as u64));
    assert!(want.contains(&hex(&w.miner.address().0 .0)));
    // A record outside the set is refused not-eligible (Result 2), never attested.
    let stranger = Key::from_secret(&[7; 32]).unwrap();
    let mut s = dial(w.port, None);
    hello(&mut s, w.x, vec![]);
    let Msg::Challenge(c) = recv(&mut s).unwrap() else { panic!() };
    send(&mut s, &Msg::Presence { record: stranger.address().0 .0, sig: presence_sig(&stranger, &c) });
    assert!(matches!(recv(&mut s), Ok(Msg::Result { status: 2, .. })));
    assert_eq!(obs_status(&w.n)["counters"]["notEligible"], 1);
}

// ---------------------------------------------------------------------------------------------------------------
// Replay, relay, impersonation, address substitution.
// ---------------------------------------------------------------------------------------------------------------

/// X not in S is Result 4 with no signature (a relay keeping X is refused); a relay rewriting X to the observer's
/// breaks the miner's x-echo check; a Presence signed for another Challenge, a record mismatch, a second message after
/// the answer, a late Presence and a Challenge checked under the wrong key or a revoked key all fail, and none is
/// attested.
#[test]
fn relays_substitution_replay_and_impersonation_are_refused() {
    let mut w = world("relay", |_| {}, true);
    // X of another address (a relay that the miner dialled forwards its Hello): Result 4, nothing signed.
    let mut s = dial(w.port, None);
    let relay_x = wire::x_bytes(&"127.0.0.1:1".parse().unwrap());
    hello(&mut s, relay_x, vec![]);
    assert!(matches!(recv(&mut s), Ok(Msg::Result { status: 4, .. })), "x-not-local");
    // NAT64 form of an S member is in S (D4): here S holds 127.0.0.1:port and its 64:ff9b:: form.
    let mut s = dial(w.port, None);
    let nat64 = wire::x_bytes(&format!("[64:ff9b::7f00:1]:{}", w.port).parse().unwrap());
    hello(&mut s, nat64, vec![]);
    assert!(matches!(recv(&mut s), Ok(Msg::Challenge(_))), "the NAT64 form of a public IPv4 address is in S");
    // A relay rewriting X to the observer's: the miner dialled the relay, so its own X differs and x-echo fails.
    let mut s = dial(w.port, None);
    let c_nonce = hello(&mut s, w.x, vec![]);
    let Msg::Challenge(c) = recv(&mut s).unwrap() else { panic!() };
    let entry = w.d.entry();
    let none = |_: &[u8; 20]| false;
    let mc = wire::MinerContext { chain_id: CHAIN, genesis_hash: w.d.genesis, entry: &entry, revoked: &none, now: now(), c_nonce, x: relay_x, accept_standby: false, skip_window: false };
    assert_eq!(wire::miner_check_challenge(&c, &mc), Err("x-echo"));
    // Impersonation: a Challenge checked under an entry naming other keys fails (observer-key).
    let mut other = entry.clone();
    other.keys = vec![w.d.addr("obs-2-active")];
    let mc = wire::MinerContext { entry: &other, x: w.x, ..mc };
    assert_eq!(wire::miner_check_challenge(&c, &mc), Err("observer-key"));
    // A Presence signed over another Challenge: refused (record-mismatch), Result 3.
    let mut s1 = dial(w.port, None);
    hello(&mut s1, w.x, vec![]);
    let Msg::Challenge(c1) = recv(&mut s1).unwrap() else { panic!() };
    send(&mut s, &Msg::Presence { record: w.miner.address().0 .0, sig: presence_sig(&w.miner, &c1) });
    assert!(matches!(recv(&mut s), Ok(Msg::Result { status: 3, .. })));
    // The good Presence on s1, then a replayed Presence on the same connection: nothing more is read.
    send(&mut s1, &Msg::Presence { record: w.miner.address().0 .0, sig: presence_sig(&w.miner, &c1) });
    assert!(matches!(recv(&mut s1), Ok(Msg::Result { status: 0, .. })));
    let _ = s1.write_all(&wire::encode(&Msg::Presence { record: w.miner.address().0 .0, sig: presence_sig(&w.miner, &c1) }));
    assert!(recv(&mut s1).is_err(), "closed after the answer");
    // Replaying an earlier Presence on a new connection: a new Challenge (new sNonce) makes it invalid.
    let mut s2 = dial(w.port, None);
    hello(&mut s2, w.x, vec![]);
    let Msg::Challenge(_) = recv(&mut s2).unwrap() else { panic!() };
    send(&mut s2, &Msg::Presence { record: w.miner.address().0 .0, sig: presence_sig(&w.miner, &c1) });
    assert!(matches!(recv(&mut s2), Ok(Msg::Result { status: 3, .. })));
    // Late: the connection is held at most PLACE_HOLD, so a Presence after it is never answered.
    let mut s3 = dial(w.port, None);
    hello(&mut s3, w.x, vec![]);
    let Msg::Challenge(c3) = recv(&mut s3).unwrap() else { panic!() };
    std::thread::sleep(observer::PLACE_HOLD + Duration::from_millis(300));
    let _ = s3.write_all(&wire::encode(&Msg::Presence { record: w.miner.address().0 .0, sig: presence_sig(&w.miner, &c3) }));
    assert!(recv(&mut s3).is_err());
    // A bad frame and an unsupported version.
    let mut s4 = dial(w.port, None);
    s4.write_all(&[0, 0, 0x10, 0]).unwrap();
    assert!(recv(&mut s4).is_err(), "an oversized length closes at once");
    let mut s5 = dial(w.port, None);
    let mut f = wire::encode(&Msg::Hello { c_nonce: [1; 32], x: w.x, ticket: vec![] });
    f[6] = 2; // version 2 (the list's second item)
    s5.write_all(&f).unwrap();
    assert!(matches!(recv(&mut s5), Ok(Msg::Result { status: 5, .. })), "unsupported version");
    // Exactly one attestation came out of all this.
    w.tick();
    let p = w.poll(None);
    assert_eq!(p["attestations"], 1, "{p}");
}

// ---------------------------------------------------------------------------------------------------------------
// Revocation.
// ---------------------------------------------------------------------------------------------------------------

/// Revocations apply at once (D7 aside, the B3 state is authoritative): a notice for the observer's standby key is
/// archived and served in configuration fetches (after being verified again); a notice for its active key closes the
/// connection that waits with a Challenge (no Result), refuses every Hello without signing, and stops batches (the
/// outstanding one is dropped); a missing or corrupted archive after a restart never restores the revoked key.
#[test]
fn revocations_apply_at_once_and_the_archive_never_restores_them() {
    let mut w = world("revoke", |_| {}, true);
    // The standby key's notice: archived, served (the active key still answers).
    let standby = w.d.addr("obs-1-standby");
    w.import_notice(standby);
    wait_status(&mut w.n, "archived", |s| s["notices"]["notices"] == 1);
    w.tick();
    let mut s = dial(w.port, None);
    hello(&mut s, w.x, vec![]);
    let Msg::Challenge(_) = recv(&mut s).unwrap() else { panic!() };
    send(&mut s, &Msg::GetConfig { from_root_set_hash: w.d.roots().hash(), have_sequence: 12 });
    let got = recv(&mut s);
    let Ok(Msg::Config { kind: 2, document }) = got else { panic!("a notice: {got:?} {}", obs_status(&w.n)) };
    assert_eq!(document, w.d.notice(standby));
    assert!(recv(&mut s).is_err(), "then closed");
    // With an older sequence the configuration comes first.
    let mut s = dial(w.port, None);
    hello(&mut s, w.x, vec![]);
    let Msg::Challenge(_) = recv(&mut s).unwrap() else { panic!() };
    send(&mut s, &Msg::GetConfig { from_root_set_hash: w.d.roots().hash(), have_sequence: 11 });
    assert!(matches!(recv(&mut s), Ok(Msg::Config { kind: 1, .. })));
    assert!(matches!(recv(&mut s), Ok(Msg::Config { kind: 2, .. })));
    // A batch outstanding, and a miner waiting with a Challenge when the active key is revoked.
    checkin(&w, None, vec![]).unwrap();
    assert!(w.poll(None)["batch"].is_string());
    let mut waiting = dial(w.port, None);
    hello(&mut waiting, w.x, vec![]);
    let Msg::Challenge(cw) = recv(&mut waiting).unwrap() else { panic!() };
    let active = w.obs_key.address().0 .0;
    w.import_notice(active);
    let t = Instant::now();
    send(&mut waiting, &Msg::Presence { record: w.miner.address().0 .0, sig: presence_sig(&w.miner, &cw) });
    assert!(recv(&mut waiting).is_err(), "closed without a Result once revoked");
    assert!(t.elapsed() < Duration::from_secs(2));
    let mut s = dial(w.port, None);
    hello(&mut s, w.x, vec![]);
    assert!(recv(&mut s).is_err(), "no Challenge is signed after the revocation");
    let p = w.poll(None);
    assert_eq!((p["batch"].clone(), p["keyRole"].clone()), (Value::Null, json!("key-revoked")), "{p}");
    assert!(obs_status(&w.n)["counters"]["revokedClosed"].as_u64().unwrap() >= 2);
    // Restart with the archive corrupted, then with it deleted: the archive is empty, the key stays revoked.
    for damage in [&b"{\"version\":1,\"notices\":[\"0xzz\"]}"[..], b""] {
        w = restart(w, |d| {
            let f = d.home().join(observer::FILE_NOTICES);
            if damage.is_empty() {
                let _ = std::fs::remove_file(&f);
            } else {
                std::fs::write(&f, damage).unwrap();
            }
        });
        settle(&mut w.n, |v| v.revoked.contains_key(&active));
        let st = wait_status(&mut w.n, "restarted", |s| s["keyRole"] == "key-revoked");
        assert_eq!(st["notices"]["state"], if damage.is_empty() { "empty" } else { "corrupt" }, "{st}");
        let mut s = dial(w.port, None);
        hello(&mut s, w.x, vec![]);
        assert!(recv(&mut s).is_err());
    }
}

/// The archive serves only notices that verify under the adopted state and whose key that state holds as revoked.
#[test]
fn archived_notices_are_verified_again_before_they_are_served() {
    let w = world("archive", |_| {}, true);
    let view = w.n.beacon().unwrap().view().unwrap();
    let standby = w.d.addr("obs-1-standby");
    let n = w.d.notice(standby);
    assert_eq!(observer::served_notice_count(&[n.clone()], &view, CHAIN, w.d.genesis), 0, "not revoked in the state: not served");
    let mut bad = n.clone();
    let i = bad.len() - 10;
    bad[i] ^= 1;
    let mut v2 = (*view).clone();
    v2.revoked.insert(standby, pocold::node::presence::store::RevokedKey { epoch: 1, listed: true });
    assert_eq!(observer::served_notice_count(&[n.clone(), bad, b"junk".to_vec()], &v2, CHAIN, w.d.genesis), 1);
    assert_eq!(observer::served_notice_count(&[n], &v2, CHAIN + 1, w.d.genesis), 0, "another chain");
}

// ---------------------------------------------------------------------------------------------------------------
// GeoIP (D5, D6).
// ---------------------------------------------------------------------------------------------------------------

fn geo(n: &Node) -> Value {
    obs_status(n)["geoip"].clone()
}

/// No database: Result 1 with the reason in status. A stale release: still none. An eligible one replacing it
/// atomically: used. A group-writable or other-owned replacement: refused (provenance), the old one keeps serving.
/// A replacement with the same size and modification time is still seen (a new inode). A configuration raising
/// minRelease makes the database in use ineligible at once.
#[test]
fn the_geoip_manager_checks_provenance_reloads_and_eligibility() {
    let mut w = world("geoip", |_| {}, false);
    let st = wait_status(&mut w.n, "no database", |s| s["geoip"]["state"] == "no-eligible-database");
    assert_eq!(st["geoip"]["reason"], "io", "{st}");
    assert!(matches!(checkin(&w, None, vec![]), Ok((_, 1, _))), "Result 1 without a database");
    // Too old (three months back): refused with its code.
    publish(&w.dirs.geo(), &geodb(&month_back(now(), 3), 0), 0o644);
    wait_status(&mut w.n, "stale", |s| s["geoip"]["reason"] == "db-too-old");
    assert!(matches!(checkin(&w, None, vec![]), Ok((_, 1, _))));
    // Eligible.
    let good = geodb(&month_text(now()), 0);
    publish(&w.dirs.geo(), &good, 0o644);
    let st = wait_status(&mut w.n, "eligible", |s| s["geoip"]["state"] == "eligible");
    assert_eq!(st["geoip"]["sourceSha256"], hex(&[0x5a; 32]));
    w.tick();
    assert!(matches!(checkin(&w, None, vec![]), Ok((_, 0, _))));
    let loads = geo(&w.n)["loads"].as_u64().unwrap();
    // Group-writable: provenance; the eligible one stays.
    publish(&w.dirs.geo(), &geodb(&month_text(now()), 3), 0o664);
    let st = wait_status(&mut w.n, "provenance", |s| s["geoip"]["lastRefusal"]["code"] == "provenance");
    assert_eq!(st["geoip"]["state"], "eligible", "{st}");
    assert_eq!(st["geoip"]["recordsSha256"], hex(&Sha256::digest(&good[96..])));
    // A directory writable by others: provenance too.
    use std::os::unix::fs::PermissionsExt;
    // Writable by others first, so no check (a retry of the refused candidate included) can adopt the new file
    // through a still trusted directory.
    std::fs::set_permissions(w.dirs.0.join("geo"), std::fs::Permissions::from_mode(0o777)).unwrap();
    publish(&w.dirs.geo(), &geodb(&month_text(now()), 4), 0o644);
    let before = geo(&w.n)["loads"].as_u64().unwrap();
    wait_status(&mut w.n, "dir provenance", |s| s["geoip"]["loads"].as_u64().unwrap() > before);
    let st = geo(&w.n);
    assert_eq!((st["lastRefusal"]["code"].clone(), st["recordsSha256"].clone()), (json!("provenance"), json!(hex(&Sha256::digest(&good[96..])))), "{st}");
    std::fs::set_permissions(w.dirs.0.join("geo"), std::fs::Permissions::from_mode(0o755)).unwrap();
    // The directory corrected, the refused candidate (its file unchanged) is retried and adopted: a refusal is never
    // taken for an adoption (Codex review, PR #134).
    let fixed = hex(&Sha256::digest(&geodb(&month_text(now()), 4)[96..]));
    wait_status(&mut w.n, "the corrected directory's candidate", |s| s["geoip"]["recordsSha256"] == fixed.as_str() && s["geoip"]["state"] == "eligible");
    // The literal path is walked, not only the resolved one: the configured path's directory becomes a symlink to a
    // trusted directory elsewhere, and the directory holding that symlink is made writable by others (non-sticky).
    // Only the literal walk sees it (the resolved path never passes through it). Runs as any user.
    {
        let elsewhere = std::env::temp_dir().join(format!("pocol-observer-geoip-real-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&elsewhere);
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::set_permissions(&elsewhere, std::fs::Permissions::from_mode(0o755)).unwrap();
        publish(&elsewhere.join("country.bin"), &geodb(&month_text(now()), 6), 0o644);
        let geo_dir = w.dirs.0.join("geo");
        // Writable by others first, so no check ever sees the symlink through a trusted directory.
        std::fs::set_permissions(&w.dirs.0, std::fs::Permissions::from_mode(0o777)).unwrap();
        std::fs::rename(&geo_dir, w.dirs.0.join("geo-old")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &geo_dir).unwrap();
        let before = geo(&w.n)["loads"].as_u64().unwrap();
        wait_status(&mut w.n, "literal path provenance", |s| s["geoip"]["loads"].as_u64().unwrap() > before);
        let st = geo(&w.n);
        assert_eq!(st["lastRefusal"]["code"], "provenance", "{st}");
        assert!(st["lastRefusal"]["detail"].as_str().unwrap().contains(&format!("directory {}:", w.dirs.0.display())), "{st}");
        assert_eq!(st["recordsSha256"], fixed.as_str(), "the trusted database stays: {st}");
        // Restored: the file of the directory step is trusted again and loads.
        std::fs::remove_file(&geo_dir).unwrap();
        std::fs::rename(w.dirs.0.join("geo-old"), &geo_dir).unwrap();
        std::fs::set_permissions(&w.dirs.0, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_dir_all(&elsewhere);
    }
    let restored = hex(&Sha256::digest(&geodb(&month_text(now()), 4)[96..]));
    wait_status(&mut w.n, "restored path loads", |s| s["geoip"]["recordsSha256"] == restored.as_str());
    // A symlink on the path owned by another user: provenance (its owner could repoint it). Tests run as root here,
    // so the link is given to another uid; elsewhere this step is skipped.
    if unsafe { libc::geteuid() } == 0 {
        let real = w.dirs.0.join("geo-real");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o755)).unwrap();
        publish(&real.join("country.bin"), &geodb(&month_text(now()), 5), 0o644);
        // The link is made and given away under a temporary name, then renamed into place in one step.
        let geo_dir = w.dirs.0.join("geo");
        let tmp_link = w.dirs.0.join("geo-link");
        std::os::unix::fs::symlink(&real, &tmp_link).unwrap();
        let c = std::ffi::CString::new(tmp_link.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::lchown(c.as_ptr(), 4242, 4242) }, 0);
        std::fs::rename(&geo_dir, w.dirs.0.join("geo-old")).unwrap();
        std::fs::rename(&tmp_link, &geo_dir).unwrap();
        let before = geo(&w.n)["loads"].as_u64().unwrap();
        wait_status(&mut w.n, "symlink provenance", |s| s["geoip"]["loads"].as_u64().unwrap() > before);
        let st = geo(&w.n);
        assert!(st["lastRefusal"]["detail"].as_str().unwrap().contains("symlink"), "{st}");
        assert_eq!(st["recordsSha256"], restored.as_str(), "the trusted database stays: {st}");
        std::fs::remove_file(&geo_dir).unwrap();
        std::fs::rename(w.dirs.0.join("geo-old"), &geo_dir).unwrap();
    }
    // Same size, same modification time, new content: a new inode, seen and loaded.
    let same = geodb_v6(&month_text(now()), 0, *b"UZ");
    assert_eq!(same.len(), good.len());
    let mtime = std::fs::metadata(w.dirs.geo()).unwrap().modified().unwrap();
    publish(&w.dirs.geo(), &same, 0o644);
    let f = std::fs::File::options().write(true).open(w.dirs.geo()).unwrap();
    f.set_modified(mtime).unwrap();
    drop(f);
    let want = hex(&Sha256::digest(&same[96..]));
    wait_status(&mut w.n, "same size and mtime", |s| s["geoip"]["recordsSha256"] == want.as_str());
    assert!(geo(&w.n)["loads"].as_u64().unwrap() > loads);
    // A configuration raising minRelease beyond the database: ineligible at once, Result 1.
    let mut b = w.d.base.clone();
    set(&mut b, "geoip", Json::Obj([("minRelease".to_string(), Json::Str(month_text(now() + 40 * DAY)))].into()));
    set(&mut b, "sequence", Json::Int(13));
    let doc = w.d.envelope(config::TAG_CONFIG, &b);
    let call = w.br.beacon(config::KIND_CONFIG, &doc);
    let blk = w.br.extend(vec![call]);
    w.n.import(blk, None).unwrap();
    settle(&mut w.n, |v| v.sequence == 13);
    wait_status(&mut w.n, "below min", |s| s["geoip"]["reason"] == "db-below-min");
    w.tick();
    assert!(matches!(checkin(&w, None, vec![]), Ok((_, 1, _))));
}

// ---------------------------------------------------------------------------------------------------------------
// Admission, floods and fairness.
// ---------------------------------------------------------------------------------------------------------------

fn from(a: u8, b: u8) -> Option<Ipv4Addr> {
    Some(Ipv4Addr::new(127, a, b, 1))
}

/// Places per source group: a group holding its places cannot take more, another group still checks in; idle
/// connections leave after the pre-ticket stage. The challenge budget: without tickets one group runs dry (Result 1)
/// while another still gets in, and ticket holders keep the reserved share when everyone else is out. A full ticket
/// table honours no new ticket (no replay, no exclusion: the holder is served without priority).
#[test]
fn admission_holds_under_floods_with_fair_shares_and_reserved_tickets() {
    let w = world(
        "admission",
        |t| {
            t.places = 16;
            t.per_group = 4;
            t.challenge_rate = 1;
            t.challenge_burst = 20;
            t.group_rate = 1;
            t.group_burst = 3;
            t.ticket_ids = 2;
        },
        true,
    );
    // An attacker group holds its four places idle; the fifth is closed at once; another group checks in.
    let idle: Vec<TcpStream> = (0..4).map(|_| dial(w.port, from(1, 0))).collect();
    std::thread::sleep(Duration::from_millis(50));
    let mut fifth = dial(w.port, from(1, 0));
    assert!(recv(&mut fifth).is_err(), "over the group's places");
    let (_, st, ticket_a) = checkin(&w, from(2, 0), vec![]).unwrap();
    assert_eq!(st, 0);
    // The idle ones go after the pre-ticket stage.
    std::thread::sleep(observer::PRE_TICKET + Duration::from_millis(300));
    let s = obs_status(&w.n);
    assert!(s["counters"]["helloTimeouts"].as_u64().unwrap() >= 4, "{s}");
    drop(idle);
    // The group budget (3 per group): group 3 runs dry and is refused while group 4 still gets in.
    let mut got = vec![];
    for _ in 0..5 {
        got.push(checkin(&w, from(3, 0), vec![]).map(|x| x.1));
    }
    assert_eq!(got.iter().filter(|r| matches!(r, Ok(0))).count(), 3, "{got:?}");
    assert!(got.iter().any(|r| matches!(r, Err(e) if e == "result 1")), "{got:?}");
    assert!(matches!(checkin(&w, from(4, 0), vec![]), Ok((_, 0, _))), "another group is unaffected");
    // The global budget (20, of which 5 reserved): drain it with many groups, then a ticket holder still gets in.
    let mut refused = 0;
    for g in 10..40 {
        if checkin(&w, from(g, 0), vec![]).is_err() {
            refused += 1;
        }
    }
    assert!(refused > 0);
    let (_, st, ticket_b) = checkin(&w, from(2, 0), ticket_a).unwrap();
    assert_eq!(st, 0, "the reserved share admits a ticket holder");
    // The ticket table (2 ids): fill it, then a new ticket is not honoured, and the check-in waits like any other.
    let (_, _, ticket_c) = checkin(&w, from(2, 0), ticket_b).unwrap();
    let r = checkin(&w, from(2, 0), ticket_c.clone());
    let s = obs_status(&w.n);
    assert!(s["counters"]["ticketsRefused"].as_u64().unwrap() >= 1, "a full table honours no new ticket: {s} {r:?}");
}

/// Measurements (reported): a flood of check-ins from many groups at full budget, then idle connections at every
/// place: CPU per check-in, the latency of an honest check-in during the flood, threads, memory against the A13
/// term, and the consensus thread's hook cost.
#[test]
fn measurements_under_load() {
    let mut w = world(
        "measure",
        |t| {
            t.challenge_rate = 100_000;
            t.challenge_burst = 100_000;
            t.group_rate = 100_000;
            t.group_burst = 100_000;
        },
        true,
    );
    PEAK.store(CUR.load(Ordering::Relaxed), Ordering::Relaxed);
    let base = PEAK.load(Ordering::Relaxed);
    let cpu = || {
        let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
        unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
        ru.ru_utime.tv_sec as f64 + ru.ru_utime.tv_usec as f64 / 1e6 + ru.ru_stime.tv_sec as f64 + ru.ru_stime.tv_usec as f64 / 1e6
    };
    // 400 check-ins from 8 client threads in 40 groups.
    let (port, x, d_gen) = (w.port, w.x, w.d.genesis);
    let t0 = Instant::now();
    let c0 = cpu();
    let lat = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let threads: Vec<_> = (0..8u8)
        .map(|k| {
            let lat = lat.clone();
            std::thread::spawn(move || {
                let miner = devnet::miner_identity(MINER).key;
                for i in 0..50u8 {
                    let t = Instant::now();
                    let mut s = dial(port, Some(Ipv4Addr::new(127, 50 + (i % 5) + 5 * k, 0, 1)));
                    let mut c_nonce = [0u8; 32];
                    getrandom::getrandom(&mut c_nonce).unwrap();
                    send(&mut s, &Msg::Hello { c_nonce, x, ticket: vec![] });
                    let Ok(Msg::Challenge(c)) = recv(&mut s) else { continue };
                    assert_eq!(c.genesis_hash, d_gen);
                    send(&mut s, &Msg::Presence { record: miner.address().0 .0, sig: presence_sig(&miner, &c) });
                    if let Ok(Msg::Result { status: 0, .. }) = recv(&mut s) {
                        lat.lock().unwrap().push(t.elapsed().as_secs_f64() * 1000.0);
                    }
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    let wall = t0.elapsed().as_secs_f64();
    let used = cpu() - c0;
    let mut l = lat.lock().unwrap().clone();
    l.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let ok = l.len();
    assert!(ok >= 390, "{ok} of 400 accepted");
    let p = |q: f64| l[((ok as f64 * q) as usize).min(ok - 1)];
    // Every place held idle by attackers in many groups: an honest check-in still gets through once they time out.
    let idle: Vec<TcpStream> = (0..observer::PLACES).map(|i| dial(w.port, from(100 + (i / 16) as u8, 0))).collect();
    std::thread::sleep(Duration::from_millis(50));
    let t1 = Instant::now();
    let honest = loop {
        if let Ok(r) = checkin(&w, from(200, 0), vec![]) {
            break r;
        }
        assert!(t1.elapsed() < Duration::from_secs(5), "an honest miner got in after the idle ones left");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(honest.1, 0);
    let wait_ms = t1.elapsed().as_secs_f64() * 1000.0;
    drop(idle);
    let peak = PEAK.load(Ordering::Relaxed) - base;
    let a13 = pocold::resources::observer_memory(&Limits { observer: Some(settings(w.port, &w.d, &w.dirs, &w.c, w.d.genesis, Tune::default())), ..Default::default() }).unwrap();
    let threads = std::fs::read_dir("/proc/self/task")
        .unwrap()
        .filter(|t| std::fs::read_to_string(t.as_ref().unwrap().path().join("comm")).is_ok_and(|c| c.trim() == "observer" || c.trim() == "observer-geoip"))
        .count();
    w.tick();
    let s = obs_status(&w.n);
    let p_out = w.poll(None);
    eprintln!(
        "B5 MEASURE: {ok} check-ins in {wall:.2} s ({:.0}/s); process CPU {:.3} s ({:.2} ms per check-in, client side included); latency ms p50 {:.2} p99 {:.2} max {:.2}; honest check-in after a full idle flood waited {wait_ms:.0} ms; observer threads {threads}; allocation peak above start {} KiB (A13 term {} MiB); hook mean {} us max {} us; listener loop max {} us; first batch {} attestations",
        ok as f64 / wall,
        used,
        used * 1000.0 / ok as f64,
        p(0.5),
        p(0.99),
        l[ok - 1],
        peak / 1024,
        a13 >> 20,
        s["hook"]["microsMean"],
        s["hook"]["microsMax"],
        s["counters"]["loopMicrosMax"],
        p_out["attestations"]
    );
    assert_eq!(threads, 2, "the listener and the GeoIP manager, nothing per connection");
    assert!((peak as u128) < a13, "within the A13 term");
    assert!(p(0.99) < 1000.0, "p99 {}", p(0.99));
}

// ---------------------------------------------------------------------------------------------------------------
// Batches across restarts, failures and isolation.
// ---------------------------------------------------------------------------------------------------------------

/// The batchSeq survives a restart and only grows; the outstanding batch is handed out again after a restart, and an
/// ack before it was handed out in this run is refused (never delete what was not sent); an unwritable home refuses
/// to hand out a batch (its attestations stay pending) and the node imports on; a malformed batch file stops
/// batching, not the node.
#[test]
fn batches_survive_restarts_and_failures_never_reach_the_node() {
    let mut w = world("restart", |_| {}, true);
    checkin(&w, None, vec![]).unwrap();
    let seq = w.poll(None)["batchSeq"].as_u64().unwrap();
    w = restart(w, |_| {});
    wait_status(&mut w.n, "listening", |s| s["state"] == "listening");
    let e = w.rpc("pocol_presence", json!({"ackThrough": seq})).unwrap_err();
    assert_eq!(e.0, -32602, "not handed out in this run yet");
    let p = w.poll(None);
    assert_eq!(p["batchSeq"], seq, "the outstanding batch again: {p}");
    let a = w.poll(Some(seq));
    assert_eq!(a["ackedThrough"], seq);
    // A heartbeat follows at once (when the last one was made is not kept across a restart); acknowledge it.
    let hb = a["batchSeq"].as_u64().unwrap();
    assert!(hb > seq && a["attestations"] == 0, "{a}");
    assert_eq!(w.poll(Some(hb))["batch"], Value::Null);
    // A batch file that cannot be replaced (a directory in its place; the tests may run as root, which ignores
    // permissions): no batch is handed out, nothing is lost, the node imports on.
    w.tick();
    wait_status(&mut w.n, "eligible", |s| s["geoip"]["state"] == "eligible");
    checkin(&w, None, vec![]).unwrap();
    let bf = w.dirs.home().join(observer::FILE_BATCHES);
    std::fs::remove_file(&bf).unwrap();
    std::fs::create_dir_all(bf.join("blocker")).unwrap();
    let e = w.rpc("pocol_presence", json!({})).unwrap_err();
    assert_eq!(e.0, -32000, "{e:?}");
    let h0 = w.n.chain.head().height;
    w.tick();
    assert_eq!(w.n.chain.head().height, h0 + 1, "the node imports on");
    std::fs::remove_dir_all(&bf).unwrap();
    let p = w.poll(None);
    assert_eq!(p["attestations"], 1, "kept pending, handed out once writable: {p}");
    assert!(p["batchSeq"].as_u64().unwrap() > hb);
    // Without a view (the presence state unreadable, so the beacon reader never publishes) the outstanding batch is
    // withheld, never deleted (review).
    checkin(&w, None, vec![]).unwrap();
    let out = w.poll(None)["batchSeq"].as_u64().unwrap();
    let state = w.dirs.home().join(pocold::node::presence::store::STATE_FILE);
    let good = std::fs::read(&state).unwrap();
    w = restart_with(w, |_| std::fs::write(&state, b"{").unwrap(), false);
    std::thread::sleep(Duration::from_millis(300));
    w.n.handle_queued();
    let p = w.poll(None);
    assert_eq!((p["batch"].clone(), p["keyRole"].clone(), p["withheld"].clone()), (Value::Null, json!("no-view"), json!(out)), "{p}");
    let file: Value = serde_json::from_slice(&std::fs::read(w.dirs.home().join(observer::FILE_BATCHES)).unwrap()).unwrap();
    assert!(file["outstanding"].is_string(), "kept on disk: {file}");
    let w = restart(w, |_| std::fs::write(&state, &good).unwrap());
    assert_eq!(w.poll(None)["batchSeq"], out, "handed out again once the state loads");
    // A malformed batch file: batching stops (fails closed), the rest of the observer and the node run.
    let mut w = restart(w, |d| std::fs::write(d.home().join(observer::FILE_BATCHES), b"{\"version\":1,\"lastBatchSeq\":\"x\"}").unwrap());
    let s = wait_status(&mut w.n, "listening", |s| s["state"] == "listening");
    assert_eq!(s["batches"]["failed"]["code"], "batch-state", "{s}");
    assert!(w.rpc("pocol_presence", json!({})).is_err());
}

/// Settings the observer refuses (a public address outside the filter) fail only the observer.
#[test]
fn refused_settings_fail_only_the_observer() {
    let _g = serial();
    let c = devnet_cfg();
    let spec = spec_of(&c);
    let d = Docs::new(spec.genesis_hash());
    let dirs = Dirs::new("refused");
    let compiled = Compiled::new(CHAIN, spec.genesis_hash(), 1, d.roots(), Some(&d.config(11))).unwrap();
    let mut s = settings(free_port(), &d, &dirs, &c, spec.genesis_hash(), Tune::default());
    s.public = vec!["127.0.0.1:1".parse().unwrap()];
    let mut n = open_node(&c, &dirs, &compiled, Some(s), None);
    let st = obs_status(&n);
    assert_eq!((st["state"].clone(), st["code"].clone()), (json!("failed"), json!("settings")), "{st}");
    let mut br = Branch::new(&c);
    let b = br.extend(vec![]);
    n.import(b, None).unwrap();
    assert_eq!(n.chain.head().height, 1);
    // Without the beacon, observer mode is refused at open.
    let cfg = Config {
        dir: dirs.0.join("data2"),
        name: "x".into(),
        miner: None,
        listen: None,
        rpc: None,
        peers: vec![],
        stop_at: None,
        log: false,
        limits: Limits { observer: Some(settings(free_port(), &d, &dirs, &c, spec.genesis_hash(), Tune::default())), ..Default::default() },
    };
    assert!(Node::open(cfg, spec_of(&c)).err().unwrap().contains("needs the presence anchors"));
}

/// Default limits allocate nothing for the observer and count nothing in A13.
#[test]
fn observer_mode_is_off_by_default_and_costs_nothing() {
    let _g = serial();
    let l = Limits::default();
    assert!(l.observer.is_none());
    assert_eq!(pocold::resources::observer_threads(&l), 0);
    assert_eq!(pocold::resources::observer_memory(&l), Some(0));
    assert!(!observer::RELEASE_HAS_ANCHORS);
}

/// The work port serves the observer's methods to loopback callers; the main RPC port refuses them (-32601).
#[test]
fn the_work_port_serves_the_presence_methods_and_the_main_port_does_not() {
    let work: SocketAddr = format!("127.0.0.1:{}", free_port()).parse().unwrap();
    let rpc: SocketAddr = format!("127.0.0.1:{}", free_port()).parse().unwrap();
    let mut w = world_with("work", |_| {}, true, Some(work), Some(rpc));
    w.n.start_network().unwrap();
    let cfgn = &mut w.n;
    let post = |a: SocketAddr, body: &str| -> String { post_h(a, body, "") };
    fn post_h(a: SocketAddr, body: &str, extra: &str) -> String {
        let mut s = TcpStream::connect(a).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        write!(s, "POST / HTTP/1.1\r\nHost: 127.0.0.1\r\n{extra}Content-Type: text/plain\r\nContent-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        out
    }
    let body = r#"{"jsonrpc":"2.0","id":7,"method":"pocol_presence","params":[{}]}"#;
    let r = post(work, body);
    assert!(r.contains("\"id\":7") && r.contains("\"result\"") && r.contains("\"observerId\":\"obs-1\""), "{r}");
    // A browser page's cross-origin simple POST (Origin, text/plain, no preflight) never reaches the methods.
    // It goes to the node's own dispatch, which refuses it (-32601) on the work port; the node is pumped meanwhile.
    let h = std::thread::spawn(move || post_h(work, r#"{"jsonrpc":"2.0","id":9,"method":"pocol_presence","params":[{"ackThrough":0}]}"#, "Origin: https://example.test\r\n"));
    let by = Instant::now() + Duration::from_secs(20);
    while !h.is_finished() {
        cfgn.handle_queued();
        assert!(Instant::now() < by);
        std::thread::sleep(Duration::from_millis(5));
    }
    let r = h.join().unwrap();
    assert!(!r.contains("observerId") && !r.contains("ackedThrough") && r.contains("-32601"), "{r}");
    let r = post(work, r#"{"jsonrpc":"2.0","id":8,"method":"pocol_presenceVerify","params":[{"batch":"0x00"}]}"#);
    assert!(r.contains("\"code\":\"batch-rlp\"") || r.contains("batch-"), "{r}");
    // The main port: the request goes to the consensus thread, which does not know the method.
    let h = std::thread::spawn(move || post(rpc, body));
    let by = Instant::now() + Duration::from_secs(20);
    while !h.is_finished() {
        cfgn.handle_queued();
        assert!(Instant::now() < by);
        std::thread::sleep(Duration::from_millis(5));
    }
    let r = h.join().unwrap();
    assert!(r.contains("-32601"), "{r}");
}

/// Review fixes on the listener. One record is attested at most once per record gap (retry, no ticket: neither the
/// queue nor the ticket table can be filled by one record). The 2-second rule runs on the monotonic clock from the
/// Challenge's write. A Presence that is provably not the miner's costs its group FAIL_PENALTY; a Challenge left
/// unanswered costs one token; a Hello refused for budget costs nothing, so a group above its rate is still served at
/// its rate.
#[test]
fn records_are_rate_limited_and_only_provable_failures_cost_their_group() {
    let mut w = world(
        "penalty",
        |t| {
            t.record_gap = 60;
            t.group_rate = 1;
            t.group_burst = 8;
        },
        true,
    );
    let (_, st, ticket) = checkin(&w, from(5, 0), vec![]).unwrap();
    assert_eq!(st, 0);
    let (_, st, t2) = checkin(&w, from(6, 0), ticket).unwrap();
    assert_eq!((st, t2.len()), (wire::RESULT_RETRY, 0), "the same record within the gap: retry, no ticket");
    let (_, st, t3) = checkin(&w, from(6, 0), vec![]).unwrap();
    assert_eq!((st, t3.len()), (wire::RESULT_RETRY, 0), "none is minted");
    assert_eq!(obs_status(&w.n)["counters"]["recordGap"], 2);
    w.tick();
    assert_eq!(w.poll(None)["attestations"], 1, "one attestation");
    // Late on the monotonic clock: 2.3 s after the Challenge (within the 3 s place).
    let mut s = dial(w.port, from(7, 0));
    hello(&mut s, w.x, vec![]);
    let Msg::Challenge(c) = recv(&mut s).unwrap() else { panic!() };
    std::thread::sleep(Duration::from_millis(2300));
    send(&mut s, &Msg::Presence { record: w.miner.address().0 .0, sig: presence_sig(&w.miner, &c) });
    assert!(matches!(recv(&mut s), Ok(Msg::Result { status: 3, .. })), "late");
    assert_eq!(obs_status(&w.n)["counters"]["late"], 1);
    // Group 8: two Presences with bad signatures (8 − 2 Challenges − 2 × 3) leave its bucket empty: refused.
    let stranger = Key::from_secret(&[9; 32]).unwrap();
    for _ in 0..2 {
        let mut s = dial(w.port, from(8, 0));
        hello(&mut s, w.x, vec![]);
        let Msg::Challenge(c) = recv(&mut s).unwrap() else { panic!() };
        send(&mut s, &Msg::Presence { record: w.miner.address().0 .0, sig: presence_sig(&stranger, &c) });
        assert!(matches!(recv(&mut s), Ok(Msg::Result { status: 3, .. })));
    }
    let mut s = dial(w.port, from(8, 0));
    hello(&mut s, w.x, vec![]);
    assert!(matches!(recv(&mut s), Ok(Msg::Result { status: 1, .. })), "a group whose Presences are forged runs dry");
    // Group 9: an unanswered Challenge costs exactly one token more (not zero, not FAIL_PENALTY). Three of them leave
    // 8 − 3 − 3 = 2 (with FAIL_PENALTY it would be below zero): a fourth Challenge is granted. Left unanswered too,
    // that leaves 2 − 1 − 1 = 0 (without the charge it would be 4): the fifth Hello is refused.
    for _ in 0..3 {
        let mut s = dial(w.port, from(9, 0));
        hello(&mut s, w.x, vec![]);
        assert!(matches!(recv(&mut s), Ok(Msg::Challenge(_))));
    }
    std::thread::sleep(Duration::from_millis(100));
    let mut s = dial(w.port, from(9, 0));
    hello(&mut s, w.x, vec![]);
    assert!(matches!(recv(&mut s), Ok(Msg::Challenge(_))), "unanswered Challenges do not cost FAIL_PENALTY");
    drop(s);
    std::thread::sleep(Duration::from_millis(100));
    let mut s = dial(w.port, from(9, 0));
    hello(&mut s, w.x, vec![]);
    assert!(matches!(recv(&mut s), Ok(Msg::Result { status: 1, .. })), "each unanswered Challenge costs one token");
    // Group 10 above its rate: refused Hellos cost nothing, so it is served again once a token refills (1 a second).
    let mut refused = 0;
    for _ in 0..12 {
        let mut s = dial(w.port, from(10, 0));
        hello(&mut s, w.x, vec![]);
        if matches!(recv(&mut s), Ok(Msg::Result { status: 1, .. })) {
            refused += 1;
        }
    }
    assert!(refused >= 3, "{refused}");
    std::thread::sleep(Duration::from_millis(1100));
    let mut s = dial(w.port, from(10, 0));
    hello(&mut s, w.x, vec![]);
    assert!(matches!(recv(&mut s), Ok(Msg::Challenge(_))), "no congestion collapse");
    assert!(obs_status(&w.n)["counters"]["unanswered"].as_u64().unwrap() >= 2);
}

/// The consensus thread's hook on a larger registry (256 members, the devnet profile's largest M_max): its cost per new head, measured (reported), with
/// every member eligible.
#[test]
fn the_head_hook_stays_cheap_on_a_large_registry() {
    let _g = serial();
    let labels: Vec<String> = (0..255).map(|i| format!("m{i}")).collect();
    let refs: Vec<&str> = std::iter::once(MINER).chain(labels.iter().map(|s| s.as_str())).collect();
    members_sweep::oracle();
    let mut c = DevnetConfig::new(CHAIN, now() - 60, &refs);
    c.m_max = 256;
    c.nonce_mode = 1;
    c.hash_rate = 16;
    c.c = 8;
    c.d_att = 91;
    c.r_max = 1;
    let spec = spec_of(&c);
    let d = Docs::new(spec.genesis_hash());
    let dirs = Dirs::new("hook");
    let compiled = Compiled::new(CHAIN, spec.genesis_hash(), 1, d.roots(), Some(&d.config(11))).unwrap();
    let tune = Tune { allow_local: true, ..Default::default() };
    let mut n = open_node(&c, &dirs, &compiled, Some(settings(free_port(), &d, &dirs, &c, spec.genesis_hash(), tune)), None);
    let mut br = Branch::new(&c);
    for _ in 0..3 {
        let b = br.extend_by(vec![], &refs);
        n.import(b, None).unwrap();
    }
    let s = obs_status(&n);
    let eligible = s["head"]["eligibleRecords"].as_u64().unwrap();
    eprintln!("B5 HOOK: {eligible} eligible of 256 members; hook calls {} mean {} us max {} us", s["hook"]["calls"], s["hook"]["microsMean"], s["hook"]["microsMax"]);
    assert_eq!(eligible, 256, "{s}");
    assert!(s["hook"]["microsMax"].as_u64().unwrap() < 50_000, "{s}");
}

/// Tickets are consumed only when their Challenge is granted: a holder refused for budget keeps its ticket; and when
/// the observer itself refuses the Presence (here a full attestation queue), the same ticket is given back.
#[test]
fn tickets_survive_budget_refusals_and_the_observers_own_refusals() {
    let mut w = world(
        "tickets",
        |t| {
            t.group_rate = 1;
            t.group_burst = 1;
            t.pending_max = 3;
        },
        true,
    );
    let (_, _, t1) = checkin(&w, from(20, 0), vec![]).unwrap();
    let (_, _, t2) = checkin(&w, from(21, 0), vec![]).unwrap();
    assert_eq!((t1.len(), t2.len()), (wire::TICKET_LEN, wire::TICKET_LEN));
    // Group 22's ticket bucket holds one: t1 is granted, t2 refused for budget right after.
    let mut s = dial(w.port, from(22, 0));
    hello(&mut s, w.x, t1);
    assert!(matches!(recv(&mut s), Ok(Msg::Challenge(_))));
    drop(s);
    let mut s = dial(w.port, from(22, 0));
    hello(&mut s, w.x, t2.clone());
    assert!(matches!(recv(&mut s), Ok(Msg::Result { status: 1, .. })), "refused for budget");
    let honoured = obs_status(&w.n)["counters"]["ticketsHonoured"].as_u64().unwrap();
    // A second later the same ticket is honoured (the refusal did not consume it).
    std::thread::sleep(Duration::from_millis(1100));
    let mut a = dial(w.port, from(22, 0));
    hello(&mut a, w.x, t2.clone());
    let Ok(Msg::Challenge(ca)) = recv(&mut a) else { panic!("t2 honoured") };
    assert_eq!(obs_status(&w.n)["counters"]["ticketsHonoured"].as_u64().unwrap(), honoured + 1, "kept after the budget refusal");
    // Another miner fills the queue (pending_max 3) before this Presence: the observer refuses it itself and gives the
    // same ticket back.
    let (_, st, _) = checkin(&w, from(24, 0), vec![]).unwrap();
    assert_eq!(st, wire::RESULT_ACCEPTED);
    send(&mut a, &Msg::Presence { record: w.miner.address().0 .0, sig: presence_sig(&w.miner, &ca) });
    let Ok(Msg::Result { status, ticket: back, .. }) = recv(&mut a) else { panic!() };
    assert_eq!((status, back.clone()), (wire::RESULT_RETRY, t2.clone()), "the queue is full: the same ticket comes back");
    // Once the queue drains, that ticket is honoured again and the check-in is accepted.
    w.tick();
    assert_eq!(w.poll(None)["attestations"], 3);
    std::thread::sleep(Duration::from_millis(1100));
    let (_, st, _) = checkin(&w, from(23, 0), back).unwrap();
    assert_eq!(st, wire::RESULT_ACCEPTED);
    assert_eq!(obs_status(&w.n)["counters"]["ticketsHonoured"].as_u64().unwrap(), honoured + 2);
}

// ---------------------------------------------------------------------------------------------------------------
// Owner decisions 2026-12-05: the ticket policy, tickets while the observer cannot attest, the batch sequence state,
// sustained load at the production limits, and the largest eligibility snapshot.
// ---------------------------------------------------------------------------------------------------------------

/// A configuration fetch as a miner does it (§8.11): the Config frames served, or the Result that refused it.
fn config_fetch(w: &World, from: Option<Ipv4Addr>, ticket: Vec<u8>) -> Result<usize, String> {
    let mut s = dial(w.port, from);
    hello(&mut s, w.x, ticket);
    match recv(&mut s)? {
        Msg::Challenge(_) => {}
        Msg::Result { status, .. } => return Err(format!("result {status}")),
        m => return Err(format!("{m:?}")),
    }
    send(&mut s, &Msg::GetConfig { from_root_set_hash: w.d.roots().hash(), have_sequence: 0 });
    let mut n = 0;
    while let Ok(Msg::Config { .. }) = recv(&mut s) {
        n += 1;
    }
    Ok(n)
}

fn counter(w: &World, k: &str) -> u64 {
    obs_status(&w.n)["counters"][k].as_u64().unwrap()
}

/// The production ticket policy (TICKET_GAP, 2-hour tickets): a normal check-in gets a ticket; a retry (here the
/// attestation queue full at Hello) keeps it; a configuration fetch does not consume it; a second accepted check-in
/// within TICKET_GAP is honoured and accepted without a new ticket; the stored ticket presented again (consumed) is
/// not honoured, and the check-in is still accepted (no Presence is refused for want of a ticket); after a restart
/// (as at another observer, on failover) the old ticket is not honoured and the miner is served as a new one.
#[test]
fn the_ticket_policy_keeps_check_ins_retries_failover_and_config_fetches_working() {
    let w = world(
        "ticket-policy",
        |t| {
            t.ticket_gap = observer::TICKET_GAP;
            t.pending_max = 1;
        },
        true,
    );
    let drain = |w: &World| {
        let seq = w.poll(None)["batchSeq"].as_u64().unwrap();
        w.poll(Some(seq));
    };
    let (_, st, t1) = checkin(&w, from(30, 0), vec![]).unwrap();
    assert_eq!((st, t1.len()), (wire::RESULT_ACCEPTED, wire::TICKET_LEN));
    let (_, expiry, _, _) = wire::ticket_parts(&t1).unwrap();
    let left = expiry - now();
    assert!(left <= observer::TICKET_LIFETIME && left + 5 >= observer::TICKET_LIFETIME, "a two-hour ticket: {left} s");
    // A retry: the queue (pending_max 1) is full, the Hello is answered Result 1 before the ticket is looked at.
    assert_eq!(checkin(&w, from(30, 0), t1.clone()).unwrap_err(), "result 1");
    assert_eq!(counter(&w, "ticketsHonoured"), 0);
    drain(&w);
    // A configuration fetch with it: served, the ticket given back.
    assert!(config_fetch(&w, from(30, 0), t1.clone()).unwrap() >= 1);
    assert_eq!(counter(&w, "ticketsHonoured"), 1);
    // Within TICKET_GAP: honoured (so neither the retry nor the fetch consumed it), accepted, no new ticket.
    let (_, st, t2) = checkin(&w, from(30, 0), t1.clone()).unwrap();
    assert_eq!((st, t2.len()), (wire::RESULT_ACCEPTED, 0));
    assert_eq!((counter(&w, "ticketsHonoured"), counter(&w, "ticketsWithheld")), (2, 1));
    drain(&w);
    // The miner keeps its stored ticket and presents it again: consumed, not honoured; the check-in is accepted.
    let refused = counter(&w, "ticketsRefused");
    let (_, st, t3) = checkin(&w, from(30, 0), t1.clone()).unwrap();
    assert_eq!((st, t3.len()), (wire::RESULT_ACCEPTED, 0));
    assert_eq!((counter(&w, "ticketsRefused"), counter(&w, "ticketsWithheld")), (refused + 1, 2));
    drain(&w);
    // A restart (as a failover to another observer): the old ticket is not honoured, the miner is served as a new
    // one and gets a ticket from this observer.
    let mut w = restart(w, |_| {});
    wait_status(&mut w.n, "listening", |s| s["state"] == "listening" && s["geoip"]["state"] == "eligible");
    w.tick();
    let (_, st, t4) = checkin(&w, from(31, 0), t1.clone()).unwrap();
    assert_eq!((st, t4.len()), (wire::RESULT_ACCEPTED, wire::TICKET_LEN));
    assert_eq!((counter(&w, "ticketsHonoured"), counter(&w, "ticketsRefused")), (0, 1));
    // A loop of Hello and GetConfig on one ticket: honoured three times (after each of its two give-backs), then
    // never again; the check-in that follows is still accepted, without priority.
    drain(&w);
    for _ in 0..4 {
        assert!(config_fetch(&w, from(33, 0), t4.clone()).unwrap() >= 1);
    }
    assert_eq!(counter(&w, "ticketsHonoured"), 3, "one ticket claims the reserved share at most three times");
    let (_, st, _) = checkin(&w, from(31, 0), t4).unwrap();
    assert_eq!(st, wire::RESULT_ACCEPTED);
    assert_eq!(counter(&w, "ticketsHonoured"), 3);
}

/// While the observer cannot attest (here: its two-month-old database below a raised minRelease), a ticket is not looked at: the
/// Hello is served as one without a ticket (no reserved share, the ticket not consumed), the Presence is answered
/// retry without charge, and configuration fetches work. Once it can attest again, the same ticket is honoured.
#[test]
fn tickets_are_not_used_while_the_observer_cannot_attest() {
    let mut w = world(
        "cannot-attest",
        |t| {
            t.challenge_rate = 1;
            t.challenge_burst = 12;
        },
        true,
    );
    // A two-month-old database (eligible under the base minRelease, six months back).
    let older = geodb(&month_back(now(), 2), 7);
    publish(&w.dirs.geo(), &older, 0o644);
    let want = hex(&Sha256::digest(&older[96..]));
    wait_status(&mut w.n, "older database", |s| s["geoip"]["recordsSha256"] == want.as_str() && s["geoip"]["state"] == "eligible");
    let (_, st, t1) = checkin(&w, from(40, 0), vec![]).unwrap();
    assert_eq!((st, t1.len()), (wire::RESULT_ACCEPTED, wire::TICKET_LEN));
    let set_min = |w: &mut World, seq: u64, min: String| {
        let mut b = w.d.base.clone();
        set(&mut b, "geoip", Json::Obj([("minRelease".to_string(), Json::Str(min))].into()));
        set(&mut b, "sequence", Json::Int(seq));
        let doc = w.d.envelope(config::TAG_CONFIG, &b);
        let call = w.br.beacon(config::KIND_CONFIG, &doc);
        let blk = w.br.extend(vec![call]);
        w.n.import(blk, None).unwrap();
        settle(&mut w.n, |v| v.sequence == seq);
    };
    set_min(&mut w, 13, month_text(now()));
    wait_status(&mut w.n, "below min", |s| s["geoip"]["reason"] == "db-below-min");
    w.tick();
    // The global budget (12, of which 3 reserved for ticket holders) drained by Hellos without a ticket.
    std::thread::sleep(Duration::from_millis(1500));
    let mut g = 50;
    loop {
        let mut s = dial(w.port, from(g, 0));
        hello(&mut s, w.x, vec![]);
        g += 1;
        if matches!(recv(&mut s), Ok(Msg::Result { status: 1, .. })) {
            break;
        }
    }
    // Only the reserve is left: a ticket holder would get in, but this ticket is not looked at (no reserved share).
    let (deferred, honoured) = (counter(&w, "ticketsDeferred"), counter(&w, "ticketsHonoured"));
    let mut s = dial(w.port, from(41, 0));
    hello(&mut s, w.x, t1.clone());
    assert!(matches!(recv(&mut s), Ok(Msg::Result { status: 1, .. })), "no priority while the observer cannot attest");
    assert_eq!((counter(&w, "ticketsDeferred"), counter(&w, "ticketsHonoured")), (deferred + 1, honoured));
    // Budget again: the Hello is served as one without a ticket, the Presence answered retry with no ticket, the
    // miner's own ticket untouched; nothing charged to its group.
    std::thread::sleep(Duration::from_millis(4500));
    let (_, st, back) = checkin(&w, from(42, 0), t1.clone()).unwrap();
    assert_eq!((st, back.len()), (wire::RESULT_RETRY, 0));
    assert_eq!(counter(&w, "ticketsHonoured"), honoured);
    // A configuration fetch still works.
    std::thread::sleep(Duration::from_millis(1100));
    assert!(config_fetch(&w, from(43, 0), t1.clone()).unwrap() >= 1);
    // Attesting again (a current database): the same ticket is honoured and the check-in accepted.
    publish(&w.dirs.geo(), &geodb(&month_text(now()), 8), 0o644);
    wait_status(&mut w.n, "eligible", |s| s["geoip"]["state"] == "eligible");
    w.tick();
    std::thread::sleep(Duration::from_millis(1100));
    let (_, st, t2) = checkin(&w, from(44, 0), t1).unwrap();
    assert_eq!((st, t2.len()), (wire::RESULT_ACCEPTED, wire::TICKET_LEN));
    assert_eq!(counter(&w, "ticketsHonoured"), honoured + 1);
}

/// The batch sequence state (owner decision 2026-12-05): the creation marker is written with the first state; a
/// state lost later (file missing, marker present) is never reset silently, across restarts: batching fails closed
/// (`batch-state-lost`), Presences are answered retry (the observer's own reason), configuration fetches and the node
/// go on. The documented recovery (the aggregator's last accepted batchSeq written back) continues monotonically, even
/// above the clock's own floor (a clock set back since that sequence was made).
#[test]
fn the_batch_sequence_state_is_never_reset_silently() {
    let w = world("marker", |_| {}, true);
    let marker = w.dirs.home().join(observer::FILE_BATCHES_MARKER);
    assert!(!marker.exists(), "nothing persisted yet");
    checkin(&w, None, vec![]).unwrap();
    let seq = w.poll(None)["batchSeq"].as_u64().unwrap();
    assert!(marker.exists(), "written with the first state");
    w.poll(Some(seq));
    // Lost: the file goes, the marker stays.
    let mut w = restart(w, |d| std::fs::remove_file(d.home().join(observer::FILE_BATCHES)).unwrap());
    for round in 0..2 {
        let s = wait_status(&mut w.n, "listening", |s| s["state"] == "listening");
        assert_eq!((s["batches"]["failed"]["code"].clone(), s["batches"]["lastBatchSeq"].clone()), (json!("batch-state-lost"), Value::Null), "{s}");
        assert!(s["batches"]["failed"]["recovery"].as_str().unwrap().contains("lastBatchSeq"), "{s}");
        let e = w.rpc("pocol_presence", json!({})).unwrap_err();
        assert!(e.0 == -32000 && e.1.contains("batch-state-lost"), "{e:?}");
        assert!(!w.dirs.home().join(observer::FILE_BATCHES).exists(), "never recreated silently");
        wait_status(&mut w.n, "eligible", |s| s["geoip"]["state"] == "eligible");
        w.tick();
        let (_, st, t) = checkin(&w, None, vec![]).unwrap();
        assert_eq!((st, t.len()), (wire::RESULT_RETRY, 0), "the observer's own refusal");
        assert_eq!(counter(&w, "batchingOff"), 1);
        assert!(config_fetch(&w, from(60, 0), vec![]).unwrap() >= 1, "configuration fetches go on");
        let h0 = w.n.chain.head().height;
        w.tick();
        assert!(w.n.chain.head().height > h0, "the node imports on");
        if round == 0 {
            w = restart(w, |_| {});
        }
    }
    // The recovery: the aggregator's last accepted batchSeq, here one made while the clock was far ahead.
    let ahead = (now() + 1_000_000) << 16;
    let mut w = restart(w, |d| std::fs::write(d.home().join(observer::FILE_BATCHES), format!("{{\"version\":1,\"lastBatchSeq\":{ahead},\"outstanding\":null}}")).unwrap());
    let s = wait_status(&mut w.n, "recovered", |s| s["state"] == "listening" && s["geoip"]["state"] == "eligible");
    assert_eq!((s["batches"]["state"].clone(), s["batches"]["lastBatchSeq"].clone()), (json!("ready"), json!(ahead)), "{s}");
    w.tick();
    assert_eq!(checkin(&w, None, vec![]).unwrap().1, wire::RESULT_ACCEPTED);
    assert_eq!(w.poll(None)["batchSeq"], ahead + 1, "monotonic, not the clock's floor");
}

/// Sustained load and an adversarial flood at the production admission limits (Tune::default: 128 challenges a
/// second, a 256-deep bucket with 64 reserved for ticket holders, 4 a second and 16 deep per source group and kind,
/// 16 places per group, RECORD_GAP, TICKET_GAP), 256 eligible records, 64 source groups of loopback addresses.
/// Reported: the short burst against the sustainable rate, the per-group share, CPU per check-in, and ticket holders'
/// admission during the flood.
#[test]
fn sustained_load_and_floods_at_the_production_limits() {
    let mut w = world_of("sustained", || devnet_members(256), |t| *t = Tune { allow_local: true, ..Default::default() }, true, None, None);
    assert_eq!(obs_status(&w.n)["head"]["eligibleRecords"], 256);
    let keys: std::sync::Arc<Vec<Key>> = std::sync::Arc::new(w.c.miners.iter().map(|l| devnet::miner_identity(l).key).collect());
    let cpu = || {
        let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
        unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
        ru.ru_utime.tv_sec as f64 + ru.ru_utime.tv_usec as f64 / 1e6 + ru.ru_stime.tv_sec as f64 + ru.ru_stime.tv_usec as f64 / 1e6
    };
    // Phase 0: 32 honest miners (records 0..32, groups 200..208) check in once and hold a ticket.
    let honest_at = Instant::now();
    let mut tickets = Vec::new();
    for r in 0..32usize {
        let mut s = dial(w.port, from(200 + (r / 4) as u8, 0));
        hello(&mut s, w.x, vec![]);
        let Ok(Msg::Challenge(c)) = recv(&mut s) else { panic!("honest {r}") };
        send(&mut s, &Msg::Presence { record: keys[r].address().0 .0, sig: presence_sig(&keys[r], &c) });
        let Ok(Msg::Result { status: 0, ticket, .. }) = recv(&mut s) else { panic!("honest {r} accepted") };
        tickets.push(ticket);
    }
    // One flood: `threads` clients for `secs` seconds, each in its own groups (127.g.0.1), records 32..256 in turn;
    // each Challenge answered with a valid Presence. Per second: Challenges granted (by group), Results by status.
    struct Flood {
        per_sec: Vec<u64>,
        /// One group's Challenges over the whole flood, the most and the fewest.
        per_group_max: u64,
        per_group_min: u64,
        hellos: u64,
        status: [u64; 6],
        /// Diagnostics (reported, never asserted): Hellos offered per second, Hellos per client thread, answers that
        /// were neither a Challenge nor a Result (read errors, timeouts, closes), and round trips (connect to the
        /// first answer) in log2-microsecond buckets, for refusals and for grants.
        hellos_per_sec: Vec<u64>,
        per_thread: Vec<u64>,
        other: u64,
        rtt_refused: [u64; 32],
        rtt_granted: [u64; 32],
        /// Connects that reached the phase's end without connecting (`dial_by`), by the second they started in.
        stalled: Vec<u64>,
        /// The client threads' own CPU and run-queue wait over the flood (ms; read by each thread before it ends).
        client_cpu: f64,
        client_wait: f64,
    }
    let flood = |port: u16, x: [u8; 18], threads: u8, secs: u64, base_group: u8, keys: std::sync::Arc<Vec<Key>>| -> Flood {
        let t0 = Instant::now();
        let out: Vec<_> = (0..threads)
            .map(|k| {
                let keys = keys.clone();
                std::thread::spawn(move || {
                    let mut per_sec = vec![0u64; secs as usize + 1];
                    let mut hellos_per_sec = vec![0u64; secs as usize + 1];
                    let mut stalled = vec![0u64; secs as usize + 1];
                    let (mut other, mut rtt_refused, mut rtt_granted) = (0u64, [0u64; 32], [0u64; 32]);
                    let bucket = |t: Instant| (64 - (t.elapsed().as_micros() as u64).max(1).leading_zeros() as usize).min(31);
                    let sched0 = thread_sched();
                    let mut per_group: HashMap<(u8, u64), u64> = HashMap::new();
                    let (mut hellos, mut status) = (0u64, [0u64; 6]);
                    let mut i = 0usize;
                    while t0.elapsed() < Duration::from_secs(secs) {
                        let g = base_group + k * 4 + (i % 4) as u8;
                        let r = 32 + (k as usize * 7 + i) % 224;
                        i += 1;
                        let rt = Instant::now();
                        let started = (t0.elapsed().as_secs() as usize).min(secs as usize);
                        let Some(mut s) = dial_by(port, Ipv4Addr::new(127, g, 0, 1), t0 + Duration::from_secs(secs)) else {
                            stalled[started] += 1;
                            continue;
                        };
                        let mut c_nonce = [0u8; 32];
                        getrandom::getrandom(&mut c_nonce).unwrap();
                        send(&mut s, &Msg::Hello { c_nonce, x, ticket: vec![] });
                        hellos += 1;
                        hellos_per_sec[(t0.elapsed().as_secs() as usize).min(secs as usize)] += 1;
                        match recv(&mut s) {
                            Ok(Msg::Challenge(c)) => {
                                rtt_granted[bucket(rt)] += 1;
                                let sec = t0.elapsed().as_secs();
                                per_sec[(sec as usize).min(secs as usize)] += 1;
                                *per_group.entry((g, sec)).or_default() += 1;
                                send(&mut s, &Msg::Presence { record: keys[r].address().0 .0, sig: presence_sig(&keys[r], &c) });
                                if let Ok(Msg::Result { status: st, .. }) = recv(&mut s) {
                                    status[st as usize] += 1;
                                }
                            }
                            Ok(Msg::Result { status: st, .. }) => {
                                rtt_refused[bucket(rt)] += 1;
                                status[st as usize] += 1
                            }
                            _ => other += 1,
                        }
                    }
                    let sched1 = thread_sched();
                    (per_sec, per_group, hellos, status, hellos_per_sec, other, rtt_refused, rtt_granted, (sched1.0 - sched0.0, sched1.1 - sched0.1), stalled)
                })
            })
            .collect();
        let mut f = Flood {
            per_sec: vec![0; secs as usize + 1],
            per_group_max: 0,
            per_group_min: 0,
            hellos: 0,
            status: [0; 6],
            hellos_per_sec: vec![0; secs as usize + 1],
            per_thread: vec![],
            other: 0,
            rtt_refused: [0; 32],
            rtt_granted: [0; 32],
            stalled: vec![0; secs as usize + 1],
            client_cpu: 0.0,
            client_wait: 0.0,
        };
        let mut groups: HashMap<(u8, u64), u64> = HashMap::new();
        for h in out {
            let (ps, pg, hl, st, hps, ot, rr, rg, sched, sl) = h.join().unwrap();
            for (a, b) in f.stalled.iter_mut().zip(sl) {
                *a += b;
            }
            f.client_cpu += sched.0;
            f.client_wait += sched.1;
            for (a, b) in f.per_sec.iter_mut().zip(ps) {
                *a += b;
            }
            for (a, b) in f.hellos_per_sec.iter_mut().zip(hps) {
                *a += b;
            }
            f.per_thread.push(hl);
            f.other += ot;
            for (a, b) in f.rtt_refused.iter_mut().zip(rr) {
                *a += b;
            }
            for (a, b) in f.rtt_granted.iter_mut().zip(rg) {
                *a += b;
            }
            for (k, v) in pg {
                *groups.entry(k).or_default() += v;
            }
            f.hellos += hl;
            for (a, b) in f.status.iter_mut().zip(st) {
                *a += b;
            }
        }
        let mut totals: HashMap<u8, u64> = HashMap::new();
        for ((g, _), v) in groups {
            *totals.entry(g).or_default() += v;
        }
        f.per_group_max = totals.values().copied().max().unwrap_or(0);
        f.per_group_min = totals.values().copied().min().unwrap_or(0);
        f
    };
    // Phase 1: sustained overload from 64 groups (16 clients) for 20 s.
    w.tick();
    let diag0 = (obs_status(&w.n)["counters"].clone(), tcp_ext(), tasks(), cpu_split());
    let (host0, procs0, ct0) = (host_cpu(), processes(), conntrack());
    let (c0, secs) = (cpu(), 20u64);
    let f = flood(w.port, w.x, 16, secs, 10, keys.clone());
    let used = cpu() - c0;
    // Diagnostics (reported, never asserted; network hardening, 2026-12-10): where a shortfall of the sustained rate
    // comes from. The server's own counters (Challenges it granted, Hellos it refused and why), the clients' view
    // (Hellos offered and Challenges received each second, per thread, failed reads, round trips), CPU and scheduling
    // (process user/system, the listener thread's and the client threads' CPU and run-queue wait from schedstat, load,
    // CPU pressure) and the kernel's TCP drops and overflows over the phase.
    let diag1 = (obs_status(&w.n)["counters"].clone(), tcp_ext(), tasks(), cpu_split());
    let (host1, procs1, ct1) = (host_cpu(), processes(), conntrack());
    let ct = match (ct0, ct1) {
        (Some(a), Some(b)) => format!("entries {} -> {} of max {}, drops +{}, early drops +{}, failed inserts +{}", a.0, b.0, b.1, b.2 - a.2, b.3 - a.3, b.4 - a.4),
        _ => "not present".to_string(),
    };
    eprintln!("B5 CONNECT: client connects that reached the phase's end unconnected: {} (by second started {:?}); netfilter conntrack: {ct}", f.stalled.iter().sum::<u64>(), f.stalled);
    eprintln!(
        "B5 DIAG: {}; flood client threads: CPU {:.0} ms, run-queue wait {:.0} ms; host CPU over the phase (/proc/stat, all CPUs, s): {}; busiest other processes over the phase: {}; kernel settings: {}",
        b5_diag(&diag0, &diag1, &f.per_sec, &f.hellos_per_sec, &f.per_thread, f.other, &f.rtt_refused, &f.rtt_granted),
        f.client_cpu,
        f.client_wait,
        host_delta(&host0, &host1),
        busiest(&procs0, &procs1),
        kernel_settings()
    );
    let granted: u64 = f.per_sec.iter().sum();
    let sustained: f64 = f.per_sec[3..secs as usize].iter().sum::<u64>() as f64 / (secs - 3) as f64;
    eprintln!(
        "B5 SUSTAINED: {} Hellos offered in {secs} s ({:.0}/s) from 64 groups; Challenges granted {granted}: first second {} (the bucket's 192 unreserved tokens plus the rate), then {:.1}/s sustained (CHALLENGE_RATE {}); per group over the {secs} s between {} and {} (its own bound GROUP_BURST + GROUP_RATE x {secs} = {}); Results 0/1/2/3: {}/{}/{}/{} (0: each of the 224 flooding records once, RECORD_GAP 60 s; 1: Hellos refused for budget and Presences within the record gap); process CPU {:.2} s, {:.3} ms per Hello offered; listener loop max {} us",
        f.hellos,
        f.hellos as f64 / secs as f64,
        f.per_sec[0],
        sustained,
        observer::CHALLENGE_RATE,
        f.per_group_min,
        f.per_group_max,
        observer::GROUP_BURST + observer::GROUP_RATE * secs,
        f.status[0],
        f.status[1],
        f.status[2],
        f.status[3],
        used,
        used * 1000.0 / f.hellos as f64,
        obs_status(&w.n)["counters"]["loopMicrosMax"]
    );
    // The measurement's own precondition (2026-12-13): the sustained rate measures the server only while the clients
    // offer Hellos in every second of its window. A silent second means every client was stuck in connect, its SYNs
    // unanswered below TCP (CI job 151044959269: a full netfilter conntrack table; B5 CONNECT reports it), so the
    // failure names that instead of a rate the server was never asked for. The rate assertions below are unchanged.
    if let Some(sec) = first_silent_second(&f.hellos_per_sec, 3, secs as usize) {
        panic!("the flood offered no Hello in second {sec} (offered per second {:?}; connects that reached the phase's end unconnected: {}; netfilter conntrack: {ct}): the clients' SYNs went unanswered, so the sustained rate was not measured", f.hellos_per_sec, f.stalled.iter().sum::<u64>());
    }
    // The bucket's bound: never more than its depth plus the rate.
    assert!(granted <= observer::CHALLENGE_BURST + observer::CHALLENGE_RATE * (secs + 1), "{granted}");
    assert!(sustained <= observer::CHALLENGE_RATE as f64 * 1.05, "{sustained}");
    assert!(sustained >= observer::CHALLENGE_RATE as f64 * 0.6, "the sustainable rate is reached under overload: {sustained}");
    assert!(f.per_group_max <= observer::GROUP_BURST + observer::GROUP_RATE * (secs + 1), "{}", f.per_group_max);
    // Every group is served (the spread between groups is the clients' scheduling, reported, not asserted).
    assert!(f.per_group_min > 0, "every group is served: {} .. {}", f.per_group_min, f.per_group_max);
    assert!(f.status[0] >= 200, "each record accepted once within its gap: {:?}", f.status);
    // Phase 2: the honest holders' record gap has passed; a flood from 64 other groups while they check in with their
    // tickets: the reserved share admits them.
    while honest_at.elapsed() < Duration::from_secs(observer::RECORD_GAP + 1) {
        std::thread::sleep(Duration::from_millis(200));
    }
    w.tick();
    let (port, x) = (w.port, w.x);
    let attackers = std::thread::spawn({
        let keys = keys.clone();
        move || flood(port, x, 16, 15, 80, keys)
    });
    std::thread::sleep(Duration::from_secs(3));
    let mut lat = Vec::new();
    let mut accepted = 0;
    for (r, t) in tickets.iter().enumerate() {
        let t0 = Instant::now();
        let mut s = dial(w.port, from(200 + (r / 4) as u8, 0));
        hello(&mut s, w.x, t.clone());
        if let Ok(Msg::Challenge(c)) = recv(&mut s) {
            send(&mut s, &Msg::Presence { record: keys[r].address().0 .0, sig: presence_sig(&keys[r], &c) });
            if let Ok(Msg::Result { status: 0, .. }) = recv(&mut s) {
                accepted += 1;
                lat.push(t0.elapsed().as_secs_f64() * 1000.0);
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let a = attackers.join().unwrap();
    lat.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let refused_budget = a.status[1];
    eprintln!(
        "B5 FLOOD: attackers offered {} Hellos in 15 s ({:.0}/s) from 64 groups, were granted {} Challenges ({:.1}/s) and refused {refused_budget}; ticket holders during the flood: {accepted} of 32 accepted on the first attempt, latency ms p50 {:.2} max {:.2}",
        a.hellos,
        a.hellos as f64 / 15.0,
        a.per_sec.iter().sum::<u64>(),
        a.per_sec.iter().sum::<u64>() as f64 / 15.0,
        lat.get(lat.len() / 2).copied().unwrap_or(f64::NAN),
        lat.last().copied().unwrap_or(f64::NAN)
    );
    assert_eq!(accepted, 32, "the reserved share admits every ticket holder during the flood");
}

/// The head hook at the largest eligibility snapshot the Mainnet profile admits (M_max 10,000 members, every one
/// eligible; ELIGIBLE_MAX 65,536 bounds the observer above it): its cost per new head, measured. About 2 minutes in
/// release (the 10,000-member genesis is admitted by the chain's own gate), so it runs on request:
/// `cargo test --release --test observer -- --ignored the_head_hook_at_the_largest`.
#[test]
#[ignore]
fn the_head_hook_at_the_largest_eligibility_snapshot() {
    let _g = serial();
    let n_members = ten_thousand::M_MAX as usize;
    let mut cfg = ten_thousand::fresh_config(n_members, 16);
    cfg.chain_id = CHAIN;
    let g = ten_thousand::genesis(&cfg);
    let (spec, timing) = ten_thousand::admit(&g);
    let genesis = spec.genesis_hash();
    let d = Docs::new(genesis);
    let dirs = Dirs::new("hook-10k");
    let compiled = Compiled::new(CHAIN, genesis, 1, d.roots(), Some(&d.config(11))).unwrap();
    let tune = Tune { allow_local: true, ..Default::default() };
    let cfg_node = Config {
        dir: dirs.0.join("data"),
        name: "observer-test".into(),
        miner: None,
        listen: None,
        rpc: None,
        peers: vec![],
        stop_at: None,
        log: false,
        // Store mode with the observed files, as a node of the Mainnet profile runs (tests/fn3_scale.rs). With the
        // observer's A13 term the bound needs about 6.6 GB with its reserve, above the default 6 GiB budget (the node
        // refuses to open): an observer operator raises --memory-budget-bytes, as here (VA-SPEC §8.21 item 11).
        limits: Limits {
            mem_budget: 7 << 30,
            state_store: true,
            disk: Some(pocold::resources::DiskBytes::default()),
            beacon: Some(BeaconSettings { home: dirs.home(), compiled, start_height: 1 }),
            observer: Some(settings(free_port(), &d, &dirs, &cfg, genesis, tune)),
            ..Default::default()
        },
    };
    let mut n = Node::open(cfg_node, spec).unwrap();
    let chain = Chain::new(ten_thousand::readmit(&g, &timing));
    let mut chain = chain;
    for _ in 0..4 {
        let head = chain.head;
        let (b, _) = ten_thousand::mine(&chain, &g.keys, &head, pocold::types::Body { txs: vec![], evidence: vec![] });
        let (e, _) = chain.validate(&b, None, 0).unwrap();
        chain.insert(e);
        n.import(b, None).unwrap();
    }
    let s = obs_status(&n);
    let eligible = s["head"]["eligibleRecords"].as_u64().unwrap();
    let a13 = pocold::resources::observer_memory(&Limits { observer: Some(settings(free_port(), &d, &dirs, &cfg, genesis, Tune::default())), ..Default::default() }).unwrap();
    eprintln!(
        "B5 HOOK 10k: {eligible} eligible of {n_members} members (truncated {}); hook calls {} mean {} us max {} us; A13 observer term {} MiB (ELIGIBLE_MAX {} at {} B each)",
        s["head"]["truncated"],
        s["hook"]["calls"],
        s["hook"]["microsMean"],
        s["hook"]["microsMax"],
        a13 >> 20,
        observer::ELIGIBLE_MAX,
        observer::ELIGIBLE_BYTES
    );
    assert_eq!(eligible, n_members as u64, "{s}");
    assert_eq!(s["head"]["truncated"], false);
    assert!(s["hook"]["microsMax"].as_u64().unwrap() < 500_000, "{s}");
}

/// A refused GeoIP candidate is never taken for an adopted one (Codex review, PR #134): its file unchanged, it is read
/// again at every check (here a release of a later month, `db-future`, which a month boundary makes eligible), while the
/// database in use keeps serving check-ins; the retries are bounded by the check cadence. A corrected directory is
/// covered in `the_geoip_manager_checks_provenance_reloads_and_eligibility`.
#[test]
fn refused_geoip_candidates_are_retried_while_the_eligible_one_serves() {
    let mut w = world("geo-retry", |_| {}, true);
    let serving = obs_status(&w.n)["geoip"]["recordsSha256"].clone();
    let future = geodb(&month_text(now() + 40 * DAY), 9);
    publish(&w.dirs.geo(), &future, 0o644);
    let s = wait_status(&mut w.n, "future refused", |s| s["geoip"]["lastRefusal"]["code"] == "db-future");
    let first = s["geoip"]["refusedLoads"].as_u64().unwrap();
    // The same file, unchanged, is read again at later checks (reload every 200 ms in these tests).
    let s = wait_status(&mut w.n, "retried", |s| s["geoip"]["refusedLoads"].as_u64().unwrap() >= first + 3);
    assert_eq!((s["geoip"]["state"].clone(), s["geoip"]["recordsSha256"].clone()), (json!("eligible"), serving), "the eligible one serves meanwhile: {s}");
    w.tick();
    assert_eq!(checkin(&w, None, vec![]).unwrap().1, wire::RESULT_ACCEPTED);
    // Retries follow the check cadence (Tune::reload), never faster.
    let (r0, t0) = (obs_status(&w.n)["geoip"]["refusedLoads"].as_u64().unwrap(), Instant::now());
    std::thread::sleep(Duration::from_millis(1000));
    let r1 = obs_status(&w.n)["geoip"]["refusedLoads"].as_u64().unwrap();
    let most = t0.elapsed().as_millis() as u64 / w.tune.reload.as_millis() as u64 + 2;
    assert!(r1 - r0 <= most, "{} retries in {:?} (reload {:?})", r1 - r0, t0.elapsed(), w.tune.reload);
    // A current release replaces it at once.
    let now_db = geodb(&month_text(now()), 10);
    publish(&w.dirs.geo(), &now_db, 0o644);
    let want = hex(&Sha256::digest(&now_db[96..]));
    wait_status(&mut w.n, "adopted", |s| s["geoip"]["recordsSha256"] == want.as_str());
}

/// An outstanding batch restored after a restart is judged by its own signer, not by the key configured now (Codex
/// review, PR #134): signed by a previous key that is still listed, it is handed out (and acknowledged) as before;
/// without a view it is withheld, never deleted; once the adopted configuration removes its key, or its key is revoked,
/// it is dropped and no longer blocks new batches, the sequence floor kept.
#[test]
fn restored_batches_are_judged_by_their_own_key() {
    let active = hex(&Docs::new([0; 32]).addr("obs-1-active"));
    let standby = hex(&Docs::new([0; 32]).addr("obs-1-standby"));
    let mut w = world("own-key", |_| {}, true);
    checkin(&w, None, vec![]).unwrap();
    let p = w.poll(None);
    let out1 = p["batchSeq"].as_u64().unwrap();
    assert_eq!(p["batchKey"], active.as_str());
    // Key rotation on the observer's side: restarted under the standby key, which is listed; the batch signed by the
    // previous (still listed) key is handed out again.
    w = restart_as(w, "obs-1-standby", |_| {}, true);
    wait_status(&mut w.n, "listening", |s| s["state"] == "listening" && s["keyRole"] == "standby");
    let p = w.poll(None);
    assert_eq!((p["batchSeq"].clone(), p["batchKey"].clone()), (json!(out1), json!(active)), "a still valid previous key: {p}");
    // No view (the presence state unreadable): withheld, never deleted.
    let state = w.dirs.home().join(pocold::node::presence::store::STATE_FILE);
    let good = std::fs::read(&state).unwrap();
    w = restart_as(w, "obs-1-standby", |_| std::fs::write(&state, b"{").unwrap(), false);
    std::thread::sleep(Duration::from_millis(300));
    w.n.handle_queued();
    let p = w.poll(None);
    assert_eq!((p["batch"].clone(), p["withheld"].clone()), (Value::Null, json!(out1)), "{p}");
    let file: Value = serde_json::from_slice(&std::fs::read(w.dirs.home().join(observer::FILE_BATCHES)).unwrap()).unwrap();
    assert!(file["outstanding"].is_string(), "kept on disk: {file}");
    w = restart_as(w, "obs-1-standby", |_| std::fs::write(&state, &good).unwrap(), true);
    assert_eq!(w.poll(None)["batchSeq"], out1, "handed out again once the state loads");
    // The adopted configuration removes the previous key (not revoked): the batch it signed is dropped; the standby key,
    // now the entry's only (active) key, signs the next batch above the floor.
    let mut b = w.d.base.clone();
    if let Json::Obj(m) = &mut b {
        if let Some(Json::Arr(obs)) = m.get_mut("observers") {
            if let Some(Json::Obj(e)) = obs.get_mut(0) {
                e.insert("keys".to_string(), Json::Arr(vec![Json::Str(standby.clone())]));
            }
        }
    }
    set(&mut b, "sequence", Json::Int(13));
    let doc = w.d.envelope(config::TAG_CONFIG, &b);
    let call = w.br.beacon(config::KIND_CONFIG, &doc);
    let blk = w.br.extend(vec![call]);
    w.n.import(blk, None).unwrap();
    settle(&mut w.n, |v| v.sequence == 13);
    wait_status(&mut w.n, "standby now active", |s| s["keyRole"] == "active");
    let p = w.poll(None);
    let out2 = p["batchSeq"].as_u64().unwrap();
    assert!(out2 > out1 && p["batchKey"] == standby.as_str(), "{p}");
    let s = obs_status(&w.n);
    assert_eq!((s["batches"]["droppedInvalid"].clone(), s["batches"]["lastDropped"].clone()), (json!(1), json!("key-not-listed")), "{s}");
}

/// The configured key revoked with its batch outstanding: the batch is dropped (its own key is revoked), the sequence
/// floor is kept, and after a restart under the still listed standby key new batches follow above it.
#[test]
fn a_revoked_keys_outstanding_batch_does_not_block_new_batches() {
    let mut w = world("revoked-batch", |_| {}, true);
    checkin(&w, None, vec![]).unwrap();
    let out1 = w.poll(None)["batchSeq"].as_u64().unwrap();
    let active = w.d.addr("obs-1-active");
    w.import_notice(active);
    let p = w.poll(None);
    assert_eq!(p["batch"], Value::Null, "{p}");
    let s = obs_status(&w.n);
    assert_eq!((s["batches"]["droppedInvalid"].clone(), s["batches"]["lastDropped"].clone(), s["batches"]["lastBatchSeq"].clone()), (json!(1), json!("key-revoked"), json!(out1)), "{s}");
    let file: Value = serde_json::from_slice(&std::fs::read(w.dirs.home().join(observer::FILE_BATCHES)).unwrap()).unwrap();
    assert_eq!((file["outstanding"].clone(), file["lastBatchSeq"].clone()), (Value::Null, json!(out1)), "{file}");
    let mut w = restart_as(w, "obs-1-standby", |_| {}, true);
    wait_status(&mut w.n, "listening", |s| s["state"] == "listening" && s["keyRole"] == "standby");
    let p = w.poll(None);
    assert!(p["batchSeq"].as_u64().unwrap() > out1 && p["batchKey"] == hex(&w.d.addr("obs-1-standby")).as_str(), "{p}");
}

// ---- B5 diagnostics (reported by sustained_load_and_floods_at_the_production_limits, never asserted) --------------------
/// TcpExt counters from /proc/net/netstat that show listen-queue and TIME_WAIT pressure.
fn tcp_ext() -> HashMap<String, i64> {
    let t = std::fs::read_to_string("/proc/net/netstat").unwrap_or_default();
    let lines: Vec<&str> = t.lines().filter(|l| l.starts_with("TcpExt:")).collect();
    let mut out = HashMap::new();
    if lines.len() == 2 {
        for (k, v) in lines[0].split_whitespace().zip(lines[1].split_whitespace()).skip(1) {
            if ["ListenOverflows", "ListenDrops", "TCPTimeWaitOverflow", "TCPBacklogDrop", "TCPReqQFullDrop", "TCPReqQFullDoCookies", "SyncookiesSent", "TW", "TCPAbortOnData"].contains(&k) {
                out.insert(k.to_string(), v.parse().unwrap_or(0));
            }
        }
    }
    out
}
/// Per thread of this process: name, CPU (utime + stime, ms), run-queue wait (ms, schedstat), involuntary switches.
fn tasks() -> HashMap<u64, (String, f64, f64, u64)> {
    let mut out = HashMap::new();
    let tick = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
    for e in std::fs::read_dir("/proc/self/task").into_iter().flatten().flatten() {
        let Ok(tid) = e.file_name().to_string_lossy().parse::<u64>() else { continue };
        let d = e.path();
        let name = std::fs::read_to_string(d.join("comm")).unwrap_or_default().trim().to_string();
        let stat = std::fs::read_to_string(d.join("stat")).unwrap_or_default();
        let f: Vec<&str> = stat.rsplit_once(')').map(|x| x.1).unwrap_or("").split_whitespace().collect();
        let cpu = if f.len() > 13 { (f[11].parse::<f64>().unwrap_or(0.0) + f[12].parse::<f64>().unwrap_or(0.0)) * 1000.0 / tick } else { 0.0 };
        let wait = std::fs::read_to_string(d.join("schedstat")).ok().and_then(|x| x.split_whitespace().nth(1).and_then(|v| v.parse::<f64>().ok())).map_or(-1.0, |ns| ns / 1e6);
        let nv = std::fs::read_to_string(d.join("status")).unwrap_or_default().lines().find(|l| l.starts_with("nonvoluntary_ctxt_switches")).and_then(|l| l.split_whitespace().nth(1)?.parse().ok()).unwrap_or(0);
        out.insert(tid, (name, cpu, wait, nv));
    }
    out
}
/// Process user and system CPU (s).
fn cpu_split() -> (f64, f64) {
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
    (ru.ru_utime.tv_sec as f64 + ru.ru_utime.tv_usec as f64 / 1e6, ru.ru_stime.tv_sec as f64 + ru.ru_stime.tv_usec as f64 / 1e6)
}
/// A log2-microsecond histogram's percentile (the bucket's upper bound, us).
fn hist_pct(h: &[u64; 32], p: f64) -> u64 {
    let n: u64 = h.iter().sum();
    if n == 0 {
        return 0;
    }
    let want = ((n as f64) * p).ceil() as u64;
    let mut acc = 0;
    for (i, c) in h.iter().enumerate() {
        acc += c;
        if acc >= want {
            return 1u64 << i;
        }
    }
    1 << 31
}
type Diag = (Value, HashMap<String, i64>, HashMap<u64, (String, f64, f64, u64)>, (f64, f64));
#[allow(clippy::too_many_arguments)]
fn b5_diag(d0: &Diag, d1: &Diag, granted: &[u64], offered: &[u64], per_thread: &[u64], other: u64, rr: &[u64; 32], rg: &[u64; 32]) -> String {
    let counters: Vec<String> = d1.0.as_object().map_or(vec![], |m| {
        m.iter().filter_map(|(k, v)| v.as_i64().map(|b| format!("{k} +{}", b - d0.0[k].as_i64().unwrap_or(0)))).collect()
    });
    let tcp: Vec<String> = d1.1.iter().map(|(k, v)| format!("{k} +{}", v - d0.1.get(k).copied().unwrap_or(0))).collect();
    // Threads: the listener ("observer"), the flood clients (named after the test), the rest; CPU and run-queue wait over the phase.
    let mut by: HashMap<&str, (f64, f64, u64, usize)> = HashMap::new();
    for (tid, (name, cpu, wait, nv)) in &d1.2 {
        let (c0, w0, n0) = d0.2.get(tid).map_or((0.0, 0.0, 0), |x| (x.1, x.2.max(0.0), x.3));
        let kind = if name == "observer" { "listener" } else if name.starts_with("sustained_load") { "clients+test" } else { "other" };
        let e = by.entry(kind).or_default();
        e.0 += cpu - c0;
        e.1 += wait.max(0.0) - w0;
        e.2 += nv - n0;
        e.3 += 1;
    }
    let threads: Vec<String> = by.iter().map(|(k, (c, w, n, t))| format!("{k} ({t} threads): CPU {:.0} ms, run-queue wait {:.0} ms, involuntary switches {n}", c, w)).collect();
    let cpus = std::thread::available_parallelism().map_or(0, |n| n.get());
    let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    let pressure = std::fs::read_to_string("/proc/pressure/cpu").unwrap_or_default().lines().next().unwrap_or("n/a").to_string();
    let sock = std::fs::read_to_string("/proc/net/sockstat").unwrap_or_default().lines().find(|l| l.starts_with("TCP:")).unwrap_or("").to_string();
    let (mn, mx) = (per_thread.iter().min().copied().unwrap_or(0), per_thread.iter().max().copied().unwrap_or(0));
    format!(
        "CPUs {cpus}; process CPU user {:.2} s, system {:.2} s; {}; load {}; cpu pressure {pressure}; {sock}; server counters over the phase: {}; kernel TcpExt: {}; clients: Hellos offered per second {:?}, Challenges received per second {:?}, Hellos per client thread {mn}..{mx}, failed reads {other}; round trip (connect to answer) refused p50/p99/max {}/{}/{} us, granted p50/p99/max {}/{}/{} us",
        d1.3 .0 - d0.3 .0,
        d1.3 .1 - d0.3 .1,
        threads.join("; "),
        load.trim(),
        counters.join(", "),
        tcp.join(", "),
        offered,
        granted,
        hist_pct(rr, 0.5),
        hist_pct(rr, 0.99),
        hist_pct(rr, 1.0),
        hist_pct(rg, 0.5),
        hist_pct(rg, 0.99),
        hist_pct(rg, 1.0)
    )
}
/// This thread's CPU (utime + stime) and run-queue wait (schedstat), ms.
fn thread_sched() -> (f64, f64) {
    let tick = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
    let stat = std::fs::read_to_string("/proc/thread-self/stat").unwrap_or_default();
    let f: Vec<&str> = stat.rsplit_once(')').map(|x| x.1).unwrap_or("").split_whitespace().collect();
    let cpu = if f.len() > 13 { (f[11].parse::<f64>().unwrap_or(0.0) + f[12].parse::<f64>().unwrap_or(0.0)) * 1000.0 / tick } else { 0.0 };
    let wait = std::fs::read_to_string("/proc/thread-self/schedstat").ok().and_then(|x| x.split_whitespace().nth(1).and_then(|v| v.parse::<f64>().ok())).map_or(0.0, |ns| ns / 1e6);
    (cpu, wait)
}
/// The host's CPU time by kind (/proc/stat "cpu" line, clock ticks).
fn host_cpu() -> Vec<u64> {
    std::fs::read_to_string("/proc/stat").unwrap_or_default().lines().next().unwrap_or("").split_whitespace().skip(1).filter_map(|v| v.parse().ok()).collect()
}
fn host_delta(a: &[u64], b: &[u64]) -> String {
    let tick = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
    let names = ["user", "nice", "system", "idle", "iowait", "irq", "softirq", "steal"];
    names.iter().enumerate().filter_map(|(i, n)| Some(format!("{n} {:.1}", (b.get(i)?.saturating_sub(*a.get(i)?)) as f64 / tick))).collect::<Vec<_>>().join(", ")
}
/// Every process's name and CPU (utime + stime, clock ticks).
fn processes() -> HashMap<u32, (String, u64)> {
    let mut out = HashMap::new();
    for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else { continue };
        let Ok(stat) = std::fs::read_to_string(e.path().join("stat")) else { continue };
        let name = stat.split_once('(').and_then(|x| x.1.rsplit_once(')')).map_or(String::new(), |x| x.0.to_string());
        let f: Vec<&str> = stat.rsplit_once(')').map(|x| x.1).unwrap_or("").split_whitespace().collect();
        if f.len() > 13 {
            out.insert(pid, (name, f[11].parse::<u64>().unwrap_or(0) + f[12].parse::<u64>().unwrap_or(0)));
        }
    }
    out
}
/// The five processes other than this one that used the most CPU between the two samples.
fn busiest(a: &HashMap<u32, (String, u64)>, b: &HashMap<u32, (String, u64)>) -> String {
    let tick = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
    let me = std::process::id();
    let mut v: Vec<(u64, String, u32)> = b.iter().filter(|(p, _)| **p != me).map(|(p, (n, t))| (t.saturating_sub(a.get(p).map_or(0, |x| x.1)), n.clone(), *p)).filter(|x| x.0 > 0).collect();
    v.sort_by(|x, y| y.0.cmp(&x.0));
    let top: Vec<String> = v.iter().take(5).map(|(t, n, p)| format!("{n}[{p}] {:.1} s", *t as f64 / tick)).collect();
    if top.is_empty() { "none".into() } else { top.join(", ") }
}
fn kernel_settings() -> String {
    let r = |p: &str| std::fs::read_to_string(p).map(|s| s.split_whitespace().collect::<Vec<_>>().join("-")).unwrap_or_else(|_| "n/a".into());
    format!(
        "tcp_max_tw_buckets {}, ip_local_port_range {}, tcp_tw_reuse {}, somaxconn {}, tcp_max_syn_backlog {}",
        r("/proc/sys/net/ipv4/tcp_max_tw_buckets"),
        r("/proc/sys/net/ipv4/ip_local_port_range"),
        r("/proc/sys/net/ipv4/tcp_tw_reuse"),
        r("/proc/sys/net/core/somaxconn"),
        r("/proc/sys/net/ipv4/tcp_max_syn_backlog")
    )
}


/// 2026-12-13 (CI job 151044959269): a flood client's connect whose SYNs go unanswered gives up at the phase's end
/// (`dial_by`) instead of blocking through the kernel's SYN retry schedule (67-134 s on that runner, where a full
/// netfilter conntrack table dropped them). Here SYNs are dropped deterministically, with no firewall: a listener with a
/// backlog of 0 that never accepts drops every SYN once its accept queue is full (Linux).
#[cfg(target_os = "linux")]
#[test]
fn a_flood_connect_never_outlives_its_phase() {
    use std::os::unix::io::FromRawFd;
    // SAFETY: a fresh socket owned by `l`; `a` is a valid sockaddr_in.
    let (l, port) = unsafe {
        let fd = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
        assert!(fd >= 0);
        let mut a: libc::sockaddr_in = std::mem::zeroed();
        a.sin_family = libc::AF_INET as libc::sa_family_t;
        a.sin_addr.s_addr = u32::from_ne_bytes([127, 0, 0, 1]);
        let len = std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t;
        assert_eq!(libc::bind(fd, &a as *const _ as *const libc::sockaddr, len), 0);
        assert_eq!(libc::listen(fd, 0), 0);
        let l = std::net::TcpListener::from_raw_fd(fd);
        let port = l.local_addr().unwrap().port();
        (l, port)
    };
    let (bound, mut held, mut stalled) = (Duration::from_millis(300), vec![], 0);
    for i in 0..8u8 {
        let t = Instant::now();
        match dial_by(port, Ipv4Addr::new(127, 77, 0, 1 + i), t + bound) {
            Some(s) => held.push(s),
            None => stalled += 1,
        }
        // Each attempt ends by its deadline (plus scheduling slack), connected or not: never the SYN retry schedule.
        assert!(t.elapsed() < bound + Duration::from_millis(700), "attempt {i} took {:?}", t.elapsed());
    }
    // Positive control: the full accept queue did drop SYNs (some attempts reached the deadline), and the first
    // connection, which the queue held, was made.
    assert!(stalled > 0 && !held.is_empty(), "connected {}, stalled {stalled}", held.len());
    drop(l);
}

/// 2026-12-13: the sustained-load test's precondition on the three CI runs' offered Hellos per second. The failing run
/// (c644988e, job 151044959269) and the earlier passing one (44d8a960, job 149297917428) both lost their demand inside
/// the measured window (seconds 3..20): from second 8 and from second 14, after which every client's connect was stuck
/// (each counted its one late Hello at index 20). The latest run (fc25fdfc, job 151085166627) offered Hellos every
/// second. The precondition names the first two before any rate is asserted.
#[test]
fn the_sustained_rate_is_measured_only_with_demand_in_every_second() {
    let failing: [u64; 21] = [38550, 39366, 39283, 39202, 39275, 39059, 35108, 31086, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 16];
    let earlier: [u64; 21] = [21593, 21906, 22273, 21964, 22146, 21945, 21958, 22158, 21969, 22185, 21996, 21343, 21898, 20635, 0, 0, 0, 0, 0, 0, 16];
    let mut latest = [61_000u64; 21];
    latest[20] = 0;
    assert_eq!(first_silent_second(&failing, 3, 20), Some(8));
    assert_eq!(first_silent_second(&earlier, 3, 20), Some(14));
    assert_eq!(first_silent_second(&latest, 3, 20), None);
    // The window only: seconds 0..3 (the bucket's burst) and the clamped index 20 are not part of it.
    let mut early_gap = latest;
    early_gap[1] = 0;
    assert_eq!(first_silent_second(&early_gap, 3, 20), None);
    early_gap[19] = 0;
    assert_eq!(first_silent_second(&early_gap, 3, 20), Some(19));
}
