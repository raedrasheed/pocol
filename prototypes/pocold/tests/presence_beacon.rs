//! PR B3: the chain beacon reader (`pocold::node::beacon`, VA-SPEC §8.7 and §8.19) on real blocks of an in-process
//! devnet node: documents in side branches, reorgs both ways, restarts, a cursor that is no longer canonical, catch-up
//! from the start height, held configurations, the non-expansion rules on the walk, re-checks after a root rotation or
//! a root-epoch release (list and floor), listed keys at the unlisted bound, isolation (a refused or unwritable state
//! file), the hook's full queue, a value-0 call that creates no account, the calldata parser, and the presence
//! state's A13 term. The B1 verdict vectors are not repeated here (`presence_config.rs` runs them). Test keys only.
#[path = "support/members.rs"]
mod members_sweep;

use pocol_lp4_execution::devnet::{self, DevnetConfig};
use pocol_lp4_execution::txsign::{Key, Tx};
use pocold::chain::{Chain, Spec};
use pocold::node::beacon::{self, Settings};
use pocold::node::presence::config::{self, Roots};
use pocold::node::presence::json::{self, cjson, hex, Json};
use pocold::node::presence::store::{self, Beacon, Compiled, State, MAX_STATE_BYTES, STATE_FILE};
use pocold::node::{Config, Limits, Node};
use pocol_lp4_execution::view::View;
use pocold::types::Block;
use revm::primitives::{Address, B256, U256};
use serde_json::Value;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------------------------------------------
// A13 measurement: a per-thread allocation counter (the presence state is loaded and written on one thread).
// ---------------------------------------------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------------------------------------------
// Documents signed with the vectors' public test keys, for this devnet.
// ---------------------------------------------------------------------------------------------------------------

const FILE: &str = include_str!("data/presence-vectors.json");
const CHAIN: u64 = 777_961;
const DAY: u64 = 86_400;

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

struct Docs {
    keys: BTreeMap<String, ([u8; 32], [u8; 20])>,
    base: Json,
    genesis: [u8; 32],
    now: u64,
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
        let now = pocold::node::now_s();
        set(&mut base, "chainId", Json::Int(CHAIN));
        set(&mut base, "genesisHash", Json::Str(hex(&genesis)));
        set(&mut base, "issuedAt", Json::Int(now - DAY));
        set(&mut base, "notAfter", Json::Int(now + 150 * DAY));
        Docs { keys, base, genesis, now }
    }
    fn addr(&self, n: &str) -> [u8; 20] {
        self.keys[n].1
    }
    fn roots(&self, names: &[&str]) -> Roots {
        let mut keys: Vec<_> = names.iter().map(|n| self.addr(n)).collect();
        keys.sort();
        Roots { keys, threshold: 2 }
    }
    fn sign(&self, tag: &str, raw: &[u8], names: &[&str]) -> Vec<([u8; 20], [u8; 65])> {
        let d = config::digest(tag, raw);
        let mut sigs: Vec<_> = names.iter().map(|n| (self.keys[*n].1, Key::from_secret(&self.keys[*n].0).unwrap().sign_hash(&B256::from(d)))).collect();
        sigs.sort();
        sigs
    }
    fn envelope(&self, tag: &str, body: &Json, names: &[&str]) -> Vec<u8> {
        let raw = cjson(body).unwrap();
        json::envelope_bytes(&raw, &self.sign(tag, &raw, names))
    }
    /// A configuration at `sequence` (the base's observers and policy) with `edit`, signed by `names`.
    fn config(&self, sequence: u64, names: &[&str], edit: impl FnOnce(&mut Json)) -> Vec<u8> {
        let mut b = self.base.clone();
        set(&mut b, "sequence", Json::Int(sequence));
        edit(&mut b);
        self.envelope(config::TAG_CONFIG, &b, names)
    }
    fn notice(&self, epoch: u64, roots: &Roots, key: [u8; 20], names: &[&str]) -> Vec<u8> {
        let v = Json::Obj(
            [
                ("chainId".to_string(), Json::Int(CHAIN)),
                ("genesisHash".to_string(), Json::Str(hex(&self.genesis))),
                ("key".to_string(), Json::Str(hex(&key))),
                ("rootEpoch".to_string(), Json::Int(epoch)),
                ("rootSetHash".to_string(), Json::Str(hex(&roots.hash()))),
                ("schema".to_string(), Json::Str(config::SCHEMA_REVOCATION.into())),
            ]
            .into(),
        );
        self.envelope(config::TAG_REVOCATION, &v, names)
    }
    fn rotation(&self, from: &Roots, to: &Roots, names: &[&str]) -> Json {
        let st = Json::Obj(
            [
                ("chainId".to_string(), Json::Int(CHAIN)),
                ("genesisHash".to_string(), Json::Str(hex(&self.genesis))),
                ("index".to_string(), Json::Int(1)),
                ("newRoots".to_string(), to.to_json()),
                ("oldRootSetHash".to_string(), Json::Str(hex(&from.hash()))),
                ("rootEpoch".to_string(), Json::Int(1)),
                ("schema".to_string(), Json::Str(config::SCHEMA_ROTATION.into())),
            ]
            .into(),
        );
        let raw = cjson(&st).unwrap();
        let entries = self
            .sign(config::TAG_CONFIG, &raw, names)
            .iter()
            .map(|(r, s)| Json::Obj([("root".into(), Json::Str(hex(r))), ("sig".into(), Json::Str(hex(s)))].into()))
            .collect();
        Json::Obj([("signatures".into(), Json::Arr(entries)), ("statement".into(), st)].into())
    }
    /// The base's observer keys (obs-1 active and standby).
    fn listed(&self) -> Vec<[u8; 20]> {
        config::check_structure(&self.base).unwrap().listed_keys().into_iter().collect()
    }
}

const ROOTS: [&str; 3] = ["root-a", "root-b", "root-c"];
const SIGNERS: [&str; 2] = ["root-a", "root-b"];

fn junk_key(i: u64) -> [u8; 20] {
    let mut k = [0xeeu8; 20];
    k[12..].copy_from_slice(&i.to_be_bytes());
    k
}

// ---------------------------------------------------------------------------------------------------------------
// The devnet, branches built on bare chains, and in-process nodes.
// ---------------------------------------------------------------------------------------------------------------

/// The devnet (one per test; its genesis three hours ago, so its blocks are in the past).
fn devnet_cfg() -> DevnetConfig {
    members_sweep::oracle();
    let mut c = DevnetConfig::new(CHAIN, pocold::node::now_s() - 3 * 3600, &["beacon"]);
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
fn spec() -> (Spec, DevnetConfig) {
    let c = devnet_cfg();
    (spec_of(&c), c)
}

/// A branch from genesis on its own bare chain: blocks are built and imported there first (so each parent's state is
/// at hand), then imported into the node under test.
struct Branch {
    chain: Chain,
    nonce: u64,
    ts: u64,
}

impl Branch {
    fn new(c: &DevnetConfig, offset: u64) -> Branch {
        Branch { chain: Chain::new(spec_of(c)), nonce: 0, ts: c.g_ts + offset }
    }
    fn with(&mut self, docs: &[(u8, Vec<u8>)]) -> Block {
        let txs = docs.iter().map(|(k, d)| self.beacon(*k, d)).collect();
        self.extend(txs)
    }
    fn tx(&mut self, data: Vec<u8>) -> Vec<u8> {
        let head = self.chain.full_entry(&self.chain.head).unwrap();
        let base = self.chain.child_ctx(&head, 0).unwrap().base_fee;
        let gas = config::intrinsic_gas(&data);
        let tx = Tx {
            chain_id: CHAIN,
            nonce: self.nonce,
            max_priority: U256::from(7),
            max_fee: base * U256::from(2) + U256::from(7),
            gas,
            to: Some(Address::from(*beacon::address())),
            value: U256::ZERO,
            data: data.into(),
        }
        .sign_1559(&devnet::account_key("alice"));
        self.nonce += 1;
        tx
    }
    fn beacon(&mut self, kind: u8, doc: &[u8]) -> Vec<u8> {
        self.tx(config::beacon_calldata(kind, doc))
    }
    fn extend(&mut self, txs: Vec<Vec<u8>>) -> Block {
        use pocold::types::*;
        self.ts += 7;
        let p = self.chain.full_entry(&self.chain.head).unwrap();
        let key = devnet::miner_identity("beacon").key;
        let body = Body { txs, evidence: vec![] };
        let (mut h, _, ctx) = self.chain.build_signed(&p, &key, self.ts, body.clone(), vec![]).unwrap();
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
        let d = std::env::temp_dir().join(format!("pocol-beacon-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("home")).unwrap();
        Dirs(d)
    }
    fn home(&self) -> PathBuf {
        self.0.join("home")
    }
    fn state(&self) -> PathBuf {
        self.home().join(STATE_FILE)
    }
}
impl Drop for Dirs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn open(c: &DevnetConfig, dirs: &Dirs, compiled: Option<Compiled>, start: u64) -> Node {
    let cfg = Config {
        dir: dirs.0.join("data"),
        name: "beacon-test".into(),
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
            beacon: compiled.map(|compiled| Settings { home: dirs.home(), compiled, start_height: start }),
            ..Default::default()
        },
    };
    Node::open(cfg, spec_of(c)).unwrap()
}

fn status(n: &Node) -> Value {
    n.beacon().unwrap().status()
}

/// Serves the reader's reads until its cursor is the node's head and nothing is waiting to be re-checked.
fn settle(n: &mut Node) -> Value {
    let by = Instant::now() + Duration::from_secs(60);
    loop {
        n.handle_queued();
        let s = status(n);
        let head = (n.chain.head().height > 0).then(|| hex(&n.chain.head));
        let cursor_ok = match &head {
            Some(h) => s["cursor"]["hash"].as_str() == Some(h.as_str()),
            None => true,
        };
        if s["state"] == "running" && s["atHead"] == true && s["rescanDue"] == false && cursor_ok {
            return s;
        }
        assert!(Instant::now() < by, "the reader did not settle: {s}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// `settle`, then serves reads until `want` holds of the status (a change the worker has not published yet).
fn settle_until(n: &mut Node, want: impl Fn(&Value) -> bool) -> Value {
    let by = Instant::now() + Duration::from_secs(60);
    loop {
        let s = settle(n);
        if want(&s) {
            return s;
        }
        assert!(Instant::now() < by, "{s}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn revoked(n: &Node, k: &[u8; 20]) -> bool {
    n.beacon().unwrap().view().unwrap().revoked.contains_key(k)
}

fn import(n: &mut Node, bs: &[Block]) {
    for b in bs {
        n.import(b.clone(), None).unwrap();
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The walk.
// ---------------------------------------------------------------------------------------------------------------

/// Revision 5 §8 (B3 tests) and owner decision 2026-11-29 D8.5: a notice in a side branch is not applied; it is once
/// that branch becomes canonical; a reorg back leaves it applied (monotone, no undo); a restart keeps it and the
/// cursor. The value-0 call to the code-less beacon address creates no account and costs exactly its intrinsic gas.
#[test]
fn a_notice_in_a_side_branch_applies_once_canonical_and_survives_reorgs_and_restarts() {
    let (spec, c) = spec();
    let d = Docs::new(spec.genesis_hash());
    let dirs = Dirs::new("side");
    let roots = d.roots(&ROOTS);
    let default = d.config(11, &SIGNERS, |_| {});
    let compiled = Compiled::new(CHAIN, spec.genesis_hash(), 1, roots.clone(), Some(&default)).unwrap();
    let mut node = open(&c, &dirs, Some(compiled.clone()), 1);
    settle(&mut node);
    let key = d.listed()[0];
    let mut a = Branch::new(&c, 0);
    let a12 = vec![a.extend(vec![]), a.extend(vec![])];
    import(&mut node, &a12);
    settle(&mut node);
    // The side branch carries the notice; while lighter it is not canonical.
    let mut b = Branch::new(&c, 3);
    let call = b.beacon(config::KIND_REVOCATION, &d.notice(1, &roots, key, &SIGNERS));
    let b1 = b.extend(vec![call.clone()]);
    import(&mut node, &[b1.clone()]);
    let s = settle(&mut node);
    assert!(!revoked(&node, &key), "a side branch's notice is not applied: {s}");
    assert_eq!(s["cursor"]["hash"], hex(&a12[1].hash()));
    // The side branch overtakes: the notice applies.
    let b23 = vec![b.extend(vec![]), b.extend(vec![])];
    import(&mut node, &b23);
    assert_eq!(node.chain.head, b23[1].hash(), "the side branch is canonical");
    let s = settle(&mut node);
    assert!(revoked(&node, &key), "applied once canonical: {s}");
    assert!(s["counters"]["rewinds"].as_u64().unwrap() >= 1, "{s}");
    // The beacon transaction left no account and cost its intrinsic gas.
    let beacon_addr = Address::from(*beacon::address());
    assert!(node.chain.view_of(&node.chain.head).unwrap().account(&beacon_addr).is_none(), "a value-0 call creates no account");
    let tx_hash = hex(revm::primitives::keccak256(&call).as_slice());
    let r: Value = serde_json::from_str(&pocold::rpc::handle(
        &mut node,
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"eth_getTransactionReceipt","params":[tx_hash]}).to_string().as_bytes(),
    ))
    .unwrap();
    let data = config::beacon_calldata(config::KIND_REVOCATION, &d.notice(1, &roots, key, &SIGNERS));
    assert_eq!(r["result"]["gasUsed"], format!("0x{:x}", config::intrinsic_gas(&data)), "{r}");
    assert_eq!(r["result"]["status"], "0x1");
    // Back to the first branch: the revocation stays (adoption is monotone; a reorg needs no undo).
    let a34 = vec![a.extend(vec![]), a.extend(vec![])];
    import(&mut node, &a34);
    assert_eq!(node.chain.head, a34[1].hash());
    let s = settle(&mut node);
    assert!(revoked(&node, &key), "still revoked after the reorg back: {s}");
    // A restart keeps the revocation and the cursor.
    drop(node);
    let disk = State::load(&dirs.home(), &compiled).unwrap();
    assert!(disk.is_revoked(&key));
    assert_eq!(disk.beacon().cursor(), Some((4, a34[1].hash())), "the cursor was written when the worker stopped");
    let mut node = open(&c, &dirs, Some(compiled), 1);
    let s = settle(&mut node);
    assert!(revoked(&node, &key));
    assert_eq!(s["counters"]["blocks"], 0, "nothing walked again after a clean stop: {s}");
}

/// A stored cursor that is no longer canonical (a chain rebuilt or shortened under it) rewinds to the highest
/// processed point that still is, and the walk goes on from there; with none canonical, from the start height.
#[test]
fn a_cursor_that_is_no_longer_canonical_rewinds_to_a_processed_canonical_point() {
    let (spec, c) = spec();
    let d = Docs::new(spec.genesis_hash());
    let dirs = Dirs::new("rewind");
    let roots = d.roots(&ROOTS);
    let compiled = Compiled::new(CHAIN, spec.genesis_hash(), 1, roots.clone(), Some(&d.config(11, &SIGNERS, |_| {}))).unwrap();
    let mut node = open(&c, &dirs, Some(compiled.clone()), 1);
    let mut a = Branch::new(&c, 0);
    let blocks: Vec<_> = (0..6).map(|_| a.extend(vec![])).collect();
    import(&mut node, &blocks);
    settle(&mut node);
    drop(node);
    // The file now names a block at height 6 that is not canonical (and one above the head).
    for (top, rewound_to_start) in [((6, [7u8; 32]), false), ((9, [9u8; 32]), false)] {
        let mut st = State::load(&dirs.home(), &compiled).unwrap();
        let mut bc = st.beacon().clone();
        bc.rewind_to(Some((5, blocks[4].hash())));
        bc.advance(top.0, top.1);
        *st.beacon_mut() = bc;
        st.save_beacon().unwrap();
        drop(st);
        let mut node = open(&c, &dirs, Some(compiled.clone()), 1);
        let s = settle(&mut node);
        assert_eq!(s["counters"]["rewinds"], 1, "{s}");
        assert_eq!(s["counters"]["rewoundToStart"], u64::from(rewound_to_start), "{s}");
        assert_eq!(s["counters"]["blocks"], 1, "only block 6 is walked again: {s}");
        assert_eq!(s["cursor"]["hash"], hex(&blocks[5].hash()));
    }
    // No processed point canonical: from the start height.
    let mut st = State::load(&dirs.home(), &compiled).unwrap();
    st.beacon_mut().rewind_to(None);
    st.beacon_mut().advance(3, [3; 32]);
    st.save_beacon().unwrap();
    drop(st);
    let mut node = open(&c, &dirs, Some(compiled), 1);
    let s = settle(&mut node);
    assert_eq!((s["counters"]["rewoundToStart"].as_u64(), s["counters"]["blocks"].as_u64()), (Some(1), Some(6)), "{s}");
}

/// The walk catches up from the release's start height when the reader is enabled on a node that already holds
/// blocks (read back from the journal and the canonical index); documents below the start height are left to the
/// compiled default.
#[test]
fn the_walk_catches_up_from_the_start_height_and_ignores_what_lies_before_it() {
    let (spec, c) = spec();
    let d = Docs::new(spec.genesis_hash());
    let roots = d.roots(&ROOTS);
    let compiled = Compiled::new(CHAIN, spec.genesis_hash(), 1, roots.clone(), Some(&d.config(11, &SIGNERS, |_| {}))).unwrap();
    let keys = [junk_key(1), junk_key(2), junk_key(3)];
    let mut a = Branch::new(&c, 0);
    let mut blocks = Vec::new();
    for i in 0..12u64 {
        let txs = match i {
            1 => vec![a.beacon(config::KIND_REVOCATION, &d.notice(1, &roots, keys[0], &SIGNERS))],
            6 => vec![a.beacon(config::KIND_REVOCATION, &d.notice(1, &roots, keys[1], &SIGNERS))],
            10 => vec![a.beacon(config::KIND_REVOCATION, &d.notice(1, &roots, keys[2], &SIGNERS))],
            _ => vec![],
        };
        blocks.push(a.extend(txs));
    }
    for (start, want) in [(1, [true, true, true]), (5, [false, true, true])] {
        let dirs = Dirs::new(&format!("catchup-{start}"));
        let mut plain = open(&c, &dirs, None, 1);
        import(&mut plain, &blocks);
        drop(plain);
        let mut node = open(&c, &dirs, Some(compiled.clone()), start);
        let s = settle(&mut node);
        assert_eq!(keys.map(|k| revoked(&node, &k)), want, "start {start}: {s}");
        assert_eq!(s["counters"]["blocks"], 13 - start, "{s}");
    }
}

/// VA-SPEC §8.18 item 6: with no sync on record, beacon configurations are held (their blocks wait on the re-check
/// list) while notices apply at once; a successful round releases them, in chain order. The beacon's non-expansion
/// rules hold on the walk: a configuration that adds a key or carries a rotation is refused for good (not re-checked).
#[test]
fn held_configurations_wait_for_a_round_while_notices_apply_and_the_beacon_never_expands() {
    let (spec, c) = spec();
    let d = Docs::new(spec.genesis_hash());
    let dirs = Dirs::new("held");
    let roots = d.roots(&ROOTS);
    let compiled = Compiled::new(CHAIN, spec.genesis_hash(), 1, roots.clone(), Some(&d.config(11, &SIGNERS, |_| {}))).unwrap();
    let mut node = open(&c, &dirs, Some(compiled.clone()), 1);
    assert_eq!(settle(&mut node)["held"], true, "a node with no history holds beacon configurations");
    let mut a = Branch::new(&c, 0);
    let narrowing = d.config(12, &SIGNERS, |b| {
        if let Json::Obj(m) = b {
            if let Some(Json::Obj(p)) = m.get_mut("policy") {
                p.insert("intervalSec".into(), Json::Int(900));
            }
        }
    });
    let key = junk_key(7);
    let txs = vec![a.beacon(config::KIND_CONFIG, &narrowing), a.beacon(config::KIND_REVOCATION, &d.notice(1, &roots, key, &SIGNERS))];
    import(&mut node, &[a.extend(txs)]);
    let s = settle(&mut node);
    assert!(revoked(&node, &key), "a notice applies at once: {s}");
    assert_eq!((node.beacon().unwrap().view().unwrap().sequence, s["heldConfig"].as_bool(), s["rescan"].as_u64()), (0, Some(true), Some(0)), "the configuration waits, verified and kept apart: {s}");
    assert_eq!(s["counters"]["skipped"]["held"], 1);
    // Junk is refused at once while held (it is verified first), so it never waits: a forged signature.
    let mut forged = String::from_utf8(d.config(13, &SIGNERS, |_| {})).unwrap();
    let at = forged.find("\"sig\":\"0x").unwrap() + 9;
    forged.replace_range(at..at + 1, if &forged[at..at + 1] == "1" { "2" } else { "1" });
    import(&mut node, &[a.with(&[(config::KIND_CONFIG, forged.into_bytes())])]);
    let s = settle(&mut node);
    assert_eq!(s["counters"]["refused"]["sig-invalid"], 1, "{s}");
    // A successful round whose release cannot be written keeps the configuration held, and retries.
    std::fs::create_dir_all(dirs.home().join(store::TMP_FILE)).unwrap();
    node.beacon().unwrap().round_succeeded();
    let by = Instant::now() + Duration::from_secs(30);
    loop {
        node.handle_queued();
        let s = status(&node);
        if s["lastError"].as_str().is_some_and(|e| e.starts_with("store")) {
            assert_eq!((s["held"].as_bool(), s["heldConfig"].as_bool(), s["sequence"].as_u64()), (Some(true), Some(true), Some(0)), "{s}");
            break;
        }
        assert!(Instant::now() < by, "{s}");
        std::thread::sleep(Duration::from_millis(5));
    }
    std::fs::remove_dir_all(dirs.home().join(store::TMP_FILE)).unwrap();
    // The retry: the held configuration is verified again and adopted.
    let s = settle_until(&mut node, |s| s["held"] == false && s["sequence"] == 12);
    assert_eq!((node.beacon().unwrap().view().unwrap().sequence, s["heldConfig"].as_bool(), s["held"].as_bool()), (12, Some(false), Some(false)), "{s}");
    // Expanding configurations are refused on the walk and never re-checked.
    let new_key = d.config(13, &SIGNERS, |b| {
        if let Json::Obj(m) = b {
            if let Some(Json::Arr(obs)) = m.get_mut("observers") {
                let mut o = obs[0].clone();
                set(&mut o, "id", Json::Str("obs-9".into()));
                set(&mut o, "keys", Json::Arr(vec![Json::Str(hex(&d.addr("beacon-new")))]));
                obs.push(o);
            }
        }
    });
    let new_roots = d.roots(&["root-a", "root-b", "root-d"]);
    let rotating = d.config(14, &["root-a", "root-b"], |b| {
        set(b, "roots", new_roots.to_json());
        set(b, "rotation", Json::Arr(vec![d.rotation(&roots, &new_roots, &["root-a", "root-b", "root-d"])]));
    });
    let unrevoke = d.config(15, &SIGNERS, |b| {
        set(b, "aggregators", Json::Arr(vec![]));
        if let Json::Obj(m) = b {
            m.insert("configUrls".into(), Json::Arr(vec![Json::Str("https://evil.example.test/observers.pocol.json".into())]));
        }
    });
    let txs = vec![a.beacon(config::KIND_CONFIG, &new_key), a.beacon(config::KIND_CONFIG, &rotating), a.beacon(config::KIND_CONFIG, &unrevoke)];
    import(&mut node, &[a.extend(txs)]);
    let s = settle(&mut node);
    let refused = &s["counters"]["refused"];
    assert_eq!((refused["beacon-new-key"].as_u64(), refused["beacon-rotation"].as_u64(), refused["beacon-url"].as_u64()), (Some(1), Some(1), Some(1)), "{s}");
    assert_eq!((node.beacon().unwrap().view().unwrap().sequence, s["rescan"].as_u64()), (12, Some(0)), "nothing adopted, nothing kept for later: {s}");
    // The hold re-arms after an offline period longer than configFetchSec (here: the sync time on record is old).
    drop(node);
    let mut st = State::load(&dirs.home(), &compiled).unwrap();
    let mut bc: Beacon = st.beacon().clone();
    bc.set_held(false);
    *st.beacon_mut() = bc;
    assert!(st.beacon().last_sync() >= d.now, "a successful round counts as online");
    st.save_beacon().unwrap();
    let text = std::fs::read_to_string(dirs.state()).unwrap();
    let old = format!("\"lastSync\":{}", st.beacon().last_sync());
    std::fs::write(dirs.state(), text.replace(&old, &format!("\"lastSync\":{}", d.now - 2 * DAY))).unwrap();
    drop(st);
    let mut node = open(&c, &dirs, Some(compiled), 1);
    assert_eq!(settle(&mut node)["held"], true, "offline longer than configFetchSec: held again");
}

/// VA-SPEC §8.18 item 6 (B3 re-scan): candidates skipped as signed by other roots are re-checked from the bounded
/// list after the stored root set changes (here a same-epoch release that carries the rotation), and so are those of
/// a newer root epoch after a root-epoch release; a floor (a full list) is re-walked block by block.
#[test]
fn skipped_candidates_are_rechecked_after_a_rotation_an_epoch_release_and_from_the_floor() {
    let (spec, c) = spec();
    let d = Docs::new(spec.genesis_hash());
    let dirs = Dirs::new("rescan");
    let roots = d.roots(&ROOTS);
    let new_roots = d.roots(&["root-a", "root-b", "root-d"]);
    let e2 = d.roots(&["root-e2-a", "root-e2-b", "root-e2-c"]);
    let compiled = Compiled::new(CHAIN, spec.genesis_hash(), 1, roots.clone(), Some(&d.config(11, &SIGNERS, |_| {}))).unwrap();
    let mut node = open(&c, &dirs, Some(compiled), 1);
    let (k_new, k_e2, k_floor) = (junk_key(21), junk_key(22), junk_key(23));
    let mut a = Branch::new(&c, 0);
    let blocks = vec![
        a.extend(vec![]),
        // Signed by the rotated set (root-d is not in the stored roots): skip roots.
        a.with(&[(config::KIND_REVOCATION, d.notice(1, &new_roots, k_new, &["root-b", "root-d"]))]),
        // Of root epoch 2: refused now, may verify after that release.
        a.with(&[(config::KIND_REVOCATION, d.notice(2, &e2, k_e2, &["root-e2-a", "root-e2-b"]))]),
        a.with(&[(config::KIND_REVOCATION, d.notice(1, &new_roots, k_floor, &["root-a", "root-d"]))]),
        a.extend(vec![]),
    ];
    import(&mut node, &blocks);
    let s = settle(&mut node);
    assert_eq!(s["rescan"], 3, "{s}");
    assert!(![k_new, k_e2, k_floor].iter().any(|k| revoked(&node, k)));
    drop(node);
    // Replace the list's last entry by a floor below it (as a full list would): the floor pass must find it again.
    let rel = Compiled::new(
        CHAIN,
        spec.genesis_hash(),
        1,
        new_roots.clone(),
        Some(&d.config(12, &["root-a", "root-d"], |b| {
            set(b, "roots", new_roots.to_json());
            set(b, "rotation", Json::Arr(vec![d.rotation(&roots, &new_roots, &["root-a", "root-b", "root-c", "root-d"])]));
        })),
    )
    .unwrap();
    {
        let text = std::fs::read_to_string(dirs.state()).unwrap();
        let entry = format!("{{\"hash\":\"{}\",\"height\":4}}", hex(&blocks[3].hash()));
        assert!(text.contains(&entry), "{text}");
        let text = text.replace(&format!(",{entry}"), "").replace("\"rescanFloor\":0", "\"rescanFloor\":4");
        std::fs::write(dirs.state(), text).unwrap();
    }
    let mut node = open(&c, &dirs, Some(rel), 1);
    let s = settle(&mut node);
    assert!(revoked(&node, &k_new) && revoked(&node, &k_floor), "re-checked after the rotation, from the list and the floor: {s}");
    assert!(!revoked(&node, &k_e2));
    assert_eq!((s["rescan"].as_u64(), s["rescanFloor"].as_u64()), (Some(1), Some(0)), "only the epoch-2 notice still waits: {s}");
    drop(node);
    // The root-epoch release.
    let e2rel = Compiled::new(CHAIN, spec.genesis_hash(), 2, e2, None).unwrap();
    let mut node = open(&c, &dirs, Some(e2rel), 1);
    let s = settle(&mut node);
    assert!(revoked(&node, &k_e2), "applied after the root-epoch release: {s}");
    assert_eq!(s["rescan"], 0);
}

/// Owner decision 2026-11-29 D8.4 through the beacon walk: with the epoch's unlisted bound full, a notice for a
/// listed key applies, and a notice for another unlisted key is refused (`revoked-full`) and kept for a re-check.
#[test]
fn listed_keys_stay_revocable_through_the_beacon_walk_when_the_unlisted_bound_is_full() {
    let (spec, c) = spec();
    let d = Docs::new(spec.genesis_hash());
    let dirs = Dirs::new("full");
    let roots = d.roots(&ROOTS);
    let compiled = Compiled::new(CHAIN, spec.genesis_hash(), 1, roots.clone(), Some(&d.config(11, &SIGNERS, |_| {}))).unwrap();
    // A state whose unlisted allowance of epoch 1 is used up.
    drop(State::load(&dirs.home(), &compiled).unwrap());
    let rows: Vec<String> = (0..config::REVOKED_UNLISTED_MAX as u64)
        .map(|i| format!("{{\"epoch\":1,\"key\":\"{}\",\"listed\":false}}", hex(&junk_key(1000 + i))))
        .collect();
    let text = std::fs::read_to_string(dirs.state()).unwrap().replace("\"revoked\":[]", &format!("\"revoked\":[{}]", rows.join(",")));
    std::fs::write(dirs.state(), text).unwrap();
    let mut node = open(&c, &dirs, Some(compiled), 1);
    settle(&mut node);
    let listed = d.listed()[0];
    let mut a = Branch::new(&c, 0);
    let txs = vec![
        a.beacon(config::KIND_REVOCATION, &d.notice(1, &roots, junk_key(5), &SIGNERS)),
        a.beacon(config::KIND_REVOCATION, &d.notice(1, &roots, listed, &SIGNERS)),
    ];
    import(&mut node, &[a.extend(txs)]);
    let s = settle(&mut node);
    assert!(revoked(&node, &listed), "a listed key stays revocable: {s}");
    assert!(!revoked(&node, &junk_key(5)));
    assert_eq!((s["counters"]["refused"]["revoked-full"].as_u64(), s["rescan"].as_u64()), (Some(1), Some(1)), "{s}");
}

// ---------------------------------------------------------------------------------------------------------------
// Isolation and bounds.
// ---------------------------------------------------------------------------------------------------------------

/// VA-SPEC §8.1 and §8.18 item 6: a refused state file turns presence off and an unwritable one pauses the walk at the
/// block it could not record; block import goes on in both cases, and the walk resumes once the state can be
/// written. A burst of heads overflows the hook's queue (dropped, flagged) and the walk still reaches the head.
#[test]
fn presence_failures_change_only_presence_and_a_full_hook_queue_loses_nothing() {
    let (spec, c) = spec();
    let d = Docs::new(spec.genesis_hash());
    let roots = d.roots(&ROOTS);
    let compiled = Compiled::new(CHAIN, spec.genesis_hash(), 1, roots.clone(), Some(&d.config(11, &SIGNERS, |_| {}))).unwrap();
    let mut a = Branch::new(&c, 0);
    let keys: Vec<_> = (0..3).map(|i| junk_key(40 + i)).collect();
    let mut blocks = Vec::new();
    for i in 0..15u64 {
        let txs = if i % 5 == 4 { vec![a.beacon(config::KIND_REVOCATION, &d.notice(1, &roots, keys[(i / 5) as usize], &SIGNERS))] } else { vec![] };
        blocks.push(a.extend(txs));
    }
    // A refused state file: presence off, import unaffected.
    let dirs = Dirs::new("refused");
    std::fs::write(dirs.state(), b"{\"schema\":\"not a state\"}").unwrap();
    let mut node = open(&c, &dirs, Some(compiled.clone()), 1);
    let by = Instant::now() + Duration::from_secs(30);
    while status(&node)["state"] != "off" {
        assert!(Instant::now() < by);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(status(&node)["code"], "state");
    import(&mut node, &blocks);
    assert_eq!(node.chain.head, blocks[14].hash(), "import is unaffected");
    drop(node);
    // An unwritable state: the walk pauses at the first notice's block; imports go on; it resumes afterwards.
    let dirs = Dirs::new("unwritable");
    let mut node = open(&c, &dirs, Some(compiled.clone()), 1);
    settle(&mut node);
    std::fs::create_dir_all(dirs.home().join(store::TMP_FILE)).unwrap();
    import(&mut node, &blocks[..8]);
    let by = Instant::now() + Duration::from_secs(30);
    loop {
        node.handle_queued();
        let s = status(&node);
        if s["lastError"].as_str().is_some_and(|e| e.starts_with("store")) {
            assert_eq!(s["cursor"]["height"], 4, "paused before the block it could not record: {s}");
            break;
        }
        assert!(Instant::now() < by, "{s}");
        std::thread::sleep(Duration::from_millis(5));
    }
    import(&mut node, &blocks[8..]);
    assert_eq!(node.chain.head, blocks[14].hash(), "import is unaffected");
    std::fs::remove_dir_all(dirs.home().join(store::TMP_FILE)).unwrap();
    let s = settle(&mut node);
    assert!(keys.iter().all(|k| revoked(&node, k)), "{s}");
    drop(node);
    // The hook's queue: heads arrive while the worker cannot be served; dropped messages are flagged and the walk
    // reads from its cursor.
    let dirs = Dirs::new("burst");
    let mut node = open(&c, &dirs, Some(compiled), 1);
    settle(&mut node);
    for b in &blocks {
        node.import(b.clone(), None).unwrap();
    }
    let s = settle(&mut node);
    assert!(s["hookDropped"].as_u64().unwrap() >= 1, "{s}");
    assert!(keys.iter().all(|k| revoked(&node, k)), "{s}");
}

/// The beacon section's bounds and invariants: anchors stay within BEACON_ANCHORS_MAX over a long walk and keep a
/// point within a factor of two of any distance; a full re-check list sets a floor and drops nothing; the largest
/// section fits BEACON_RESERVE; and a state file whose section breaks an invariant is refused (`state`).
#[test]
fn the_beacon_section_is_bounded_and_its_invariants_are_enforced() {
    let mut b = Beacon::default();
    for h in 1..=2_000_000u64 {
        b.advance(h, [1; 32]);
    }
    let a = b.anchors();
    assert!(a.len() <= store::BEACON_ANCHORS_MAX, "{}", a.len());
    for d in [1u64, 7, 100, 5_000, 300_000, 1_000_000] {
        assert!(a.iter().any(|(h, _)| 2_000_000 - h >= d && 2_000_000 - h <= 2 * d + 16), "no anchor near distance {d}");
    }
    let mut b = Beacon::default();
    for h in 1..=600u64 {
        b.advance(h, [2; 32]);
        b.note_rescan();
    }
    assert_eq!((b.rescan().len(), b.rescan_floor()), (store::BEACON_RESCAN_MAX, 513));
    // A floor pass never leaves the floor above the cursor (the file would not load again).
    let mut f = b.clone();
    f.rewind_to(Some((520, [2; 32])));
    f.floor_done(590);
    assert_eq!(f.rescan_floor(), 520);
    b.set_last_sync(json::MAX_JSON_INT);
    // The largest section, in its canonical form, within the reserve (checked by the writer and the reader).
    let mut big = Beacon::default();
    for h in 0..store::BEACON_ANCHORS_MAX as u64 {
        big.advance(json::MAX_JSON_INT - 10_000 + h, [0xff; 32]);
    }
    let compiled_roots = Roots { keys: vec![[1; 20], [2; 20]], threshold: 2 };
    let dirs = Dirs::new("section");
    let compiled = Compiled::new(CHAIN, [9; 32], 1, compiled_roots, None).unwrap();
    let mut st = State::load(&dirs.home(), &compiled).unwrap();
    for i in 0..store::BEACON_RESCAN_MAX as u64 {
        assert!(big.note_rescan_at(json::MAX_JSON_INT - 20_000 + i, [0xff; 32]));
    }
    big.set_last_sync(json::MAX_JSON_INT);
    *st.beacon_mut() = big;
    st.save_beacon().unwrap();
    let again = State::load(&dirs.home(), &compiled).unwrap();
    assert_eq!(again.beacon().rescan().len(), store::BEACON_RESCAN_MAX);
    // Invariant breaks in the file: refused, never repaired.
    let good = std::fs::read_to_string(dirs.state()).unwrap();
    let top = json::MAX_JSON_INT - 10_000 + store::BEACON_ANCHORS_MAX as u64 - 1;
    for (what, bad) in [
        ("floor above the cursor", good.replace("\"rescanFloor\":0", &format!("\"rescanFloor\":{}", top + 1))),
        ("unknown key", good.replace("\"held\":", "\"hold\":")),
        ("unsorted anchors", good.replacen(&format!("\"height\":{}", top), "\"height\":1", 1)),
    ] {
        std::fs::write(dirs.state(), &bad).unwrap();
        assert_eq!(State::load(&dirs.home(), &compiled).expect_err(what).code, "state", "{what}");
    }
}

/// The calldata parser of the hook and the reader: legacy, EIP-2930 and EIP-1559 layouts to the beacon address with
/// the prefix, a kind byte and 1 to 65,536 bytes of document; anything else (another recipient, a creation, a short
/// or wrong prefix, an oversized document, malformed RLP) is not a candidate.
#[test]
fn the_calldata_parser_takes_only_beacon_transactions() {
    let to = Address::from(*beacon::address());
    let key = devnet::account_key("alice");
    let tx = |to: Option<Address>, data: Vec<u8>| Tx { chain_id: CHAIN, nonce: 1, max_priority: U256::from(7), max_fee: U256::from(9), gas: 100_000, to, value: U256::from(5), data: data.into() };
    let doc = config::beacon_calldata(config::KIND_REVOCATION, b"{}");
    assert_eq!(beacon::beacon_call(&tx(Some(to), doc.clone()).sign_1559(&key)), Some(&doc[..]));
    assert_eq!(beacon::beacon_call(&tx(Some(to), doc.clone()).sign_legacy(&key)), Some(&doc[..]));
    // EIP-2930: [chainId, nonce, gasPrice, gas, to, value, data, accessList, v, r, s].
    let rlp_bytes = |b: &[u8]| -> Vec<u8> {
        if b.len() == 1 && b[0] < 0x80 {
            b.to_vec()
        } else if b.len() < 56 {
            [vec![0x80 + b.len() as u8], b.to_vec()].concat()
        } else {
            let n = (b.len() as u32).to_be_bytes();
            let n: Vec<u8> = n.iter().copied().skip_while(|x| *x == 0).collect();
            [vec![0xb7 + n.len() as u8], n, b.to_vec()].concat()
        }
    };
    let list = |items: Vec<Vec<u8>>| -> Vec<u8> {
        let p = items.concat();
        let n = (p.len() as u32).to_be_bytes();
        let n: Vec<u8> = n.iter().copied().skip_while(|x| *x == 0).collect();
        if p.len() < 56 { [vec![0xc0 + p.len() as u8], p].concat() } else { [vec![0xf7 + n.len() as u8], n, p].concat() }
    };
    let t2930 = |to: &[u8], data: &[u8]| {
        [vec![1u8], list(vec![rlp_bytes(&[0x01]), rlp_bytes(&[]), rlp_bytes(&[9]), rlp_bytes(&[1, 0]), rlp_bytes(to), rlp_bytes(&[]), rlp_bytes(data), list(vec![]), rlp_bytes(&[1]), rlp_bytes(&[2; 32]), rlp_bytes(&[3; 32])])].concat()
    };
    assert_eq!(beacon::beacon_call(&t2930(to.as_slice(), &doc)), Some(&doc[..]));
    let long = config::beacon_calldata(config::KIND_CONFIG, &vec![b'a'; json::MAX_DOCUMENT]);
    assert_eq!(beacon::beacon_call(&t2930(to.as_slice(), &long)).map(<[u8]>::len), Some(long.len()));
    let too_long = config::beacon_calldata(config::KIND_CONFIG, &vec![b'a'; json::MAX_DOCUMENT + 1]);
    for (what, raw) in [
        ("another recipient", tx(Some(Address::from([7; 20])), doc.clone()).sign_1559(&key)),
        ("a creation", tx(None, doc.clone()).sign_1559(&key)),
        ("no document", tx(Some(to), config::BEACON_PREFIX.iter().copied().chain([1]).collect()).sign_1559(&key)),
        ("wrong prefix", tx(Some(to), [b"PoCol beacon v2\n".to_vec(), vec![1, b'{']].concat()).sign_1559(&key)),
        ("oversized", t2930(to.as_slice(), &too_long)),
        ("truncated", tx(Some(to), doc.clone()).sign_1559(&key)[..40].to_vec()),
        ("unknown type", [vec![0x03u8], t2930(to.as_slice(), &doc)[1..].to_vec()].concat()),
    ] {
        assert_eq!(beacon::beacon_call(&raw), None, "{what}");
    }
}

/// A13 (`node::beacon::STATE_PEAK`, the "queues/beacon: presence state" term): the presence state at its whole-file
/// bound, loaded with two unfinished writes beside it and then written, stays within the term. Also records the cost
/// of verifying a block filled with beacon documents.
#[test]
fn the_presence_state_stays_within_its_a13_term_and_a_full_block_verifies_quickly() {
    let dirs = Dirs::new("a13");
    let roots = Roots { keys: vec![[1; 20], [2; 20]], threshold: 2 };
    let compiled = Compiled::new(CHAIN, [9; 32], 60, roots.clone(), None).unwrap();
    drop(State::load(&dirs.home(), &compiled).unwrap());
    let text = std::fs::read_to_string(dirs.state()).unwrap();
    let mut rows = Vec::new();
    let mut size = text.len();
    'fill: for e in 1..60u64 {
        for _ in 0..store::EPOCH_REVOKED_MAX + store::MAX_LISTED_KEYS {
            let row = format!("{{\"epoch\":{e},\"key\":\"{}\",\"listed\":true}}", hex(&junk_key(rows.len() as u64)));
            if size + row.len() + 1 > MAX_STATE_BYTES - store::BEACON_RESERVE {
                break 'fill;
            }
            size += row.len() + 1;
            rows.push(row);
        }
    }
    let full = text.replace("\"revoked\":[]", &format!("\"revoked\":[{}]", rows.join(",")));
    // The main file with a cursor and two unfinished writes without one: the load merges them (lower cursor) and
    // writes the merged state, its worst path.
    std::fs::write(dirs.state(), &full).unwrap();
    let mut st = State::load(&dirs.home(), &compiled).unwrap();
    st.beacon_mut().advance(5, [5; 32]);
    st.save_beacon().unwrap();
    drop(st);
    std::fs::write(dirs.home().join(store::TMP_FILE), &full).unwrap();
    std::fs::write(dirs.home().join(store::MERGE_FILE), &full).unwrap();
    let before = CUR.with(Cell::get);
    PEAK.with(|p| p.set(before));
    let mut st = State::load(&dirs.home(), &compiled).unwrap();
    assert_eq!(st.beacon().cursor(), None, "the load merged the unfinished writes");
    st.beacon_mut().advance(1, [1; 32]);
    st.save_beacon().unwrap();
    let peak = (PEAK.with(Cell::get) - before) as usize;
    println!("BEACON-A13 {}", serde_json::json!({"stateFileBytes": full.len(), "revokedKeys": rows.len(), "peakBytes": peak, "term": beacon::STATE_PEAK}));
    assert!(peak <= beacon::STATE_PEAK, "the presence state peaked at {peak} bytes, above its A13 term {}", beacon::STATE_PEAK);
    drop(st);
    // Verifying a block's worth of documents that pass the pre-filter (signed by the stored roots' keys but with a
    // signature over another digest, so recovery runs and fails): the worst an attacker without root keys can do.
    let (spec, _) = spec();
    let d = Docs::new(spec.genesis_hash());
    let dirs = Dirs::new("cost");
    let roots = d.roots(&ROOTS);
    let compiled = Compiled::new(CHAIN, spec.genesis_hash(), 1, roots.clone(), Some(&d.config(11, &SIGNERS, |_| {}))).unwrap();
    let mut st = State::load(&dirs.home(), &compiled).unwrap();
    let to = beacon::address();
    let calls: Vec<Vec<u8>> = (0..250u64)
        .map(|i| {
            let n = d.notice(1, &roots, junk_key(9000 + i), &SIGNERS);
            let mut s = String::from_utf8(n).unwrap();
            let at = s.find("\"sig\":\"0x").unwrap() + 9;
            let flip = if &s[at..at + 1] == "1" { "2" } else { "1" };
            s.replace_range(at..at + 1, flip);
            config::beacon_calldata(config::KIND_REVOCATION, s.as_bytes())
        })
        .collect();
    let bytes: usize = calls.iter().map(Vec::len).sum();
    let t = Instant::now();
    for c in &calls {
        let _ = st.accept_beacon_gated(to, c, d.now, 0);
    }
    let took = t.elapsed();
    println!("BEACON-COST {}", serde_json::json!({"documents": calls.len(), "calldataBytes": bytes, "ms": took.as_secs_f64() * 1000.0}));
    assert!(st.revoked().is_empty());
}

/// Review finding (hold bypass): a node that stays up but sees no head for longer than `configFetchSec` holds the
/// configuration carried by the first block after the gap, also when that block arrives on the hook's fast path.
#[test]
fn a_configuration_after_an_idle_period_longer_than_config_fetch_sec_is_held_on_the_fast_path() {
    let (spec, c) = spec();
    let d = Docs::new(spec.genesis_hash());
    let dirs = Dirs::new("idle");
    let roots = d.roots(&ROOTS);
    let compiled = Compiled::new(CHAIN, spec.genesis_hash(), 1, roots.clone(), Some(&d.config(11, &SIGNERS, |_| {}))).unwrap();
    // Not held, last synced just under configFetchSec (86,400 s, the default's policy) ago.
    let mut st = State::load(&dirs.home(), &compiled).unwrap();
    st.beacon_mut().set_held(false);
    st.beacon_mut().reset_last_sync(pocold::node::now_s() - DAY + 8);
    st.save_beacon().unwrap();
    drop(st);
    let mut node = open(&c, &dirs, Some(compiled), 1);
    // One processed block, so the next one follows the cursor and arrives on the hook's fast path while the worker
    // waits at the head (no step, no timer).
    let mut a = Branch::new(&c, 0);
    import(&mut node, &[a.extend(vec![])]);
    let s = settle(&mut node);
    assert_eq!((s["held"].as_bool(), s["cursor"]["height"].as_u64()), (Some(false), Some(1)), "{s}");
    std::thread::sleep(Duration::from_secs(10));
    let cfg = d.config(12, &SIGNERS, |b| {
        if let Json::Obj(m) = b {
            if let Some(Json::Obj(p)) = m.get_mut("policy") {
                p.insert("intervalSec".into(), Json::Int(900));
            }
        }
    });
    import(&mut node, &[a.with(&[(config::KIND_CONFIG, cfg)])]);
    let s = settle(&mut node);
    assert_eq!((s["held"].as_bool(), s["heldConfig"].as_bool(), s["sequence"].as_u64()), (Some(true), Some(true), Some(0)), "held, not adopted: {s}");
}

/// Review finding (stale held configuration): a held configuration of an older root epoch is dropped by the
/// root-epoch release, so it never displaces a current one; the current one is held and adopted at release.
#[test]
fn a_held_configuration_of_an_old_epoch_never_blocks_a_current_one() {
    let (spec, _) = spec();
    let d = Docs::new(spec.genesis_hash());
    let dirs = Dirs::new("stale-held");
    let roots = d.roots(&ROOTS);
    let compiled = Compiled::new(CHAIN, spec.genesis_hash(), 1, roots.clone(), Some(&d.config(11, &SIGNERS, |_| {}))).unwrap();
    let mut st = State::load(&dirs.home(), &compiled).unwrap();
    assert!(st.beacon().held());
    let to = beacon::address();
    let high = config::beacon_calldata(config::KIND_CONFIG, &d.config(5000, &SIGNERS, |_| {}));
    assert_eq!(st.accept_beacon_gated(to, &high, d.now, 0).unwrap(), config::BeaconVerdict::Skip("held"));
    assert!(st.beacon().pending().is_some());
    st.save_beacon().unwrap();
    drop(st);
    let e2 = d.roots(&["root-e2-a", "root-e2-b", "root-e2-c"]);
    let rel = Compiled::new(CHAIN, spec.genesis_hash(), 2, e2.clone(), None).unwrap();
    let mut st = State::load(&dirs.home(), &rel).unwrap();
    assert!(st.beacon().pending().is_none(), "a held configuration of an older epoch is dropped");
    let e2cfg = |seq: u64| {
        d.config(seq, &["root-e2-a", "root-e2-b"], |b| {
            set(b, "rootEpoch", Json::Int(2));
            set(b, "roots", e2.to_json());
        })
    };
    // A baseline of epoch 2 (over HTTPS), then a held beacon configuration adopted when the hold ends.
    st.accept_config(&e2cfg(2), config::Channel::Https, d.now, 0).unwrap();
    assert_eq!(st.accept_beacon_gated(to, &config::beacon_calldata(config::KIND_CONFIG, &e2cfg(3)), d.now, 0).unwrap(), config::BeaconVerdict::Skip("held"));
    assert!(matches!(st.release_held(d.now, 0), Some(Ok(config::BeaconVerdict::Config(_)))));
    assert_eq!((st.sequence(), st.beacon().pending().is_none()), (3, true));
}

/// Review finding (untested recovery merge): an unfinished write with a higher cursor and a new revocation is merged
/// with the lower cursor (the walk repeats the blocks between) and the revocation kept.
#[test]
fn a_recovered_unfinished_write_keeps_its_revocations_and_the_lower_cursor() {
    let (spec, _) = spec();
    let d = Docs::new(spec.genesis_hash());
    let dirs = Dirs::new("merge");
    let roots = d.roots(&ROOTS);
    let compiled = Compiled::new(CHAIN, spec.genesis_hash(), 1, roots.clone(), Some(&d.config(11, &SIGNERS, |_| {}))).unwrap();
    let mut st = State::load(&dirs.home(), &compiled).unwrap();
    st.beacon_mut().advance(10, [10; 32]);
    st.save_beacon().unwrap();
    let older = std::fs::read(dirs.state()).unwrap();
    st.beacon_mut().advance(20, [20; 32]);
    st.accept_revocation(&d.notice(1, &roots, junk_key(77), &SIGNERS), d.now, 0).unwrap();
    let newer = std::fs::read(dirs.state()).unwrap();
    drop(st);
    std::fs::write(dirs.state(), &older).unwrap();
    std::fs::write(dirs.home().join(store::TMP_FILE), &newer).unwrap();
    let st = State::load(&dirs.home(), &compiled).unwrap();
    assert!(st.is_revoked(&junk_key(77)), "the unfinished write's revocation is kept");
    assert_eq!(st.beacon().cursor(), Some((10, [10; 32])), "the lower cursor: the walk repeats blocks 11 to 20");
    assert!(!dirs.home().join(store::TMP_FILE).exists());
}
