//! PR B2: the presence configuration and revocation library (`pocold::node::presence`) against every applicable B1
//! golden vector (`tests/data/presence-vectors.json`: configurations, revocations, beacon transactions, endpoints,
//! URLs, the answer filter), then the persistent store: durability, anti-rollback, the clock rule, root rotation,
//! root-epoch releases, the revoked set and its bounds, and corrupt or hostile state files. Test keys only.
use pocol_lp4_execution::txsign::Key;
use pocold::node::presence::config::{
    self, answer_class, beacon_verdict, parse_endpoint, url_ok, verify_config, verify_revocation, Accepted, BeaconVerdict,
    Channel, Config, Context, Endpoint, Roots, MAX_SEQUENCE_JUMP, REVOKED_UNLISTED_MAX,
};
use pocold::node::presence::json::{self, cjson, hex, Json};
use pocold::node::presence::store::{self, Compiled, State, MAX_LISTED_KEYS, MAX_REVOKED, MAX_STATE_BYTES, STATE_FILE};
use pocold::node::presence::Refused;
use revm::primitives::B256;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::path::{Path, PathBuf};

const FILE: &str = include_str!("data/presence-vectors.json");

fn vectors() -> Value {
    serde_json::from_str(FILE).expect("presence-vectors.json parses")
}
fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_else(|| panic!("string {k} in {v}"))
}
fn unhex(s: &str) -> Vec<u8> {
    let s = s.strip_prefix("0x").expect("0x");
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}
/// A serde value as the library's JSON (re-parsed from its text; key order does not matter).
fn j(v: &Value) -> Json {
    json::parse(serde_json::to_string(v).unwrap().as_bytes()).expect("vector JSON")
}
fn addr20(s: &str) -> [u8; 20] {
    json::unhex_exact::<20>(s).expect("address")
}
fn h32(s: &str) -> [u8; 32] {
    json::unhex_exact::<32>(s).expect("hash")
}
fn addr_set(v: &Value) -> BTreeSet<[u8; 20]> {
    v.as_array().map(|a| a.iter().map(|x| addr20(x.as_str().unwrap())).collect()).unwrap_or_default()
}

/// A vector's document bytes (`document`, `documentHex` or `construct`).
fn document_of(e: &Value, configs: &[Value]) -> Vec<u8> {
    if let Some(c) = e.get("construct") {
        if let Some(r) = c.get("repeatHex") {
            return unhex(&format!("0x{}", r.as_str().unwrap())).repeat(c["count"].as_u64().unwrap() as usize);
        }
        let base = configs.iter().find(|x| x["name"] == c["base"]).unwrap();
        let mut raw = s(base, "document").as_bytes().to_vec();
        let pad = unhex(&format!("0x{}", s(c, "padHex")));
        while raw.len() < c["padTo"].as_u64().unwrap() as usize {
            raw.extend_from_slice(&pad);
        }
        return raw;
    }
    if let Some(h) = e.get("documentHex") {
        return unhex(h.as_str().unwrap());
    }
    s(e, "document").as_bytes().to_vec()
}

/// The owned parts of a vector context.
struct Ctx {
    chain_id: u64,
    genesis: [u8; 32],
    epoch: u64,
    roots: Roots,
    stored: u64,
    wall: u64,
    head: u64,
    revoked: BTreeSet<[u8; 20]>,
    channel: Channel,
    baseline: Option<Config>,
    has_baseline_key: bool,
    listed: BTreeSet<[u8; 20]>,
    unlisted: usize,
}

impl Ctx {
    fn new(c: &Value) -> Ctx {
        let epoch = c["rootEpoch"].as_u64().unwrap();
        Ctx {
            chain_id: c["chainId"].as_u64().unwrap(),
            genesis: h32(s(c, "genesisHash")),
            epoch,
            roots: Roots::from_json(&j(&c["roots"])).expect("context roots"),
            stored: c["storedSequence"].as_u64().unwrap(),
            wall: c["wallClock"].as_u64().unwrap(),
            head: c["headTime"].as_u64().unwrap(),
            revoked: addr_set(&c["revoked"]),
            channel: match c["channel"].as_str() {
                Some("beacon") => Channel::Beacon,
                Some("https") => Channel::Https,
                Some("checkin") => Channel::CheckIn,
                _ => Channel::Import,
            },
            baseline: c.get("adopted").filter(|a| !a.is_null()).map(|a| config::check_structure(&j(a)).expect("adopted baseline")),
            has_baseline_key: c.get("adopted").is_some(),
            listed: addr_set(&c["listedKeys"]),
            unlisted: c["revokedUnlistedByEpoch"][epoch.to_string()].as_u64().unwrap_or(0) as usize,
        }
    }
    fn get(&self) -> Context<'_> {
        Context {
            chain_id: self.chain_id,
            genesis_hash: self.genesis,
            root_epoch: self.epoch,
            roots: &self.roots,
            stored_sequence: self.stored,
            wall_clock: self.wall,
            head_time: self.head,
            revoked: &self.revoked,
            channel: self.channel,
            baseline: self.baseline.as_ref(),
            listed: &self.listed,
            unlisted_in_epoch: self.unlisted,
        }
    }
}

fn config_result(r: Result<Accepted, Refused>) -> Value {
    match r {
        Ok(a) => serde_json::json!({
            "ok": true, "sequence": a.config.sequence, "rootSetHash": hex(&a.root_set_hash),
            "bodyHash": hex(&a.body_hash), "eligible": a.eligible,
        }),
        Err(e) => serde_json::json!({"error": e.code}),
    }
}

#[test]
fn configurations_match_every_vector() {
    let doc = vectors();
    let configs = doc["configs"].as_array().unwrap();
    assert_eq!(configs.len(), 120);
    let mut codes = BTreeSet::new();
    for e in configs {
        let c = Ctx::new(&e["context"]);
        let got = config_result(verify_config(&document_of(e, configs), &c.get()));
        assert_eq!(got, e["expect"], "config vector {}: {}", s(e, "name"), s(e, "why"));
        codes.insert(got.get("error").map(|x| x.as_str().unwrap().to_string()).unwrap_or("ok".into()));
    }
    // Every acceptance code of VA-SPEC §8.5 (before the beacon's) is reached by some vector.
    for code in [
        "ok", "size", "envelope", "body-canonical", "envelope-canonical", "schema", "fields", "chain", "genesis", "epoch",
        "roots-format", "policy", "observers", "endpoint", "url", "geoip", "aggregators", "rotation", "sequence-old",
        "sequence-jump", "time-order", "issued-future", "expired", "validity", "roots-mismatch", "sig-entries",
        "sig-invalid", "threshold",
    ] {
        assert!(codes.contains(code), "no configuration vector reaches {code}: {codes:?}");
    }
}

#[test]
fn revocations_match_every_vector() {
    let doc = vectors();
    let list = doc["revocations"].as_array().unwrap();
    assert_eq!(list.len(), 16);
    for e in list {
        let c = Ctx::new(&e["context"]);
        let got = match verify_revocation(s(e, "document").as_bytes(), &c.get()) {
            Ok(r) => serde_json::json!({"ok": true, "key": hex(&r.key), "alreadyRevoked": r.already_revoked}),
            Err(e) => serde_json::json!({"error": e.code}),
        };
        assert_eq!(got, e["expect"], "revocation vector {}: {}", s(e, "name"), s(e, "why"));
    }
}

#[test]
fn beacon_transactions_match_every_vector() {
    let doc = vectors();
    let list = doc["beacon"]["vectors"].as_array().unwrap();
    assert_eq!(list.len(), 31);
    assert_eq!(hex(&config::beacon_address()), s(&doc["beacon"], "address"));
    assert_eq!(hex(config::BEACON_PREFIX), s(&doc["beacon"], "prefix"));
    for e in list {
        let c = Ctx::new(&e["context"]);
        assert!(c.has_baseline_key, "{}", s(e, "name"));
        let data = match e.get("construct") {
            Some(k) => [unhex(s(k, "prefixHex")), unhex(&format!("0x{}", s(k, "repeatHex"))).repeat(k["count"].as_u64().unwrap() as usize)].concat(),
            None => unhex(s(e, "calldata")),
        };
        let got = match beacon_verdict(&unhex(s(e, "to")), &data, &c.get()) {
            Ok(BeaconVerdict::Skip(k)) => serde_json::json!({"skip": k}),
            Ok(BeaconVerdict::Revocation(r)) => serde_json::json!({"ok": true, "key": hex(&r.key), "alreadyRevoked": r.already_revoked, "kind": "revocation"}),
            Ok(BeaconVerdict::Config(a)) => {
                let mut v = config_result(Ok(*a));
                v["kind"] = "config".into();
                v
            }
            Err(e) => serde_json::json!({"error": e.code}),
        };
        assert_eq!(got, e["expect"], "beacon vector {}: {}", s(e, "name"), s(e, "why"));
        // The calldata of a document is rebuilt byte for byte.
        if let (Some(d), Some(kind)) = (e.get("calldata"), e.get("kind").and_then(Value::as_str)) {
            let raw = unhex(d.as_str().unwrap());
            if raw.starts_with(config::BEACON_PREFIX) && raw.len() > config::BEACON_PREFIX.len() + 1 && kind != "raw" {
                let k = if kind == "config" { config::KIND_CONFIG } else { config::KIND_REVOCATION };
                if raw[config::BEACON_PREFIX.len()] == k {
                    assert_eq!(config::beacon_calldata(k, &raw[config::BEACON_PREFIX.len() + 1..]), raw);
                }
            }
        }
    }
}

#[test]
fn endpoints_urls_and_answer_classes_match_the_vectors() {
    let doc = vectors();
    for e in doc["endpoints"].as_array().unwrap() {
        let got = parse_endpoint(s(e, "endpoint"));
        assert_eq!(got.is_ok(), e["ok"].as_bool().unwrap(), "endpoint {}", s(e, "endpoint"));
        match got {
            Ok(Endpoint::Host(h, p)) => assert_eq!((e["kind"].as_str(), h.as_str(), u64::from(p)), (Some("host"), s(e, "host"), e["port"].as_u64().unwrap())),
            Ok(Endpoint::Ip(ip, p)) => assert_eq!((e["kind"].as_str(), ip.to_string(), u64::from(p)), (Some("ip"), s(e, "host").to_string(), e["port"].as_u64().unwrap())),
            Err(r) => assert_eq!(r.code, "endpoint"),
        }
    }
    for e in doc["urls"].as_array().unwrap() {
        assert_eq!(url_ok(s(e, "url")), e["ok"].as_bool().unwrap(), "url {}", s(e, "url"));
    }
    for e in doc["addresses"].as_array().unwrap() {
        let ip: IpAddr = s(e, "ip").parse().unwrap();
        assert_eq!(answer_class(ip), s(e, "class"), "{ip}");
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Signing helpers: new documents from the vectors' public test keys.
// ---------------------------------------------------------------------------------------------------------------

struct Keys(BTreeMap<String, ([u8; 32], [u8; 20])>);
impl Keys {
    fn new(doc: &Value) -> Keys {
        Keys(doc["keys"].as_array().unwrap().iter().map(|k| (s(k, "name").to_string(), (h32(s(k, "secret")), addr20(s(k, "address"))))).collect())
    }
    fn addr(&self, name: &str) -> [u8; 20] {
        self.0[name].1
    }
    fn sign(&self, name: &str, d: &[u8; 32]) -> ([u8; 20], [u8; 65]) {
        let (secret, a) = self.0[name];
        (a, Key::from_secret(&secret).unwrap().sign_hash(&B256::from(*d)))
    }
    /// The envelope of `body` signed under `tag` by `names`.
    fn envelope(&self, tag: &str, body: &Json, names: &[&str]) -> Vec<u8> {
        let raw = cjson(body).unwrap();
        let d = config::digest(tag, &raw);
        let mut sigs: Vec<_> = names.iter().map(|n| self.sign(n, &d)).collect();
        sigs.sort();
        json::envelope_bytes(&raw, &sigs)
    }
    fn roots(&self, names: &[&str], threshold: u64) -> Roots {
        let mut keys: Vec<_> = names.iter().map(|n| self.addr(n)).collect();
        keys.sort();
        Roots { keys, threshold }
    }
}

fn set(v: &mut Json, k: &str, x: Json) {
    match v {
        Json::Obj(m) => {
            m.insert(k.to_string(), x);
        }
        _ => panic!("object"),
    }
}

/// The body of the B1 base vector `valid`, its context and the signing roots.
struct Fixture {
    keys: Keys,
    base: Json,
    ctx: Value,
    roots: Roots,
    signers: Vec<String>,
}

impl Fixture {
    fn new() -> Fixture {
        let doc = vectors();
        let keys = Keys::new(&doc);
        let valid = doc["configs"].as_array().unwrap().iter().find(|e| e["name"] == "valid").unwrap().clone();
        let (body, sigs) = json::parse_envelope(s(&valid, "document").as_bytes()).unwrap();
        let base = json::parse(&body).unwrap();
        let roots = Roots::from_json(&j(&valid["context"]["roots"])).unwrap();
        let signers = sigs.iter().map(|(r, _)| keys.0.iter().find(|(_, (_, a))| a == r).unwrap().0.clone()).collect();
        Fixture { keys, base, ctx: valid["context"].clone(), roots, signers }
    }
    fn chain(&self) -> u64 {
        self.ctx["chainId"].as_u64().unwrap()
    }
    fn genesis(&self) -> [u8; 32] {
        h32(s(&self.ctx, "genesisHash"))
    }
    fn now(&self) -> u64 {
        self.ctx["wallClock"].as_u64().unwrap()
    }
    fn signer_names(&self) -> Vec<&str> {
        self.signers.iter().map(String::as_str).collect()
    }
    /// A configuration from the base with `edit` applied, signed by `names` (the base's signers by default).
    fn config_with(&self, names: Option<&[&str]>, edit: impl FnOnce(&mut Json)) -> Vec<u8> {
        let mut b = self.base.clone();
        edit(&mut b);
        let default = self.signer_names();
        self.keys.envelope(config::TAG_CONFIG, &b, names.unwrap_or(&default))
    }
    fn config(&self, sequence: u64) -> Vec<u8> {
        self.config_with(None, |b| set(b, "sequence", Json::Int(sequence)))
    }
    fn notice(&self, epoch: u64, roots: &Roots, key: [u8; 20], names: &[&str]) -> Vec<u8> {
        let v = Json::Obj(
            [
                ("chainId".to_string(), Json::Int(self.chain())),
                ("genesisHash".to_string(), Json::Str(hex(&self.genesis()))),
                ("key".to_string(), Json::Str(hex(&key))),
                ("rootEpoch".to_string(), Json::Int(epoch)),
                ("rootSetHash".to_string(), Json::Str(hex(&roots.hash()))),
                ("schema".to_string(), Json::Str(config::SCHEMA_REVOCATION.into())),
            ]
            .into(),
        );
        self.keys.envelope(config::TAG_REVOCATION, &v, names)
    }
    fn compiled(&self, epoch: u64, default: Option<&[u8]>) -> Compiled {
        Compiled::new(self.chain(), self.genesis(), epoch, self.roots.clone(), default).expect("compiled anchors")
    }
    /// The first observer's id and active key.
    fn active(&self) -> (String, [u8; 20]) {
        let c = config::check_structure(&self.base).unwrap();
        (c.observers[0].id.clone(), c.observers[0].keys[0])
    }
    fn observer_keys(&self) -> Vec<[u8; 20]> {
        config::check_structure(&self.base).unwrap().listed_keys().into_iter().collect()
    }
}

struct Home(PathBuf);
impl Home {
    fn new(tag: &str) -> Home {
        let d = std::env::temp_dir().join(format!("pocol-presence-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Home(d)
    }
    fn state(&self) -> PathBuf {
        self.0.join(STATE_FILE)
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn code<T: std::fmt::Debug>(r: Result<T, Refused>) -> &'static str {
    r.expect_err("refused").code
}

// ---------------------------------------------------------------------------------------------------------------
// The store.
// ---------------------------------------------------------------------------------------------------------------

#[test]
fn adoption_is_durable_monotone_and_survives_restarts() {
    let f = Fixture::new();
    let home = Home::new("durable");
    let compiled = f.compiled(1, None);
    let mut st = State::load(&home.0, &compiled).unwrap();
    assert_eq!((st.sequence(), st.root_epoch(), st.adopted().is_none()), (0, 1, true));
    assert!(!home.state().exists(), "a fresh state is written only at its first change");
    let now = f.now();
    let a = st.accept_config(&f.config(11), Channel::Https, now, 0).unwrap();
    assert_eq!(a.config.sequence, 11);
    let disk = std::fs::read(home.state()).unwrap();
    assert_eq!(disk, st.encode(), "the file holds exactly the adopted state");
    let again = State::load(&home.0, &compiled).unwrap();
    assert_eq!(again, st, "a restart restores the same state");
    // Replays and rollbacks: the same or a lower sequence never replaces the adopted file, and a refusal writes
    // nothing.
    for seq in [11, 10, 1] {
        assert_eq!(code(st.accept_config(&f.config(seq), Channel::CheckIn, now, 0)), "sequence-old");
    }
    assert_eq!(code(st.accept_config(&f.config(11 + MAX_SEQUENCE_JUMP + 1), Channel::Import, now, 0)), "sequence-jump");
    assert_eq!(std::fs::read(home.state()).unwrap(), disk);
    st.accept_config(&f.config(12), Channel::Import, now, 0).unwrap();
    let reloaded = State::load(&home.0, &compiled).unwrap();
    assert_eq!(reloaded.sequence(), 12);
    assert_eq!(code(State::load(&home.0, &compiled).unwrap().accept_config(&f.config(11), Channel::Https, now, 0)), "sequence-old");
    assert_eq!(reloaded.eligible(now, 0), a.eligible);
}

#[test]
fn the_clock_rule_takes_the_later_of_wall_clock_and_head_time() {
    let f = Fixture::new();
    let home = Home::new("clock");
    let mut st = State::load(&home.0, &f.compiled(1, None)).unwrap();
    let c = config::check_structure(&f.base).unwrap();
    // A wall clock set back cannot revive an expired file when the synced head is past its notAfter.
    assert_eq!(code(st.accept_config(&f.config(11), Channel::Https, c.issued_at, c.not_after)), "expired");
    // Nor can a wall clock moved forward make a future file acceptable early: issuedAt ≤ now + 600.
    assert_eq!(code(st.accept_config(&f.config_with(None, |b| {
        set(b, "sequence", Json::Int(11));
        set(b, "issuedAt", Json::Int(c.not_after - 10));
        set(b, "notAfter", Json::Int(c.not_after + 86_400));
    }), Channel::Https, c.issued_at, 0)), "issued-future");
    st.accept_config(&f.config(11), Channel::Https, f.now(), 0).unwrap();
    assert!(st.current(f.now(), 0).is_some());
    assert!(!st.eligible(f.now(), 0).is_empty());
    // Once the head passes notAfter the adopted file is no longer current, whatever the wall clock says.
    assert!(st.current(0, c.not_after).is_none());
    assert!(st.eligible(0, c.not_after).is_empty());
}

#[test]
fn revocations_are_permanent_and_survive_restarts_rotation_and_epoch_releases() {
    let f = Fixture::new();
    let home = Home::new("revoked");
    let compiled = f.compiled(1, None);
    let mut st = State::load(&home.0, &compiled).unwrap();
    let now = f.now();
    let a = st.accept_config(&f.config(11), Channel::Https, now, 0).unwrap();
    let (id, key) = f.active();
    assert!(a.eligible.contains(&id));
    let signers = f.signer_names();
    let r = st.accept_revocation(&f.notice(1, &f.roots, key, &signers), now, 0).unwrap();
    assert!(r.listed && !r.already_revoked);
    assert!(st.is_revoked(&key));
    assert!(!st.eligible(now, 0).contains(&id), "a revoked active key makes its entry ineligible at once");
    let again = st.accept_revocation(&f.notice(1, &f.roots, key, &signers), now, 0).unwrap();
    assert!(again.already_revoked, "a repeated notice changes nothing");
    let mut st = State::load(&home.0, &compiled).unwrap();
    assert!(st.is_revoked(&key), "the revoked set survives a restart");
    // A later configuration that still lists the key is adopted, with that entry treated as revoked.
    let b = st.accept_config(&f.config(12), Channel::Https, now, 0).unwrap();
    assert!(!b.eligible.contains(&id), "{:?}", b.eligible);
    // A release with a higher root epoch resets the sequence and roots but keeps the revoked set.
    let e2 = Compiled::new(f.chain(), f.genesis(), 2, f.roots.clone(), None).unwrap();
    let mut st2 = State::load(&home.0, &e2).unwrap();
    assert_eq!((st2.root_epoch(), st2.sequence(), st2.adopted().is_none()), (2, 0, true));
    assert!(st2.is_revoked(&key));
    let doc2 = f.config_with(None, |b| {
        set(b, "rootEpoch", Json::Int(2));
        set(b, "sequence", Json::Int(1));
    });
    let c2 = st2.accept_config(&doc2, Channel::Https, now, 0).unwrap();
    assert!(!c2.eligible.contains(&id), "a key revoked under epoch 1 stays revoked under epoch 2");
    let st2 = State::load(&home.0, &e2).unwrap();
    assert_eq!((st2.root_epoch(), st2.sequence()), (2, 1));
    assert!(st2.is_revoked(&key));
    // A binary with a lower compiled epoch keeps the stored epoch, roots and sequence.
    let old = State::load(&home.0, &compiled).unwrap();
    assert_eq!((old.root_epoch(), old.sequence()), (2, 1));
    assert!(old.is_revoked(&key));
}

#[test]
fn a_higher_epoch_recovers_from_a_sequence_pushed_to_its_maximum() {
    let f = Fixture::new();
    let home = Home::new("seqmax");
    let compiled = f.compiled(1, None);
    // Stolen roots push the sequence to the top of the canonical range (2^53 - 1): nothing above it can be signed,
    // so the epoch is frozen for every honest file.
    let top = json::MAX_JSON_INT;
    let frozen = f.config(top);
    crafted_state(&f, &home, 1, &f.roots, Some((&frozen, top)), &[]);
    let mut st = State::load(&home.0, &compiled).unwrap();
    assert_eq!(st.sequence(), top);
    assert_eq!(code(st.accept_config(&f.config(top), Channel::Https, f.now(), 0)), "sequence-old");
    // The owner's recovery: a release with root epoch 2 (new roots). Its configurations start again at sequence 1.
    let roots2 = f.keys.roots(&["root-e2-a", "root-e2-b", "root-e2-c"], 2);
    let e2 = Compiled::new(f.chain(), f.genesis(), 2, roots2.clone(), None).unwrap();
    let mut st2 = State::load(&home.0, &e2).unwrap();
    assert_eq!((st2.root_epoch(), st2.sequence(), st2.roots()), (2, 0, &roots2));
    // The old roots no longer sign anything under epoch 2.
    let by_old = f.config_with(None, |b| {
        set(b, "rootEpoch", Json::Int(2));
        set(b, "sequence", Json::Int(1));
    });
    assert_eq!(code(st2.accept_config(&by_old, Channel::Https, f.now(), 0)), "roots-mismatch");
    let by_new = f.config_with(Some(&["root-e2-a", "root-e2-b"]), |b| {
        set(b, "rootEpoch", Json::Int(2));
        set(b, "sequence", Json::Int(1));
        set(b, "roots", roots2.to_json());
    });
    assert_eq!(st2.accept_config(&by_new, Channel::Https, f.now(), 0).unwrap().config.sequence, 1);
    // A notice of the old epoch is refused under the new one.
    let key = f.observer_keys()[0];
    assert_eq!(code(st2.accept_revocation(&f.notice(1, &f.roots, key, &f.signer_names()), f.now(), 0)), "epoch");
}

/// A rotation statement from `from` to `to`, signed by `names` (keys of either set).
fn rotation(f: &Fixture, index: u64, from: &Roots, to: &Roots, names: &[&str]) -> Json {
    let st = Json::Obj(
        [
            ("chainId".to_string(), Json::Int(f.chain())),
            ("genesisHash".to_string(), Json::Str(hex(&f.genesis()))),
            ("index".to_string(), Json::Int(index)),
            ("newRoots".to_string(), to.to_json()),
            ("oldRootSetHash".to_string(), Json::Str(hex(&from.hash()))),
            ("rootEpoch".to_string(), Json::Int(1)),
            ("schema".to_string(), Json::Str(config::SCHEMA_ROTATION.into())),
        ]
        .into(),
    );
    let d = config::digest(config::TAG_CONFIG, &cjson(&st).unwrap());
    let mut sigs: Vec<_> = names.iter().map(|n| f.keys.sign(n, &d)).collect();
    sigs.sort();
    let entries = sigs.iter().map(|(r, s)| Json::Obj([("root".into(), Json::Str(hex(r))), ("sig".into(), Json::Str(hex(s)))].into())).collect();
    Json::Obj([("signatures".into(), Json::Arr(entries)), ("statement".into(), st)].into())
}

#[test]
fn root_rotation_is_walked_persisted_and_then_required() {
    let f = Fixture::new();
    let home = Home::new("rotation");
    let compiled = f.compiled(1, None);
    let mut st = State::load(&home.0, &compiled).unwrap();
    let names = f.signer_names();
    // Replace one root (the third, unused one) with root-x: signed by 2 old and 2 new roots.
    let unused = f.roots.keys.iter().find(|k| !names.iter().any(|n| f.keys.addr(n) == **k)).copied().unwrap();
    let mut keys: Vec<_> = f.roots.keys.iter().copied().filter(|k| *k != unused).chain([f.keys.addr("root-x")]).collect();
    keys.sort();
    let new = Roots { keys, threshold: 2 };
    let stmt = rotation(&f, 1, &f.roots, &new, &[names[0], names[1]]);
    let doc = f.config_with(Some(&[names[0], "root-x"]), |b| {
        set(b, "sequence", Json::Int(11));
        set(b, "roots", new.to_json());
        set(b, "rotation", Json::Arr(vec![stmt.clone()]));
    });
    // Signed by old roots alone, the statement is refused (the new set's threshold: a key of the old set that stays
    // counts for both, so add one that leaves).
    let weak = rotation(&f, 1, &f.roots, &new, &[names[0]]);
    let refused = f.config_with(Some(&[names[0], "root-x"]), |b| {
        set(b, "sequence", Json::Int(11));
        set(b, "roots", new.to_json());
        set(b, "rotation", Json::Arr(vec![weak]));
    });
    assert_eq!(code(st.accept_config(&refused, Channel::Https, f.now(), 0)), "rotation");
    let a = st.accept_config(&doc, Channel::Https, f.now(), 0).unwrap();
    assert_eq!(a.roots, new);
    let mut st = State::load(&home.0, &compiled).unwrap();
    assert_eq!(st.roots(), &new, "the rotated root set survives a restart");
    // A later file walks from the stored set (it is the last statement's newRoots) without re-checking old roots.
    let next = f.config_with(Some(&[names[0], "root-x"]), |b| {
        set(b, "sequence", Json::Int(12));
        set(b, "roots", new.to_json());
        set(b, "rotation", Json::Arr(vec![stmt.clone()]));
    });
    st.accept_config(&next, Channel::Https, f.now(), 0).unwrap();
    // A file signed by the retired root no longer counts, nor a notice for the superseded set.
    let by_retired = f.config_with(Some(&[names[0], names[1]]), |b| set(b, "sequence", Json::Int(13)));
    assert_eq!(code(st.accept_config(&by_retired, Channel::Https, f.now(), 0)), "roots-mismatch");
    let key = f.observer_keys()[0];
    assert_eq!(code(st.accept_revocation(&f.notice(1, &f.roots, key, &names), f.now(), 0)), "root-set");
    st.accept_revocation(&f.notice(1, &new, key, &[names[0], "root-x"]), f.now(), 0).unwrap();
    assert!(State::load(&home.0, &compiled).unwrap().is_revoked(&key));
}

/// A state file holding `revoked` (key, epoch, listed) on top of the fixture's configuration adopted at `sequence`.
fn crafted_state(f: &Fixture, home: &Home, epoch: u64, roots: &Roots, adopted: Option<(&[u8], u64)>, revoked: &[([u8; 20], u64, bool)]) {
    let mut rows: Vec<_> = revoked.to_vec();
    rows.sort();
    let list = rows
        .iter()
        .map(|(k, e, l)| Json::Obj([("epoch".into(), Json::Int(*e)), ("key".into(), Json::Str(hex(k))), ("listed".into(), Json::Bool(*l))].into()))
        .collect();
    let v = Json::Obj(
        [
            ("adopted".to_string(), Json::Str(adopted.map(|(d, _)| hex(d)).unwrap_or_default())),
            ("chainId".to_string(), Json::Int(f.chain())),
            ("genesisHash".to_string(), Json::Str(hex(&f.genesis()))),
            ("revoked".to_string(), Json::Arr(list)),
            ("rootEpoch".to_string(), Json::Int(epoch)),
            ("roots".to_string(), roots.to_json()),
            ("schema".to_string(), Json::Str(store::SCHEMA_STATE.into())),
            ("sequence".to_string(), Json::Int(adopted.map_or(0, |(_, s)| s))),
        ]
        .into(),
    );
    std::fs::write(home.state(), cjson(&v).unwrap()).unwrap();
}

fn junk_key(i: u64) -> [u8; 20] {
    let mut k = [0xeeu8; 20];
    k[12..].copy_from_slice(&i.to_be_bytes());
    k
}

#[test]
fn listed_keys_stay_revocable_through_every_channel_when_the_unlisted_bound_is_full() {
    let f = Fixture::new();
    let home = Home::new("unlisted-full");
    let compiled = f.compiled(1, None);
    let names = f.signer_names();
    let doc = f.config(11);
    // 1,024 unlisted keys revoked under epoch 1 (as stolen roots could publish).
    let junk: Vec<_> = (0..REVOKED_UNLISTED_MAX as u64).map(|i| (junk_key(i), 1, false)).collect();
    crafted_state(&f, &home, 1, &f.roots, Some((&doc, 11)), &junk);
    let mut st = State::load(&home.0, &compiled).unwrap();
    assert_eq!(st.unlisted_in_epoch(), REVOKED_UNLISTED_MAX);
    // Another unlisted key: refused on every channel, and nothing is written.
    let before = std::fs::read(home.state()).unwrap();
    let extra = f.notice(1, &f.roots, junk_key(5000), &names);
    assert_eq!(code(st.accept_revocation(&extra, f.now(), 0)), "revoked-full");
    let beacon = config::beacon_address();
    assert_eq!(code(st.accept_beacon(&beacon, &config::beacon_calldata(config::KIND_REVOCATION, &extra), f.now(), 0)), "revoked-full");
    assert_eq!(std::fs::read(home.state()).unwrap(), before);
    // A key already in the set is a no-op, not a refusal.
    assert!(st.accept_revocation(&f.notice(1, &f.roots, junk_key(3), &names), f.now(), 0).unwrap().already_revoked);
    // Listed keys: accepted through import and through the beacon, and persisted.
    let listed = f.observer_keys();
    assert!(listed.len() >= 2, "the base lists an active and a standby key");
    let r = st.accept_revocation(&f.notice(1, &f.roots, listed[0], &names), f.now(), 0).unwrap();
    assert!(r.listed);
    let v = st.accept_beacon(&beacon, &config::beacon_calldata(config::KIND_REVOCATION, &f.notice(1, &f.roots, listed[1], &names)), f.now(), 0).unwrap();
    assert!(matches!(v, BeaconVerdict::Revocation(ref r) if r.listed && r.key == listed[1]), "{v:?}");
    let st = State::load(&home.0, &compiled).unwrap();
    assert!(st.is_revoked(&listed[0]) && st.is_revoked(&listed[1]));
    assert_eq!(st.unlisted_in_epoch(), REVOKED_UNLISTED_MAX, "listed keys do not use the unlisted allowance");
    // A replayed notice from the chain is skipped before any signature is recovered.
    let mut st = st;
    let replay = st.accept_beacon(&beacon, &config::beacon_calldata(config::KIND_REVOCATION, &f.notice(1, &f.roots, listed[1], &names)), f.now(), 0).unwrap();
    assert_eq!(replay, BeaconVerdict::Skip("revoked"));
    // Junk under epoch 1 never blocks notices under epoch 2.
    let e2 = Compiled::new(f.chain(), f.genesis(), 2, f.roots.clone(), None).unwrap();
    let mut st2 = State::load(&home.0, &e2).unwrap();
    assert_eq!(st2.unlisted_in_epoch(), 0);
    st2.accept_revocation(&f.notice(2, &f.roots, junk_key(5000), &names), f.now(), 0).unwrap();
    assert!(State::load(&home.0, &e2).unwrap().is_revoked(&junk_key(5000)));
}

#[test]
fn before_any_adoption_the_compiled_default_lists_the_keys_and_is_the_beacon_baseline() {
    let f = Fixture::new();
    let home = Home::new("default");
    let default = f.config(5);
    let compiled = f.compiled(1, Some(&default));
    let mut st = State::load(&home.0, &compiled).unwrap();
    assert_eq!(st.listed_keys(), f.observer_keys().into_iter().collect());
    let names = f.signer_names();
    let junk: Vec<_> = (0..REVOKED_UNLISTED_MAX as u64).map(|i| (junk_key(i), 1, false)).collect();
    crafted_state(&f, &home, 1, &f.roots, None, &junk);
    let mut st_full = State::load(&home.0, &compiled).unwrap();
    st_full.accept_revocation(&f.notice(1, &f.roots, f.observer_keys()[0], &names), f.now(), 0).unwrap();
    // The beacon adopts a configuration that only narrows the default (here: a later sequence, nothing added).
    let beacon = config::beacon_address();
    let v = st.accept_beacon(&beacon, &config::beacon_calldata(config::KIND_CONFIG, &f.config(11)), f.now(), 0).unwrap();
    assert!(matches!(v, BeaconVerdict::Config(ref a) if a.config.sequence == 11), "{v:?}");
    // Without a compiled default and before any adoption, the beacon adopts no configuration.
    let home2 = Home::new("nodefault");
    let mut bare = State::load(&home2.0, &f.compiled(1, None)).unwrap();
    assert_eq!(code(bare.accept_beacon(&beacon, &config::beacon_calldata(config::KIND_CONFIG, &f.config(11)), f.now(), 0)), "beacon-new-key");
    // A beacon configuration that adds an endpoint to the baseline is refused (it would expose miners' IPs).
    let wider = f.config_with(None, |b| {
        set(b, "sequence", Json::Int(12));
        if let Json::Obj(m) = b {
            if let Some(Json::Arr(obs)) = m.get_mut("observers") {
                if let Json::Obj(o) = &mut obs[0] {
                    if let Some(Json::Arr(eps)) = o.get_mut("endpoints") {
                        if eps.len() < 4 {
                            eps.push(Json::Str("observer9.example.test:7470".into()));
                        }
                    }
                }
            }
        }
    });
    assert_eq!(code(st.accept_beacon(&beacon, &config::beacon_calldata(config::KIND_CONFIG, &wider), f.now(), 0)), "beacon-endpoint");
    // The same file through HTTPS is adopted (signatures are the authority there).
    assert_eq!(st.accept_config(&wider, Channel::Https, f.now(), 0).unwrap().config.sequence, 12);
    // An older beacon configuration is skipped before any recovery.
    assert_eq!(st.accept_beacon(&beacon, &config::beacon_calldata(config::KIND_CONFIG, &f.config(11)), f.now(), 0).unwrap(), BeaconVerdict::Skip("sequence"));
}

#[test]
fn the_whole_revoked_set_is_bounded_without_dropping_keys_or_blocking_listed_notices() {
    let f = Fixture::new();
    let home = Home::new("total-bound");
    // 32 epochs of 1,024 unlisted keys: the store's whole bound. The state is at epoch 32 with the base roots.
    let epoch = 32;
    let doc = f.config_with(None, |b| {
        set(b, "rootEpoch", Json::Int(epoch));
        set(b, "sequence", Json::Int(11));
    });
    let rows: Vec<_> = (0..MAX_REVOKED as u64).map(|i| (junk_key(i), 1 + i / REVOKED_UNLISTED_MAX as u64, false)).collect();
    crafted_state(&f, &home, epoch, &f.roots, Some((&doc, 11)), &rows);
    assert!(std::fs::metadata(home.state()).unwrap().len() < MAX_STATE_BYTES as u64);
    let compiled = Compiled::new(f.chain(), f.genesis(), epoch, f.roots.clone(), None).unwrap();
    let mut st = State::load(&home.0, &compiled).unwrap();
    assert_eq!(st.revoked().len(), MAX_REVOKED);
    let names = f.signer_names();
    // Under epoch 32 its own allowance is full too; but even an epoch with room refuses new unlisted keys here.
    assert_eq!(code(st.accept_revocation(&f.notice(epoch, &f.roots, junk_key(1 << 40), &names), f.now(), 0)), "revoked-full");
    // No configuration is adopted at the bound (it could list fresh keys to revoke): refused, not silently trimmed.
    let next = f.config_with(None, |b| {
        set(b, "rootEpoch", Json::Int(epoch));
        set(b, "sequence", Json::Int(12));
    });
    assert_eq!(code(st.accept_config(&next, Channel::Https, f.now(), 0)), "revoked-store-full");
    // Listed keys are still revoked, beyond the bound, and the file still loads.
    for k in f.observer_keys() {
        assert!(st.accept_revocation(&f.notice(epoch, &f.roots, k, &names), f.now(), 0).unwrap().listed);
    }
    let st = State::load(&home.0, &compiled).unwrap();
    assert!(st.revoked().len() > MAX_REVOKED && st.revoked().len() <= MAX_REVOKED + MAX_LISTED_KEYS);
    assert!(f.observer_keys().iter().all(|k| st.is_revoked(k)));
    assert!(std::fs::metadata(home.state()).unwrap().len() < MAX_STATE_BYTES as u64);
}

#[test]
fn corrupt_hostile_or_foreign_state_files_are_refused_never_reset() {
    let f = Fixture::new();
    let home = Home::new("corrupt");
    let compiled = f.compiled(1, None);
    let mut st = State::load(&home.0, &compiled).unwrap();
    st.accept_config(&f.config(11), Channel::Https, f.now(), 0).unwrap();
    st.accept_revocation(&f.notice(1, &f.roots, junk_key(1), &f.signer_names()), f.now(), 0).unwrap();
    let good = std::fs::read(home.state()).unwrap();
    let text = String::from_utf8(good.clone()).unwrap();
    let mut cases: Vec<(&str, Vec<u8>)> = vec![
        ("empty", Vec::new()),
        ("truncated", good[..good.len() / 2].to_vec()),
        ("whitespace", [&good[..], b"\n"].concat()),
        ("bom", [&b"\xef\xbb\xbf"[..], &good].concat()),
        ("oversized", vec![b' '; MAX_STATE_BYTES + 1]),
        ("no revoked set", text.replacen(r#""revoked":[{"epoch":1,"key":"0xeeeeeeeeeeeeeeeeeeeeeeee0000000000000001","listed":false}]"#, r#""revoked":[]"#, 1).into_bytes()),
    ];
    // A flipped hex digit in the adopted document: its signatures no longer verify.
    let i = text.find("\"adopted\":\"0x").unwrap() + 40;
    let mut flip = good.clone();
    flip[i] = if flip[i] == b'0' { b'1' } else { b'0' };
    cases.push(("tampered document", flip));
    // A lower stored sequence than the adopted document's.
    cases.push(("sequence", text.replace("\"sequence\":11", "\"sequence\":10").into_bytes()));
    cases.push(("schema", text.replace(store::SCHEMA_STATE, "pocol-presence-state-v2").into_bytes()));
    cases.push(("other network", text.replace(&format!("\"chainId\":{}", f.chain()), "\"chainId\":7").into_bytes()));
    for (what, bytes) in cases {
        std::fs::write(home.state(), &bytes).unwrap();
        let r = State::load(&home.0, &compiled);
        if what == "no revoked set" {
            // Removing a key yields a consistent, smaller state: the file is the trust anchor of local storage, and an
            // attacker who can write the home can do anything the node can (documented limitation).
            assert!(r.is_ok());
            continue;
        }
        assert_eq!(code(r), "state", "{what}");
        assert_eq!(std::fs::read(home.state()).unwrap(), bytes, "{what}: the file is left for the owner, never rewritten");
    }
    // A directory in place of the file, too.
    std::fs::remove_file(home.state()).unwrap();
    std::fs::create_dir(home.state()).unwrap();
    assert_eq!(code(State::load(&home.0, &compiled)), "state");
}

#[test]
fn a_failed_write_changes_nothing() {
    let f = Fixture::new();
    let home = Home::new("failed-write");
    let compiled = f.compiled(1, None);
    let mut st = State::load(&home.0, &compiled).unwrap();
    st.accept_config(&f.config(11), Channel::Https, f.now(), 0).unwrap();
    let snapshot = st.clone();
    // The home disappears (a removed volume): the adoption and the revocation are refused and memory is unchanged.
    std::fs::remove_dir_all(&home.0).unwrap();
    assert_eq!(code(st.accept_config(&f.config(12), Channel::Https, f.now(), 0)), "store");
    assert_eq!(code(st.accept_revocation(&f.notice(1, &f.roots, f.observer_keys()[0], &f.signer_names()), f.now(), 0)), "store");
    assert_eq!(st, snapshot);
    assert!(!st.is_revoked(&f.observer_keys()[0]));
    std::fs::create_dir_all(&home.0).unwrap();
}

#[test]
fn compiled_defaults_must_verify_under_the_compiled_roots() {
    let f = Fixture::new();
    assert!(Compiled::new(f.chain(), f.genesis(), 1, f.roots.clone(), Some(&f.config(5))).is_ok());
    let foreign = f.config_with(Some(&["root-e2-a", "root-e2-b"]), |b| set(b, "sequence", Json::Int(5)));
    assert_eq!(Compiled::new(f.chain(), f.genesis(), 1, f.roots.clone(), Some(&foreign)).unwrap_err().code, "sig-entries");
    assert_eq!(Compiled::new(f.chain(), f.genesis(), 2, f.roots.clone(), Some(&f.config(5))).unwrap_err().code, "epoch");
    assert_eq!(Compiled::new(f.chain(), [9; 32], 1, f.roots.clone(), Some(&f.config(5))).unwrap_err().code, "genesis");
}

#[test]
fn adversarial_documents_on_the_store_change_nothing() {
    let f = Fixture::new();
    let home = Home::new("adversarial");
    let mut st = State::load(&home.0, &f.compiled(1, None)).unwrap();
    st.accept_config(&f.config(11), Channel::Https, f.now(), 0).unwrap();
    let snapshot = std::fs::read(home.state()).unwrap();
    let names = f.signer_names();
    let attacker = f.config_with(Some(&[names[0], "attacker"]), |b| set(b, "sequence", Json::Int(12)));
    let one_root = f.config_with(Some(&[names[0]]), |b| set(b, "sequence", Json::Int(12)));
    let mut swapped = f.config(12);
    let n = swapped.len();
    swapped[n - 10] ^= 1;
    let attempts: Vec<(Vec<u8>, &str)> = vec![
        (attacker, "sig-entries"),
        (one_root, "threshold"),
        (swapped, "envelope"),
        (vec![b'{'; json::MAX_DOCUMENT], "envelope"),
        (vec![b'['; 40_000], "envelope"),
        (f.config_with(None, |b| set(b, "chainId", Json::Int(f.chain() + 1))), "chain"),
    ];
    for (doc, want) in attempts {
        let got = code(st.accept_config(&doc, Channel::CheckIn, f.now(), 0));
        assert!(got == want || (want == "envelope" && got.starts_with("sig")), "{want}: got {got}");
    }
    let notice_by_attacker = f.notice(1, &f.roots, f.observer_keys()[0], &[names[0], "attacker"]);
    assert_eq!(code(st.accept_revocation(&notice_by_attacker, f.now(), 0)), "sig-entries");
    let beacon = config::beacon_address();
    assert_eq!(st.accept_beacon(&beacon, &config::beacon_calldata(config::KIND_REVOCATION, &notice_by_attacker), f.now(), 0).unwrap(), BeaconVerdict::Skip("roots"));
    assert_eq!(code(st.accept_beacon(&[0u8; 20], &config::beacon_calldata(config::KIND_CONFIG, &f.config(12)), f.now(), 0)), "beacon-to");
    assert_eq!(std::fs::read(home.state()).unwrap(), snapshot, "no refused document changes the stored state");
    assert!(!st.is_revoked(&f.observer_keys()[0]));
    assert!(Path::new(&home.state()).exists());
}
