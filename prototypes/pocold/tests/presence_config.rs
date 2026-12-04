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
use pocold::node::presence::store::{self, Compiled, State, EPOCH_REVOKED_MAX, MAX_LISTED_KEYS, MAX_STATE_BYTES, STATE_FILE};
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
    assert_eq!(configs.len(), 123);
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

/// Adds an observer entry `id` with the single key `key` (a copy of the first entry otherwise).
fn add_observer(b: &mut Json, id: &str, key: [u8; 20]) {
    if let Json::Obj(m) = b {
        if let Some(Json::Arr(obs)) = m.get_mut("observers") {
            let mut o = obs[0].clone();
            set(&mut o, "id", Json::Str(id.into()));
            set(&mut o, "keys", Json::Arr(vec![Json::Str(hex(&key))]));
            set(&mut o, "endpoints", Json::Arr(vec![Json::Str(format!("{id}.example.test:7470"))]));
            obs.push(o);
        }
    }
}

/// Replaces the keys of every observer entry with fresh ones (one each), for a configuration listing other keys.
fn fresh_keys(b: &mut Json, base: u64) {
    if let Json::Obj(m) = b {
        if let Some(Json::Arr(obs)) = m.get_mut("observers") {
            for (i, o) in obs.iter_mut().enumerate() {
                set(o, "keys", Json::Arr(vec![Json::Str(hex(&junk_key(base + i as u64)))]));
            }
        }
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
    assert_eq!(std::fs::read(home.state()).unwrap(), st.encode(), "a fresh state is written at once (its epoch never goes back)");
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
            ("beacon".to_string(), json::parse(DEFAULT_BEACON.as_bytes()).unwrap()),
            ("chainId".to_string(), Json::Int(f.chain())),
            ("genesisHash".to_string(), Json::Str(hex(&f.genesis()))),
            ("revoked".to_string(), Json::Arr(list)),
            ("rootEpoch".to_string(), Json::Int(epoch)),
            ("roots".to_string(), roots.to_json()),
            ("rotationIndex".to_string(), Json::Int(adopted.map_or(0, |(d, _)| rotation_len(d)))),
            ("schema".to_string(), Json::Str(store::SCHEMA_STATE.into())),
            ("sequence".to_string(), Json::Int(adopted.map_or(0, |(_, s)| s))),
        ]
        .into(),
    );
    std::fs::write(home.state(), cjson(&v).unwrap()).unwrap();
}

/// The beacon section of a state that has processed nothing (B3): configurations held until a successful round.
const DEFAULT_BEACON: &str = "{\"admin\":{\"at\":0,\"id\":\"0x0000000000000000000000000000000000000000000000000000000000000000\",\"prevId\":\"0x0000000000000000000000000000000000000000000000000000000000000000\",\"sequence\":0,\"sha256\":\"0x0000000000000000000000000000000000000000000000000000000000000000\"},\"anchors\":[],\"floorReasons\":0,\"held\":true,\"lastSync\":0,\"pending\":\"\",\"rescan\":[],\"rescanFloor\":0,\"rescanMark\":{\"epoch\":\"0x0000000000000000000000000000000000000000000000000000000000000000\",\"room\":\"0x0000000000000000000000000000000000000000000000000000000000000000\",\"roots\":\"0x0000000000000000000000000000000000000000000000000000000000000000\"}}";

/// The number of rotation statements a signed configuration carries.
fn rotation_len(doc: &[u8]) -> u64 {
    let (body, _) = json::parse_envelope(doc).unwrap();
    json::parse(&body).unwrap().get("rotation").and_then(Json::arr).map_or(0, |r| r.len() as u64)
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
    // On another home (one process owns a state file): with the unlisted allowance full and nothing adopted, a key
    // the default lists is still revocable, and the revocation persists.
    let home_full = Home::new("default-full");
    crafted_state(&f, &home_full, 1, &f.roots, None, &junk);
    let mut st_full = State::load(&home_full.0, &compiled).unwrap();
    assert!(st_full.accept_revocation(&f.notice(1, &f.roots, f.observer_keys()[0], &names), f.now(), 0).unwrap().listed);
    let reloaded = State::load(&home_full.0, &compiled).unwrap();
    assert!(reloaded.is_revoked(&f.observer_keys()[0]) && reloaded.unlisted_in_epoch() == REVOKED_UNLISTED_MAX);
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

/// Rows of `n` revoked keys under `epoch` (`listed` or not), numbered from `from`.
fn rows(from: u64, n: usize, epoch: u64, listed: bool) -> Vec<([u8; 20], u64, bool)> {
    (from..from + n as u64).map(|i| (junk_key(i), epoch, listed)).collect()
}

#[test]
fn stolen_roots_fill_only_their_own_epoch_and_listed_keys_stay_revocable() {
    let f = Fixture::new();
    let home = Home::new("epoch-bound");
    let names = f.signer_names();
    let listed = f.observer_keys();
    let r = listed.len();
    // Stolen epoch-1 roots revoked 1,000 unlisted keys and, by adopting configurations of fresh keys and revoking
    // them, enough listed ones to leave exactly the room for the adopted configuration's own keys.
    let mut junk = rows(0, 1000, 1, false);
    junk.extend(rows(10_000, EPOCH_REVOKED_MAX - 1000 - r, 1, true));
    crafted_state(&f, &home, 1, &f.roots, Some((&f.config(11), 11)), &junk);
    let e1 = f.compiled(1, None);
    let mut st = State::load(&home.0, &e1).unwrap();
    assert_eq!((st.revoked_in_epoch(), st.unlisted_in_epoch()), (EPOCH_REVOKED_MAX - r, 1000));
    let before = std::fs::read(home.state()).unwrap();
    // An unlisted notice is refused (the rest is kept for the listed keys), though the unlisted allowance has room.
    let unlisted = f.notice(1, &f.roots, junk_key(1 << 40), &names);
    assert_eq!(code(st.accept_revocation(&unlisted, f.now(), 0)), "revoked-full");
    let beacon = config::beacon_address();
    assert_eq!(code(st.accept_beacon(&beacon, &config::beacon_calldata(config::KIND_REVOCATION, &unlisted), f.now(), 0)), "revoked-full");
    // A configuration listing one more key does not fit: refused, not trimmed; one listing the same keys does.
    let wider = f.config_with(None, |b| {
        set(b, "sequence", Json::Int(12));
        add_observer(b, "obs-9", junk_key(1 << 41));
    });
    assert_eq!(code(st.accept_config(&wider, Channel::Https, f.now(), 0)), "revoked-store-full");
    assert_eq!(std::fs::read(home.state()).unwrap(), before, "refusals write nothing");
    st.accept_config(&f.config(12), Channel::Https, f.now(), 0).unwrap();
    // Every listed key is still revocable, through import and through the beacon, and the state reloads.
    for (i, k) in listed.iter().enumerate() {
        let n = f.notice(1, &f.roots, *k, &names);
        let v = if i % 2 == 0 {
            st.accept_revocation(&n, f.now(), 0).map(|r| r.listed)
        } else {
            st.accept_beacon(&beacon, &config::beacon_calldata(config::KIND_REVOCATION, &n), f.now(), 0).map(|v| matches!(v, BeaconVerdict::Revocation(r) if r.listed))
        };
        assert_eq!(v, Ok(true), "listed key {i}");
    }
    let st = State::load(&home.0, &e1).unwrap();
    assert_eq!(st.revoked_in_epoch(), EPOCH_REVOKED_MAX);
    assert!(listed.iter().all(|k| st.is_revoked(k)));
    // The owner's recovery release (root epoch 2, new roots): its allowance is empty, its configurations are adopted,
    // and its notices accepted. Junk of epoch 1 never blocks epoch 2, and no epoch-1 key comes back.
    let roots2 = f.keys.roots(&["root-e2-a", "root-e2-b", "root-e2-c"], 2);
    let e2 = Compiled::new(f.chain(), f.genesis(), 2, roots2.clone(), None).unwrap();
    let mut st2 = State::load(&home.0, &e2).unwrap();
    assert_eq!((st2.root_epoch(), st2.revoked_in_epoch(), st2.revoked().len()), (2, 0, EPOCH_REVOKED_MAX));
    let honest = f.config_with(Some(&["root-e2-a", "root-e2-b"]), |b| {
        set(b, "rootEpoch", Json::Int(2));
        set(b, "sequence", Json::Int(1));
        set(b, "roots", roots2.to_json());
        fresh_keys(b, 1 << 42);
    });
    st2.accept_config(&honest, Channel::Https, f.now(), 0).unwrap();
    st2.accept_revocation(&f.notice(2, &roots2, junk_key(1 << 43), &["root-e2-a", "root-e2-b"]), f.now(), 0).unwrap();
    // Going back to the epoch-1 binary keeps epoch 2: the raise was written at once.
    let back = State::load(&home.0, &e1).unwrap();
    assert_eq!((back.root_epoch(), back.roots(), back.sequence()), (2, &roots2, 1));
    assert!(listed.iter().all(|k| back.is_revoked(k)));
    // The file of an epoch at its bound stays far below the whole-file bound.
    assert!((std::fs::metadata(home.state()).unwrap().len() as usize) < MAX_STATE_BYTES / 32);
}

#[test]
fn an_epoch_raise_is_written_before_any_change() {
    let f = Fixture::new();
    let home = Home::new("raise");
    let e1 = f.compiled(1, None);
    let mut st = State::load(&home.0, &e1).unwrap();
    st.accept_config(&f.config(11), Channel::Https, f.now(), 0).unwrap();
    // The recovery binary starts and stops without receiving anything.
    let roots2 = f.keys.roots(&["root-e2-a", "root-e2-b", "root-e2-c"], 2);
    let e2 = Compiled::new(f.chain(), f.genesis(), 2, roots2.clone(), None).unwrap();
    drop(State::load(&home.0, &e2).unwrap());
    // The old binary does not get the compromised epoch's roots or adopted file back.
    let mut old = State::load(&home.0, &e1).unwrap();
    assert_eq!((old.root_epoch(), old.roots(), old.adopted().is_none()), (2, &roots2, true));
    assert_eq!(code(old.accept_config(&f.config(12), Channel::Https, f.now(), 0)), "epoch");
}

#[test]
fn the_written_state_always_loads_at_the_per_epoch_bound() {
    let f = Fixture::new();
    let home = Home::new("slack");
    let names = f.signer_names();
    // Epoch 1 at its bound with nothing adopted, then another release of epoch 1 whose default lists other keys.
    let d1 = f.config(5);
    let d2 = f.config_with(None, |b| {
        set(b, "sequence", Json::Int(6));
        fresh_keys(b, 1 << 44);
    });
    crafted_state(&f, &home, 1, &f.roots, None, &rows(0, EPOCH_REVOKED_MAX - 1, 1, true));
    let mut st = State::load(&home.0, &f.compiled(1, Some(&d1))).unwrap();
    for k in f.observer_keys() {
        st.accept_revocation(&f.notice(1, &f.roots, k, &names), f.now(), 0).unwrap();
    }
    let c2 = f.compiled(1, Some(&d2));
    let mut st = State::load(&home.0, &c2).unwrap();
    let new_keys: Vec<_> = st.listed_keys().into_iter().collect();
    for k in &new_keys {
        st.accept_revocation(&f.notice(1, &f.roots, *k, &names), f.now(), 0).unwrap();
    }
    let st = State::load(&home.0, &c2).unwrap();
    assert!(st.revoked_in_epoch() > EPOCH_REVOKED_MAX && st.revoked_in_epoch() <= EPOCH_REVOKED_MAX + MAX_LISTED_KEYS);
    assert!(new_keys.iter().all(|k| st.is_revoked(k)));
    // Above the bound a configuration whose keys are all revoked already needs no room and is adopted; one listing a
    // key not revoked yet is refused.
    let mut st = st;
    let narrowed = f.config_with(None, |b| {
        set(b, "sequence", Json::Int(7));
        fresh_keys(b, 1 << 44);
    });
    assert_eq!(st.accept_config(&narrowed, Channel::Https, f.now(), 0).unwrap().config.sequence, 7);
    let fresh = f.config_with(None, |b| {
        set(b, "sequence", Json::Int(8));
        fresh_keys(b, 1 << 45);
    });
    assert_eq!(code(st.accept_config(&fresh, Channel::Https, f.now(), 0)), "revoked-store-full");
    // At the reader's bound the writer refuses rather than write a file the reader would refuse.
    let full = rows(0, EPOCH_REVOKED_MAX + MAX_LISTED_KEYS, 1, true);
    crafted_state(&f, &home, 1, &f.roots, None, &full);
    let mut st = State::load(&home.0, &c2).unwrap();
    let before = std::fs::read(home.state()).unwrap();
    assert_eq!(code(st.accept_revocation(&f.notice(1, &f.roots, new_keys[0], &names), f.now(), 0)), "revoked-store-full");
    assert_eq!(std::fs::read(home.state()).unwrap(), before);
    let over = rows(0, EPOCH_REVOKED_MAX + MAX_LISTED_KEYS + 1, 1, true);
    crafted_state(&f, &home, 1, &f.roots, None, &over);
    assert_eq!(code(State::load(&home.0, &c2)), "state");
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
        ("oversized", vec![b' '; MAX_STATE_BYTES + store::LOAD_SLACK + 1]),
        ("no revoked set", text.replacen(r#""revoked":[{"epoch":1,"key":"0xeeeeeeeeeeeeeeeeeeeeeeee0000000000000001","listed":false}]"#, r#""revoked":[]"#, 1).into_bytes()),
    ];
    // The adopted document's root entry holds a signature by another key, or it carries one root's signature only:
    // the stored state is refused because the document no longer verifies under the stored roots.
    let body = cjson(&{
        let mut b = f.base.clone();
        set(&mut b, "sequence", Json::Int(11));
        b
    })
    .unwrap();
    let d = config::digest(config::TAG_CONFIG, &body);
    let mut sigs: Vec<_> = f.signer_names().iter().map(|n| f.keys.sign(n, &d)).collect();
    sigs.sort();
    let forged = json::envelope_bytes(&body, &[(sigs[0].0, f.keys.sign("attacker", &d).1), sigs[1]]);
    let single = json::envelope_bytes(&body, &sigs[..1]);
    for (what, doc, want) in [("forged signature", forged, "sig-invalid"), ("one signature", single, "threshold")] {
        let adopted = format!("\"adopted\":\"{}\"", hex(&doc));
        let start = text.find("\"adopted\":\"").unwrap();
        let end = start + text[start..].find("\",").unwrap() + 1;
        let bytes = format!("{}{}{}", &text[..start], adopted, &text[end..]).into_bytes();
        std::fs::write(home.state(), &bytes).unwrap();
        let e = State::load(&home.0, &compiled).unwrap_err();
        assert_eq!(e.code, "state", "{what}");
        assert!(e.detail.contains(want), "{what}: {}", e.detail);
    }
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
    // A default whose rotation leads from the compiled roots to another set would leave the store and the baseline
    // on different root sets.
    let names = f.signer_names();
    let unused = f.roots.keys.iter().find(|k| !names.iter().any(|n| f.keys.addr(n) == **k)).copied().unwrap();
    let mut keys: Vec<_> = f.roots.keys.iter().copied().filter(|k| *k != unused).chain([f.keys.addr("root-x")]).collect();
    keys.sort();
    let new = Roots { keys, threshold: 2 };
    let stmt = rotation(&f, 1, &f.roots, &new, &[names[0], names[1]]);
    let rotated = f.config_with(Some(&[names[0], "root-x"]), |b| {
        set(b, "sequence", Json::Int(5));
        set(b, "roots", new.to_json());
        set(b, "rotation", Json::Arr(vec![stmt]));
    });
    assert_eq!(Compiled::new(f.chain(), f.genesis(), 1, f.roots.clone(), Some(&rotated)).unwrap_err().code, "roots-mismatch");
    assert!(Compiled::new(f.chain(), f.genesis(), 1, new, Some(&rotated)).is_ok());
}

#[test]
fn a_two_step_rotation_is_walked_again_from_the_stored_middle_set_after_a_restart() {
    let f = Fixture::new();
    let home = Home::new("two-step");
    let e1 = f.compiled(1, None);
    let names = f.signer_names();
    let unused = f.roots.keys.iter().find(|k| !names.iter().any(|n| f.keys.addr(n) == **k)).copied().unwrap();
    let sorted = |v: Vec<[u8; 20]>| {
        let mut v = v;
        v.sort();
        v
    };
    // R0 -> R1 (the unused root replaced by root-x) -> R2 (names[1] replaced by root-d).
    let r1 = Roots { keys: sorted(f.roots.keys.iter().copied().filter(|k| *k != unused).chain([f.keys.addr("root-x")]).collect()), threshold: 2 };
    let r2 = Roots { keys: sorted(r1.keys.iter().copied().filter(|k| *k != f.keys.addr(names[1])).chain([f.keys.addr("root-d")]).collect()), threshold: 2 };
    let s1 = rotation(&f, 1, &f.roots, &r1, &[names[0], names[1]]);
    let s2 = rotation(&f, 2, &r1, &r2, &[names[0], "root-x", "root-d"]);
    let first = f.config_with(Some(&[names[0], "root-x"]), |b| {
        set(b, "sequence", Json::Int(11));
        set(b, "roots", r1.to_json());
        set(b, "rotation", Json::Arr(vec![s1.clone()]));
    });
    let mut st = State::load(&home.0, &e1).unwrap();
    st.accept_config(&first, Channel::Https, f.now(), 0).unwrap();
    let mut st = State::load(&home.0, &e1).unwrap();
    assert_eq!(st.roots(), &r1);
    // The second file carries both statements; the walk starts after statement 1 (the stored set is its newRoots).
    let second = f.config_with(Some(&["root-x", "root-d"]), |b| {
        set(b, "sequence", Json::Int(12));
        set(b, "roots", r2.to_json());
        set(b, "rotation", Json::Arr(vec![s1.clone(), s2.clone()]));
    });
    st.accept_config(&second, Channel::Https, f.now(), 0).unwrap();
    assert_eq!(State::load(&home.0, &e1).unwrap().roots(), &r2);
    // A client that never saw the first file walks both statements from the compiled set.
    let home2 = Home::new("two-step-fresh");
    let mut fresh = State::load(&home2.0, &e1).unwrap();
    fresh.accept_config(&second, Channel::Https, f.now(), 0).unwrap();
    assert_eq!(fresh.roots(), &r2);
    // The retired roots sign nothing any more.
    let by_old = f.config_with(Some(&[names[0], names[1]]), |b| set(b, "sequence", Json::Int(13)));
    assert_eq!(code(st.accept_config(&by_old, Channel::Https, f.now(), 0)), "roots-mismatch");
}

#[test]
fn a_release_recovers_from_roots_rotated_to_an_attackers_keys() {
    let f = Fixture::new();
    let home = Home::new("stolen-rotation");
    // Two stolen roots rotated the stored set to keys the attacker holds, and pushed a configuration of its own.
    let evil = f.keys.roots(&["attacker", "beacon-new", "root-d"], 2);
    let doc = f.config_with(Some(&["attacker", "beacon-new"]), |b| {
        set(b, "sequence", Json::Int(50));
        set(b, "roots", evil.to_json());
        set(b, "rotation", Json::Arr(vec![rotation(&f, 1, &f.roots, &evil, &[f.signer_names()[0], f.signer_names()[1], "attacker", "beacon-new"])]));
    });
    crafted_state(&f, &home, 1, &evil, Some((&doc, 50)), &[]);
    let mut st = State::load(&home.0, &f.compiled(1, None)).unwrap();
    assert_eq!(st.roots(), &evil, "within epoch 1 nothing undoes it");
    let more = f.config_with(Some(&["attacker", "beacon-new"]), |b| {
        set(b, "sequence", Json::Int(51));
        set(b, "roots", evil.to_json());
    });
    st.accept_config(&more, Channel::Https, f.now(), 0).unwrap();
    assert_eq!(st.sequence(), 51);
    // The release with root epoch 2 replaces the roots and drops the attacker's configuration.
    let roots2 = f.keys.roots(&["root-e2-a", "root-e2-b", "root-e2-c"], 2);
    let e2 = Compiled::new(f.chain(), f.genesis(), 2, roots2.clone(), None).unwrap();
    let mut st2 = State::load(&home.0, &e2).unwrap();
    assert_eq!((st2.roots(), st2.adopted().is_none(), st2.sequence()), (&roots2, true, 0));
    let by_attacker = f.config_with(Some(&["attacker", "beacon-new"]), |b| {
        set(b, "rootEpoch", Json::Int(2));
        set(b, "sequence", Json::Int(1));
        set(b, "roots", evil.to_json());
    });
    assert_eq!(code(st2.accept_config(&by_attacker, Channel::Https, f.now(), 0)), "roots-mismatch");
    assert_eq!(code(st2.accept_revocation(&f.notice(2, &evil, f.observer_keys()[0], &["attacker", "beacon-new"]), f.now(), 0)), "root-set");
    let honest = f.config_with(Some(&["root-e2-b", "root-e2-c"]), |b| {
        set(b, "rootEpoch", Json::Int(2));
        set(b, "sequence", Json::Int(1));
        set(b, "roots", roots2.to_json());
    });
    st2.accept_config(&honest, Channel::Https, f.now(), 0).unwrap();
}

#[test]
fn a_same_epoch_release_after_a_rotation_moves_the_stored_roots_so_the_beacon_works() {
    let f = Fixture::new();
    let names = f.signer_names();
    let unused = f.roots.keys.iter().find(|k| !names.iter().any(|n| f.keys.addr(n) == **k)).copied().unwrap();
    let mut keys: Vec<_> = f.roots.keys.iter().copied().filter(|k| *k != unused).chain([f.keys.addr("root-x")]).collect();
    keys.sort();
    let r1 = Roots { keys, threshold: 2 };
    let s1 = rotation(&f, 1, &f.roots, &r1, &[names[0], names[1]]);
    let on_r1 = |sequence: u64| {
        f.config_with(Some(&[names[0], "root-x"]), |b| {
            set(b, "sequence", Json::Int(sequence));
            set(b, "roots", r1.to_json());
            set(b, "rotation", Json::Arr(vec![s1.clone()]));
        })
    };
    // Installed from the earlier release (roots R0, nothing adopted); the next release of epoch 1 compiles R1 and a
    // default carrying the rotation.
    let home = Home::new("same-epoch-rotation");
    drop(State::load(&home.0, &f.compiled(1, None)).unwrap());
    let c1 = Compiled::new(f.chain(), f.genesis(), 1, r1.clone(), Some(&on_r1(5))).unwrap();
    let mut st = State::load(&home.0, &c1).unwrap();
    assert_eq!((st.roots(), st.rotation_index(), st.baseline_note()), (&r1, 1, None), "the stored set follows the default's rotation");
    assert_eq!(State::load(&home.0, &f.compiled(1, None)).unwrap().roots(), &r1, "and it was written");
    let beacon = config::beacon_address();
    let v = st.accept_beacon(&beacon, &config::beacon_calldata(config::KIND_CONFIG, &on_r1(11)), f.now(), 0).unwrap();
    assert!(matches!(v, BeaconVerdict::Config(ref a) if a.config.sequence == 11), "{v:?}");
    // A stored set the default's rotation does not start from (here: rotated by stolen roots) stays, and the default
    // is no baseline on it.
    let evil = f.keys.roots(&["attacker", "beacon-new", "root-d"], 2);
    let home2 = Home::new("same-epoch-foreign");
    crafted_state(&f, &home2, 1, &evil, None, &[]);
    let mut st2 = State::load(&home2.0, &c1).unwrap();
    assert_eq!((st2.roots(), st2.baseline().is_none()), (&evil, true));
    let v2 = st2.accept_beacon(&beacon, &config::beacon_calldata(config::KIND_CONFIG, &on_r1(11)), f.now(), 0);
    assert!(!matches!(v2, Ok(BeaconVerdict::Config(_))), "{v2:?}");
    assert_eq!(State::load(&home2.0, &c1).unwrap().roots(), &evil);
    // An adopted configuration carries its own rotation: the stored set is left to it.
    let home3 = Home::new("same-epoch-adopted");
    let mut st3 = State::load(&home3.0, &f.compiled(1, None)).unwrap();
    st3.accept_config(&f.config(11), Channel::Https, f.now(), 0).unwrap();
    let st3 = State::load(&home3.0, &c1).unwrap();
    assert_eq!((st3.roots(), st3.sequence()), (&f.roots, 11));
}

#[test]
fn an_older_release_run_after_a_rotation_back_never_walks_onto_the_retired_set() {
    let f = Fixture::new();
    let names = f.signer_names();
    let unused = f.roots.keys.iter().find(|k| !names.iter().any(|n| f.keys.addr(n) == **k)).copied().unwrap();
    let mut keys: Vec<_> = f.roots.keys.iter().copied().filter(|k| *k != unused).chain([f.keys.addr("root-x")]).collect();
    keys.sort();
    let r1 = Roots { keys, threshold: 2 };
    // R0 -> R1, then back R1 -> R0 (VA-SPEC §8.5 allows a chain to return to a set).
    let s1 = rotation(&f, 1, &f.roots, &r1, &[names[0], names[1]]);
    let s2 = rotation(&f, 2, &r1, &f.roots, &[names[0], names[1]]);
    let default_b = f.config_with(None, |b| {
        set(b, "sequence", Json::Int(6));
        set(b, "rotation", Json::Arr(vec![s1.clone(), s2.clone()]));
    });
    let default_a = f.config_with(Some(&[names[0], "root-x"]), |b| {
        set(b, "sequence", Json::Int(5));
        set(b, "roots", r1.to_json());
        set(b, "rotation", Json::Arr(vec![s1.clone()]));
    });
    let c_b = Compiled::new(f.chain(), f.genesis(), 1, f.roots.clone(), Some(&default_b)).unwrap();
    let c_a = Compiled::new(f.chain(), f.genesis(), 1, r1.clone(), Some(&default_a)).unwrap();
    // Installed from the later release B (back on R0, two statements behind it), then the older release A is run.
    let home = Home::new("rotation-back");
    let st = State::load(&home.0, &c_b).unwrap();
    assert_eq!((st.roots(), st.rotation_index(), st.baseline_note()), (&f.roots, 2, None));
    let st = State::load(&home.0, &c_a).unwrap();
    assert_eq!((st.roots(), st.rotation_index()), (&f.roots, 2), "A's chain ends before the stored position");
    assert!(st.baseline().is_none() && st.baseline_note().is_some());
    assert_eq!(st.listed_keys(), f.observer_keys().into_iter().collect(), "A's default still lists the keys");
    assert_eq!(State::load(&home.0, &c_b).unwrap().roots(), &f.roots);
    // A node that never went past R0 (installed without a default) follows A's chain forward.
    let home2 = Home::new("rotation-forward");
    drop(State::load(&home2.0, &f.compiled(1, None)).unwrap());
    let st2 = State::load(&home2.0, &c_a).unwrap();
    assert_eq!((st2.roots(), st2.rotation_index(), st2.baseline_note()), (&r1, 1, None));
    // The chain goes on, R0 -> R1 again (s3), and release C compiles R1 with all three statements. A node upgraded
    // from A to C is already on R1: C raises its recorded position to 3, so running B afterwards moves nothing.
    let s3 = rotation(&f, 3, &f.roots, &r1, &[names[0], names[1]]);
    let default_c = f.config_with(Some(&[names[0], "root-x"]), |b| {
        set(b, "sequence", Json::Int(7));
        set(b, "roots", r1.to_json());
        set(b, "rotation", Json::Arr(vec![s1.clone(), s2.clone(), s3.clone()]));
    });
    let c_c = Compiled::new(f.chain(), f.genesis(), 1, r1.clone(), Some(&default_c)).unwrap();
    let st2 = State::load(&home2.0, &c_c).unwrap();
    assert_eq!((st2.roots(), st2.rotation_index()), (&r1, 3));
    let st2 = State::load(&home2.0, &c_b).unwrap();
    assert_eq!((st2.roots(), st2.rotation_index()), (&r1, 3), "B's chain would walk back through s2");
    assert!(st2.baseline_note().is_some());
}

#[test]
fn a_configuration_cut_short_before_a_return_cannot_move_a_node_back() {
    let f = Fixture::new();
    let names = f.signer_names();
    let unused = f.roots.keys.iter().find(|k| !names.iter().any(|n| f.keys.addr(n) == **k)).copied().unwrap();
    let mut keys: Vec<_> = f.roots.keys.iter().copied().filter(|k| *k != unused).chain([f.keys.addr("root-x")]).collect();
    keys.sort();
    let r1 = Roots { keys, threshold: 2 };
    let s1 = rotation(&f, 1, &f.roots, &r1, &[names[0], names[1]]);
    let s2 = rotation(&f, 2, &r1, &f.roots, &[names[0], names[1]]);
    let s3 = rotation(&f, 3, &f.roots, &r1, &[names[0], names[1]]);
    let default = f.config_with(None, |b| {
        set(b, "sequence", Json::Int(6));
        set(b, "rotation", Json::Arr(vec![s1.clone(), s2.clone()]));
    });
    let c = Compiled::new(f.chain(), f.genesis(), 1, f.roots.clone(), Some(&default)).unwrap();
    let home = Home::new("cut-short");
    let mut st = State::load(&home.0, &c).unwrap();
    assert_eq!((st.roots(), st.rotation_index()), (&f.roots, 2));
    // The retired set R1 signs a configuration whose chain stops after s1: §8.5 alone would walk R0 -> R1.
    let by_r1 = |sequence: u64, chain: Vec<Json>| {
        f.config_with(Some(&[names[0], "root-x"]), |b| {
            set(b, "sequence", Json::Int(sequence));
            set(b, "roots", r1.to_json());
            set(b, "rotation", Json::Arr(chain));
        })
    };
    let before = std::fs::read(home.state()).unwrap();
    assert_eq!(code(st.accept_config(&by_r1(50, vec![s1.clone()]), Channel::Https, f.now(), 0)), "rotation-back");
    assert_eq!(std::fs::read(home.state()).unwrap(), before);
    // The chain carried on (s3): a configuration with the whole chain walks forward from the node's position.
    let a = st.accept_config(&by_r1(51, vec![s1, s2, s3]), Channel::Https, f.now(), 0).unwrap();
    assert_eq!(a.roots, r1);
    let st = State::load(&home.0, &c).unwrap();
    assert_eq!((st.roots(), st.rotation_index(), st.sequence()), (&r1, 3, 51));
}

#[test]
fn a_default_that_does_not_lead_from_the_stored_set_is_reported_and_its_keys_stay_revocable() {
    let f = Fixture::new();
    let names = f.signer_names();
    let unused = f.roots.keys.iter().find(|k| !names.iter().any(|n| f.keys.addr(n) == **k)).copied().unwrap();
    let mut keys: Vec<_> = f.roots.keys.iter().copied().filter(|k| *k != unused).chain([f.keys.addr("root-x")]).collect();
    keys.sort();
    let r1 = Roots { keys, threshold: 2 };
    // The statement carries one old signature only: the release check walks it from R1 (nothing to walk) and passes.
    let weak = rotation(&f, 1, &f.roots, &r1, &[names[0]]);
    let default = f.config_with(Some(&[names[0], "root-x"]), |b| {
        set(b, "sequence", Json::Int(5));
        set(b, "roots", r1.to_json());
        set(b, "rotation", Json::Arr(vec![weak]));
    });
    let c1 = Compiled::new(f.chain(), f.genesis(), 1, r1.clone(), Some(&default)).unwrap();
    let home = Home::new("default-off-chain");
    let junk: Vec<_> = (0..REVOKED_UNLISTED_MAX as u64).map(|i| (junk_key(i), 1, false)).collect();
    crafted_state(&f, &home, 1, &f.roots, None, &junk);
    let mut st = State::load(&home.0, &c1).unwrap();
    // Not silent: the stored set stays, the default is no beacon baseline, and that is reported.
    assert_eq!(st.roots(), &f.roots);
    assert!(st.baseline().is_none() && st.baseline_note().is_some());
    let beacon = config::beacon_address();
    let v = st.accept_beacon(&beacon, &config::beacon_calldata(config::KIND_CONFIG, &f.config(11)), f.now(), 0);
    assert!(!matches!(v, Ok(BeaconVerdict::Config(_))), "{v:?}");
    // The default's keys stay listed: revocable through every channel although the unlisted allowance is full.
    let listed = f.observer_keys();
    assert_eq!(st.listed_keys(), listed.iter().copied().collect());
    assert!(st.accept_revocation(&f.notice(1, &f.roots, listed[0], &names), f.now(), 0).unwrap().listed);
    let v = st.accept_beacon(&beacon, &config::beacon_calldata(config::KIND_REVOCATION, &f.notice(1, &f.roots, listed[1], &names)), f.now(), 0).unwrap();
    assert!(matches!(v, BeaconVerdict::Revocation(ref r) if r.listed), "{v:?}");
    assert_eq!(code(st.accept_revocation(&f.notice(1, &f.roots, junk_key(9999), &names), f.now(), 0)), "revoked-full");
    // The release shows R0 retired (by s1, however badly signed in the default): a configuration that ignores the
    // release's chain is refused, and the owner's configuration carrying a properly signed s1 moves the node on.
    assert!(st.notes().contains(&store::Note::RootsBehindRelease));
    assert_eq!(code(st.accept_config(&f.config(11), Channel::Https, f.now(), 0)), "rotation-behind");
    let s1 = rotation(&f, 1, &f.roots, &r1, &[names[0], names[1]]);
    let proper = f.config_with(Some(&[names[0], "root-x"]), |b| {
        set(b, "sequence", Json::Int(11));
        set(b, "roots", r1.to_json());
        set(b, "rotation", Json::Arr(vec![s1]));
    });
    assert_eq!(st.accept_config(&proper, Channel::Https, f.now(), 0).unwrap().roots, r1);
}

#[test]
fn a_stored_rotation_index_that_contradicts_the_adopted_chain_is_refused() {
    let f = Fixture::new();
    let home = Home::new("rotation-index");
    let evil = f.keys.roots(&["attacker", "beacon-new", "root-d"], 2);
    let doc = f.config_with(Some(&["attacker", "beacon-new"]), |b| {
        set(b, "sequence", Json::Int(50));
        set(b, "roots", evil.to_json());
        set(b, "rotation", Json::Arr(vec![rotation(&f, 1, &f.roots, &evil, &[f.signer_names()[0], f.signer_names()[1], "attacker", "beacon-new"])]));
    });
    crafted_state(&f, &home, 1, &evil, Some((&doc, 50)), &[]);
    assert_eq!(State::load(&home.0, &f.compiled(1, None)).unwrap().rotation_index(), 1);
    for bad in ["\"rotationIndex\":0", "\"rotationIndex\":17"] {
        let text = String::from_utf8(std::fs::read(home.state()).unwrap()).unwrap().replace("\"rotationIndex\":1", bad);
        std::fs::write(home.state(), text).unwrap();
        assert_eq!(code(State::load(&home.0, &f.compiled(1, None))), "state", "{bad}");
        crafted_state(&f, &home, 1, &evil, Some((&doc, 50)), &[]);
    }
}

#[test]
fn an_adopted_node_takes_its_position_from_the_running_release_so_a_retired_set_cannot_capture_it() {
    let f = Fixture::new();
    let names = f.signer_names();
    // Chain of epoch 1: A -> X -> Y -> X -> Z. The attacker holds Y, retired by s3.
    let x = f.keys.roots(&["root-d", "root-x"], 2);
    let y = f.keys.roots(&["root-e2-a", "root-e2-b"], 2);
    let z = f.keys.roots(&["root-d", "root-e2-c"], 2);
    let s1 = rotation(&f, 1, &f.roots, &x, &[names[0], names[1], "root-d", "root-x"]);
    let s2 = rotation(&f, 2, &x, &y, &["root-d", "root-x", "root-e2-a", "root-e2-b"]);
    let s3 = rotation(&f, 3, &y, &x, &["root-d", "root-x", "root-e2-a", "root-e2-b"]);
    let s4 = rotation(&f, 4, &x, &z, &["root-d", "root-x", "root-e2-c"]);
    let doc = |signers: &[&str], sequence: u64, roots: &Roots, chain: Vec<Json>| {
        f.config_with(Some(signers), |b| {
            set(b, "sequence", Json::Int(sequence));
            set(b, "roots", roots.to_json());
            set(b, "rotation", Json::Arr(chain));
        })
    };
    // The node adopted [s1] (on X, position 1) and missed every later configuration.
    let home = Home::new("adopted-position");
    let mut st = State::load(&home.0, &f.compiled(1, None)).unwrap();
    st.accept_config(&doc(&["root-d", "root-x"], 10, &x, vec![s1.clone()]), Channel::Https, f.now(), 0).unwrap();
    assert_eq!((st.roots(), st.rotation_index()), (&x, 1));
    // It installs release R4 (Z, the whole chain): adopted, it stays on X, but R4 shows X at position 3.
    let r4 = Compiled::new(f.chain(), f.genesis(), 1, z.clone(), Some(&doc(&["root-d", "root-e2-c"], 5, &z, vec![s1.clone(), s2.clone(), s3.clone(), s4.clone()]))).unwrap();
    let mut st = State::load(&home.0, &r4).unwrap();
    assert_eq!((st.roots(), st.rotation_index()), (&x, 3));
    // The retired Y cuts the chain short before its return: refused, and nothing is written.
    let before = std::fs::read(home.state()).unwrap();
    // (The known-chain rule refuses it first: R4 shows X retired by s4.)
    assert_eq!(code(st.accept_config(&doc(&["root-e2-a", "root-e2-b"], 11, &y, vec![s1.clone(), s2.clone()]), Channel::Https, f.now(), 0)), "rotation-behind");
    assert_eq!(std::fs::read(home.state()).unwrap(), before);
    // The owner's configuration with the whole chain walks on to Z.
    st.accept_config(&doc(&["root-d", "root-e2-c"], 12, &z, vec![s1, s2, s3, s4]), Channel::Https, f.now(), 0).unwrap();
    let st = State::load(&home.0, &r4).unwrap();
    assert_eq!((st.roots(), st.rotation_index(), st.sequence()), (&z, 4, 12));
}

#[test]
fn an_older_epoch_binary_after_a_root_epoch_release_reports_that_it_has_no_baseline() {
    let f = Fixture::new();
    let home = Home::new("older-epoch");
    let e1 = f.compiled(1, Some(&f.config(5)));
    let st = State::load(&home.0, &e1).unwrap();
    assert!(st.baseline().is_some() && st.baseline_note().is_none());
    let roots2 = f.keys.roots(&["root-e2-a", "root-e2-b", "root-e2-c"], 2);
    drop(State::load(&home.0, &Compiled::new(f.chain(), f.genesis(), 2, roots2, None).unwrap()).unwrap());
    let st = State::load(&home.0, &e1).unwrap();
    assert_eq!(st.root_epoch(), 2);
    assert!(st.baseline().is_none() && st.listed_keys().is_empty());
    assert!(st.baseline_note().is_some_and(|n| n.contains("older root epoch")));
}

#[test]
fn compiled_anchors_the_state_file_could_not_hold_are_refused() {
    let f = Fixture::new();
    let one = Roots { keys: vec![f.roots.keys[0]], threshold: 1 };
    let low = Roots { keys: f.roots.keys.clone(), threshold: 1 };
    let mut unsorted = f.roots.clone();
    unsorted.keys.reverse();
    for roots in [one, low, unsorted] {
        assert_eq!(Compiled::new(f.chain(), f.genesis(), 1, roots, None).unwrap_err().code, "compiled");
    }
    for (chain, epoch) in [(f.chain(), 0), (f.chain(), json::MAX_JSON_INT + 1), (json::MAX_JSON_INT + 1, 1)] {
        assert_eq!(Compiled::new(chain, f.genesis(), epoch, f.roots.clone(), None).unwrap_err().code, "compiled");
    }
}

#[test]
fn an_unreadable_unfinished_write_or_a_failed_write_at_load_leaves_the_stored_epoch() {
    let f = Fixture::new();
    let home = Home::new("load-write");
    let e1 = f.compiled(1, None);
    let mut st = State::load(&home.0, &e1).unwrap();
    st.accept_config(&f.config(11), Channel::Https, f.now(), 0).unwrap();
    let before = std::fs::read(home.state()).unwrap();
    // The temporary file's name is taken by something unreadable (a directory): it cannot be judged, so presence
    // stays off (`state`) and nothing is written, the stored epoch included.
    let tmp = home.0.join(store::TMP_FILE);
    std::fs::create_dir(&tmp).unwrap();
    let roots2 = f.keys.roots(&["root-e2-a", "root-e2-b", "root-e2-c"], 2);
    let e2 = Compiled::new(f.chain(), f.genesis(), 2, roots2, None).unwrap();
    assert_eq!(code(State::load(&home.0, &e2)), "state");
    assert_eq!(std::fs::read(home.state()).unwrap(), before);
    std::fs::remove_dir(&tmp).unwrap();
    assert_eq!(State::load(&home.0, &e2).unwrap().root_epoch(), 2);
    // A fresh state that cannot be written (the home is missing) is not handed out either.
    assert_eq!(code(State::load(&home.0.join("missing"), &e1)), "store");
}

#[test]
fn the_beacon_adopts_at_the_per_epoch_bound_only_with_room_for_its_keys() {
    let f = Fixture::new();
    let r = f.observer_keys().len();
    let beacon = config::beacon_address();
    let narrowing = config::beacon_calldata(config::KIND_CONFIG, &f.config(12));
    // count + reserve = 4,096: adopted.
    let home = Home::new("beacon-bound");
    crafted_state(&f, &home, 1, &f.roots, Some((&f.config(11), 11)), &rows(0, EPOCH_REVOKED_MAX - r, 1, true));
    let mut st = State::load(&home.0, &f.compiled(1, None)).unwrap();
    assert!(matches!(st.accept_beacon(&beacon, &narrowing, f.now(), 0).unwrap(), BeaconVerdict::Config(_)));
    // One more revoked key (a state the reader accepts): refused, not trimmed, and nothing is written.
    let home2 = Home::new("beacon-bound-over");
    crafted_state(&f, &home2, 1, &f.roots, Some((&f.config(11), 11)), &rows(0, EPOCH_REVOKED_MAX - r + 1, 1, true));
    let mut st2 = State::load(&home2.0, &f.compiled(1, None)).unwrap();
    let before = std::fs::read(home2.state()).unwrap();
    assert_eq!(code(st2.accept_beacon(&beacon, &narrowing, f.now(), 0)), "revoked-store-full");
    assert_eq!(std::fs::read(home2.state()).unwrap(), before);
}

/// A state of `epoch` whose earlier epochs are each filled to the reader's bound, until one more row would pass
/// 16 MiB less the beacon section's reserve (B3: the writer keeps that room); returns the file size.
fn fill_to_the_file_bound(f: &Fixture, home: &Home, epoch: u64, roots: &Roots, adopted: Option<(&[u8], u64)>) -> usize {
    crafted_state(f, home, epoch, roots, adopted, &[]);
    let mut size = std::fs::metadata(home.state()).unwrap().len() as usize;
    let bound = MAX_STATE_BYTES - store::BEACON_RESERVE + DEFAULT_BEACON.len();
    let mut junk = Vec::new();
    let row = |i: u64, e: u64| format!("{{\"epoch\":{e},\"key\":\"{}\",\"listed\":true}}", hex(&junk_key(i))).len();
    'fill: for e in 1..epoch {
        for _ in 0..EPOCH_REVOKED_MAX + MAX_LISTED_KEYS {
            let add = row(junk.len() as u64, e) + usize::from(!junk.is_empty());
            if size + add > bound {
                break 'fill;
            }
            size += add;
            junk.push((junk_key(junk.len() as u64), e, true));
        }
    }
    crafted_state(f, home, epoch, roots, adopted, &junk);
    assert_eq!(std::fs::metadata(home.state()).unwrap().len() as usize, size);
    size
}

#[test]
fn a_recovery_release_starts_at_the_whole_file_bound() {
    let f = Fixture::new();
    let home = Home::new("file-bound-raise");
    fill_to_the_file_bound(&f, &home, 60, &f.roots, None);
    // The recovery release compiles a larger root set: the rewrite at load may pass 16 MiB by a few hundred bytes.
    let big = f.keys.roots(&["root-a", "root-b", "root-c", "root-d", "root-x", "root-e2-a", "root-e2-b"], 2);
    let e61 = Compiled::new(f.chain(), f.genesis(), 61, big.clone(), None).unwrap();
    let mut st = State::load(&home.0, &e61).unwrap();
    // The bound counts the file without its beacon section, plus the section's reserve.
    let size = std::fs::metadata(home.state()).unwrap().len() as usize - DEFAULT_BEACON.len() + store::BEACON_RESERVE;
    assert!(size > MAX_STATE_BYTES && size <= MAX_STATE_BYTES + store::LOAD_SLACK, "{size}");
    assert_eq!((State::load(&home.0, &e61).unwrap().root_epoch(), st.roots()), (61, &big));
    // Every change that grows the file is still refused, and nothing is written.
    let before = std::fs::read(home.state()).unwrap();
    let n = f.notice(61, &big, junk_key(1 << 50), &["root-a", "root-b"]);
    assert_eq!(code(st.accept_revocation(&n, f.now(), 0)), "revoked-store-full");
    assert_eq!(std::fs::read(home.state()).unwrap(), before);
}

#[test]
fn at_the_whole_file_bound_every_growing_change_is_refused_and_nothing_is_written() {
    let f = Fixture::new();
    let home = Home::new("file-bound");
    let names = f.signer_names();
    let epoch = 60;
    let adopted = f.config_with(None, |b| {
        set(b, "rootEpoch", Json::Int(epoch));
        set(b, "sequence", Json::Int(11));
    });
    fill_to_the_file_bound(&f, &home, epoch, &f.roots, Some((&adopted, 11)));
    let compiled = Compiled::new(f.chain(), f.genesis(), epoch, f.roots.clone(), None).unwrap();
    let mut st = State::load(&home.0, &compiled).unwrap();
    let before = std::fs::read(home.state()).unwrap();
    // An unlisted and a listed notice of the current epoch (whose own count is 0): refused at the file bound.
    let unlisted = f.notice(epoch, &f.roots, junk_key(1 << 50), &names);
    let listed = f.notice(epoch, &f.roots, f.observer_keys()[0], &names);
    assert_eq!(code(st.accept_revocation(&unlisted, f.now(), 0)), "revoked-store-full");
    assert_eq!(code(st.accept_revocation(&listed, f.now(), 0)), "revoked-store-full");
    assert_eq!(std::fs::read(home.state()).unwrap(), before);
    assert!(!st.is_revoked(&f.observer_keys()[0]));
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

// ---------------------------------------------------------------------------------------------------------------
// Crash, interrupted-write, missing-state, corrupted-state, rollback and adversarial recovery (owner decision
// 2026-12-01). A power loss after the temporary file was synced but before its rename was durable leaves the old main
// file and the complete new state under the temporary name; these tests build exactly those files.
// ---------------------------------------------------------------------------------------------------------------

/// The bytes the store writes for `home`'s state after `change` (made on a copy, so `home` keeps the old file).
fn next_state(home: &Home, compiled: &Compiled, change: impl FnOnce(&mut State)) -> Vec<u8> {
    let scratch = Home::new(&format!("next-{}", home.0.file_name().unwrap().to_string_lossy()));
    std::fs::copy(home.state(), scratch.state()).unwrap();
    let mut st = State::load(&scratch.0, compiled).unwrap();
    change(&mut st);
    std::fs::read(scratch.state()).unwrap()
}

fn files(home: &Home) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(&home.0).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

#[test]
fn a_lost_rename_after_a_revocation_or_an_adoption_is_recovered_from_the_unfinished_write() {
    let f = Fixture::new();
    let names = f.signer_names();
    let compiled = f.compiled(1, None);
    let home = Home::new("lost-rename");
    let mut st = State::load(&home.0, &compiled).unwrap();
    assert!(st.notes().contains(&store::Note::FreshState));
    assert!(home.0.join(store::MARKER_FILE).exists(), "the creation marker follows the first state file");
    st.accept_config(&f.config(11), Channel::Https, f.now(), 0).unwrap();
    let old = std::fs::read(home.state()).unwrap();
    // (1) A revocation whose rename was lost.
    let key = f.observer_keys()[0];
    let next = next_state(&home, &compiled, |s| {
        s.accept_revocation(&f.notice(1, &f.roots, key, &names), f.now(), 0).unwrap();
    });
    std::fs::write(home.0.join(store::TMP_FILE), &next).unwrap();
    let st = State::load(&home.0, &compiled).unwrap();
    assert!(st.is_revoked(&key), "the acknowledged revocation is not lost");
    assert!(st.notes().contains(&store::Note::RecoveredUnfinishedWrite));
    assert_eq!(std::fs::read(home.state()).unwrap(), next, "the recovered state is written");
    assert!(!home.0.join(store::TMP_FILE).exists() && !home.0.join(store::MERGE_FILE).exists());
    // (2) An adoption (higher sequence, same roots) whose rename was lost.
    std::fs::write(home.state(), &old).unwrap();
    let next = next_state(&home, &compiled, |s| {
        s.accept_config(&f.config(12), Channel::Https, f.now(), 0).unwrap();
    });
    std::fs::write(home.0.join(store::TMP_FILE), &next).unwrap();
    assert_eq!(State::load(&home.0, &compiled).unwrap().sequence(), 12, "the accepted sequence is not rolled back");
    // (3) A rotation whose rename was lost: the new set, walked from the stored one with its signatures, is kept.
    std::fs::write(home.state(), &old).unwrap();
    let unused = f.roots.keys.iter().find(|k| !names.iter().any(|n| f.keys.addr(n) == **k)).copied().unwrap();
    let mut keys: Vec<_> = f.roots.keys.iter().copied().filter(|k| *k != unused).chain([f.keys.addr("root-x")]).collect();
    keys.sort();
    let r1 = Roots { keys, threshold: 2 };
    let s1 = rotation(&f, 1, &f.roots, &r1, &[names[0], names[1]]);
    let rotated = f.config_with(Some(&[names[0], "root-x"]), |b| {
        set(b, "sequence", Json::Int(12));
        set(b, "roots", r1.to_json());
        set(b, "rotation", Json::Arr(vec![s1.clone()]));
    });
    let next = next_state(&home, &compiled, |s| {
        s.accept_config(&rotated, Channel::Https, f.now(), 0).unwrap();
    });
    std::fs::write(home.0.join(store::TMP_FILE), &next).unwrap();
    let st = State::load(&home.0, &compiled).unwrap();
    assert_eq!((st.roots(), st.rotation_index(), st.sequence()), (&r1, 1, 12), "no rollback of trusted roots or position");
    // (4) An unfinished write that never completed (torn): discarded, the old state stands.
    std::fs::write(home.state(), &old).unwrap();
    std::fs::write(home.0.join(store::TMP_FILE), &next[..next.len() / 2]).unwrap();
    let st = State::load(&home.0, &compiled).unwrap();
    assert_eq!(st.sequence(), 11);
    assert!(!home.0.join(store::TMP_FILE).exists());
}

#[test]
fn a_crash_during_recovery_and_a_missing_main_file_are_recovered_without_losing_revocations() {
    let f = Fixture::new();
    let names = f.signer_names();
    let compiled = f.compiled(1, None);
    let home = Home::new("missing-main");
    let mut st = State::load(&home.0, &compiled).unwrap();
    st.accept_config(&f.config(11), Channel::Https, f.now(), 0).unwrap();
    st.accept_revocation(&f.notice(1, &f.roots, junk_key(1), &names), f.now(), 0).unwrap();
    let next = next_state(&home, &compiled, |s| {
        s.accept_revocation(&f.notice(1, &f.roots, junk_key(2), &names), f.now(), 0).unwrap();
    });
    // The main file vanished (a delete-then-rename filesystem) and the unfinished write remains.
    std::fs::remove_file(home.state()).unwrap();
    std::fs::write(home.0.join(store::TMP_FILE), &next).unwrap();
    // A crash in the middle of an earlier recovery also left a torn merge file.
    std::fs::write(home.0.join(store::MERGE_FILE), &next[..40]).unwrap();
    let st = State::load(&home.0, &compiled).unwrap();
    assert!(st.is_revoked(&junk_key(1)) && st.is_revoked(&junk_key(2)));
    assert_eq!(st.sequence(), 11);
    assert_eq!(files(&home), vec![store::MARKER_FILE.to_string(), STATE_FILE.to_string()]);
    // A crash after the merged state was renamed but before the unfinished write was removed: a no-op merge.
    std::fs::write(home.0.join(store::TMP_FILE), &next).unwrap();
    let before = std::fs::read(home.state()).unwrap();
    let st2 = State::load(&home.0, &compiled).unwrap();
    assert_eq!(st2, st);
    assert_eq!(std::fs::read(home.state()).unwrap(), before);
    assert!(!home.0.join(store::TMP_FILE).exists());
}

#[test]
fn a_lost_state_is_told_from_a_first_installation_and_is_only_reset_explicitly() {
    let f = Fixture::new();
    let names = f.signer_names();
    let compiled = f.compiled(1, None);
    // First installation: no state, no unfinished write, no marker.
    let home = Home::new("lost-state");
    let mut st = State::load(&home.0, &compiled).unwrap();
    st.accept_revocation(&f.notice(1, &f.roots, junk_key(7), &names), f.now(), 0).unwrap();
    // The state file is deleted (the natural but wrong "fix"): the marker shows a state existed. Presence stays off;
    // the revocation is never silently forgotten.
    std::fs::remove_file(home.state()).unwrap();
    assert_eq!(code(State::load(&home.0, &compiled)), "state-lost");
    assert_eq!(files(&home), vec![store::MARKER_FILE.to_string()], "nothing is written");
    // A torn unfinished write does not count as a state either.
    std::fs::write(home.0.join(store::TMP_FILE), b"{\"adopted\":").unwrap();
    assert_eq!(code(State::load(&home.0, &compiled)), "state-lost");
    // The owner's explicit reset refuses while any state or unfinished write exists, then starts afresh.
    assert_eq!(code(State::reset_after_loss(&home.0, &compiled)), "state");
    std::fs::remove_file(home.0.join(store::TMP_FILE)).unwrap();
    let st = State::reset_after_loss(&home.0, &compiled).unwrap();
    assert!(!st.is_revoked(&junk_key(7)) && st.notes().contains(&store::Note::FreshState));
    assert_eq!(code(State::reset_after_loss(&home.0, &compiled)), "state");
    // Without the marker a torn unfinished write is an interrupted first installation: a fresh state.
    let home2 = Home::new("first-install-torn");
    std::fs::write(home2.0.join(store::TMP_FILE), b"{\"adopted\":").unwrap();
    assert!(State::load(&home2.0, &compiled).unwrap().notes().contains(&store::Note::FreshState));
    assert_eq!(files(&home2), vec![store::MARKER_FILE.to_string(), STATE_FILE.to_string()]);
    // An existing state file without a marker (written by an earlier build) gains the marker at load.
    std::fs::remove_file(home2.0.join(store::MARKER_FILE)).unwrap();
    State::load(&home2.0, &compiled).unwrap();
    assert!(home2.0.join(store::MARKER_FILE).exists());
}

#[test]
fn unfinished_writes_that_would_roll_back_or_are_not_verified_are_refused_and_change_nothing() {
    let f = Fixture::new();
    let names = f.signer_names();
    let compiled = f.compiled(1, None);
    let home = Home::new("rollback");
    let mut st = State::load(&home.0, &compiled).unwrap();
    let older = std::fs::read(home.state()).unwrap();
    st.accept_config(&f.config(11), Channel::Https, f.now(), 0).unwrap();
    st.accept_revocation(&f.notice(1, &f.roots, junk_key(3), &names), f.now(), 0).unwrap();
    let tmp = home.0.join(store::TMP_FILE);
    // An older write (sequence 0) carrying one more revocation: the revocation is added, nothing goes back.
    let o = Home::new("rollback-older");
    std::fs::write(o.state(), &older).unwrap();
    let mut os = State::load(&o.0, &compiled).unwrap();
    os.accept_revocation(&f.notice(1, &f.roots, junk_key(4), &names), f.now(), 0).unwrap();
    std::fs::write(&tmp, std::fs::read(o.state()).unwrap()).unwrap();
    let st = State::load(&home.0, &compiled).unwrap();
    assert_eq!(st.sequence(), 11, "the accepted sequence is not rolled back");
    assert!(st.is_revoked(&junk_key(3)) && st.is_revoked(&junk_key(4)), "both revocations are kept");
    let main = std::fs::read(home.state()).unwrap();
    // Self-consistent but unverified: an attacker's root set with its own signed configuration (it decodes).
    let evil = f.keys.roots(&["attacker", "beacon-new", "root-d"], 2);
    let evil_doc = f.config_with(Some(&["attacker", "beacon-new"]), |b| {
        set(b, "sequence", Json::Int(50));
        set(b, "roots", evil.to_json());
    });
    let crafted = Home::new("rollback-crafted");
    crafted_state(&f, &crafted, 1, &evil, Some((&evil_doc, 50)), &[]);
    let crafted_bytes = std::fs::read(crafted.state()).unwrap();
    // A newer root epoch than this release, another network, and the same sequence with another document.
    let roots2 = f.keys.roots(&["root-e2-a", "root-e2-b", "root-e2-c"], 2);
    let e2home = Home::new("rollback-e2");
    std::fs::write(e2home.state(), &main).unwrap();
    drop(State::load(&e2home.0, &Compiled::new(f.chain(), f.genesis(), 2, roots2, None).unwrap()).unwrap());
    let newer_epoch = std::fs::read(e2home.state()).unwrap();
    // (Decodable: nothing adopted, so no signature binds it to its network.)
    let foreign = String::from_utf8(older.clone()).unwrap().replace(&format!("\"chainId\":{}", f.chain()), "\"chainId\":7").into_bytes();
    let twin = Home::new("rollback-twin");
    crafted_state(&f, &twin, 1, &f.roots, Some((&f.config_with(None, |b| {
        set(b, "sequence", Json::Int(11));
        set(b, "configUrls", Json::Arr(vec![Json::Str("https://other.example.test/observers.pocol.json".into())]));
    }), 11)), &[(junk_key(3), 1, false)]);
    let equivocation = std::fs::read(twin.state()).unwrap();
    for (what, bytes) in [("unverified root set", crafted_bytes.clone()), ("newer root epoch", newer_epoch), ("other network", foreign), ("equivocation", equivocation)] {
        std::fs::write(&tmp, &bytes).unwrap();
        let e = State::load(&home.0, &compiled).unwrap_err();
        assert_eq!(e.code, "state", "{what}");
        assert!(e.detail.contains(store::TMP_FILE), "{what}: the refusal names the file: {}", e.detail);
        assert_eq!(std::fs::read(home.state()).unwrap(), main, "{what}: the main file is untouched");
        assert_eq!(std::fs::read(&tmp).unwrap(), bytes, "{what}: the unfinished write is kept for the owner");
    }
    // With the main file missing, the attacker's self-consistent file is not trusted either.
    std::fs::remove_file(&tmp).unwrap();
    let lone = Home::new("rollback-lone");
    std::fs::write(lone.0.join(store::TMP_FILE), &crafted_bytes).unwrap();
    assert_eq!(code(State::load(&lone.0, &compiled)), "state");
    assert!(!lone.state().exists());
    // A corrupted main file is never repaired from an unfinished write: presence stays off for the owner to decide.
    let mut torn = main.clone();
    torn.truncate(main.len() - 3);
    std::fs::write(home.state(), &torn).unwrap();
    std::fs::write(&tmp, &main).unwrap();
    assert_eq!(code(State::load(&home.0, &compiled)), "state");
    assert_eq!(std::fs::read(home.state()).unwrap(), torn);
}

#[cfg(unix)]
#[test]
fn the_state_file_is_private_and_writes_confirm_their_durability() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let home = Home::new("private");
    let mut st = State::load(&home.0, &f.compiled(1, None)).unwrap();
    st.accept_config(&f.config(11), Channel::Https, f.now(), 0).unwrap();
    assert_eq!(std::fs::metadata(home.state()).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(!st.notes().iter().any(|n| matches!(n, store::Note::DurabilityUnconfirmed(_))), "{:?}", st.notes());
    assert!(State::load(&home.0, &f.compiled(1, None)).unwrap().notes().is_empty());
}

#[test]
fn notes_report_outdated_or_divergent_root_sets_and_older_releases() {
    let f = Fixture::new();
    let names = f.signer_names();
    let x = f.keys.roots(&["root-d", "root-x"], 2);
    let z = f.keys.roots(&["root-d", "root-e2-c"], 2);
    let s1 = rotation(&f, 1, &f.roots, &x, &[names[0], names[1], "root-d", "root-x"]);
    let s2 = rotation(&f, 2, &x, &z, &["root-d", "root-x", "root-e2-c"]);
    let r2 = Compiled::new(f.chain(), f.genesis(), 1, z.clone(), Some(&f.config_with(Some(&["root-d", "root-e2-c"]), |b| {
        set(b, "sequence", Json::Int(5));
        set(b, "roots", z.to_json());
        set(b, "rotation", Json::Arr(vec![s1.clone(), s2.clone()]));
    }))).unwrap();
    // Adopted on X, then the release shows X retired by s2: behind.
    let home = Home::new("notes-behind");
    let mut st = State::load(&home.0, &f.compiled(1, None)).unwrap();
    st.accept_config(&f.config_with(Some(&["root-d", "root-x"]), |b| {
        set(b, "sequence", Json::Int(10));
        set(b, "roots", x.to_json());
        set(b, "rotation", Json::Arr(vec![s1.clone()]));
    }), Channel::Https, f.now(), 0).unwrap();
    let st = State::load(&home.0, &r2).unwrap();
    assert!(st.notes().contains(&store::Note::RootsBehindRelease), "{:?}", st.notes());
    // Captured onto a set the release's chain does not contain: off the chain.
    let evil = f.keys.roots(&["attacker", "beacon-new"], 2);
    let home2 = Home::new("notes-off");
    crafted_state(&f, &home2, 1, &evil, None, &[]);
    assert!(State::load(&home2.0, &r2).unwrap().notes().contains(&store::Note::RootsOffReleaseChain));
    // On the release's own end set: nothing to report.
    let home3 = Home::new("notes-clean");
    let st3 = State::load(&home3.0, &r2).unwrap();
    assert_eq!(st3.notes(), vec![store::Note::FreshState]);
    let st3 = State::load(&home3.0, &r2).unwrap();
    assert!(st3.notes().is_empty(), "{:?}", st3.notes());
}

#[test]
fn a_forged_statement_returning_to_the_retired_set_does_not_bypass_the_known_chain() {
    let f = Fixture::new();
    let names = f.signer_names();
    let b = f.keys.roots(&["root-d", "root-x"], 2);
    let s1 = rotation(&f, 1, &f.roots, &b, &[names[0], names[1], "root-d", "root-x"]);
    let home = Home::new("forged-return");
    let mut st = State::load(&home.0, &f.compiled(1, None)).unwrap();
    st.accept_config(&f.config(11), Channel::Https, f.now(), 0).unwrap();
    let c1 = Compiled::new(f.chain(), f.genesis(), 1, b.clone(), Some(&f.config_with(Some(&["root-d", "root-x"]), |x| {
        set(x, "sequence", Json::Int(5));
        set(x, "roots", b.to_json());
        set(x, "rotation", Json::Arr(vec![s1.clone()]));
    }))).unwrap();
    let mut st = State::load(&home.0, &c1).unwrap();
    // The retired set copies s1 and appends an unsigned statement "back to A": §8.5 alone would skip it.
    let forged = rotation(&f, 2, &b, &f.roots, &[]);
    let attack = f.config_with(None, |x| {
        set(x, "sequence", Json::Int(12));
        set(x, "rotation", Json::Arr(vec![s1.clone(), forged]));
    });
    let before = std::fs::read(home.state()).unwrap();
    assert_eq!(code(st.accept_config(&attack, Channel::Https, f.now(), 0)), "rotation-behind");
    assert_eq!(std::fs::read(home.state()).unwrap(), before);
    // The owner's configuration on the release's chain still moves the node on.
    let owner = f.config_with(Some(&["root-d", "root-x"]), |x| {
        set(x, "sequence", Json::Int(13));
        set(x, "roots", b.to_json());
        set(x, "rotation", Json::Arr(vec![s1.clone()]));
    });
    assert_eq!(st.accept_config(&owner, Channel::Https, f.now(), 0).unwrap().roots, b);
}

#[test]
fn unfinished_writes_already_carried_past_by_the_release_are_recovered_not_refused() {
    let f = Fixture::new();
    let names = f.signer_names();
    let x = f.keys.roots(&["root-d", "root-x"], 2);
    let z = f.keys.roots(&["root-d", "root-e2-c"], 2);
    let s1 = rotation(&f, 1, &f.roots, &x, &[names[0], names[1], "root-d", "root-x"]);
    let s2 = rotation(&f, 2, &x, &z, &["root-d", "root-x", "root-e2-c"]);
    let release = |roots: &Roots, signers: &[&str], chain: Vec<Json>| {
        Compiled::new(f.chain(), f.genesis(), 1, roots.clone(), Some(&f.config_with(Some(signers), |b| {
            set(b, "sequence", Json::Int(5));
            set(b, "roots", roots.to_json());
            set(b, "rotation", Json::Arr(chain));
        })))
        .unwrap()
    };
    let r2 = release(&x, &["root-d", "root-x"], vec![s1.clone()]);
    let r3 = release(&z, &["root-d", "root-e2-c"], vec![s1.clone(), s2.clone()]);
    let a0 = f.compiled(1, None);
    // (a) A revocation's rename was lost; R2's load merged it and moved on to X, then crashed before removing the
    // unfinished write. The next load must not refuse it.
    let home = Home::new("carried-past");
    drop(State::load(&home.0, &a0).unwrap());
    let next = next_state(&home, &a0, |s| {
        s.accept_revocation(&f.notice(1, &f.roots, junk_key(21), &names), f.now(), 0).unwrap();
    });
    std::fs::write(home.0.join(store::TMP_FILE), &next).unwrap();
    let st = State::load(&home.0, &r2).unwrap();
    assert_eq!(st.roots(), &x);
    std::fs::write(home.0.join(store::TMP_FILE), &next).unwrap();
    let st = State::load(&home.0, &r2).unwrap();
    assert!(st.is_revoked(&junk_key(21)) && st.roots() == &x);
    assert!(!home.0.join(store::TMP_FILE).exists());
    // (c) R2's rotation follow was lost (unfinished write on X), then R3 (A -> X -> Z) runs: it carries the node to Z.
    let home2 = Home::new("carried-past-2");
    drop(State::load(&home2.0, &a0).unwrap());
    let followed = next_state(&home2, &r2, |_| {});
    std::fs::write(home2.0.join(store::TMP_FILE), &followed).unwrap();
    let st = State::load(&home2.0, &r3).unwrap();
    assert_eq!((st.roots(), st.rotation_index()), (&z, 2));
    // Not carried past: an unadopted unfinished write on a set nothing confirms, at a position the stored state has
    // not passed, fails closed and stays for the owner (never a silent rollback of what it recorded).
    let evil = f.keys.roots(&["attacker", "beacon-new"], 2);
    let home3 = Home::new("carried-past-3");
    drop(State::load(&home3.0, &a0).unwrap());
    let lone = Home::new("carried-past-3-tmp");
    crafted_state(&f, &lone, 1, &evil, None, &[(junk_key(22), 1, false)]);
    let lone_bytes = std::fs::read(lone.state()).unwrap();
    std::fs::write(home3.0.join(store::TMP_FILE), &lone_bytes).unwrap();
    let main3 = std::fs::read(home3.state()).unwrap();
    let e = State::load(&home3.0, &a0).unwrap_err();
    assert!(e.code == "state" && e.detail.contains(store::TMP_FILE), "{e:?}");
    assert_eq!((std::fs::read(home3.state()).unwrap(), std::fs::read(home3.0.join(store::TMP_FILE)).unwrap()), (main3, lone_bytes));
    // A lost rotation follow (unfinished write on X, position 1), then an older release that cannot confirm X: refused,
    // the record of X kept. The newer release recovers it.
    let a1 = f.compiled(1, Some(&f.config(5)));
    let home4 = Home::new("carried-past-4");
    drop(State::load(&home4.0, &a1).unwrap());
    let followed = next_state(&home4, &r2, |_| {});
    std::fs::write(home4.0.join(store::TMP_FILE), &followed).unwrap();
    assert_eq!(code(State::load(&home4.0, &a1)), "state");
    assert!(home4.0.join(store::TMP_FILE).exists());
    assert_eq!(State::load(&home4.0, &r2).unwrap().roots(), &x);
    // The same with the main file missing: the older release does not drop the only record of Z.
    let home5 = Home::new("carried-past-5");
    drop(State::load(&home5.0, &a0).unwrap());
    let at_z = next_state(&home5, &r3, |_| {});
    std::fs::remove_file(home5.state()).unwrap();
    std::fs::write(home5.0.join(store::TMP_FILE), &at_z).unwrap();
    assert_eq!(code(State::load(&home5.0, &r2)), "state");
    assert!(home5.0.join(store::TMP_FILE).exists() && !home5.state().exists());
    assert_eq!(State::load(&home5.0, &r3).unwrap().roots(), &z);
}

#[test]
fn with_the_main_file_missing_an_empty_release_chain_confirms_only_its_own_set() {
    let f = Fixture::new();
    let evil = f.keys.roots(&["attacker", "beacon-new"], 2);
    let c0 = f.compiled(1, Some(&f.config(5)));
    let home = Home::new("empty-chain-missing");
    drop(State::load(&home.0, &c0).unwrap());
    let evil_doc = f.config_with(Some(&["attacker", "beacon-new"]), |b| {
        set(b, "sequence", Json::Int(11));
        set(b, "roots", evil.to_json());
    });
    let crafted = Home::new("empty-chain-missing-tmp");
    crafted_state(&f, &crafted, 1, &evil, Some((&evil_doc, 11)), &[]);
    std::fs::remove_file(home.state()).unwrap();
    std::fs::write(home.0.join(store::TMP_FILE), std::fs::read(crafted.state()).unwrap()).unwrap();
    assert_eq!(code(State::load(&home.0, &c0)), "state");
    assert!(!home.state().exists());
}

#[test]
fn refusals_of_the_main_file_name_it_and_literal_anchors_are_checked() {
    let f = Fixture::new();
    let home = Home::new("named-main");
    drop(State::load(&home.0, &f.compiled(1, None)).unwrap());
    let text = String::from_utf8(std::fs::read(home.state()).unwrap()).unwrap().replace("\"rotationIndex\":0", "\"rotationIndex\":17");
    std::fs::write(home.state(), text).unwrap();
    let e = State::load(&home.0, &f.compiled(1, None)).unwrap_err();
    assert!(e.code == "state" && e.detail.starts_with(STATE_FILE), "{e:?}");
    let zero = Compiled { chain_id: f.chain(), genesis_hash: f.genesis(), root_epoch: 0, roots: f.roots.clone(), default: None };
    let home2 = Home::new("literal-zero");
    assert_eq!(code(State::load(&home2.0, &zero)), "compiled");
    assert_eq!(code(State::reset_after_loss(&home2.0, &zero)), "compiled");
    assert!(!home2.state().exists());
}

#[test]
fn an_unadopted_node_ahead_of_an_older_release_is_reported_ahead() {
    let f = Fixture::new();
    let names = f.signer_names();
    let x = f.keys.roots(&["root-d", "root-x"], 2);
    let z = f.keys.roots(&["root-d", "root-e2-c"], 2);
    let s1 = rotation(&f, 1, &f.roots, &x, &[names[0], names[1], "root-d", "root-x"]);
    let s2 = rotation(&f, 2, &x, &z, &["root-d", "root-x", "root-e2-c"]);
    let release = |roots: &Roots, signers: &[&str], chain: Vec<Json>| {
        Compiled::new(f.chain(), f.genesis(), 1, roots.clone(), Some(&f.config_with(Some(signers), |b| {
            set(b, "sequence", Json::Int(5));
            set(b, "roots", roots.to_json());
            set(b, "rotation", Json::Arr(chain));
        })))
        .unwrap()
    };
    let r2 = release(&x, &["root-d", "root-x"], vec![s1.clone()]);
    let r3 = release(&z, &["root-d", "root-e2-c"], vec![s1, s2]);
    let home = Home::new("ahead-unadopted");
    drop(State::load(&home.0, &r3).unwrap());
    let st = State::load(&home.0, &r2).unwrap();
    assert!(st.notes().contains(&store::Note::RootsAheadOfRelease), "{:?}", st.notes());
    assert!(!st.notes().contains(&store::Note::RootsOffReleaseChain));
}

#[test]
fn notes_tell_a_node_ahead_of_its_release_and_an_empty_release_chain_reports_a_foreign_set() {
    let f = Fixture::new();
    let names = f.signer_names();
    // (a) A release before any rotation (empty chain on A); the node adopted a rotation A -> evil (stolen A).
    let evil = f.keys.roots(&["attacker", "beacon-new"], 2);
    let to_evil = rotation(&f, 1, &f.roots, &evil, &[names[0], names[1], "attacker", "beacon-new"]);
    let home = Home::new("notes-ahead");
    let c0 = f.compiled(1, Some(&f.config(5)));
    let mut st = State::load(&home.0, &c0).unwrap();
    st.accept_config(&f.config_with(Some(&["attacker", "beacon-new"]), |b| {
        set(b, "sequence", Json::Int(11));
        set(b, "roots", evil.to_json());
        set(b, "rotation", Json::Arr(vec![to_evil]));
    }), Channel::Https, f.now(), 0).unwrap();
    let st = State::load(&home.0, &c0).unwrap();
    assert!(st.notes().contains(&store::Note::RootsAheadOfRelease), "{:?}", st.notes());
    // A foreign set with nothing adopted under an empty release chain: off the chain.
    let home2 = Home::new("notes-empty-off");
    crafted_state(&f, &home2, 1, &evil, None, &[]);
    assert!(State::load(&home2.0, &c0).unwrap().notes().contains(&store::Note::RootsOffReleaseChain));
}

#[test]
fn anchors_out_of_canonical_range_are_refused_not_a_panic() {
    let f = Fixture::new();
    let home = Home::new("literal-anchors");
    let bad = Compiled { chain_id: 1 << 60, genesis_hash: f.genesis(), root_epoch: 1, roots: f.roots.clone(), default: None };
    assert_eq!(code(State::load(&home.0, &bad)), "compiled");
    assert!(!home.state().exists());
}
