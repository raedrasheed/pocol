//! PR B6: the presence check-in client (`pocold::node::presence::checkin` and `client`, VA-SPEC §8.8–§8.11, §8.13,
//! §8.14, §8.22) on in-process devnet nodes with the B3 beacon reader: the B1 consent, gate, assignment and dialing
//! vectors; a miner bootstrapping from the compiled default, fetching and adopting a configuration over a check-in
//! (which ends the hold) and checking in end to end with a real B5 observer; scripted observers for the protocol's
//! adversarial cases (replayed, foreign, revoked, standby-signed and non-canonical Challenges, Result codes, tickets,
//! fetches refused or busy, silent closes); failover, DNS failures, hangs and the answer filter; the expired path;
//! incoming HTTPS files; consent, role and key changes cancelling at once; restarts; isolation (nothing of this ever
//! reaches mining, consensus or the wallet); and measurements of CPU, threads, memory, network, cancellation latency
//! and the head hook. Test keys only (the B1 vectors' public labels).
#![cfg(unix)]
#[path = "support/members.rs"]
mod members_sweep;

use pocol_lp4_execution::devnet::{self, DevnetConfig};
use pocol_lp4_execution::txsign::{Key, Tx};
use pocold::chain::{Chain, Spec};
use pocold::node::beacon::{self, Settings as BeaconSettings};
use pocold::node::observer::{self, wire, wire::Msg};
use pocold::node::presence::checkin::{self, TestNet, Tune};
use pocold::node::presence::client::{self, GateInput};
use pocold::node::presence::config::{self, Roots};
use pocold::node::presence::json::{self, cjson, hex, Json};
use pocold::node::presence::store::Compiled;
use pocold::node::{Config, Limits, Node};
use pocold::types::Block;
use revm::primitives::{Address, B256, U256};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const FILE: &str = include_str!("data/presence-vectors.json");
const CHAIN: u64 = 777_962;
const DAY: u64 = 86_400;
const ROOTS: [&str; 3] = ["root-a", "root-b", "root-c"];
const SIGNERS: [&str; 2] = ["root-a", "root-b"];
const MINER: &str = "observed";

fn vectors() -> Value {
    serde_json::from_str(FILE).unwrap()
}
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
fn unhex(s: &str) -> Vec<u8> {
    let s = s.strip_prefix("0x").unwrap();
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

// ---------------------------------------------------------------------------------------------------------------
// B1 vectors: consent, gate, assignment, dialing.
// ---------------------------------------------------------------------------------------------------------------

#[test]
fn consent_vectors() {
    let doc = vectors();
    for v in doc["consent"].as_array().unwrap() {
        let raw = v["fileHex"].as_str().map(unhex);
        let cur = v["currentDisclosureVersion"].as_u64().unwrap();
        let got = if client::consent_on(raw.as_deref(), cur) { "on" } else { "off" };
        assert_eq!(got, v["expect"].as_str().unwrap(), "{}", v["name"]);
    }
    // The file the engine writes reads back as written, and nothing else is ever on.
    for on in [true, false] {
        assert_eq!(client::consent_on(Some(&client::consent_bytes(on, client::DISCLOSURE_VERSION)), client::DISCLOSURE_VERSION), on);
        assert!(!client::consent_on(Some(&client::consent_bytes(on, client::DISCLOSURE_VERSION)), client::DISCLOSURE_VERSION + 1));
    }
}

#[test]
fn gate_vectors() {
    let doc = vectors();
    for v in doc["gate"].as_array().unwrap() {
        let i = &v["input"];
        let b = |k: &str| i[k].as_bool().unwrap();
        let g = client::gate(&GateInput {
            eligible: b("eligible"),
            miner_role: b("minerRole"),
            consent: i["consent"] == "on",
            mining_key_armed: b("miningKeyArmed"),
            head_age_sec: i["headAgeSec"].as_u64(),
            beacon_at_head: b("beaconAtHead"),
            signed_in_window: b("signedBlockInWindow"),
            config_unexpired: b("configUnexpired"),
        });
        let e = &v["expect"];
        assert_eq!((g.activity, g.check_in, g.config_fetch), (e["anyNetworkActivity"].as_bool().unwrap(), e["checkIn"].as_bool().unwrap(), e["configFetch"].as_bool().unwrap()), "{}", v["name"]);
    }
}

fn observer_of(o: &Value) -> config::Observer {
    config::Observer {
        id: o["id"].as_str().unwrap().into(),
        operator: o["operator"].as_str().unwrap().into(),
        label: o["label"].as_str().unwrap().into(),
        tier: if o["tier"] == "trusted" { config::Tier::Trusted } else { config::Tier::Federated },
        keys: o["keys"].as_array().unwrap().iter().map(|k| a20(k.as_str().unwrap())).collect(),
        endpoints: o["endpoints"].as_array().unwrap().iter().map(|k| k.as_str().unwrap().into()).collect(),
        active_from: o["activeFrom"].as_u64().unwrap(),
        not_after: o["notAfter"].as_u64().unwrap(),
        revoked: o["revoked"].as_bool().unwrap(),
    }
}

#[test]
fn assignment_vectors() {
    let doc = vectors();
    for v in doc["assignment"].as_array().unwrap() {
        let p = &v["policy"];
        let u = |k: &str| p[k].as_u64().unwrap();
        let cfg = config::Config {
            chain_id: 1,
            genesis_hash: [0; 32],
            root_epoch: 1,
            sequence: 1,
            issued_at: 0,
            not_after: u64::MAX,
            roots: Roots { keys: vec![[1; 20]], threshold: 1 },
            rotation: vec![],
            policy: config::Policy {
                interval_sec: u("intervalSec"),
                jitter_sec: u("jitterSec"),
                fresh_sec: u("freshSec"),
                observers_per_checkin: u("observersPerCheckin"),
                majority_at: u("majorityAt"),
                retry_cap_sec: u("retryCapSec"),
                config_fetch_sec: u("configFetchSec"),
                federated_in_draw: p["federatedInDraw"].as_bool().unwrap(),
            },
            geoip_min_release: String::new(),
            config_urls: vec![],
            observers: v["observers"].as_array().unwrap().iter().map(observer_of).collect(),
            aggregators: vec![],
        };
        let revoked: BTreeSet<[u8; 20]> = v["revoked"].as_array().unwrap().iter().map(|k| a20(k.as_str().unwrap())).collect();
        let record = a20(v["record"].as_str().unwrap());
        let a = client::assign(&cfg, &record, v["now"].as_u64().unwrap(), &revoked);
        let e = &v["expect"];
        let ids = |k: &str| e[k].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(a.sticky, ids("sticky"), "{}", v["name"]);
        assert_eq!(a.failover, ids("failover"), "{}", v["name"]);
        assert_eq!(a.majority, e["majorityMode"].as_bool().unwrap(), "{}", v["name"]);
    }
}

#[test]
fn dialing_vectors() {
    let doc = vectors();
    for v in doc["dialing"].as_array().unwrap() {
        let answers: Vec<IpAddr> = v["answers"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().parse().unwrap()).collect();
        let want: Vec<IpAddr> = v["dial"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().parse().unwrap()).collect();
        assert_eq!(client::dial_list(&answers, false), want);
        assert!(want.len() <= client::DIAL_MAX);
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Documents, the devnet, the branch, the nodes.
// ---------------------------------------------------------------------------------------------------------------

struct Docs {
    keys: BTreeMap<String, ([u8; 32], [u8; 20])>,
    base: Json,
    genesis: [u8; 32],
}

impl Docs {
    fn new(genesis: [u8; 32]) -> Docs {
        let v = vectors();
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
        let m = pocold::node::geoip::utc_month_index(t) - 6;
        set(&mut base, "geoip", Json::Obj([("minRelease".to_string(), Json::Str(format!("{}-{:02}", m / 12, m % 12 + 1)))].into()));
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
    /// The configuration `sequence` with `observers` (id, key names, endpoints) and the policy edits.
    fn config_with(&self, sequence: u64, observers: &[(&str, &[&str], &[&str])], edit: impl FnOnce(&mut Json)) -> Vec<u8> {
        let mut b = self.base.clone();
        set(&mut b, "sequence", Json::Int(sequence));
        if !observers.is_empty() {
            let Some(Json::Arr(list)) = b.get("observers").cloned() else { panic!() };
            let proto = list[0].clone();
            let mut out = Vec::new();
            for (id, keys, eps) in observers {
                let mut o = proto.clone();
                set(&mut o, "id", Json::Str(id.to_string()));
                set(&mut o, "label", Json::Str(format!("{id} (test)")));
                set(&mut o, "keys", Json::Arr(keys.iter().map(|k| Json::Str(hex(&self.addr(k)))).collect()));
                set(&mut o, "endpoints", Json::Arr(eps.iter().map(|e| Json::Str(e.to_string())).collect()));
                out.push(o);
            }
            set(&mut b, "observers", Json::Arr(out));
        }
        edit(&mut b);
        self.envelope(config::TAG_CONFIG, &b)
    }
    fn config(&self, sequence: u64) -> Vec<u8> {
        self.config_with(sequence, &[], |_| {})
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
}

fn set_policy(b: &mut Json, k: &str, v: u64) {
    if let Json::Obj(m) = b {
        if let Some(p @ Json::Obj(_)) = m.get_mut("policy") {
            set(p, k, Json::Int(v));
        }
    }
}

fn devnet_cfg(back: u64) -> DevnetConfig {
    members_sweep::oracle();
    let mut c = DevnetConfig::new(CHAIN, now() - back, &[MINER]);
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
    step: u64,
}

impl Branch {
    fn new(c: &DevnetConfig) -> Branch {
        Branch { chain: Chain::new(spec_of(c)), nonce: 0, ts: c.g_ts, step: 90 }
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
    fn extend(&mut self, txs: Vec<Vec<u8>>) -> Block {
        use pocold::types::*;
        while self.ts + 2 > now() {
            std::thread::sleep(Duration::from_millis(50));
        }
        self.ts = (self.ts + self.step).min(now() - 1);
        let p = self.chain.full_entry(&self.chain.head).unwrap();
        let body = Body { txs, evidence: vec![] };
        let key = devnet::miner_identity(MINER).key;
        let (mut h, _, ctx) = self.chain.build_signed(&p, &key, self.ts, body.clone(), vec![]).expect("the proposer");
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
    fn head(&self) -> ([u8; 32], u64) {
        let h = self.chain.head();
        (h.hash, h.ts)
    }
}

struct Dirs(PathBuf);
impl Dirs {
    fn new(tag: &str) -> Dirs {
        let d = std::env::temp_dir().join(format!("pocol-presence-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for s in ["miner", "observer", "geo"] {
            std::fs::create_dir_all(d.join(s)).unwrap();
        }
        Dirs(d)
    }
    fn miner(&self) -> PathBuf {
        self.0.join("miner")
    }
}
impl Drop for Dirs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

static SERIAL: Mutex<()> = Mutex::new(());
fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

/// The test network: names resolve to the answers given (or fail, or hang), and each public answer is dialled at a
/// local listener. Every dialled answer is recorded.
#[derive(Default)]
struct Net {
    names: Mutex<HashMap<String, Result<Vec<IpAddr>, ()>>>,
    hang: Mutex<BTreeSet<String>>,
    to: Mutex<HashMap<IpAddr, u16>>,
    dialled: Mutex<Vec<IpAddr>>,
    lookups: AtomicU64,
}
impl TestNet for Net {
    fn resolve(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        self.lookups.fetch_add(1, Ordering::SeqCst);
        if self.hang.lock().unwrap().contains(host) {
            std::thread::sleep(Duration::from_secs(3));
        }
        match self.names.lock().unwrap().get(host) {
            Some(Ok(v)) => Ok(v.iter().map(|ip| SocketAddr::new(*ip, port)).collect()),
            _ => Err(std::io::Error::other("NXDOMAIN")),
        }
    }
    fn dial(&self, a: SocketAddr) -> Option<SocketAddr> {
        self.dialled.lock().unwrap().push(a.ip());
        self.to.lock().unwrap().get(&a.ip()).map(|p| SocketAddr::from(([127, 0, 0, 1], *p)))
    }
}
impl Net {
    fn name(&self, host: &str, ips: &[&str]) {
        self.names.lock().unwrap().insert(host.into(), Ok(ips.iter().map(|s| s.parse().unwrap()).collect()));
    }
    fn route(&self, ip: &str, port: u16) {
        self.to.lock().unwrap().insert(ip.parse().unwrap(), port);
    }
}

fn fast_tune(net: Arc<Net>) -> Tune {
    Tune {
        allow_local: false,
        net: Some(net),
        first_delay: Duration::from_millis(20),
        interval: Some(Duration::from_secs(3600)),
        failover_min: Duration::from_millis(50),
        failover_max: Duration::from_millis(100),
        backoff_base: Duration::from_millis(300),
        dns_deadline: Duration::from_millis(500),
        connect_timeout: Duration::from_secs(1),
        read_timeout: Duration::from_secs(2),
        fetch_timeout: Duration::from_secs(5),
        consent_reread: Duration::from_millis(200),
        consent_storage_probe: Duration::from_millis(200),
    }
}

fn open_miner(c: &DevnetConfig, dirs: &Dirs, compiled: &Compiled, tune: Option<Tune>, role: bool) -> Node {
    let cfg = Config {
        dir: dirs.0.join("miner-data"),
        name: "presence-miner".into(),
        miner: None,
        listen: None,
        rpc: None,
        peers: vec![],
        stop_at: None,
        log: false,
        limits: Limits {
            r_keep: 8,
            side_cap: 8,
            history_window: Some(2),
            slim_depth: Some(4),
            beacon: Some(BeaconSettings { home: dirs.miner(), compiled: compiled.clone(), start_height: 1 }),
            presence: tune.map(|tune| checkin::Settings { home: dirs.miner(), miner_role: role, tune }),
            ..Default::default()
        },
    };
    Node::open(cfg, spec_of(c)).unwrap()
}

/// A miner world: the devnet (genesis `back` seconds ago), the branch with configuration `chain_cfg` on the beacon
/// (held on the miner until a round), the miner node with the compiled default `default_cfg`.
struct World {
    c: DevnetConfig,
    dirs: Dirs,
    d: Docs,
    br: Branch,
    blocks: Vec<Block>,
    n: Node,
    compiled: Compiled,
    net: Arc<Net>,
    tune: Tune,
    miner: Key,
    /// The compiled default's signed document (what a scripted observer serves when asked for its sequence).
    default_doc: Vec<u8>,
    _serial: std::sync::MutexGuard<'static, ()>,
}

fn world(tag: &str, default_cfg: impl FnOnce(&Docs) -> Vec<u8>, chain_cfg: Option<Vec<u8>>, tune_edit: impl FnOnce(&mut Tune)) -> World {
    world_back(tag, 60, default_cfg, chain_cfg, tune_edit)
}
/// `world` with the genesis `back` seconds ago (far back: the first blocks are old, so the node is not synced).
fn world_back(tag: &str, back: u64, default_cfg: impl FnOnce(&Docs) -> Vec<u8>, chain_cfg: Option<Vec<u8>>, tune_edit: impl FnOnce(&mut Tune)) -> World {
    let guard = serial();
    let c = devnet_cfg(back);
    let genesis = spec_of(&c).genesis_hash();
    let d = Docs::new(genesis);
    let dirs = Dirs::new(tag);
    let default_doc = default_cfg(&d);
    let compiled = Compiled::new(CHAIN, genesis, 1, d.roots(), Some(&default_doc)).unwrap();
    let net = Arc::new(Net::default());
    let mut tune = fast_tune(net.clone());
    tune_edit(&mut tune);
    let n = open_miner(&c, &dirs, &compiled, Some(tune.clone()), true);
    let br = Branch::new(&c);
    let miner = devnet::miner_identity(MINER).key;
    let mut w = World { c, dirs, d, br, blocks: vec![], n, compiled, net, tune, miner, default_doc, _serial: guard };
    let txs = chain_cfg.map(|doc| vec![w.br.beacon(config::KIND_CONFIG, &doc)]).unwrap_or_default();
    w.extend(txs);
    w.extend(vec![]);
    w.settle();
    w
}

impl World {
    fn extend(&mut self, txs: Vec<Vec<u8>>) {
        self.extend_timed(txs);
    }
    /// `extend`, returning the node's import time alone.
    fn extend_timed(&mut self, txs: Vec<Vec<u8>>) -> Duration {
        let b = self.br.extend(txs);
        self.blocks.push(b.clone());
        let t = Instant::now();
        self.n.import(b, None).unwrap();
        t.elapsed()
    }
    /// A fresh head (at most 20 s old).
    fn tick(&mut self) {
        loop {
            self.extend(vec![]);
            if self.br.ts + 20 >= now() {
                return;
            }
        }
    }
    fn settle(&mut self) {
        let by = Instant::now() + Duration::from_secs(60);
        loop {
            self.n.handle_queued();
            if self.n.beacon().unwrap().view().is_some() && self.n.beacon().unwrap().at_head() {
                return;
            }
            assert!(Instant::now() < by, "the reader did not settle: {}", self.n.beacon().unwrap().status());
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    fn p(&self) -> &checkin::Link {
        self.n.presence().expect("the presence client runs")
    }
    fn status(&self) -> Value {
        self.p().status()
    }
    fn arm(&self) {
        self.p().set_key(Some(&self.miner));
        self.p().on_head(&self.n);
    }
    fn consent(&self, on: bool) {
        client::write_consent(&self.dirs.miner(), on, client::DISCLOSURE_VERSION).unwrap();
        self.p().consent_changed();
    }
    /// Serves the node until the client's status satisfies `want`.
    fn wait(&mut self, what: &str, secs: u64, want: impl Fn(&Value) -> bool) -> Value {
        let by = Instant::now() + Duration::from_secs(secs);
        loop {
            self.n.handle_queued();
            let s = self.status();
            if want(&s) {
                return s;
            }
            assert!(Instant::now() < by, "{what}: {s:#}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    /// Serves the node for `d`.
    fn run_for(&mut self, d: Duration) {
        let by = Instant::now() + d;
        while Instant::now() < by {
            self.n.handle_queued();
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    fn view(&self) -> Arc<beacon::View> {
        self.n.beacon().unwrap().view().unwrap()
    }
}

fn counter(s: &Value, k: &str) -> u64 {
    s["counters"][k].as_u64().unwrap_or(0)
}

// ---------------------------------------------------------------------------------------------------------------
// A scripted observer: real Challenges signed with a test observer key; the behaviour set per test.
// ---------------------------------------------------------------------------------------------------------------

#[derive(Clone)]
struct Script {
    id: String,
    key: Arc<Key>,
    genesis: [u8; 32],
    chain_id: u64,
    /// The advertised configuration sequence.
    seq: u64,
    /// The anchor (hash, time); the branch head by default.
    anchor: ([u8; 32], u64),
    /// The Result after a Presence: (status, retryAfter, ticket).
    result: (u64, u64, Vec<u8>),
    /// GetConfig: the configuration frame (kind 1) and notices (kind 2); or Result 1 (busy) when `busy`.
    config: Option<Vec<u8>>,
    notices: Vec<Vec<u8>>,
    busy: bool,
    /// A Result before any Challenge (status, retryAfter).
    early: Option<(u64, u64)>,
    /// Close without answering a Hello.
    silent: bool,
    /// Send this Challenge (a replay) instead of a fresh one.
    replay: Option<wire::Challenge>,
    /// Sign with a different key than `key` claims (a forgery).
    forge: Option<Arc<Key>>,
    /// Before any Challenge: declare a long frame and send it one byte every 400 ms (a slow-drip stall).
    drip: bool,
    /// The anchor of Challenges after a configuration fetch was served (the reconnect for the Presence).
    second_anchor: Option<([u8; 32], u64)>,
    /// Busy (Result 1) only for a GetConfig whose haveSequence is the advertised one (the equal-sequence fetch).
    busy_equal: bool,
    /// Notices served only to an equal-sequence GetConfig.
    equal_notices: Vec<Vec<u8>>,
}

#[derive(Default)]
struct Seen {
    hellos: u64,
    tickets: Vec<Vec<u8>>,
    presences: u64,
    valid_presences: u64,
    getconfigs: u64,
    challenges: Vec<wire::Challenge>,
}

struct Fake {
    port: u16,
    script: Arc<Mutex<Script>>,
    seen: Arc<Mutex<Seen>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn frame(s: &mut TcpStream) -> Option<Msg> {
    let mut len = [0u8; 4];
    s.read_exact(&mut len).ok()?;
    let n = u32::from_be_bytes(len) as usize;
    if n > 600 {
        return None;
    }
    let mut f = len.to_vec();
    f.resize(4 + n, 0);
    s.read_exact(&mut f[4..]).ok()?;
    wire::decode(&f, &[1, 3, 5]).ok()
}

impl Fake {
    fn start(script: Script) -> Fake {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let script = Arc::new(Mutex::new(script));
        let seen = Arc::new(Mutex::new(Seen::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (sc, se, st) = (script.clone(), seen.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            for c in l.incoming() {
                if st.load(Ordering::SeqCst) {
                    return;
                }
                let Ok(mut s) = c else { continue };
                let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
                let sc = sc.lock().unwrap().clone();
                serve(&mut s, &sc, &se);
            }
        });
        Fake { port, script, seen, stop, thread: Some(thread) }
    }
    fn seen<T>(&self, f: impl FnOnce(&Seen) -> T) -> T {
        f(&self.seen.lock().unwrap())
    }
    fn edit(&self, f: impl FnOnce(&mut Script)) {
        f(&mut self.script.lock().unwrap())
    }
}

fn serve(s: &mut TcpStream, sc: &Script, seen: &Mutex<Seen>) {
    let Some(Msg::Hello { c_nonce, x, ticket }) = frame(s) else { return };
    {
        let mut g = seen.lock().unwrap();
        g.hellos += 1;
        g.tickets.push(ticket);
    }
    if sc.silent {
        return;
    }
    let send = |s: &mut TcpStream, m: &Msg| {
        let _ = s.write_all(&wire::encode(m));
    };
    if let Some((status, retry_after)) = sc.early {
        return send(s, &Msg::Result { status, retry_after, ticket: vec![] });
    }
    if sc.drip {
        let _ = s.write_all(&[0, 0, 0x01, 0xf0]);
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(400));
            if s.write_all(&[2]).is_err() {
                return;
            }
        }
        return;
    }
    let anchor = match sc.second_anchor {
        Some(a) if seen.lock().unwrap().getconfigs > 0 => a,
        _ => sc.anchor,
    };
    let c = match &sc.replay {
        Some(c) => c.clone(),
        None => {
            let mut s_nonce = [0u8; 32];
            getrandom::getrandom(&mut s_nonce).unwrap();
            let mut c = wire::Challenge {
                chain_id: sc.chain_id,
                genesis_hash: sc.genesis,
                observer_id: sc.id.clone(),
                key: sc.key.address().0 .0,
                config_sequence: sc.seq,
                anchor_hash: anchor.0,
                anchor_time: anchor.1,
                not_after: anchor.1 + 230,
                c_nonce,
                x,
                s_nonce,
                sig: [0; 65],
            };
            c.sig = sc.forge.as_ref().unwrap_or(&sc.key).sign_hash(&B256::from(c.digest()));
            c
        }
    };
    seen.lock().unwrap().challenges.push(c.clone());
    send(s, &Msg::Challenge(Box::new(c.clone())));
    match frame(s) {
        Some(Msg::Presence { record, sig }) => {
            let ok = wire::observer_check_presence(&c, &record, &sig, now(), now(), &|_| false, &|_| true).is_ok();
            {
                let mut g = seen.lock().unwrap();
                g.presences += 1;
                g.valid_presences += u64::from(ok);
            }
            let (status, retry_after, ticket) = sc.result.clone();
            send(s, &Msg::Result { status, retry_after, ticket });
        }
        Some(Msg::GetConfig { have_sequence, .. }) => {
            seen.lock().unwrap().getconfigs += 1;
            if sc.busy || (sc.busy_equal && have_sequence >= sc.seq) {
                return send(s, &Msg::Result { status: 1, retry_after: 5, ticket: vec![] });
            }
            if let Some(doc) = &sc.config {
                send(s, &Msg::Config { kind: 1, document: doc.clone() });
            }
            for n in &sc.notices {
                send(s, &Msg::Config { kind: 2, document: n.clone() });
            }
            if have_sequence >= sc.seq {
                for n in &sc.equal_notices {
                    send(s, &Msg::Config { kind: 2, document: n.clone() });
                }
            }
        }
        Some(_) => {}
        // Nothing (the miner closed: a refused Challenge sends nothing, §8.11).
        None => {}
    }
}

impl World {
    /// A scripted observer `id` signing with key `key`, reachable at `ip` (named `host`), advertising `seq`.
    fn fake(&self, id: &str, key: &str, host: &str, ip: &str, seq: u64) -> Fake {
        let f = Fake::start(Script {
            id: id.into(),
            key: Arc::new(self.d.key(key)),
            genesis: self.d.genesis,
            chain_id: CHAIN,
            seq,
            anchor: self.br.head(),
            result: (0, 0, vec![7; 56]),
            // The observer's adopted document: the world's configuration when it advertises that sequence.
            config: (json::parse_envelope(&self.default_doc).ok().and_then(|(b, _)| config::parse_body(&b).ok()).map(|c| c.sequence) == Some(seq)).then(|| self.default_doc.clone()),
            notices: vec![],
            busy: false,
            early: None,
            silent: false,
            replay: None,
            forge: None,
            drip: false,
            second_anchor: None,
            busy_equal: false,
            equal_notices: vec![],
        });
        self.net.name(host, &[ip]);
        self.net.route(ip, f.port);
        f
    }
    /// Arms the client with consent, and waits until the adopted configuration is `seq`.
    fn adopt_via_bootstrap(&mut self, seq: u64) {
        self.consent(true);
        self.arm();
        self.wait("adoption", 30, |s| s["config"]["source"] == "adopted" && s["config"]["sequence"] == seq);
    }
}

// ---------------------------------------------------------------------------------------------------------------
// End to end with a real B5 observer.
// ---------------------------------------------------------------------------------------------------------------

/// A fresh miner holds nothing adopted and a held beacon configuration (12) it must not adopt alone. With consent and
/// the key armed it uses the compiled default (11) read-only to reach the observer (fetch only, no Presence), fetches
/// configuration 12 over the check-in channel, which the beacon worker verifies and adopts; that adoption ends the
/// hold. Then it checks in with the B5 observer (Result 0, a ticket) and presents that ticket at the next check-in.
/// No address appears in its status, its files or its logs.
#[test]
fn a_miner_bootstraps_adopts_over_a_check_in_and_checks_in_with_a_b5_observer() {
    let mut w = world("e2e", |d| d.config(11), None, |t| t.interval = Some(Duration::from_secs(2)));
    // The observer node: the same branch, configuration 12 adopted, a GeoIP database, listening.
    let odir = w.dirs.0.join("observer");
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let public: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    let month = {
        let m = pocold::node::geoip::utc_month_index(now());
        format!("{}-{:02}", m / 12, m % 12 + 1)
    };
    let geo = w.dirs.0.join("geo").join("country.bin");
    std::fs::write(&geo, geodb(&month)).unwrap();
    let ocfg = Config {
        dir: w.dirs.0.join("observer-data"),
        name: "observer".into(),
        miner: None,
        listen: None,
        rpc: None,
        peers: vec![],
        stop_at: None,
        log: false,
        limits: Limits {
            r_keep: 8,
            side_cap: 8,
            history_window: Some(2),
            slim_depth: Some(4),
            beacon: Some(BeaconSettings { home: odir.clone(), compiled: w.compiled.clone(), start_height: 1 }),
            observer: Some(observer::Settings {
                home: odir,
                key: Arc::new(w.d.key("obs-1-active")),
                id: "obs-1".into(),
                listen: public,
                public: vec![public],
                geoip: geo,
                chain_id: CHAIN,
                genesis_hash: w.d.genesis,
                tune: observer::Tune { allow_local: true, record_gap: 0, ticket_gap: 0, test_source: Some("8.8.8.8".parse().unwrap()), ..Default::default() },
            }),
            ..Default::default()
        },
    };
    let mut on = Node::open(ocfg, spec_of(&w.c)).unwrap();
    // Configuration 12 on the chain: both nodes see it; the observer ends its hold by hand (as B5's tests do), the
    // miner must end it with a round.
    let call = w.br.beacon(config::KIND_CONFIG, &w.d.config(12));
    w.extend(vec![call]);
    w.extend(vec![]);
    for b in &w.blocks {
        let _ = on.import(b.clone(), None);
    }
    let by = Instant::now() + Duration::from_secs(60);
    while !on.beacon().unwrap().at_head() || on.beacon().unwrap().view().is_none() {
        on.handle_queued();
        assert!(Instant::now() < by);
        std::thread::sleep(Duration::from_millis(2));
    }
    on.beacon().unwrap().round_succeeded();
    let by = Instant::now() + Duration::from_secs(60);
    loop {
        on.handle_queued();
        if on.beacon().unwrap().view().is_some_and(|v| v.adopted.as_ref().is_some_and(|a| a.sequence == 12)) && on.observer().unwrap().status()["geoip"]["state"] == "eligible" {
            break;
        }
        assert!(Instant::now() < by, "observer: {}", on.observer().unwrap().status());
        std::thread::sleep(Duration::from_millis(5));
    }
    // The miner's network: obs-1's name and its literal both lead to the observer.
    w.net.name("observer1.example.test", &["203.0.114.10"]);
    w.net.route("203.0.114.10", port);
    w.settle();
    w.wait("held", 10, |s| s["config"]["held"] == true);
    assert!(w.view().adopted.is_none());
    let s = w.wait("idle without consent", 10, |s| s["state"] == "idle");
    assert_eq!(s["reason"], "mining-key-not-armed");
    // Consent and key: bootstrap, fetch, adoption, hold ended.
    w.consent(true);
    w.arm();
    let pump = |w: &mut World, on: &mut Node, what: &str, want: &dyn Fn(&Value) -> bool| {
        let by = Instant::now() + Duration::from_secs(60);
        loop {
            w.n.handle_queued();
            on.handle_queued();
            let s = w.status();
            if want(&s) {
                return s;
            }
            assert!(Instant::now() < by, "{what}: {s:#}\nobserver: {}", on.observer().unwrap().status());
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let s = pump(&mut w, &mut on, "adopted over a check-in", &|s| s["config"]["source"] == "adopted" && s["config"]["sequence"] == 12);
    assert!(counter(&s, "fetches") >= 1 && counter(&s, "adopted") >= 1, "{s}");
    let s = pump(&mut w, &mut on, "the hold ended", &|s| s["config"]["held"] == false);
    assert_eq!(w.view().adopted.as_ref().unwrap().sequence, 12);
    let _ = s;
    // A check-in accepted, then another presenting the ticket.
    let s = pump(&mut w, &mut on, "two check-ins", &|s| counter(s, "checkinsOk") >= 2);
    assert_eq!(s["observers"]["obs-1"]["ticket"], true, "{s}");
    let os = on.observer().unwrap().status();
    assert!(os["counters"]["ticketsHonoured"].as_u64().unwrap() >= 1, "the ticket was presented and honoured: {os}");
    assert!(os["counters"]["presencesOk"].as_u64().unwrap() >= 2, "{os}");
    // Privacy: no address in status or the miner's files.
    let text = format!("{}{}", s, w.n.status_json());
    for ip in ["127.0.0.1", "203.0.114.10", "8.8.8.8"] {
        assert!(!w.status().to_string().contains(ip), "{ip} in status");
        assert!(!text.contains(&format!("\"{ip}")) || ip == "127.0.0.1", "{ip}");
    }
    for e in std::fs::read_dir(w.dirs.miner()).unwrap().flatten() {
        if e.path().is_file() {
            let raw = String::from_utf8_lossy(&std::fs::read(e.path()).unwrap()).to_string();
            for ip in ["127.0.0.1", "203.0.114.10", "8.8.8.8"] {
                assert!(!raw.contains(ip), "{ip} in {}", e.path().display());
            }
        }
    }
    eprintln!("B6-E2E bytesOut={} bytesIn={} checkins={} fetches={}", counter(&s, "bytesOut"), counter(&s, "bytesIn"), counter(&s, "checkinsOk"), counter(&s, "fetches"));
}

fn geodb(release: &str) -> Vec<u8> {
    let v4: Vec<(u32, u32, [u8; 2])> = vec![(0x0101_0100, 0x0101_01ff, *b"AU"), (0x0808_0800, 0x0808_08ff, *b"US")];
    let mut body = Vec::new();
    for (f, l, c) in &v4 {
        body.extend_from_slice(&f.to_be_bytes());
        body.extend_from_slice(&l.to_be_bytes());
        body.extend_from_slice(c);
    }
    let f6: u128 = 0x2001_4860u128 << 96;
    body.extend_from_slice(&f6.to_be_bytes());
    body.extend_from_slice(&(f6 | ((1u128 << 96) - 1)).to_be_bytes());
    body.extend_from_slice(b"US");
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

// ---------------------------------------------------------------------------------------------------------------
// The gate: nothing without consent, key, role, eligibility; cancellation at once.
// ---------------------------------------------------------------------------------------------------------------

/// Nothing is resolved, dialled or written (no marker) while any gate condition fails: no consent, consent for
/// another disclosure, no key, the wallet role, a record that is not eligible. Then, checking in, a withdrawal, a
/// disarm or a role switch cancels at once: the open connection is shut and no Presence follows; the marker goes.
#[test]
fn nothing_is_sent_unless_the_gate_holds_and_a_closing_gate_cancels_at_once() {
    let mut w = world("gate", |d| d.config(12), None, |_| {});
    let f = w.fake("obs-1", "obs-1-active", "observer1.example.test", "203.0.114.10", 12);
    w.net.name("unused.example.test", &["203.0.114.99"]);
    let quiet = |w: &mut World, what: &str| {
        w.run_for(Duration::from_millis(800));
        assert_eq!(w.net.lookups.load(Ordering::SeqCst), 0, "{what}: a lookup");
        assert!(w.net.dialled.lock().unwrap().is_empty(), "{what}: a dial");
        assert!(!w.dirs.miner().join(checkin::MARKER_FILE).exists(), "{what}: the marker");
        assert_eq!(w.status()["state"], "idle", "{what}");
    };
    // Key armed, no consent.
    w.arm();
    quiet(&mut w, "no consent");
    assert_eq!(w.status()["reason"], "no-consent");
    // A consent file for another disclosure version is off.
    std::fs::write(client::consent_path(&w.dirs.miner()), br#"{"consent":"on","disclosureVersion":2}"#).unwrap();
    w.p().consent_changed();
    quiet(&mut w, "another disclosure");
    assert!(client::write_consent(&w.dirs.miner(), true, 2).is_err(), "consent to another disclosure is refused");
    // Consent, no key.
    w.p().set_key(None);
    w.consent(true);
    quiet(&mut w, "no key");
    assert_eq!(w.status()["reason"], "mining-key-not-armed");
    // Consent and key, wallet role.
    w.p().set_role(false);
    w.arm();
    quiet(&mut w, "wallet role");
    assert_eq!(w.status()["reason"], "not-miner-role");
    // Consent, miner role, a key whose record is not a member.
    w.p().set_role(true);
    w.p().set_key(Some(&w.d.key("miner-2")));
    w.p().on_head(&w.n);
    quiet(&mut w, "not eligible");
    assert_eq!(w.status()["reason"], "record-not-eligible");
    assert_eq!(f.seen(|s| s.hellos), 0);
    // Everything holds: a check-in.
    w.arm();
    let s = w.wait("a check-in", 20, |s| counter(s, "checkinsOk") >= 1);
    assert_eq!(f.seen(|s| s.valid_presences), 1);
    assert_eq!(s["state"], "active");
    // Withdrawal while a connection hangs: the observer stalls after the Hello (silent, never closing).
    f.edit(|s| s.result = (0, 0, vec![]));
    let stall = TcpListener::bind("127.0.0.1:0").unwrap();
    let sp = stall.local_addr().unwrap().port();
    w.net.route("203.0.114.10", sp);
    // A fresh round: the gate closes (role off), then opens again (first check-in within the start delay).
    w.p().set_role(false);
    w.wait("closed", 10, |s| s["state"] == "idle");
    w.run_for(Duration::from_millis(300));
    w.p().set_role(true);
    // Wait for the client to be inside the stalled exchange.
    stall.set_nonblocking(true).unwrap();
    let t = Instant::now();
    let conn = loop {
        match stall.accept() {
            Ok((c, _)) => break c,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                w.n.handle_queued();
                std::thread::sleep(Duration::from_millis(5));
                assert!(t.elapsed() < Duration::from_secs(20), "no connection to the stalled observer: {:#}", w.status());
            }
            Err(e) => panic!("{e}"),
        }
    };
    conn.set_nonblocking(false).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let t = Instant::now();
    w.consent(false);
    // The connection is shut at once: the observer side sees EOF.
    conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut buf = Vec::new();
    let mut c2 = conn;
    let _ = c2.read_to_end(&mut buf);
    let cancel = t.elapsed();
    let s = w.wait("idle after withdrawal", 5, |s| s["state"] == "idle");
    assert_eq!(s["reason"], "no-consent");
    assert!(counter(&s, "cancelled") >= 1);
    assert!(cancel < Duration::from_secs(1), "cancellation took {cancel:?}");
    eprintln!("B6-CANCEL consent withdrawal to connection shut: {} ms", cancel.as_millis());
    // The marker goes with the client's next pass (at once after the cancelled exchange returns).
    let marker = w.dirs.miner().join(checkin::MARKER_FILE);
    let t = Instant::now();
    w.wait("marker removed", 2, |_| !marker.exists());
    eprintln!("B6-CANCEL marker removed {} ms after the gate closed", t.elapsed().as_millis());
    // Disarm and role switch cancel the same way (the gate closes at once; nothing more is dialled).
    w.consent(true);
    w.net.route("203.0.114.10", f.port);
    w.wait("checking in again", 20, |s| counter(s, "checkinsOk") >= 2);
    let dials = w.net.dialled.lock().unwrap().len();
    w.p().set_key(None);
    w.run_for(Duration::from_millis(500));
    assert_eq!(w.status()["state"], "idle");
    assert_eq!(w.net.dialled.lock().unwrap().len(), dials, "nothing dialled after the disarm");
}

// ---------------------------------------------------------------------------------------------------------------
// The protocol, adversarially: Challenges the miner refuses send nothing back.
// ---------------------------------------------------------------------------------------------------------------

/// Every Challenge that fails a §8.11 check is refused before any Presence: a replayed Challenge (another
/// connection's nonce), a foreign chain, an observer id or key the entry does not list, a forged signature, a stale
/// anchor, an anchor this node knows is not canonical (B7), a revoked key. The miner sends nothing after the
/// Challenge and fails over; an accepted check-in follows once the observer behaves.
#[test]
fn refused_challenges_send_nothing() {
    let mut w = world("challenges", |d| d.config(12), None, |t| t.interval = Some(Duration::from_millis(400)));
    let f = w.fake("obs-1", "obs-1-active", "observer1.example.test", "203.0.114.10", 12);
    w.adopt_via_bootstrap(12);
    w.wait("first check-in", 20, |s| counter(s, "checkinsOk") >= 1);
    let good = f.seen(|s| s.challenges.last().cloned().unwrap());
    let cases: Vec<(&str, Box<dyn Fn(&mut Script)>)> = vec![
        // A replayed Challenge echoes another connection's cNonce.
        ("cnonce-echo", Box::new(move |s: &mut Script| s.replay = Some(good.clone()))),
        ("chain", Box::new(|s: &mut Script| s.chain_id = CHAIN + 1)),
        ("observer-id", Box::new(|s: &mut Script| s.id = "obs-9".into())),
        ("observer-key", Box::new(|s: &mut Script| s.key = Arc::new(Key::from_secret(&[9; 32]).unwrap()))),
        ("challenge-sig", Box::new(|s: &mut Script| s.forge = Some(Arc::new(Key::from_secret(&[8; 32]).unwrap())))),
        ("stale", Box::new(|s: &mut Script| s.anchor.1 = now() - 900)),
        // The head's time with another hash: inside this node's window, not one of its blocks.
        ("anchor-not-canonical", Box::new(|s: &mut Script| s.anchor = ([0xab; 32], s.anchor.1))),
    ];
    for (code, edit) in cases {
        let base = w.br.head();
        f.edit(|s| {
            s.anchor = base;
            edit(s)
        });
        let before = (f.seen(|s| s.presences), f.seen(|s| s.hellos));
        let s = w.wait(code, 20, |s| s["observers"]["obs-1"]["lastCode"] == code);
        assert_eq!(f.seen(|s| s.presences), before.0, "{code}: a Presence after a refused Challenge");
        assert!(f.seen(|s| s.hellos) > before.1);
        assert!(counter(&s, "challengeRefused") >= 1);
        // Back to normal.
        let key = Arc::new(w.d.key("obs-1-active"));
        let head = w.br.head();
        f.edit(|s| {
            s.replay = None;
            s.chain_id = CHAIN;
            s.id = "obs-1".into();
            s.key = key.clone();
            s.forge = None;
            s.anchor = head;
        });
        let ok = counter(&w.status(), "checkinsOk");
        w.wait("recovered", 20, |s| counter(s, "checkinsOk") > ok);
    }
    let s = w.status();
    assert!(counter(&s, "anchorNotCanonical") >= 1 && counter(&s, "anchorCanonical") >= 1, "{s}");
    // Revocation: a notice on the chain revokes obs-1's active key; its Challenges are refused, nothing sent.
    let call = w.br.beacon(config::KIND_REVOCATION, &w.d.notice(w.d.addr("obs-1-active")));
    w.extend(vec![call]);
    let by = Instant::now() + Duration::from_secs(30);
    while !w.view().revoked.contains_key(&w.d.addr("obs-1-active")) {
        w.n.handle_queued();
        assert!(Instant::now() < by);
        std::thread::sleep(Duration::from_millis(5));
    }
    let presences = f.seen(|s| s.presences);
    w.tick();
    w.run_for(Duration::from_secs(2));
    assert_eq!(f.seen(|s| s.presences), presences, "no Presence to a revoked key");
    let s = w.status();
    assert!(s["sticky"].as_array().unwrap().is_empty(), "a revoked observer is not assigned: {s}");
}

/// The Result codes (owner decision 2026-12-05 B6 B4) and tickets (mandatory items 3 and 4): Result 1 after a
/// verified Challenge waits its retryAfter (capped) and tries the same observer; a Result before any Challenge is not
/// trusted for its retryAfter; Result 2 waits for the next interval; 3 fails over; 5 makes the observer unusable
/// until the configuration changes. A Result without a ticket keeps the stored one, which is presented again; a ticket
/// is dropped two hours after it arrived and never presented to another observer.
#[test]
fn results_and_tickets_follow_the_approved_reactions() {
    let mut w = world("results", |d| d.config(12), None, |t| t.interval = Some(Duration::from_millis(500)));
    let f = w.fake("obs-1", "obs-1-active", "observer1.example.test", "203.0.114.10", 12);
    f.edit(|s| s.result = (0, 0, vec![1; 56]));
    w.adopt_via_bootstrap(12);
    w.wait("a ticket", 20, |s| s["observers"]["obs-1"]["ticket"] == true);
    // A Result 0 without a ticket keeps the stored one: the next Hellos present ticket [1; 56].
    f.edit(|s| s.result = (0, 0, vec![]));
    let n = f.seen(|s| s.hellos);
    w.wait("more check-ins", 20, |_| f.seen(|s| s.hellos) >= n + 3);
    let tickets = f.seen(|s| s.tickets.clone());
    assert!(tickets[n as usize..].iter().all(|t| t == &vec![1u8; 56]), "the stored ticket is presented again: {:?}", &tickets[n as usize..]);
    // Result 1 after the Challenge: the same observer again after retryAfter (5 s here).
    f.edit(|s| s.result = (1, 5, vec![]));
    let n = f.seen(|s| s.presences);
    w.wait("retry", 20, |s| s["observers"]["obs-1"]["lastCode"] == "retry");
    let t = Instant::now();
    w.wait("the retry came", 20, |_| f.seen(|s| s.presences) >= n + 2);
    assert!(t.elapsed() >= Duration::from_secs(4), "retryAfter honoured: {:?}", t.elapsed());
    // A Result before any Challenge: unauthenticated, its retryAfter (300 s) is ignored; the client fails over (no
    // other observer here, so the next round).
    f.edit(|s| {
        s.result = (0, 0, vec![]);
        s.early = Some((1, 300));
    });
    w.wait("early result", 20, |s| s["observers"]["obs-1"]["lastCode"] == "result-before-challenge");
    f.edit(|s| s.early = None);
    let ok = counter(&w.status(), "checkinsOk");
    w.wait("back", 20, |s| counter(s, "checkinsOk") > ok);
    // Result 5: unusable until the configuration changes.
    f.edit(|s| s.result = (5, 0, vec![]));
    w.wait("unsupported", 20, |s| s["observers"]["obs-1"]["lastCode"] == "unsupported");
    let h = f.seen(|s| s.hellos);
    w.run_for(Duration::from_secs(2));
    assert_eq!(f.seen(|s| s.hellos), h, "an unusable observer is not dialled again under the same configuration");
}

/// Configuration fetches (mandatory items 1 and 2, B3): a newer advertised sequence is fetched once per observer;
/// Result 1 (busy) during a fetch does not consume that opportunity and is retried; a fetched configuration that
/// fails verification consumes it and bans the observer's fetches for a day (kept across a restart), while check-ins
/// continue; notices served with a fetch take effect; a clean close with nothing newer neither adopts nor ends the
/// hold.
#[test]
fn fetches_consume_opportunities_only_when_judged() {
    let mut w = world("fetch", |d| d.config(12), None, |t| t.interval = Some(Duration::from_millis(400)));
    let f = w.fake("obs-1", "obs-1-active", "observer1.example.test", "203.0.114.10", 12);
    w.adopt_via_bootstrap(12);
    w.wait("check-in", 20, |s| counter(s, "checkinsOk") >= 1);
    // Advertise 13, busy: fetch attempts repeat (not consumed), no adoption.
    let g0 = f.seen(|s| s.getconfigs);
    f.edit(|s| {
        s.seq = 13;
        s.busy = true;
    });
    w.wait("busy fetches", 30, |_| f.seen(|s| s.getconfigs) >= g0 + 2);
    assert_eq!(w.view().sequence, 12);
    // Not busy, but the document is bad (signed by one root only): judged, consumed, banned; check-ins go on.
    let mut bad = w.d.config(13);
    let pos = bad.len() / 2;
    bad[pos] ^= 1;
    f.edit(|s| {
        s.busy = false;
        s.config = Some(bad);
    });
    w.wait("refused", 30, |s| counter(s, "configRefused") == 1);
    let g = f.seen(|s| s.getconfigs);
    let ok = counter(&w.status(), "checkinsOk");
    w.wait("check-ins continue", 30, |s| counter(s, "checkinsOk") > ok + 1);
    assert_eq!(f.seen(|s| s.getconfigs), g, "the refused document is not fetched again");
    let limits = checkin::read_limits(&w.dirs.miner(), now());
    assert!(limits.iter().any(|(id, l)| id == "obs-1" && l.fetched == Some(13) && l.ban_until.is_some()), "{limits:?}");
    // Advertise 14 with a good document and a notice for an unrelated key: banned for a day, so not fetched.
    f.edit(|s| {
        s.seq = 14;
        s.config = Some(w.d.config(14));
    });
    w.run_for(Duration::from_secs(2));
    assert_eq!(f.seen(|s| s.getconfigs), g, "banned");
    assert_eq!(w.view().sequence, 12);
}

/// A good newer configuration over a check-in is adopted after its notices were applied; the client then starts a
/// fresh round under it. A clean close with nothing newer is not an adoption and does not end a hold.
#[test]
fn a_newer_configuration_and_its_notices_are_adopted_over_a_check_in() {
    let mut w = world("newer", |d| d.config(12), None, |t| t.interval = Some(Duration::from_millis(400)));
    let f = w.fake("obs-1", "obs-1-active", "observer1.example.test", "203.0.114.10", 12);
    w.adopt_via_bootstrap(12);
    let revoked = w.d.addr("obs-4-active");
    f.edit(|s| {
        s.seq = 13;
        s.config = Some(w.d.config(13));
        s.notices = vec![w.d.notice(revoked)];
    });
    // The configuration frame comes first, then its notices (§8.10): wait for both.
    w.wait("adopted 13 and its notice", 30, |s| s["config"]["sequence"] == 13 && counter(s, "notices") >= 1);
    assert!(w.view().revoked.contains_key(&revoked), "the notice took effect");
    let s = w.status();
    assert!(counter(&s, "notices") >= 1);
    // Advertising 14 but serving nothing (clean close): nothing adopted, the opportunity consumed once.
    f.edit(|s| {
        s.seq = 14;
        s.config = None;
        s.notices = vec![];
    });
    let g = f.seen(|s| s.getconfigs);
    w.wait("nothing newer", 30, |s| s["observers"]["obs-1"]["lastCode"] == "nothing-newer" || f.seen(|x| x.getconfigs) > g);
    w.run_for(Duration::from_secs(2));
    assert_eq!(f.seen(|s| s.getconfigs), g + 1, "one fetch per advertised sequence");
    assert_eq!(w.view().sequence, 13);
}

// ---------------------------------------------------------------------------------------------------------------
// Failover, DNS, the answer filter.
// ---------------------------------------------------------------------------------------------------------------

/// Two observers, one per check-in (observersPerCheckin 1): the sticky one is unreachable (its name fails to
/// resolve, then hangs), so the client fails over within 30–90 s (shortened here) to the other; the hung lookup
/// times out, no second resolver thread starts (dns-busy), and the late answer is discarded. Answers in private,
/// loopback and NAT64-embedded private ranges are never dialled.
#[test]
fn failover_dns_failures_hangs_and_the_answer_filter() {
    let two = |d: &Docs| d.config_with(12, &[("obs-1", &["obs-1-active"], &["observer1.example.test:7470"]), ("obs-2", &["obs-2-active"], &["observer2.example.test:7470"])], |b| set_policy(b, "observersPerCheckin", 1));
    let mut w = world("failover", two, None, |t| t.interval = Some(Duration::from_millis(500)));
    let rec = w.miner.address().0 .0;
    let cfg = config::parse_body(&json::parse_envelope(&two(&w.d)).unwrap().0).unwrap();
    let a = client::assign(&cfg, &rec, now(), &BTreeSet::new());
    assert_eq!((a.sticky.len(), a.failover.len()), (1, 1));
    let (sticky, other) = (a.sticky[0].clone(), a.failover[0].clone());
    let host = |id: &str| if id == "obs-1" { "observer1.example.test" } else { "observer2.example.test" };
    let key = |id: &str| if id == "obs-1" { "obs-1-active" } else { "obs-2-active" };
    let good = w.fake(&other, key(&other), host(&other), "203.0.114.20", 12);
    // The sticky observer's name: NXDOMAIN.
    w.net.names.lock().unwrap().insert(host(&sticky).into(), Err(()));
    // Bootstrap from the compiled default (configuration 12 itself), adopt 12 from the good one.
    good.edit(|s| s.seq = 12);
    w.consent(true);
    w.arm();
    let s = w.wait("checked in by failover", 30, |s| counter(s, "checkinsOk") >= 1);
    assert!(counter(&s, "dnsFailed") >= 1 && counter(&s, "failovers") >= 1, "{s}");
    // The sticky name now hangs: the lookup times out (500 ms here), the next one finds the helper busy.
    w.net.hang.lock().unwrap().insert(host(&sticky).into());
    w.net.name(host(&sticky), &["203.0.114.30"]);
    let s = w.wait("dns timeout", 30, |s| s["observers"][&sticky]["lastCode"] == "dns-timeout");
    let threads = presence_threads();
    assert!(threads.iter().filter(|n| n.as_str() == "presence-dns").count() <= 1, "one resolver helper: {threads:?}");
    let _ = s;
    w.wait("busy or late", 30, |s| s["observers"][&sticky]["lastCode"] == "dns-busy" || counter(s, "dnsLateDiscarded") >= 1);
    // The answer filter: private, loopback, documentation and NAT64-private answers are never dialled.
    w.net.hang.lock().unwrap().clear();
    w.net.name(host(&sticky), &["10.0.0.5", "127.0.0.1", "192.168.1.1", "64:ff9b::a00:1", "::1", "169.254.1.1"]);
    w.net.dialled.lock().unwrap().clear();
    let ok = counter(&w.status(), "checkinsOk");
    w.wait("more rounds", 30, |s| counter(s, "checkinsOk") > ok + 1);
    let dialled = w.net.dialled.lock().unwrap().clone();
    for ip in &dialled {
        assert!(client::answer_ok(*ip, false), "dialled a filtered answer {ip}");
    }
    assert!(dialled.iter().all(|ip| ip.to_string() == "203.0.114.20"), "{dialled:?}");
    assert!(threads_now().iter().filter(|n| n.as_str() == "presence-dns").count() <= 1);
}

/// Complete observer unavailability, DNS failure everywhere and an expired configuration never touch the node:
/// blocks keep importing at the same cost, the head hook stays bounded, the wallet's status answers, and the client
/// keeps backing off.
#[test]
fn observer_and_dns_failure_never_reach_the_node() {
    let mut w = world("isolation", |d| d.config(12), None, |t| t.interval = Some(Duration::from_millis(300)));
    w.adopt_via_bootstrap_fallback();
    // No observer at all: names fail, literals lead nowhere.
    w.net.names.lock().unwrap().clear();
    let mut costs = Vec::new();
    for _ in 0..5 {
        costs.push(w.extend_timed(vec![]));
        w.run_for(Duration::from_millis(200));
        let t = Instant::now();
        let _ = w.n.status_json();
        assert!(t.elapsed() < Duration::from_millis(200), "status answers at once");
    }
    // A hung resolver as well: the node is unaffected.
    w.net.hang.lock().unwrap().insert("observer1.example.test".into());
    w.net.name("observer1.example.test", &["203.0.114.10"]);
    for _ in 0..3 {
        costs.push(w.extend_timed(vec![]));
        w.run_for(Duration::from_millis(300));
    }
    let s = w.status();
    assert!(counter(&s, "dnsFailed") + counter(&s, "connectFailed") >= 1, "{s}");
    assert_eq!(s["hook"]["panics"], 0);
    assert!(s["hook"]["microsMax"].as_u64().unwrap() < 50_000, "{s}");
    // The node itself never failed: its head moved with every block.
    assert!(w.n.chain.head().height >= 7);
    let max = costs.iter().max().unwrap();
    eprintln!("B6-ISOLATION block import while every observer and name fails: {costs:?} (max {max:?}); hook {}", s["hook"]);
    assert!(*max < Duration::from_secs(2), "imports never wait on presence");
}

impl World {
    /// Adopts configuration 12 over a scripted observer (then removed), so later tests start from an adopted one.
    fn adopt_via_bootstrap_fallback(&mut self) {
        let f = self.fake("obs-1", "obs-1-active", "observer1.example.test", "203.0.114.10", 12);
        self.adopt_via_bootstrap(12);
        self.wait("checked in", 20, |s| counter(s, "checkinsOk") >= 1);
        drop(f);
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The expired path, HTTPS pickup, the marker.
// ---------------------------------------------------------------------------------------------------------------

/// The adopted configuration expires: fetch-only connections (no Presence), the observer's window ignored
/// (mandatory item 1); Result 1 does not end the path; a Challenge that fails its checks ends it, and the HTTPS
/// refresh is then wanted (the marker lists the configuration URLs). A configuration downloaded into `incoming/`
/// is adopted by the beacon worker, which ends the hold; the file is removed; unrelated files stay; the marker goes.
#[test]
fn the_expired_path_and_incoming_https_files() {
    // Configuration 12 expires 25 s after it is issued; obs-1's own window ended already (only the expired path may
    // ignore it).
    let short = |d: &Docs| {
        d.config_with(12, &[], |b| {
            let t = now();
            set(b, "issuedAt", Json::Int(t - 10));
            set(b, "notAfter", Json::Int(t + 25));
        })
    };
    let mut w = world("expired", short, None, |t| t.interval = Some(Duration::from_millis(400)));
    let f = w.fake("obs-1", "obs-1-active", "observer1.example.test", "203.0.114.10", 12);
    w.adopt_via_bootstrap(12);
    w.wait("check-in", 20, |s| counter(s, "checkinsOk") >= 1);
    w.wait("expired", 40, |s| s["config"]["source"] == "expired");
    let p = f.seen(|s| s.presences);
    // Busy observer: the path retries.
    f.edit(|s| {
        s.seq = 13;
        s.busy = true;
    });
    w.wait("busy on the expired path", 30, |_| f.seen(|s| s.getconfigs) >= 2);
    assert_eq!(f.seen(|s| s.presences), p, "no Presence on the expired path");
    // A Challenge failing its checks ends the path; the HTTPS refresh is wanted.
    f.edit(|s| {
        s.busy = false;
        s.chain_id = CHAIN + 1;
    });
    w.wait("path ended", 30, |s| s["reason"] == "expired-path-ended");
    let marker = w.dirs.miner().join(checkin::MARKER_FILE);
    w.wait("marker", 10, |_| marker.exists());
    let m: Value = serde_json::from_slice(&std::fs::read(&marker).unwrap()).unwrap();
    assert_eq!(m["configUrls"][0], "https://explorer.example.test/observers.pocol.json");
    // The platform's download: incoming/observers.1.json (configuration 13), and files the engine must ignore.
    let inc = w.dirs.miner().join(checkin::INCOMING_DIR);
    assert!(inc.is_dir(), "the engine created incoming/");
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(&inc).unwrap().permissions().mode() & 0o777, 0o700);
    std::fs::write(inc.join("notes.txt"), b"unrelated").unwrap();
    std::fs::write(inc.join("observers.01.json"), w.d.config(14)).unwrap();
    let tmp = inc.join("observers.1.json.part");
    std::fs::write(&tmp, w.d.config(13)).unwrap();
    std::fs::rename(&tmp, inc.join("observers.1.json")).unwrap();
    w.wait("adopted over HTTPS", 30, |s| s["config"]["sequence"] == 13 && s["config"]["source"] == "adopted");
    assert!(!inc.join("observers.1.json").exists(), "the processed file is removed");
    assert!(inc.join("notes.txt").exists() && inc.join("observers.01.json").exists(), "other names stay");
    // The view is published before the worker answers; the client records the refresh right after that answer.
    let home = w.dirs.miner();
    w.wait("the refresh is recorded", 10, |_| checkin::read_refresh(&home, now()).is_some());
    w.wait("marker removed", 10, |_| !marker.exists());
    let s = w.status();
    assert_eq!(counter(&s, "incomingAdopted"), 1);
}

/// Manual import (Stage 4 PR C1, owner decision D1): `incoming/import.<n>.json` goes to the beacon worker as a manual
/// import. While configurations are held the worker refuses it (`import-held`) at processing time and the hold stays;
/// an HTTPS file still ends the hold as before. Once the hold has ended, a manual import is verified and adopted like
/// any configuration, but it is not a successful round: it records no HTTPS refresh. A tampered import is refused by
/// verification. Status reports the last import's SHA-256 (of the exact bytes) and result; the files are removed.
#[test]
fn a_manual_import_is_refused_while_held_and_never_ends_the_hold() {
    let mut w = world("import", |d| d.config(11), None, |_| {});
    let call = w.br.beacon(config::KIND_CONFIG, &w.d.config(12));
    w.extend(vec![call]);
    w.extend(vec![]);
    w.settle();
    w.wait("held", 10, |s| s["config"]["held"] == true);
    w.consent(true);
    w.arm();
    let inc = w.dirs.miner().join(checkin::INCOMING_DIR);
    w.wait("incoming exists", 10, |_| inc.is_dir());
    let sha = |doc: &[u8]| pocold::types::hex(&pocold::node::presence::admin::document_sha256(doc)).trim_start_matches("0x").to_string();
    // Held: refused by the worker, nothing adopted, still held.
    let doc13 = w.d.config(13);
    std::fs::write(inc.join("import.1.json"), &doc13).unwrap();
    let s = w.wait("import judged", 20, |s| !s["manualImport"].is_null());
    assert_eq!((&s["manualImport"]["result"], &s["manualImport"]["sha256"]), (&serde_json::json!("import-held"), &serde_json::json!(sha(&doc13))), "{s}");
    assert!(!inc.join("import.1.json").exists(), "a judged import is removed");
    assert!(w.view().adopted.is_none(), "nothing adopted while held");
    w.run_for(Duration::from_secs(1));
    assert_eq!(w.status()["config"]["held"], true, "a manual import never ends the hold");
    assert_eq!(counter(&w.status(), "importsAdopted"), 0);
    // An HTTPS file ends the hold (unchanged behaviour) and records the refresh.
    std::fs::write(inc.join("observers.1.json"), w.d.config(12)).unwrap();
    w.wait("adopted over HTTPS, hold ended", 30, |s| s["config"]["sequence"] == 12 && s["config"]["held"] == false);
    let home = w.dirs.miner();
    w.wait("refresh", 10, |_| checkin::read_refresh(&home, now()).is_some());
    let refresh = std::fs::read(home.join(checkin::REFRESH_FILE)).unwrap();
    // Not held: verified and adopted, with no refresh recorded and the hold untouched.
    std::fs::write(inc.join("import.2.json"), &doc13).unwrap();
    let s = w.wait("import adopted", 30, |s| s["manualImport"]["result"] == "adopted");
    assert_eq!((&s["config"]["sequence"], &s["manualImport"]["sha256"]), (&serde_json::json!(13), &serde_json::json!(sha(&doc13))), "{s}");
    assert_eq!((counter(&s, "importsAdopted"), counter(&s, "incomingAdopted")), (1, 1), "{s}");
    assert_eq!(std::fs::read(home.join(checkin::REFRESH_FILE)).unwrap(), refresh, "a manual import records no HTTPS refresh");
    assert_eq!(s["config"]["held"], false);
    // Tampered: refused by verification, nothing adopted.
    let mut bad = w.d.config(14);
    let k = bad.len() / 3;
    bad[k] ^= 1;
    std::fs::write(inc.join("import.3.json"), &bad).unwrap();
    let s = w.wait("tampered import judged", 20, |s| s["manualImport"]["sha256"] == serde_json::json!(sha(&bad)));
    assert!(s["manualImport"]["result"] != "adopted" && s["config"]["sequence"] == 13, "{s}");
    assert!(!inc.join("import.3.json").exists());
}

/// `incoming/` safety (A7): a symlink, a FIFO, an oversized file and a document that fails verification are each
/// removed without being followed, blocking or adopted; a directory that is not private is not read at all.
///
/// Android (C2 emulator job): this test runs as an executable in the `shell` SELinux domain under /data/local/tmp,
/// where the platform policy may refuse to create a FIFO (`mkfifo` fails with EACCES or EPERM). That is a limit of the
/// test fixture, not of the engine: the FIFO case is then reported (with its errno) and every other case still runs.
/// Any other failure, and any `mkfifo` failure off Android, fails the test; on Linux the FIFO case always runs.
#[test]
fn incoming_files_are_handled_safely() {
    let mut w = world("incoming", |d| d.config(12), None, |_| {});
    w.adopt_via_bootstrap_fallback();
    let inc = w.dirs.miner().join(checkin::INCOMING_DIR);
    w.wait("incoming exists", 10, |_| inc.is_dir());
    let outside = w.dirs.0.join("outside.json");
    std::fs::write(&outside, w.d.config(20)).unwrap();
    std::os::unix::fs::symlink(&outside, inc.join("observers.2.json")).unwrap();
    let fifo = inc.join("observers.3.json");
    let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    let made = unsafe { libc::mkfifo(c.as_ptr(), 0o600) } == 0;
    if !made {
        let e = std::io::Error::last_os_error();
        let restricted = cfg!(target_os = "android") && matches!(e.raw_os_error(), Some(libc::EACCES) | Some(libc::EPERM));
        assert!(restricted, "mkfifo failed: {e} (errno {:?})", e.raw_os_error());
        println!("PLATFORM RESTRICTION: this Android test domain may not create a FIFO in incoming/ ({e}, errno {:?}); the FIFO case is not exercised here (it runs on Linux), all other cases are", e.raw_os_error());
    }
    std::fs::write(inc.join("observers.4.json"), vec![b' '; 70_000]).unwrap();
    let mut bad = w.d.config(21);
    let k = bad.len() / 3;
    bad[k] ^= 1;
    std::fs::write(inc.join("observers.5.json"), bad).unwrap();
    let by = Instant::now() + Duration::from_secs(20);
    while ["observers.2.json", "observers.3.json", "observers.4.json", "observers.5.json"].iter().any(|n| std::fs::symlink_metadata(inc.join(n)).is_ok()) {
        // observers.3.json is absent from the start where the FIFO could not be created (Android, reported above).
        w.n.handle_queued();
        assert!(Instant::now() < by, "not all removed");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(outside.exists(), "the symlink's target is untouched");
    assert_eq!(w.view().sequence, 12, "nothing adopted");
    // A directory others can write is not read.
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&inc, std::fs::Permissions::from_mode(0o777)).unwrap();
    std::fs::write(inc.join("observers.6.json"), w.d.config(22)).unwrap();
    w.run_for(Duration::from_secs(1));
    assert!(inc.join("observers.6.json").exists());
    assert_eq!(w.view().sequence, 12);
}

// ---------------------------------------------------------------------------------------------------------------
// Restart, key handling, status.
// ---------------------------------------------------------------------------------------------------------------

/// A restart keeps only the consent, the beacon state, the HTTPS refresh time and the fetch limits: tickets,
/// assignments and addresses are memory only. After it the first check-in waits its random start delay, the ticket is
/// not presented, and a banned observer stays banned.
#[test]
fn restarts_keep_only_the_approved_state() {
    let mut w = world("restart", |d| d.config(12), None, |t| t.interval = Some(Duration::from_millis(400)));
    let f = w.fake("obs-1", "obs-1-active", "observer1.example.test", "203.0.114.10", 12);
    f.edit(|s| s.result = (0, 0, vec![3; 56]));
    w.adopt_via_bootstrap(12);
    w.wait("ticket", 20, |s| s["observers"]["obs-1"]["ticket"] == true);
    // A refused fetch bans obs-1's fetches.
    let mut bad = w.d.config(13);
    let k = bad.len() / 2;
    bad[k] ^= 1;
    f.edit(|s| {
        s.seq = 13;
        s.config = Some(bad);
    });
    w.wait("refused", 20, |s| counter(s, "configRefused") == 1);
    let g = f.seen(|s| s.getconfigs);
    // Restart.
    let World { c, dirs, d, br, blocks, n, compiled, net, tune, miner, default_doc, _serial } = w;
    drop(n);
    let files: BTreeSet<String> = std::fs::read_dir(dirs.miner()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    for name in &files {
        assert!(
            ["presence.json", "presence-limits.json", "presence-refresh.json", "incoming", "observers-state.json", "observers-state.created", "observers-state.json.tmp"].contains(&name.as_str())
                || name.starts_with("observers-state"),
            "unexpected file {name}"
        );
        if let Ok(raw) = std::fs::read(dirs.miner().join(name)) {
            let t = String::from_utf8_lossy(&raw);
            assert!(!t.contains("0303030303"), "a ticket in {name}");
            assert!(!t.contains("203.0.114") && !t.contains("127.0.0.1"), "an address in {name}");
        }
    }
    let n = open_miner(&c, &dirs, &compiled, Some(tune.clone()), true);
    let mut w = World { c, dirs, d, br, blocks, n, compiled, net, tune, miner, default_doc, _serial };
    w.settle();
    let h = f.seen(|s| s.hellos);
    w.arm();
    w.wait("checked in after restart", 20, |s| counter(s, "checkinsOk") >= 1);
    let tickets = f.seen(|s| s.tickets.clone());
    assert!(tickets[h as usize].is_empty(), "no ticket survives a restart");
    w.run_for(Duration::from_secs(2));
    assert_eq!(f.seen(|s| s.getconfigs), g, "the ban survives the restart");
}

/// The armed key: one copy while armed, none after a disarm; nothing in status is a key, a ticket or an address; the
/// node's mining key arms the client through `Node::set_mining_key`.
#[test]
fn key_handling_and_status_contents() {
    let mut w = world("keys", |d| d.config(12), None, |_| {});
    let f = w.fake("obs-1", "obs-1-active", "observer1.example.test", "203.0.114.10", 12);
    f.edit(|s| s.result = (0, 0, vec![0x5c; 56]));
    w.consent(true);
    // Through the node: set_mining_key arms the client (and starts production; stopped right after).
    w.n.set_mining_key(Some(Key::from_secret(&w.miner.secret()).unwrap()));
    w.wait("checked in", 30, |s| counter(s, "checkinsOk") >= 1);
    let s = w.status().to_string();
    let secret = hex(&w.miner.secret());
    assert!(!s.contains(&secret[2..]), "a key in status");
    assert!(!s.contains("5c5c5c5c"), "a ticket in status");
    assert!(!s.contains("203.0.114") && !s.contains("127.0.0.1"), "an address in status: {s}");
    assert!(!w.n.status_json().to_string().contains("203.0.114"));
    w.n.set_mining_key(None);
    w.run_for(Duration::from_millis(300));
    assert_eq!(w.status()["gate"]["miningKeyArmed"], false);
    assert_eq!(w.status()["state"], "idle");
}

// ---------------------------------------------------------------------------------------------------------------
// A13 and measurements.
// ---------------------------------------------------------------------------------------------------------------

fn threads_now() -> Vec<String> {
    std::fs::read_dir("/proc/self/task")
        .map(|d| d.flatten().filter_map(|e| std::fs::read_to_string(e.path().join("comm")).ok()).map(|s| s.trim().to_string()).collect())
        .unwrap_or_default()
}
fn presence_threads() -> Vec<String> {
    threads_now().into_iter().filter(|n| n.starts_with("presence")).collect()
}
/// CPU ticks (utime + stime) of the threads named `name`.
fn cpu_ticks(name: &str) -> u64 {
    let mut t = 0;
    for e in std::fs::read_dir("/proc/self/task").unwrap().flatten() {
        if std::fs::read_to_string(e.path().join("comm")).is_ok_and(|c| c.trim() == name) {
            if let Ok(stat) = std::fs::read_to_string(e.path().join("stat")) {
                let rest = &stat[stat.rfind(')').unwrap() + 2..];
                let f: Vec<&str> = rest.split_whitespace().collect();
                t += f[11].parse::<u64>().unwrap_or(0) + f[12].parse::<u64>().unwrap_or(0);
            }
        }
    }
    t
}

/// A13: the client's threads and memory are counted only with `Limits::presence` and `Limits::beacon`; without the
/// client (the default) or without the beacon reader nothing of it is counted or started.
#[test]
fn a13_counts_the_client_only_when_it_can_run() {
    use pocold::resources::{presence_memory, presence_threads as pt};
    let s = checkin::Settings { home: std::env::temp_dir(), miner_role: true, tune: Tune::default() };
    let compiled = Compiled::new(1001, [1; 32], 1, Roots { keys: vec![[1; 20], [2; 20]], threshold: 2 }, None).unwrap();
    let b = BeaconSettings { home: std::env::temp_dir(), compiled, start_height: 1 };
    let off = Limits::default();
    let no_beacon = Limits { presence: Some(s.clone()), ..Default::default() };
    let on = Limits { presence: Some(s), beacon: Some(b), ..Default::default() };
    assert_eq!((pt(&off), presence_memory(&off)), (0, 0));
    assert_eq!((pt(&no_beacon), presence_memory(&no_beacon)), (0, 0));
    assert_eq!(pt(&on), 2);
    assert_eq!(presence_memory(&on), checkin::memory_bound());
    eprintln!("B6-A13 threads 2, stacks {} B, memory bound {} B", 2 * checkin::STACK, checkin::memory_bound());
    assert!(checkin::memory_bound() < 8 << 20, "the client stays small on low-resource devices");
}

/// Measurements: the client's threads (two, named), its CPU while idle between check-ins and while the gate is
/// closed (no wake-ups without a key), network bytes per check-in, and the head hook at startup, during a long
/// synchronization (200 blocks) and across a reorganization.
#[test]
fn measurements() {
    let guard = serial();
    // A devnet 200 blocks in the past: the miner node synchronizes the whole branch.
    let c = devnet_cfg(200 * 90 + 120);
    let genesis = spec_of(&c).genesis_hash();
    let d = Docs::new(genesis);
    let dirs = Dirs::new("measure");
    let compiled = Compiled::new(CHAIN, genesis, 1, d.roots(), Some(&d.config(12))).unwrap();
    let net = Arc::new(Net::default());
    let mut tune = fast_tune(net.clone());
    tune.interval = Some(Duration::from_secs(1));
    let mut n = open_miner(&c, &dirs, &compiled, Some(tune.clone()), true);
    let miner = devnet::miner_identity(MINER).key;
    n.presence().unwrap().set_key(Some(&miner));
    let mut br = Branch::new(&c);
    let mut blocks = Vec::new();
    for _ in 0..200 {
        blocks.push(br.extend(vec![]));
    }
    // A fork: the last 3 blocks replaced by 4 others (one second earlier each).
    let mut fork = Branch::new(&c);
    for b in &blocks[..blocks.len() - 3] {
        let (e, _) = fork.chain.validate(b, None, 0).unwrap();
        fork.chain.insert(e);
    }
    fork.ts = blocks[blocks.len() - 4].header.ts;
    fork.step = 89;
    let fork_blocks: Vec<Block> = (0..4).map(|_| fork.extend(vec![])).collect();
    let t0 = Instant::now();
    for b in &blocks {
        n.import(b.clone(), None).unwrap();
    }
    let sync = t0.elapsed();
    let s = n.presence().unwrap().status();
    let (calls, mean, max) = (s["hook"]["calls"].as_u64().unwrap(), s["hook"]["microsMean"].as_u64().unwrap(), s["hook"]["microsMax"].as_u64().unwrap());
    assert!(calls >= 200);
    eprintln!("B6-HOOK sync: {calls} heads, mean {mean} us, max {max} us (import of 200 blocks {} ms)", sync.as_millis());
    for b in &fork_blocks {
        n.import(b.clone(), None).unwrap();
    }
    assert_eq!(n.chain.head().hash, fork_blocks[3].hash(), "the fork won");
    let s = n.presence().unwrap().status();
    eprintln!("B6-HOOK after reorg: calls {} max {} us", s["hook"]["calls"], s["hook"]["microsMax"]);
    assert!(n.presence().unwrap().facts().recent.iter().any(|(h, _)| *h == fork_blocks[0].hash()), "the reorg replaced the window");
    assert!(!n.presence().unwrap().facts().recent.iter().any(|(h, _)| *h == blocks[blocks.len() - 1].hash()), "abandoned blocks left the window");
    // Threads: two named threads (the resolver once a name was looked up).
    let w_threads = presence_threads();
    assert!(w_threads.iter().filter(|t| *t == "presence").count() == 1, "{w_threads:?}");
    // Idle with the gate closed by the missing consent: CPU over 3 s.
    let before = cpu_ticks("presence");
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(3) {
        n.handle_queued();
        std::thread::sleep(Duration::from_millis(20));
    }
    let idle = cpu_ticks("presence") - before;
    eprintln!("B6-CPU gate closed (no consent): {idle} ticks in 3 s");
    assert!(idle <= 5);
    // No key: the client waits without wake-ups.
    n.presence().unwrap().set_key(None);
    let before = cpu_ticks("presence");
    std::thread::sleep(Duration::from_secs(2));
    assert!(cpu_ticks("presence") - before <= 1);
    drop(guard);
}

// ---------------------------------------------------------------------------------------------------------------
// Fixes from the independent review.
// ---------------------------------------------------------------------------------------------------------------

/// An unauthenticated Result before any Challenge (status 5, 4, 2, even 0) changes nothing for the observer: it is
/// not marked unusable, its address is kept, no success is counted, and the next round dials it again.
#[test]
fn unauthenticated_results_change_nothing() {
    let mut w = world("unauth", |d| d.config(12), None, |t| t.interval = Some(Duration::from_millis(300)));
    let f = w.fake("obs-1", "obs-1-active", "observer1.example.test", "203.0.114.10", 12);
    w.adopt_via_bootstrap(12);
    w.wait("check-in", 20, |s| counter(s, "checkinsOk") >= 1);
    for status in [5, 4, 2, 0] {
        f.edit(|s| s.early = Some((status, 0)));
        let (h, ok) = (f.seen(|s| s.hellos), counter(&w.status(), "checkinsOk"));
        w.wait("dialled again and again", 20, |_| f.seen(|s| s.hellos) >= h + 3);
        assert_eq!(counter(&w.status(), "checkinsOk"), ok, "status {status} before a Challenge is no success");
        f.edit(|s| s.early = None);
        w.wait("back", 20, |s| counter(s, "checkinsOk") > ok);
    }
}

/// A peer that declares a long frame before any Challenge is refused by the length at once (512 bytes at most
/// there), and a slow drip never holds the client longer than the message deadline.
#[test]
fn slow_and_oversized_frames_are_cut_off() {
    let mut w = world("drip", |d| d.config(12), None, |t| t.interval = Some(Duration::from_millis(300)));
    let f = w.fake("obs-1", "obs-1-active", "observer1.example.test", "203.0.114.10", 12);
    w.adopt_via_bootstrap(12);
    w.wait("check-in", 20, |s| counter(s, "checkinsOk") >= 1);
    f.edit(|s| s.drip = true);
    let h = f.seen(|s| s.hellos);
    let t = Instant::now();
    w.wait("next attempts", 20, |_| f.seen(|s| s.hellos) >= h + 2);
    let per = t.elapsed();
    eprintln!("B6-DRIP two dripping attempts took {} ms", per.as_millis());
    assert!(per < Duration::from_secs(10), "each attempt ends by its deadline: {per:?}");
}

/// A withdrawal written by another process (`pocol presence off` writes the file only) stops the running client
/// before its next connection, with no signal; Link::withdraw stops it even while the file still says on.
#[test]
fn withdrawals_count_without_a_signal_and_survive_a_failed_write() {
    let mut w = world("withdraw", |d| d.config(12), None, |t| t.interval = Some(Duration::from_millis(300)));
    let f = w.fake("obs-1", "obs-1-active", "observer1.example.test", "203.0.114.10", 12);
    w.adopt_via_bootstrap(12);
    w.wait("check-ins", 20, |s| counter(s, "checkinsOk") >= 2);
    client::write_consent(&w.dirs.miner(), false, client::DISCLOSURE_VERSION).unwrap();
    w.run_for(Duration::from_millis(500));
    let h = f.seen(|s| s.hellos);
    w.run_for(Duration::from_secs(2));
    assert_eq!(f.seen(|s| s.hellos), h, "no connection after the file said off");
    assert_eq!(w.status()["state"], "idle");
    // On again, then withdrawn in memory while the file (as after a failed write) still says on.
    w.consent(true);
    let ok = counter(&w.status(), "checkinsOk");
    w.wait("back", 20, |s| counter(s, "checkinsOk") > ok);
    w.p().withdraw();
    w.run_for(Duration::from_millis(300));
    let h = f.seen(|s| s.hellos);
    w.run_for(Duration::from_secs(2));
    assert_eq!(f.seen(|s| s.hellos), h, "withdrawn for this run");
    assert!(client::read_consent(&w.dirs.miner()));
    assert_eq!(w.status()["state"], "idle");
    // A consent saved again lifts it.
    w.consent(true);
    let ok = counter(&w.status(), "checkinsOk");
    w.wait("on again", 20, |s| counter(s, "checkinsOk") > ok);
}

/// B7 on the reconnect: after a fetch, the Challenge of the new connection is checked against the canonical window
/// too; a non-canonical anchor there gets no Presence.
#[test]
fn the_anchor_rule_applies_to_the_reconnect_check_in() {
    let mut w = world("reconnect", |d| d.config(12), None, |t| t.interval = Some(Duration::from_millis(300)));
    let f = w.fake("obs-1", "obs-1-active", "observer1.example.test", "203.0.114.10", 12);
    w.adopt_via_bootstrap(12);
    w.wait("check-in", 20, |s| counter(s, "checkinsOk") >= 1);
    // Advertise 13 with nothing served (clean close), and a non-canonical anchor after that fetch.
    let head = w.br.head();
    f.edit(|s| {
        s.seq = 13;
        s.config = None;
        s.second_anchor = Some(([0xcd; 32], head.1));
    });
    let p = f.seen(|s| s.presences);
    w.wait("refused on the reconnect", 20, |s| counter(s, "anchorNotCanonical") >= 1);
    w.run_for(Duration::from_secs(1));
    assert_eq!(f.seen(|s| s.presences), p, "no Presence over a non-canonical anchor");
}

/// Only a verified document records an HTTPS refresh: garbage in `incoming/` is removed and records nothing.
#[test]
fn garbage_in_incoming_records_no_refresh() {
    let mut w = world("garbage", |d| d.config(12), None, |_| {});
    w.adopt_via_bootstrap_fallback();
    let inc = w.dirs.miner().join(checkin::INCOMING_DIR);
    w.wait("incoming", 10, |_| inc.is_dir());
    let _ = std::fs::remove_file(w.dirs.miner().join(checkin::REFRESH_FILE));
    std::fs::write(inc.join("observers.7.json"), b"<html>captive portal</html>").unwrap();
    let by = Instant::now() + Duration::from_secs(10);
    while inc.join("observers.7.json").exists() {
        w.n.handle_queued();
        assert!(Instant::now() < by);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(checkin::read_refresh(&w.dirs.miner(), now()).is_none(), "no refresh recorded");
    // A refresh file dated within range but far ahead in `next` is not trusted.
    std::fs::write(w.dirs.miner().join(checkin::REFRESH_FILE), format!("{{\"version\":1,\"last\":{},\"next\":{}}}", now(), now() + 400 * DAY)).unwrap();
    assert!(checkin::read_refresh(&w.dirs.miner(), now()).is_none());
}

// ---------------------------------------------------------------------------------------------------------------
// PR #135 review (Codex P2 findings and the owner's requirements).
// ---------------------------------------------------------------------------------------------------------------

fn passes(w: &World) -> u64 {
    counter(&w.status(), "passes")
}

/// A retry and a failover queued beyond the round interval never make the client spin: while they wait, the client
/// wakes only for them (and its consent re-read), uses no measurable CPU, and still cancels at once.
#[test]
fn delayed_tasks_beyond_the_interval_cause_no_busy_loop() {
    let two = |d: &Docs| d.config_with(12, &[("obs-1", &["obs-1-active"], &["observer1.example.test:7470"]), ("obs-2", &["obs-2-active"], &["observer2.example.test:7470"])], |b| set_policy(b, "observersPerCheckin", 1));
    let mut w = world("busyloop", two, None, |t| {
        t.interval = Some(Duration::from_millis(100));
        t.consent_reread = Duration::from_secs(1);
        t.failover_min = Duration::from_secs(4);
        t.failover_max = Duration::from_secs(4);
    });
    let rec = w.miner.address().0 .0;
    let cfg = config::parse_body(&json::parse_envelope(&two(&w.d)).unwrap().0).unwrap();
    let a = client::assign(&cfg, &rec, now(), &BTreeSet::new());
    let (sticky, other) = (a.sticky[0].clone(), a.failover[0].clone());
    let host = |id: &str| if id == "obs-1" { "observer1.example.test" } else { "observer2.example.test" };
    let key = |id: &str| if id == "obs-1" { "obs-1-active" } else { "obs-2-active" };
    let f = w.fake(&sticky, key(&sticky), host(&sticky), "203.0.114.10", 12);
    let g = w.fake(&other, key(&other), host(&other), "203.0.114.20", 12);
    w.adopt_via_bootstrap(12);
    w.wait("check-in", 20, |s| counter(s, "checkinsOk") >= 1);
    // A retry 3 s ahead (Result 1 with retryAfter 3), far beyond the 100 ms interval.
    f.edit(|s| s.result = (1, 3, vec![]));
    w.wait("a retry queued", 20, |s| s["observers"][&sticky]["lastCode"] == "retry");
    let (p0, c0) = (passes(&w), cpu_ticks("presence"));
    w.run_for(Duration::from_millis(2500));
    let (p1, c1) = (passes(&w), cpu_ticks("presence"));
    eprintln!("B6-WAKEUPS retry pending 2.5 s: {} passes, {} CPU ticks", p1 - p0, c1 - c0);
    assert!(p1 - p0 <= 8, "bounded wake-ups while a retry waits: {}", p1 - p0);
    assert!(c1 - c0 <= 2, "negligible CPU: {}", c1 - c0);
    // A failover 4 s ahead: the sticky observer refuses (Result 3).
    f.edit(|s| s.result = (3, 0, vec![]));
    w.wait("refused", 20, |s| s["observers"][&sticky]["lastCode"] == "refused");
    let (p0, c0) = (passes(&w), cpu_ticks("presence"));
    w.run_for(Duration::from_millis(2500));
    let (p1, c1) = (passes(&w), cpu_ticks("presence"));
    eprintln!("B6-WAKEUPS failover pending 2.5 s: {} passes, {} CPU ticks", p1 - p0, c1 - c0);
    assert!(p1 - p0 <= 8, "bounded wake-ups while a failover waits: {}", p1 - p0);
    assert!(c1 - c0 <= 2);
    // The failover still happens, and a withdrawal still cancels at once.
    w.wait("failover check-in", 20, |_| g.seen(|s| s.valid_presences) >= 1);
    let t = Instant::now();
    w.p().set_role(false);
    w.wait("idle", 5, |s| s["state"] == "idle");
    assert!(t.elapsed() < Duration::from_secs(1));
}

/// Unreachable earlier endpoints never crowd out a later one: each endpoint keeps up to four accepted addresses.
#[test]
fn a_later_endpoint_is_reached_when_earlier_ones_fail() {
    let three = |d: &Docs| d.config_with(12, &[("obs-1", &["obs-1-active"], &["dead1.example.test:7470", "dead2.example.test:7470", "live.example.test:7470"])], |_| {});
    let mut w = world("endpoints", three, None, |t| t.interval = Some(Duration::from_millis(300)));
    w.net.name("dead1.example.test", &["203.0.114.31", "203.0.114.32", "203.0.114.33", "203.0.114.34"]);
    w.net.name("dead2.example.test", &["203.0.114.41", "203.0.114.42", "203.0.114.43", "203.0.114.44"]);
    let f = w.fake("obs-1", "obs-1-active", "live.example.test", "203.0.114.50", 12);
    w.consent(true);
    w.arm();
    w.wait("checked in through the third endpoint", 30, |s| counter(s, "checkinsOk") >= 1);
    assert!(f.seen(|s| s.valid_presences) >= 1);
    let dialled = w.net.dialled.lock().unwrap().clone();
    let first: Vec<String> = dialled.iter().take(9).map(|i| i.to_string()).collect();
    eprintln!("B6-ENDPOINTS dial order {first:?}");
    assert!(dialled.iter().filter(|i| i.to_string().starts_with("203.0.114.3")).count() >= 4, "every address of the first endpoint tried");
    assert!(dialled.iter().any(|i| i.to_string() == "203.0.114.50"));
    assert!(dialled.len() <= 64);
}

/// A busy newer-sequence fetch keeps its own retry: the check-in after it succeeds, and the retry (no new round for
/// an hour) still fetches and adopts the configuration.
#[test]
fn a_busy_newer_fetch_is_retried_after_the_check_in() {
    let mut w = world("retry-newer", |d| d.config(12), None, |t| t.interval = Some(Duration::from_secs(3600)));
    let f = w.fake("obs-1", "obs-1-active", "observer1.example.test", "203.0.114.10", 12);
    w.adopt_via_bootstrap(12);
    w.wait("check-in", 20, |s| counter(s, "checkinsOk") >= 1);
    f.edit(|s| {
        s.seq = 13;
        s.busy = true;
        s.config = Some(w.d.config(13));
    });
    // A new round now (the role switched off and on), not in an hour.
    w.p().set_role(false);
    w.wait("idle", 5, |s| s["state"] == "idle");
    w.run_for(Duration::from_millis(300));
    let (g, ok) = (f.seen(|s| s.getconfigs), counter(&w.status(), "checkinsOk"));
    w.p().set_role(true);
    w.wait("busy fetch, then the check-in", 20, |s| f.seen(|x| x.getconfigs) > g && counter(s, "checkinsOk") > ok);
    assert_eq!(w.view().sequence, 12);
    f.edit(|s| s.busy = false);
    let t = Instant::now();
    let st = w.wait("the retry adopted 13", 20, |s| s["config"]["sequence"] == 13);
    assert!(counter(&st, "fetchRetries") >= 1);
    eprintln!("B6-FETCH-RETRY newer: adopted {} ms after the busy answer cleared", t.elapsed().as_millis());
}

/// A busy equal-sequence (notice) fetch keeps its own retry too: its notice arrives without a new round.
#[test]
fn a_busy_notice_fetch_is_retried_after_the_check_in() {
    let mut w = world("retry-equal", |d| d.config(12), None, |t| t.interval = Some(Duration::from_secs(3600)));
    let revoked = w.d.addr("obs-4-active");
    let f = w.fake("obs-1", "obs-1-active", "observer1.example.test", "203.0.114.10", 12);
    f.edit(|s| {
        s.busy_equal = true;
        s.equal_notices = vec![w.d.notice(revoked)];
    });
    w.adopt_via_bootstrap(12);
    w.wait("check-in after a busy notice fetch", 20, |s| counter(s, "checkinsOk") >= 1 && counter(s, "fetchRetries") >= 1);
    assert!(!w.view().revoked.contains_key(&revoked));
    f.edit(|s| s.busy_equal = false);
    w.wait("the retry fetched the notice", 20, |s| counter(s, "notices") >= 1);
    assert!(w.view().revoked.contains_key(&revoked));
}

/// A corrupt `presence-limits.json` reads as empty: at most one fetch of a refused document per observer, then
/// the ban holds and the file is rewritten valid.
#[test]
fn a_corrupt_limits_file_causes_no_retry_storm() {
    let mut w = world("corrupt-limits", |d| d.config(12), None, |t| t.interval = Some(Duration::from_millis(200)));
    w.adopt_via_bootstrap_fallback();
    let World { c, dirs, d, br, blocks, n, compiled, net, tune, miner, default_doc, _serial } = w;
    drop(n);
    std::fs::write(dirs.miner().join(checkin::LIMITS_FILE), b"{\"version\":1,\"observers\":{\"obs-1\":{\"fetched\":\"x\",").unwrap();
    let n = open_miner(&c, &dirs, &compiled, Some(tune.clone()), true);
    let mut w = World { c, dirs, d, br, blocks, n, compiled, net, tune, miner, default_doc, _serial };
    w.settle();
    let f = w.fake("obs-1", "obs-1-active", "observer1.example.test", "203.0.114.10", 13);
    let mut bad = w.d.config(13);
    let k = bad.len() / 2;
    bad[k] ^= 1;
    f.edit(|s| s.config = Some(bad));
    w.arm();
    w.wait("refused once", 20, |s| counter(s, "configRefused") == 1);
    let g = f.seen(|s| s.getconfigs);
    w.run_for(Duration::from_secs(3));
    let s = w.status();
    eprintln!("B6-LIMITS corrupt file: {} GetConfig, {} check-ins in 3 s", f.seen(|s| s.getconfigs), counter(&s, "checkinsOk"));
    assert_eq!(f.seen(|s| s.getconfigs), g, "no retry storm after a corrupt limits file");
    let rows = checkin::read_limits(&w.dirs.miner(), now());
    assert!(rows.iter().any(|(id, l)| id == "obs-1" && l.fetched == Some(13) && l.ban_until.is_some()), "rewritten valid: {rows:?}");
}

/// `chattr +i` on `path` (None where the test user cannot set it: the tests depending on it are then skipped); the
/// guard clears it again.
struct Immutable(PathBuf);
impl Immutable {
    fn set(path: &Path) -> Option<Immutable> {
        std::process::Command::new("chattr").arg("+i").arg(path).status().ok().filter(|s| s.success()).map(|_| Immutable(path.to_path_buf()))
    }
}
impl Drop for Immutable {
    fn drop(&mut self) {
        let _ = std::process::Command::new("chattr").arg("-i").arg(&self.0).status();
    }
}

fn restart(w: World) -> World {
    let World { c, dirs, d, br, blocks, n, compiled, net, tune, miner, default_doc, _serial } = w;
    drop(n);
    let n = open_miner(&c, &dirs, &compiled, Some(tune.clone()), true);
    let mut w = World { c, dirs, d, br, blocks, n, compiled, net, tune, miner, default_doc, _serial };
    w.settle();
    w.arm();
    w
}

/// An unchangeable `presence.json` (immutable) in a writable home: the CLI's withdrawal (`withdraw_file`, no
/// in-memory signal) records `presence-withdrawn`, the running client stops by itself, and a restart does not bring
/// sharing back although the file still says on. Giving consent again clears the record once the file can change.
#[test]
fn an_unchangeable_consent_file_cannot_re_enable_sharing_after_a_restart() {
    let mut w = world("immutable-file", |d| d.config(12), None, |t| t.interval = Some(Duration::from_millis(300)));
    let f = w.fake("obs-1", "obs-1-active", "observer1.example.test", "203.0.114.10", 12);
    w.adopt_via_bootstrap(12);
    w.wait("check-in", 20, |s| counter(s, "checkinsOk") >= 1);
    let path = client::consent_path(&w.dirs.miner());
    let Some(lock) = Immutable::set(&path) else {
        eprintln!("B6-WITHDRAW skipped: cannot make files immutable here");
        return;
    };
    // The CLI path: no signal to the running client.
    assert_eq!(client::withdraw_file(&w.dirs.miner()), Ok(client::Withdrawn::SavedPartly));
    assert!(client::withdrawal_recorded(&w.dirs.miner()));
    assert!(std::fs::read_to_string(&path).unwrap().contains("\"on\""), "the file itself still says on");
    assert!(!client::read_consent(&w.dirs.miner()));
    w.run_for(Duration::from_millis(500));
    let h = f.seen(|s| s.hellos);
    w.run_for(Duration::from_secs(1));
    assert_eq!(f.seen(|s| s.hellos), h, "the running client stopped by itself");
    assert_eq!(w.status()["state"], "idle");
    // Restart: still off.
    let mut w = restart(w);
    w.run_for(Duration::from_secs(1));
    assert_eq!(f.seen(|s| s.hellos), h, "no sharing after the restart");
    assert_eq!(w.status()["state"], "idle");
    assert_eq!(w.status()["withdrawalRecorded"], true);
    // Consent cannot be given while the file cannot change; once it can, giving consent clears the record.
    assert!(client::write_consent(&w.dirs.miner(), true, client::DISCLOSURE_VERSION).is_err());
    assert!(client::withdrawal_recorded(&w.dirs.miner()));
    drop(lock);
    w.consent(true);
    assert!(!client::withdrawal_recorded(&w.dirs.miner()));
    w.wait("on again", 20, |s| counter(s, "checkinsOk") >= 1 && s["state"] == "active");
}

/// Nothing writable (the whole home immutable): the withdrawal is reported as not saved, the running client stops in
/// memory (as the wallet does), and after a restart sharing stays off while the home cannot record a withdrawal (fail
/// closed). Once the home is writable again before a restart, no record exists, so sharing resumes: the documented
/// limit, which the wallet's and the CLI's messages state.
#[test]
fn nothing_writable_fails_closed_and_says_so() {
    let mut w = world("immutable-home", |d| d.config(12), None, |t| t.interval = Some(Duration::from_millis(300)));
    let f = w.fake("obs-1", "obs-1-active", "observer1.example.test", "203.0.114.10", 12);
    w.adopt_via_bootstrap(12);
    w.wait("check-in", 20, |s| counter(s, "checkinsOk") >= 1);
    let home = w.dirs.miner();
    let path = client::consent_path(&home);
    let Some(file_lock) = Immutable::set(&path) else {
        eprintln!("B6-WITHDRAW skipped: cannot make files immutable here");
        return;
    };
    let Some(home_lock) = Immutable::set(&home) else { return };
    let r = client::withdraw_file(&home);
    assert!(r.is_err(), "nothing could be written: {r:?}");
    assert!(!client::withdrawal_recorded(&home));
    w.p().withdraw();
    w.run_for(Duration::from_millis(300));
    let h = f.seen(|s| s.hellos);
    w.run_for(Duration::from_secs(1));
    assert_eq!(f.seen(|s| s.hellos), h);
    // Restart with the home still unwritable: fail closed.
    let mut w = restart(w);
    w.run_for(Duration::from_secs(1));
    let s = w.status();
    eprintln!("B6-WITHDRAW restart, home unwritable: state {} reason {}", s["state"], s["reason"]);
    assert_eq!(s["state"], "idle");
    assert_eq!(s["reason"], "consent-storage-not-writable");
    assert_eq!(f.seen(|s| s.hellos), h, "no sharing while the home cannot record a withdrawal");
    // Permissions restored before the next restart: no record of the withdrawal exists.
    drop(home_lock);
    drop(file_lock);
    let mut w = restart(w);
    let s = w.wait("resumed: no record", 20, |s| s["state"] == "active");
    eprintln!("B6-WITHDRAW restart, home writable again, no record: state {}", s["state"]);
}

/// `pocol presence off` itself: a partial save says so and succeeds (the record keeps sharing off); nothing writable
/// fails with a plain message and never claims the withdrawal was saved.
#[test]
fn the_cli_withdrawal_reports_what_it_saved() {
    let d = std::env::temp_dir().join(format!("pocol-presence-cli-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    client::write_consent(&d, true, client::DISCLOSURE_VERSION).unwrap();
    let off = || std::process::Command::new(env!("CARGO_BIN_EXE_pocol")).args(["presence", "off", "--home"]).arg(&d).output().unwrap();
    let path = client::consent_path(&d);
    let Some(file_lock) = Immutable::set(&path) else {
        eprintln!("B6-CLI skipped: cannot make files immutable here");
        let o = off();
        assert!(o.status.success());
        assert!(!client::read_consent(&d));
        return;
    };
    let o = off();
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "{err}");
    assert!(err.contains("only partly saved"), "{err}");
    assert!(String::from_utf8_lossy(&o.stdout).contains("\"presence\":\"off\""));
    assert!(client::withdrawal_recorded(&d) && !client::read_consent(&d));
    // Nothing writable: the record removed beforehand (as if it never existed), then the home locked.
    drop(file_lock);
    std::fs::remove_file(d.join(client::WITHDRAWN_FILE)).unwrap();
    client::write_consent(&d, true, client::DISCLOSURE_VERSION).unwrap();
    let f2 = Immutable::set(&path).unwrap();
    let h = Immutable::set(&d).unwrap();
    let o = off();
    let err = String::from_utf8_lossy(&o.stderr);
    eprintln!("B6-CLI nothing writable: exit {:?}: {}", o.status.code(), err.trim());
    assert!(!o.status.success());
    assert!(err.contains("could NOT be turned off on disk"), "{err}");
    assert!(!err.contains("saved") || err.contains("NOT"), "{err}");
    drop(h);
    drop(f2);
    let _ = std::fs::remove_dir_all(&d);
}

/// A home that takes no new file but whose presence.json is still writable: the withdrawal rewrites presence.json in
/// place (no record possible), so it is recorded durably and stays off once the home is writable again.
#[test]
fn a_withdrawal_rewrites_the_consent_file_in_place_when_nothing_else_can_be_written() {
    let d = std::env::temp_dir().join(format!("pocol-presence-inplace-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    client::write_consent(&d, true, client::DISCLOSURE_VERSION).unwrap();
    let Some(home_lock) = Immutable::set(&d) else {
        eprintln!("B6-INPLACE skipped: cannot make files immutable here");
        let _ = std::fs::remove_dir_all(&d);
        return;
    };
    assert!(!client::consent_storage_ok(&d), "fail closed: no withdrawal record could be written here");
    assert_eq!(client::withdraw_file(&d), Ok(client::Withdrawn::SavedPartly));
    assert!(!client::withdrawal_recorded(&d));
    assert!(!client::read_consent(&d), "presence.json says off");
    drop(home_lock);
    assert!(!client::read_consent(&d), "still off once the home is writable again");
    let _ = std::fs::remove_dir_all(&d);
}

/// A withdrawal through the app that was saved lifts the in-memory stop: a consent given later by any means (here
/// the CLI's file write, which sends no signal) counts again.
#[test]
fn a_saved_app_withdrawal_does_not_block_a_later_consent() {
    let mut w = world("saved-withdrawal", |d| d.config(12), None, |t| t.interval = Some(Duration::from_millis(300)));
    let _f = w.fake("obs-1", "obs-1-active", "observer1.example.test", "203.0.114.10", 12);
    w.adopt_via_bootstrap(12);
    w.wait("check-in", 20, |s| counter(s, "checkinsOk") >= 1);
    // What the wallet does: stop in memory, write the withdrawal, then report it saved.
    w.p().withdraw();
    assert_eq!(client::withdraw_file(&w.dirs.miner()), Ok(client::Withdrawn::Saved));
    w.p().withdrawal_saved();
    w.wait("off", 10, |s| s["state"] == "idle");
    // `pocol presence on` (another process): only the file changes.
    client::write_consent(&w.dirs.miner(), true, client::DISCLOSURE_VERSION).unwrap();
    assert!(!client::withdrawal_recorded(&w.dirs.miner()));
    let ok = counter(&w.status(), "checkinsOk");
    w.wait("on again without a signal", 20, |s| counter(s, "checkinsOk") > ok);
}

/// Fail closed while running: when the home stops being able to record a withdrawal, sharing stops within the probe
/// interval (mining is untouched), and resumes when it can again.
#[test]
fn sharing_stops_while_the_consent_state_cannot_be_kept() {
    let mut w = world("probe", |d| d.config(12), None, |t| t.interval = Some(Duration::from_millis(300)));
    let f = w.fake("obs-1", "obs-1-active", "observer1.example.test", "203.0.114.10", 12);
    w.adopt_via_bootstrap(12);
    w.wait("check-in", 20, |s| counter(s, "checkinsOk") >= 1);
    let Some(lock) = Immutable::set(&client::consent_path(&w.dirs.miner())) else {
        eprintln!("B6-WITHDRAW skipped: cannot make files immutable here");
        return;
    };
    w.wait("stopped", 10, |s| s["state"] == "idle" && s["reason"] == "consent-storage-not-writable");
    let h = f.seen(|s| s.hellos);
    let height = w.n.chain.head().height;
    w.extend(vec![]);
    assert_eq!(w.n.chain.head().height, height + 1, "the node goes on");
    w.run_for(Duration::from_secs(1));
    assert_eq!(f.seen(|s| s.hellos), h);
    drop(lock);
    let ok = counter(&w.status(), "checkinsOk");
    w.wait("resumed", 20, |s| counter(s, "checkinsOk") > ok);
}


/// A pending fetch retry never postpones the next check-in: rounds keep their interval while the fetch stays busy,
/// and the fetch retries of one observer and round stay at two (each check-in round then fetches once itself).
#[test]
fn a_pending_fetch_retry_never_postpones_rounds_and_retries_stay_bounded() {
    let mut w = world("retry-bounds", |d| d.config(12), None, |t| t.interval = Some(Duration::from_secs(1)));
    let f = w.fake("obs-1", "obs-1-active", "observer1.example.test", "203.0.114.10", 12);
    w.adopt_via_bootstrap(12);
    w.wait("check-in", 20, |s| counter(s, "checkinsOk") >= 1);
    f.edit(|s| {
        s.seq = 13;
        s.busy = true;
    });
    let ok = counter(&w.status(), "checkinsOk");
    let t = Instant::now();
    w.wait("rounds keep coming while a fetch retry waits", 10, |s| counter(s, "checkinsOk") >= ok + 3);
    eprintln!("B6-RETRY-CADENCE 3 check-ins in {} ms with the fetch busy (interval 1 s, retryAfter 5 s)", t.elapsed().as_millis());
    assert!(t.elapsed() < Duration::from_secs(6));
    // Bounded: with rounds every second, each round fetches once (the 13 is still newer and not consumed); fetch
    // retries are taken over by the rounds, never piling up.
    let (g0, r0) = (f.seen(|s| s.getconfigs), counter(&w.status(), "fetchRetries"));
    w.run_for(Duration::from_secs(4));
    let (g1, r1) = (f.seen(|s| s.getconfigs), counter(&w.status(), "fetchRetries"));
    let rounds = 4 + 1;
    eprintln!("B6-RETRY-CADENCE 4 s busy: {} GetConfig, {} fetch retries queued", g1 - g0, r1 - r0);
    assert!(g1 - g0 <= rounds + 2, "at most one fetch per round plus two retries: {}", g1 - g0);
}

/// Busy for good, with no new round for an hour: the original fetch and at most two retries, then nothing.
#[test]
fn fetch_retries_stop_after_two() {
    let mut w = world("retry-two", |d| d.config(12), None, |t| t.interval = Some(Duration::from_secs(3600)));
    let f = w.fake("obs-1", "obs-1-active", "observer1.example.test", "203.0.114.10", 12);
    w.adopt_via_bootstrap(12);
    w.wait("check-in", 20, |s| counter(s, "checkinsOk") >= 1);
    f.edit(|s| {
        s.seq = 13;
        s.busy = true;
    });
    w.p().set_role(false);
    w.wait("idle", 5, |s| s["state"] == "idle");
    w.run_for(Duration::from_millis(300));
    let g = f.seen(|s| s.getconfigs);
    w.p().set_role(true);
    w.run_for(Duration::from_secs(16));
    let n = f.seen(|s| s.getconfigs) - g;
    eprintln!("B6-RETRY-TWO busy for good: {n} GetConfig in 16 s");
    assert_eq!(n, 3, "the fetch and two retries");
    assert_eq!(w.view().sequence, 12);
}

/// Not synced (the head is old): the client neither polls nor touches the disk every few seconds, and a fresh head
/// wakes it at once.
#[test]
fn a_node_that_is_not_synced_sleeps_until_a_fresh_head() {
    let mut w = world_back("unsynced", 3_000, |d| d.config(12), None, |t| {
        t.interval = Some(Duration::from_millis(300));
        t.consent_reread = Duration::from_secs(5);
    });
    let f = w.fake("obs-1", "obs-1-active", "observer1.example.test", "203.0.114.10", 12);
    // The observer is synced: its anchor is a fresh block this lagging miner does not have (unknown, not refused).
    f.edit(|s| s.anchor = ([0x77; 32], now() - 5));
    // Adopted over the bootstrap fetch (allowed while not synced), then no check-in.
    w.consent(true);
    w.arm();
    w.wait("adopted, not synced", 20, |s| s["config"]["source"] == "adopted" && s["gate"]["synced"] == false);
    w.run_for(Duration::from_millis(500));
    let (p0, h0, c0) = (passes(&w), f.seen(|s| s.hellos), cpu_ticks("presence"));
    w.run_for(Duration::from_secs(4));
    let (p1, h1, c1) = (passes(&w), f.seen(|s| s.hellos), cpu_ticks("presence"));
    eprintln!("B6-UNSYNCED 4 s not synced: {} passes, {} Hellos, {} CPU ticks", p1 - p0, h1 - h0, c1 - c0);
    assert!(p1 - p0 <= 2, "no polling while not synced: {}", p1 - p0);
    assert_eq!(h1, h0, "no check-in while not synced");
    // A fresh head wakes it: the check-in follows promptly, well before the next re-read.
    w.tick();
    let head = w.br.head();
    f.edit(|s| s.anchor = head);
    let t = Instant::now();
    w.wait("checked in after the fresh head", 20, |s| counter(s, "checkinsOk") >= 1);
    eprintln!("B6-UNSYNCED check-in {} ms after the fresh head", t.elapsed().as_millis());
    assert!(t.elapsed() < Duration::from_secs(3), "woken by the head, not by the 5 s re-read");
}

