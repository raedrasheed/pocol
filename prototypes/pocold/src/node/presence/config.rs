//! The signed observer configuration and revocation notices (VA-SPEC §8.4–§8.7, §8.9): acceptance in the normative
//! order, the rotation walk, the revoked-set bound, the chain beacon's decoding, pre-filter and non-expansion rules,
//! and the endpoint and URL grammar. A port, check by check and in the same order, of the reference checker
//! `tests/presence_vectors.py` (`verify_config`, `walk_rotation`, `check_non_expanding`, `verify_revocation`,
//! `decode_beacon`, `beacon_prefilter`); `tests/presence_config.rs` runs it against every B1 golden vector.
//!
//! Every function here is pure: the caller supplies the adopted state ([`Context`]) and stores the result
//! (`store::State`). No signature is recovered before the cheap checks have passed.
use super::json::{self, cjson, hex, hex_of, parse_canonical, parse_envelope, Json, SigEntry};
use super::Refused;
use crate::hashes::{self, keccak256};
use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

pub const TAG_CONFIG: &str = "PoCol observer config v1";
pub const TAG_REVOCATION: &str = "PoCol observer revocation v1";
pub const SCHEMA_CONFIG: &str = "pocol-observers-v1";
pub const SCHEMA_ROTATION: &str = "pocol-observer-rotation-v1";
pub const SCHEMA_REVOCATION: &str = "pocol-observer-revocation-v1";

/// stored < sequence ≤ stored + 2^32.
pub const MAX_SEQUENCE_JUMP: u64 = 1 << 32;
/// notAfter − issuedAt (revision 5 §2.5: 180-day files, compiled bound 200 days).
pub const MAX_VALIDITY: u64 = 200 * 86_400;
/// issuedAt ≤ now + 10 minutes.
pub const MAX_ISSUED_AHEAD: u64 = 600;
/// The compiled upper bound of `policy.retryCapSec`.
pub const RETRY_CAP: u64 = 300;
/// Revoked keys that the adopted configuration does not list, per root epoch (VA-SPEC §8.6).
pub const REVOKED_UNLISTED_MAX: usize = 1024;
pub const MAX_OBSERVERS: usize = 64;
pub const MAX_ROTATION: usize = 16;

pub const BEACON_ADDRESS_PREIMAGE: &[u8] = b"PoCol observer beacon v1";
pub const BEACON_PREFIX: &[u8] = b"PoCol beacon v1\n";
pub const KIND_CONFIG: u8 = 1;
pub const KIND_REVOCATION: u8 = 2;

const CONFIG_KEYS: [&str; 14] = [
    "aggregators", "chainId", "configUrls", "genesisHash", "geoip", "issuedAt", "notAfter", "observers", "policy",
    "rootEpoch", "roots", "rotation", "schema", "sequence",
];
const POLICY_KEYS: [&str; 8] = [
    "configFetchSec", "federatedInDraw", "freshSec", "intervalSec", "jitterSec", "majorityAt", "observersPerCheckin",
    "retryCapSec",
];
const OBSERVER_KEYS: [&str; 9] = ["activeFrom", "endpoints", "id", "keys", "label", "notAfter", "operator", "revoked", "tier"];
const ROTATION_KEYS: [&str; 7] = ["chainId", "genesisHash", "index", "newRoots", "oldRootSetHash", "rootEpoch", "schema"];
const REVOCATION_KEYS: [&str; 6] = ["chainId", "genesisHash", "key", "rootEpoch", "rootSetHash", "schema"];

/// `D(tag) = 0x19 ‖ tag ‖ 0x0a` (VA-SPEC §8.2).
pub fn domain(tag: &str) -> Vec<u8> {
    [&[0x19u8][..], tag.as_bytes(), &[0x0a]].concat()
}

/// `keccak(D(tag) ‖ bytes)`: the digest the root keys sign. Always computed from the exact bytes, never taken from
/// a user (revision 4 §6.4).
pub fn digest(tag: &str, bytes: &[u8]) -> [u8; 32] {
    keccak256(&[domain(tag), bytes.to_vec()].concat())
}

/// `keccak("PoCol observer beacon v1")[12..]`: no code and no known key.
pub fn beacon_address() -> [u8; 20] {
    keccak256(BEACON_ADDRESS_PREIMAGE)[12..].try_into().unwrap()
}

/// A root set: 2–7 sorted, unique, non-zero addresses and a threshold of 2..len.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Roots {
    pub keys: Vec<[u8; 20]>,
    pub threshold: u64,
}

impl Roots {
    /// `roots_ok`: the root-set rules, or None.
    pub fn from_json(v: &Json) -> Option<Roots> {
        if !v.has_exactly(&["keys", "threshold"]) {
            return None;
        }
        let list = v.get("keys")?.arr()?;
        let threshold = v.get("threshold")?.int()?;
        let keys = list.iter().map(hex_of::<20>).collect::<Option<Vec<_>>>()?;
        let ok = (2..=7).contains(&keys.len())
            && keys.windows(2).all(|w| w[0] < w[1])
            && (2..=keys.len() as u64).contains(&threshold)
            && keys[0] != [0u8; 20];
        ok.then_some(Roots { keys, threshold })
    }
    pub fn to_json(&self) -> Json {
        let keys = self.keys.iter().map(|k| Json::Str(hex(k))).collect();
        Json::Obj([("keys".to_string(), Json::Arr(keys)), ("threshold".to_string(), Json::Int(self.threshold))].into())
    }
    /// The root-set hash `keccak(cjson(roots))`.
    pub fn hash(&self) -> [u8; 32] {
        keccak256(&cjson(&self.to_json()).expect("a root set is canonical"))
    }
    pub fn key_set(&self) -> BTreeSet<[u8; 20]> {
        self.keys.iter().copied().collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    Trusted,
    Federated,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observer {
    pub id: String,
    pub operator: String,
    pub label: String,
    pub tier: Tier,
    /// `[active]` or `[active, standby]`.
    pub keys: Vec<[u8; 20]>,
    pub endpoints: Vec<String>,
    pub active_from: u64,
    pub not_after: u64,
    pub revoked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    pub interval_sec: u64,
    pub jitter_sec: u64,
    pub fresh_sec: u64,
    pub observers_per_checkin: u64,
    pub majority_at: u64,
    pub retry_cap_sec: u64,
    pub config_fetch_sec: u64,
    pub federated_in_draw: bool,
}

/// A configuration body that passed the structural checks (§8.4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub chain_id: u64,
    pub genesis_hash: [u8; 32],
    pub root_epoch: u64,
    pub sequence: u64,
    pub issued_at: u64,
    pub not_after: u64,
    pub roots: Roots,
    /// The rotation statements as signed (compared whole by the beacon's rule 1).
    pub rotation: Vec<Json>,
    pub policy: Policy,
    pub geoip_min_release: String,
    pub config_urls: Vec<String>,
    pub observers: Vec<Observer>,
    /// `(id, url)`.
    pub aggregators: Vec<(String, String)>,
}

impl Config {
    /// Every observer key the configuration lists, revoked entries included.
    pub fn listed_keys(&self) -> BTreeSet<[u8; 20]> {
        self.observers.iter().flat_map(|o| o.keys.iter().copied()).collect()
    }
    /// Endpoints that are IP literals, which a signed file can carry onto the permanent public beacon (§8.9).
    pub fn ip_literal_endpoints(&self) -> Vec<&str> {
        let ip = |e: &&String| matches!(parse_endpoint(e), Ok(Endpoint::Ip(..)));
        self.observers.iter().flat_map(|o| o.endpoints.iter().filter(ip)).map(|e| e.as_str()).collect()
    }
}

/// Where a document came from: only the beacon applies the non-expansion rules (§8.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    CheckIn,
    Https,
    Import,
    Beacon,
}

/// A set of revoked keys (the store keeps each key with its epoch; tests use a plain set).
pub trait RevokedSet {
    fn contains_key(&self, key: &[u8; 20]) -> bool;
}
impl RevokedSet for BTreeSet<[u8; 20]> {
    fn contains_key(&self, key: &[u8; 20]) -> bool {
        self.contains(key)
    }
}
impl<V> RevokedSet for std::collections::BTreeMap<[u8; 20], V> {
    fn contains_key(&self, key: &[u8; 20]) -> bool {
        std::collections::BTreeMap::contains_key(self, key)
    }
}

/// What acceptance needs from the adopted state (VA-SPEC §8.5, §8.6).
#[derive(Clone, Copy)]
pub struct Context<'a> {
    pub chain_id: u64,
    pub genesis_hash: [u8; 32],
    /// The adopted root epoch.
    pub root_epoch: u64,
    /// The adopted root set (the compiled one, or the last one reached by rotation).
    pub roots: &'a Roots,
    /// The highest adopted sequence (0 before any adoption in this epoch).
    pub stored_sequence: u64,
    pub wall_clock: u64,
    /// The timestamp of the synced head: `now = max(wall clock, head time)`.
    pub head_time: u64,
    pub revoked: &'a dyn RevokedSet,
    pub channel: Channel,
    /// The beacon's baseline: the adopted configuration of this epoch, else the release's compiled default (even
    /// expired), else none.
    pub baseline: Option<&'a Config>,
    /// Revocation only: the keys the adopted configuration lists, and the unlisted keys already revoked under this
    /// root epoch.
    pub listed: &'a BTreeSet<[u8; 20]>,
    pub unlisted_in_epoch: usize,
}

impl Context<'_> {
    pub fn now(&self) -> u64 {
        self.wall_clock.max(self.head_time)
    }
}

/// An accepted configuration and the values the vectors pin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Accepted {
    pub config: Config,
    pub body: Vec<u8>,
    pub body_hash: [u8; 32],
    /// The resulting root set R and its hash.
    pub roots: Roots,
    pub root_set_hash: [u8; 32],
    /// Observer ids eligible at `now` (§8.8).
    pub eligible: Vec<String>,
}

/// A verified revocation notice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Revocation {
    pub key: [u8; 20],
    pub root_epoch: u64,
    pub already_revoked: bool,
    /// The adopted configuration lists the key (always accepted, outside the per-epoch bound).
    pub listed: bool,
}

// ---------------------------------------------------------------------------------------------------------------
// Field grammar.
// ---------------------------------------------------------------------------------------------------------------

pub fn id_ok(v: &str) -> bool {
    (1..=32).contains(&v.len())
        && v.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        && !v.starts_with('-')
        && !v.ends_with('-')
}

fn text_ok(v: &str) -> bool {
    (1..=64).contains(&v.chars().count())
}

/// `YYYY-MM` (2020–2099) as a month index, or None.
pub fn month_index(text: &str) -> Option<u64> {
    let b = text.as_bytes();
    if b.len() != 7 || b[4] != b'-' || !b[..4].iter().chain(&b[5..]).all(u8::is_ascii_digit) {
        return None;
    }
    let y: u64 = text[..4].parse().ok()?;
    let m: u64 = text[5..].parse().ok()?;
    ((2020..=2099).contains(&y) && (1..=12).contains(&m)).then_some(y * 12 + m - 1)
}

fn label_ok(lab: &str) -> bool {
    (1..=63).contains(&lab.len())
        && lab.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        && !lab.starts_with('-')
        && !lab.ends_with('-')
        && !lab.starts_with("xn--")
}

/// Lowercase LDH labels, at least two, the last starting with a letter, at most 253 characters (§8.9).
pub fn hostname_ok(h: &str) -> bool {
    let labels: Vec<&str> = h.split('.').collect();
    h.len() <= 253
        && labels.len() >= 2
        && labels.iter().all(|l| label_ok(l))
        && labels.last().and_then(|l| l.bytes().next()).is_some_and(|c| c.is_ascii_lowercase())
}

/// `v4`, `nat64`, `v6` (accepted) or the refusal reason, for one resolver answer or IP literal, built on
/// `net::group_of` (§8.9).
pub fn answer_class(ip: IpAddr) -> &'static str {
    use crate::net::group_of;
    match ip {
        IpAddr::V4(a) => {
            if group_of(IpAddr::V4(a)).is_some() {
                "v4"
            } else {
                "v4-not-public"
            }
        }
        IpAddr::V6(a) => {
            let (o, sg) = (a.octets(), a.segments());
            if sg[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                let v4 = Ipv4Addr::new(o[12], o[13], o[14], o[15]);
                return if group_of(IpAddr::V4(v4)).is_some() { "nat64" } else { "nat64-not-public" };
            }
            if sg[0] & 0xe000 != 0x2000 {
                return "v6-not-2000::/3";
            }
            if sg[0] == 0x2002 {
                return "v6-6to4";
            }
            if sg[0] == 0x2001 && sg[1] == 0 {
                return "v6-teredo";
            }
            if group_of(IpAddr::V6(a)).is_some() {
                "v6"
            } else {
                "v6-not-global"
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Endpoint {
    Host(String, u16),
    Ip(IpAddr, u16),
}

fn port(p: &str) -> Result<u16, Refused> {
    let ok = !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit()) && !p.starts_with('0') && p.len() <= 5;
    match p.parse::<u32>() {
        Ok(v) if ok && (1..=65535).contains(&v) => Ok(v as u16),
        _ => Err(Refused::with("endpoint", "port")),
    }
}

/// `hostname:port`, `IPv4:port` or `[IPv6]:port` (§8.9); every fault is `endpoint`.
pub fn parse_endpoint(e: &str) -> Result<Endpoint, Refused> {
    if !(3..=260).contains(&e.chars().count()) {
        return Err(Refused::with("endpoint", "length"));
    }
    if let Some(rest) = e.strip_prefix('[') {
        let close = rest.find(']').ok_or_else(|| Refused::with("endpoint", "brackets"))?;
        let (text, after) = (&rest[..close], &rest[close + 1..]);
        let p = after.strip_prefix(':').ok_or_else(|| Refused::with("endpoint", "brackets"))?;
        let p = port(p)?;
        if text.contains('%') {
            return Err(Refused::with("endpoint", "zone id"));
        }
        let ip: Ipv6Addr = text.parse().map_err(|_| Refused::with("endpoint", "IPv6 literal"))?;
        if ip.to_string() != text || answer_class(IpAddr::V6(ip)) != "v6" {
            return Err(Refused::with("endpoint", "IPv6 literal not canonical or not native global unicast"));
        }
        return Ok(Endpoint::Ip(IpAddr::V6(ip), p));
    }
    let (host, p) = e.rsplit_once(':').ok_or_else(|| Refused::with("endpoint", "no port"))?;
    let p = port(p)?;
    let last = host.rsplit('.').next().unwrap_or("");
    if last.bytes().next().is_some_and(|c| c.is_ascii_digit()) {
        let ip: Ipv4Addr = host.parse().map_err(|_| Refused::with("endpoint", "IPv4 literal"))?;
        if ip.to_string() != host || answer_class(IpAddr::V4(ip)) != "v4" {
            return Err(Refused::with("endpoint", "IPv4 literal not canonical or not public"));
        }
        return Ok(Endpoint::Ip(IpAddr::V4(ip), p));
    }
    if !hostname_ok(host) {
        return Err(Refused::with("endpoint", "hostname"));
    }
    Ok(Endpoint::Host(host.to_string(), p))
}

/// `https://host[/path]`: an endpoint hostname, path characters `A–Z a–z 0–9 . _ ~ / -`, no `//`, at most 200
/// characters (§8.4).
pub fn url_ok(u: &str) -> bool {
    let Some(rest) = u.strip_prefix("https://") else { return false };
    if u.chars().count() > 200 {
        return false;
    }
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    hostname_ok(host)
        && path.bytes().all(|c| c.is_ascii_alphanumeric() || b"._~/-".contains(&c))
        && !path.contains("//")
}

// ---------------------------------------------------------------------------------------------------------------
// Configuration structure (§8.4, steps 2 and 4 of §8.5).
// ---------------------------------------------------------------------------------------------------------------

fn check_config_fields(b: &Json) -> Result<(), Refused> {
    if b.get("schema").and_then(Json::str) != Some(SCHEMA_CONFIG) {
        return Err(Refused::new("schema"));
    }
    if !b.has_exactly(&CONFIG_KEYS) {
        return Err(Refused::with("fields", "top-level keys"));
    }
    let int = |k: &str| b.get(k).and_then(Json::int).is_some();
    let ok = int("chainId")
        && b.get("genesisHash").and_then(hex_of::<32>).is_some()
        && int("rootEpoch")
        && int("sequence")
        && int("issuedAt")
        && int("notAfter")
        && b.get("rotation").and_then(Json::arr).is_some()
        && b.get("configUrls").and_then(Json::arr).is_some()
        && b.get("aggregators").and_then(Json::arr).is_some()
        && b.get("geoip").and_then(Json::obj).is_some();
    if !ok {
        return Err(Refused::with("fields", "types"));
    }
    Ok(())
}

fn check_policy(p: &Json) -> Result<Policy, Refused> {
    if !p.has_exactly(&POLICY_KEYS) {
        return Err(Refused::with("fields", "policy keys"));
    }
    let int = |k: &str| p.get(k).and_then(Json::int);
    let (Some(i), Some(j), Some(fresh), Some(per), Some(maj), Some(retry), Some(fetch), Some(fed)) = (
        int("intervalSec"),
        int("jitterSec"),
        int("freshSec"),
        int("observersPerCheckin"),
        int("majorityAt"),
        int("retryCapSec"),
        int("configFetchSec"),
        p.get("federatedInDraw").and_then(Json::bool),
    ) else {
        return Err(Refused::with("fields", "policy types"));
    };
    let ok = (300..=3600).contains(&i)
        && j <= i / 4
        && i <= fresh
        && fresh <= 3 * i + j
        && (1..=2).contains(&per)
        && (3..=64).contains(&maj)
        && (30..=RETRY_CAP).contains(&retry)
        && (21_600..=604_800).contains(&fetch);
    if !ok {
        return Err(Refused::new("policy"));
    }
    Ok(Policy {
        interval_sec: i,
        jitter_sec: j,
        fresh_sec: fresh,
        observers_per_checkin: per,
        majority_at: maj,
        retry_cap_sec: retry,
        config_fetch_sec: fetch,
        federated_in_draw: fed,
    })
}

fn check_observer_entry(o: &Json) -> Option<Observer> {
    let s = |k: &str| o.get(k).and_then(Json::str);
    let (id, operator, label) = (s("id")?, s("operator")?, s("label")?);
    let tier = match s("tier")? {
        "trusted" => Tier::Trusted,
        "federated" => Tier::Federated,
        _ => return None,
    };
    let keys = o.get("keys")?.arr()?;
    if !(1..=2).contains(&keys.len()) {
        return None;
    }
    let keys = keys.iter().map(hex_of::<20>).collect::<Option<Vec<_>>>()?;
    let eps = o.get("endpoints")?.arr()?;
    if !(1..=4).contains(&eps.len()) {
        return None;
    }
    let endpoints = eps.iter().map(|e| e.str().map(str::to_string)).collect::<Option<Vec<_>>>()?;
    let (active_from, not_after) = (o.get("activeFrom")?.int()?, o.get("notAfter")?.int()?);
    let revoked = o.get("revoked")?.bool()?;
    let unique_keys = keys.iter().collect::<BTreeSet<_>>().len() == keys.len();
    let unique_eps = endpoints.iter().collect::<BTreeSet<_>>().len() == endpoints.len();
    let ok = id_ok(id) && text_ok(operator) && text_ok(label) && unique_keys && unique_eps && active_from < not_after;
    ok.then(|| Observer {
        id: id.to_string(),
        operator: operator.to_string(),
        label: label.to_string(),
        tier,
        keys,
        endpoints,
        active_from,
        not_after,
        revoked,
    })
}

fn check_observers(obs: &Json, root_keys: &BTreeSet<[u8; 20]>) -> Result<Vec<Observer>, Refused> {
    let list = match obs.arr() {
        Some(l) if (1..=MAX_OBSERVERS).contains(&l.len()) => l,
        _ => return Err(Refused::with("observers", "count")),
    };
    let (mut ids, mut keys, mut out) = (BTreeSet::new(), BTreeSet::new(), Vec::with_capacity(list.len()));
    for o in list {
        if !o.has_exactly(&OBSERVER_KEYS) {
            return Err(Refused::with("fields", "observer keys"));
        }
        let entry = check_observer_entry(o).ok_or_else(|| Refused::with("observers", "entry"))?;
        if ids.contains(&entry.id) || entry.keys.iter().any(|k| keys.contains(k) || root_keys.contains(k)) {
            return Err(Refused::with("observers", "duplicate id or key, or a root key"));
        }
        ids.insert(entry.id.clone());
        keys.extend(entry.keys.iter().copied());
        for e in &entry.endpoints {
            parse_endpoint(e)?;
        }
        out.push(entry);
    }
    Ok(out)
}

/// The structural checks of a configuration body, in the normative order (steps 2 and 4 of §8.5; step 3, the
/// network and epoch, is the caller's). Also used for a compiled default and a stored adopted body.
pub fn check_structure(b: &Json) -> Result<Config, Refused> {
    check_config_fields(b)?;
    structure(b)
}

fn structure(b: &Json) -> Result<Config, Refused> {
    let field = |k: &str| b.get(k).expect("key set checked");
    let roots = Roots::from_json(field("roots")).ok_or_else(|| Refused::new("roots-format"))?;
    let (root_epoch, sequence) = (field("rootEpoch").int().unwrap(), field("sequence").int().unwrap());
    if root_epoch < 1 || sequence < 1 {
        return Err(Refused::with("fields", "epoch or sequence zero"));
    }
    let policy = check_policy(field("policy"))?;
    let observers = check_observers(field("observers"), &roots.key_set())?;
    let urls = field("configUrls").arr().unwrap();
    let config_urls = urls.iter().map(|u| u.str().filter(|u| url_ok(u)).map(str::to_string)).collect::<Option<Vec<_>>>();
    let config_urls = match config_urls {
        Some(u) if (1..=4).contains(&u.len()) && u.iter().collect::<BTreeSet<_>>().len() == u.len() => u,
        _ => return Err(Refused::new("url")),
    };
    let g = field("geoip");
    let min_release = match g.get("minRelease").and_then(Json::str) {
        Some(m) if g.has_exactly(&["minRelease"]) && month_index(m).is_some() => m.to_string(),
        _ => return Err(Refused::new("geoip")),
    };
    let ag = field("aggregators").arr().unwrap();
    let aggregators = ag
        .iter()
        .map(|a| match (a.has_exactly(&["id", "url"]), a.get("id").and_then(Json::str), a.get("url").and_then(Json::str)) {
            (true, Some(id), Some(url)) if id_ok(id) && url_ok(url) => Some((id.to_string(), url.to_string())),
            _ => None,
        })
        .collect::<Option<Vec<_>>>();
    let aggregators = match aggregators {
        Some(a) if a.len() <= 8 && a.iter().map(|x| &x.0).collect::<BTreeSet<_>>().len() == a.len() => a,
        _ => return Err(Refused::new("aggregators")),
    };
    let rotation = field("rotation").arr().unwrap();
    if rotation.len() > MAX_ROTATION {
        return Err(Refused::with("rotation", "too many statements"));
    }
    Ok(Config {
        chain_id: field("chainId").int().unwrap(),
        genesis_hash: hex_of::<32>(field("genesisHash")).unwrap(),
        root_epoch,
        sequence,
        issued_at: field("issuedAt").int().unwrap(),
        not_after: field("notAfter").int().unwrap(),
        roots,
        rotation: rotation.clone(),
        policy,
        geoip_min_release: min_release,
        config_urls,
        observers,
        aggregators,
    })
}

/// A configuration body's structure from its canonical bytes (`body-canonical` and the codes of
/// [`check_structure`]); no network, time or signature check.
pub fn parse_body(body: &[u8]) -> Result<Config, Refused> {
    check_structure(&parse_canonical(body, "body-canonical")?)
}

// ---------------------------------------------------------------------------------------------------------------
// Signatures and the rotation walk (steps 6 and 7 of §8.5).
// ---------------------------------------------------------------------------------------------------------------

/// Entries sorted strictly by root, at least one, no more than the keys of the set, every root in it.
fn check_sig_entries(sigs: &[SigEntry], allowed: &BTreeSet<[u8; 20]>) -> Result<(), Refused> {
    let ok = !sigs.is_empty()
        && sigs.windows(2).all(|w| w[0].0 < w[1].0)
        && sigs.len() <= allowed.len()
        && sigs.iter().all(|(r, _)| allowed.contains(r));
    if !ok {
        return Err(Refused::new("sig-entries"));
    }
    Ok(())
}

/// The roots of entries that all verify (shape, range and recovery as `hashes::recover_address`); one bad entry
/// refuses the document.
fn count_valid(digest: &[u8; 32], sigs: &[SigEntry]) -> Result<BTreeSet<[u8; 20]>, Refused> {
    for (root, sig) in sigs {
        match hashes::recover_address(digest, sig) {
            Ok(who) if who == *root => {}
            Ok(_) => return Err(Refused::with("sig-invalid", "recovered another address")),
            Err(fault) => return Err(Refused::with("sig-invalid", format!("{fault:?}"))),
        }
    }
    Ok(sigs.iter().map(|(r, _)| *r).collect())
}

/// One parsed rotation statement.
struct Statement {
    old_hash: [u8; 32],
    new_roots: Roots,
}

/// Revision 4 §6.3, VA-SPEC §8.5 step 6: from the adopted set, along the statements that follow it, to the
/// resulting set. Every statement's fields and values are checked, walked or not.
pub fn walk_rotation(stmts: &[Json], adopted: &Roots, ctx: &Context) -> Result<Roots, Refused> {
    let parsed = parse_statements(stmts, ctx)?;
    let h = adopted.hash();
    let start = if let Some(k) = parsed.iter().rposition(|p| p.new_roots.hash() == h) {
        k + 1
    } else if parsed.first().is_some_and(|p| p.old_hash == h) {
        0
    } else if parsed.is_empty() {
        return Ok(adopted.clone());
    } else {
        return Err(Refused::with("rotation", "adopted root set not on the chain"));
    };
    walk_parsed(stmts, &parsed, start, adopted)
}

/// The walk of `stmts` from statement `start` on, beginning at the set `from`, every statement walked (no shortcut
/// past later statements): the store's known-chain rule walks a configuration's statements after the release's
/// prefix from the release's end set this way.
pub fn walk_rotation_from(stmts: &[Json], start: usize, from: &Roots, ctx: &Context) -> Result<Roots, Refused> {
    let parsed = parse_statements(stmts, ctx)?;
    if start > parsed.len() {
        return Err(Refused::with("rotation", "start beyond the chain"));
    }
    walk_parsed(stmts, &parsed, start, from)
}

/// Every statement's fields and values, checked whether it is walked or not.
fn parse_statements(stmts: &[Json], ctx: &Context) -> Result<Vec<Statement>, Refused> {
    let genesis = Json::Str(hex(&ctx.genesis_hash));
    let mut parsed = Vec::with_capacity(stmts.len());
    for (k, st) in stmts.iter().enumerate() {
        if !st.has_exactly(&["signatures", "statement"]) || st.get("signatures").and_then(Json::arr).is_none() {
            return Err(Refused::with("rotation", "statement shape"));
        }
        let s = st.get("statement").unwrap();
        if s.get("schema").and_then(Json::str) != Some(SCHEMA_ROTATION) || !s.has_exactly(&ROTATION_KEYS) {
            return Err(Refused::with("rotation", "statement fields"));
        }
        let ints = (s.get("index").and_then(Json::int), s.get("chainId").and_then(Json::int), s.get("rootEpoch").and_then(Json::int));
        let values = match (ints, s.get("oldRootSetHash").and_then(hex_of::<32>), s.get("newRoots").and_then(Roots::from_json)) {
            ((Some(index), Some(chain), Some(epoch)), Some(old_hash), Some(new_roots))
                if index == k as u64 + 1
                    && chain == ctx.chain_id
                    && s.get("genesisHash") == Some(&genesis)
                    && epoch == ctx.root_epoch =>
            {
                Some(Statement { old_hash, new_roots })
            }
            _ => None,
        };
        parsed.push(values.ok_or_else(|| Refused::with("rotation", "statement values"))?);
    }
    Ok(parsed)
}

/// Walks `stmts[start..]` from `from`: each statement's old set must be the current one, signed by both thresholds.
fn walk_parsed(stmts: &[Json], parsed: &[Statement], start: usize, from: &Roots) -> Result<Roots, Refused> {
    let mut cur = from.clone();
    for (st, p) in stmts[start..].iter().zip(&parsed[start..]) {
        if p.old_hash != cur.hash() {
            return Err(Refused::with("rotation", "old set hash"));
        }
        let mut sigs = Vec::new();
        for e in st.get("signatures").and_then(Json::arr).unwrap() {
            match (e.has_exactly(&["root", "sig"]), e.get("root").and_then(hex_of::<20>), e.get("sig").and_then(hex_of::<65>)) {
                (true, Some(r), Some(s)) => sigs.push((r, s)),
                _ => return Err(Refused::with("rotation", "signature entry")),
            }
        }
        let new = &p.new_roots;
        let both: BTreeSet<[u8; 20]> = cur.keys.iter().chain(&new.keys).copied().collect();
        let statement = cjson(st.get("statement").unwrap()).map_err(|d| Refused::with("rotation", d))?;
        let valid = check_sig_entries(&sigs, &both)
            .and_then(|_| count_valid(&digest(TAG_CONFIG, &statement), &sigs))
            .map_err(|e| Refused::with("rotation", e.code))?;
        let count = |set: &Roots| set.keys.iter().filter(|k| valid.contains(*k)).count() as u64;
        if count(&cur) < cur.threshold || count(new) < new.threshold {
            return Err(Refused::with("rotation", "threshold of the old or new set"));
        }
        cur = new.clone();
    }
    Ok(cur)
}

/// Where the walk of `stmts` from `adopted` starts (VA-SPEC §8.5 step 6): after the last statement whose new set is
/// `adopted`, else at the first statement when its old set is `adopted`; Some(0) for an empty chain; None when
/// `adopted` is not on a non-empty chain.
pub fn rotation_start(stmts: &[Json], adopted: &Roots) -> Option<usize> {
    let h = adopted.hash();
    let field = |st: &Json, k: &str| st.get("statement").and_then(|s| s.get(k)).cloned();
    if let Some(k) = stmts.iter().rposition(|st| field(st, "newRoots").as_ref().and_then(Roots::from_json).is_some_and(|r| r.hash() == h)) {
        return Some(k + 1);
    }
    if stmts.is_empty() {
        return Some(0);
    }
    (field(&stmts[0], "oldRootSetHash").as_ref().and_then(hex_of::<32>) == Some(h)).then_some(0)
}

// ---------------------------------------------------------------------------------------------------------------
// Acceptance (§8.5, §8.6) and eligibility (§8.8).
// ---------------------------------------------------------------------------------------------------------------

/// The acceptance rules of VA-SPEC §8.5, in their normative order; the first failure refuses with its code.
pub fn verify_config(doc: &[u8], ctx: &Context) -> Result<Accepted, Refused> {
    let (body, sigs) = parse_envelope(doc)?;
    let b = parse_canonical(&body, "body-canonical")?;
    check_config_fields(&b)?;
    if b.get("chainId").and_then(Json::int) != Some(ctx.chain_id) {
        return Err(Refused::new("chain"));
    }
    if b.get("genesisHash").and_then(hex_of::<32>) != Some(ctx.genesis_hash) {
        return Err(Refused::new("genesis"));
    }
    if b.get("rootEpoch").and_then(Json::int) != Some(ctx.root_epoch) {
        return Err(Refused::new("epoch"));
    }
    let c = structure(&b)?;
    if c.sequence <= ctx.stored_sequence {
        return Err(Refused::new("sequence-old"));
    }
    if c.sequence > ctx.stored_sequence.saturating_add(MAX_SEQUENCE_JUMP) {
        return Err(Refused::new("sequence-jump"));
    }
    let now = ctx.now();
    if c.issued_at >= c.not_after {
        return Err(Refused::new("time-order"));
    }
    if c.issued_at > now.saturating_add(MAX_ISSUED_AHEAD) {
        return Err(Refused::new("issued-future"));
    }
    if c.not_after <= now {
        return Err(Refused::new("expired"));
    }
    if c.not_after - c.issued_at > MAX_VALIDITY {
        return Err(Refused::new("validity"));
    }
    let roots = walk_rotation(&c.rotation, ctx.roots, ctx)?;
    if c.roots != roots {
        return Err(Refused::new("roots-mismatch"));
    }
    check_sig_entries(&sigs, &roots.key_set())?;
    let valid = count_valid(&digest(TAG_CONFIG, &body), &sigs)?;
    if (valid.len() as u64) < roots.threshold {
        return Err(Refused::new("threshold"));
    }
    if ctx.channel == Channel::Beacon {
        let adopted = ctx
            .baseline
            .ok_or_else(|| Refused::with("beacon-new-key", "no baseline: nothing adopted and no compiled default"))?;
        check_non_expanding(&c, adopted, &roots, ctx.roots)?;
    }
    let eligible = eligible_ids(&c, now, ctx.revoked);
    let root_set_hash = roots.hash();
    Ok(Accepted { body_hash: keccak256(&body), body, config: c, roots, root_set_hash, eligible })
}

/// Revision 5 §2.2 as VA-SPEC §8.7 makes it precise: what a beacon configuration may change. Each rule refuses one
/// way of widening trust or exposure.
pub fn check_non_expanding(b: &Config, adopted: &Config, roots: &Roots, adopted_roots: &Roots) -> Result<(), Refused> {
    if roots != adopted_roots || b.rotation != adopted.rotation {
        return Err(Refused::new("beacon-rotation"));
    }
    for o in &b.observers {
        let Some(a) = adopted.observers.iter().find(|a| a.id == o.id && o.keys.iter().all(|k| a.keys.contains(k))) else {
            return Err(Refused::new("beacon-new-key"));
        };
        if a.revoked && !o.revoked {
            return Err(Refused::new("beacon-unrevoke"));
        }
        if o.active_from < a.active_from {
            return Err(Refused::new("beacon-activate"));
        }
        if !o.endpoints.iter().all(|e| a.endpoints.contains(e)) {
            return Err(Refused::new("beacon-endpoint"));
        }
        if o.tier == Tier::Trusted && a.tier != Tier::Trusted {
            return Err(Refused::new("beacon-tier"));
        }
        if (&o.operator, &o.label) != (&a.operator, &a.label) {
            return Err(Refused::new("beacon-display"));
        }
    }
    if b.policy.federated_in_draw && !adopted.policy.federated_in_draw {
        return Err(Refused::new("beacon-federated"));
    }
    if !b.config_urls.iter().all(|u| adopted.config_urls.contains(u)) {
        return Err(Refused::new("beacon-url"));
    }
    if !b.aggregators.iter().all(|a| adopted.aggregators.contains(a)) {
        return Err(Refused::new("beacon-aggregator"));
    }
    if month_index(&b.geoip_min_release) < month_index(&adopted.geoip_min_release) {
        return Err(Refused::new("beacon-geoip"));
    }
    Ok(())
}

/// Observers a client may use at `now` (revision 4 §7.1, VA-SPEC §8.8): the entry not revoked, its active key not
/// in the revoked set, `activeFrom ≤ now < notAfter`, and trusted unless `federatedInDraw`.
pub fn eligible_ids(b: &Config, now: u64, revoked: &dyn RevokedSet) -> Vec<String> {
    b.observers
        .iter()
        .filter(|o| !o.revoked && !revoked.contains_key(&o.keys[0]) && o.active_from <= now && now < o.not_after)
        .filter(|o| o.tier == Tier::Trusted || b.policy.federated_in_draw)
        .map(|o| o.id.clone())
        .collect()
}

/// The fields of a revocation notice body (schema already checked).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoticeFields {
    pub chain_id: u64,
    pub genesis_hash: [u8; 32],
    pub root_epoch: u64,
    pub root_set_hash: [u8; 32],
    pub key: [u8; 20],
}

/// The key set and types of a revocation notice body, or None.
pub fn revocation_fields(b: &Json) -> Option<NoticeFields> {
    if !b.has_exactly(&REVOCATION_KEYS) {
        return None;
    }
    Some(NoticeFields {
        chain_id: b.get("chainId")?.int()?,
        genesis_hash: hex_of::<32>(b.get("genesisHash")?)?,
        root_epoch: b.get("rootEpoch")?.int()?,
        root_set_hash: hex_of::<32>(b.get("rootSetHash")?)?,
        key: hex_of::<20>(b.get("key")?)?,
    })
}

/// The fields of a rotation statement (`schema` included), as the walk checks them before any signature.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RotationFields {
    pub index: u64,
    pub chain_id: u64,
    pub genesis_hash: [u8; 32],
    pub root_epoch: u64,
    pub old_root_set_hash: [u8; 32],
    pub new_roots: Roots,
}

/// The key set, schema and types of a rotation statement (the `statement` object), or None.
pub fn rotation_fields(s: &Json) -> Option<RotationFields> {
    if s.get("schema").and_then(Json::str) != Some(SCHEMA_ROTATION) || !s.has_exactly(&ROTATION_KEYS) {
        return None;
    }
    Some(RotationFields {
        index: s.get("index")?.int()?,
        chain_id: s.get("chainId")?.int()?,
        genesis_hash: hex_of::<32>(s.get("genesisHash")?)?,
        root_epoch: s.get("rootEpoch")?.int()?,
        old_root_set_hash: hex_of::<32>(s.get("oldRootSetHash")?)?,
        new_roots: Roots::from_json(s.get("newRoots")?)?,
    })
}

/// Verifies `sigs` over `digest`: every entry's root in `allowed`, sorted and unique, and every signature valid;
/// returns the signing roots (`sig-entries`, `sig-invalid`).
pub fn verify_entries(digest: &[u8; 32], sigs: &[SigEntry], allowed: &BTreeSet<[u8; 20]>) -> Result<BTreeSet<[u8; 20]>, Refused> {
    check_sig_entries(sigs, allowed)?;
    count_valid(digest, sigs)
}

/// The acceptance rules of VA-SPEC §8.6, in their normative order.
pub fn verify_revocation(doc: &[u8], ctx: &Context) -> Result<Revocation, Refused> {
    let (body, sigs) = parse_envelope(doc)?;
    let b = parse_canonical(&body, "body-canonical")?;
    if b.get("schema").and_then(Json::str) != Some(SCHEMA_REVOCATION) {
        return Err(Refused::new("schema"));
    }
    let NoticeFields { chain_id: chain, genesis_hash: genesis, root_epoch: epoch, root_set_hash: set_hash, key } =
        revocation_fields(&b).ok_or_else(|| Refused::new("fields"))?;
    if chain != ctx.chain_id {
        return Err(Refused::new("chain"));
    }
    if genesis != ctx.genesis_hash {
        return Err(Refused::new("genesis"));
    }
    if epoch != ctx.root_epoch {
        return Err(Refused::new("epoch"));
    }
    if set_hash != ctx.roots.hash() {
        return Err(Refused::new("root-set"));
    }
    check_sig_entries(&sigs, &ctx.roots.key_set())?;
    let valid = count_valid(&digest(TAG_REVOCATION, &body), &sigs)?;
    if (valid.len() as u64) < ctx.roots.threshold {
        return Err(Refused::new("threshold"));
    }
    let already_revoked = ctx.revoked.contains_key(&key);
    let listed = ctx.listed.contains(&key);
    if !already_revoked && !listed && ctx.unlisted_in_epoch >= REVOKED_UNLISTED_MAX {
        return Err(Refused::new("revoked-full"));
    }
    Ok(Revocation { key, root_epoch: epoch, already_revoked, listed })
}

/// A configuration adopted earlier, read back from the store: canonical form, structure, network, epoch, sequence,
/// the stored root set and its threshold of valid signatures. The time rules and the rotation walk applied when it
/// was adopted are not repeated (its root set is the walk's result, and it may have expired since).
pub fn verify_stored(doc: &[u8], chain_id: u64, genesis_hash: &[u8; 32], root_epoch: u64, sequence: u64, roots: &Roots) -> Result<Config, Refused> {
    let (body, sigs) = parse_envelope(doc)?;
    let c = parse_body(&body)?;
    if c.chain_id != chain_id || c.genesis_hash != *genesis_hash || c.root_epoch != root_epoch || c.sequence != sequence {
        return Err(Refused::with("state", "the adopted configuration does not match the stored network, epoch or sequence"));
    }
    if c.roots != *roots {
        return Err(Refused::new("roots-mismatch"));
    }
    check_sig_entries(&sigs, &roots.key_set())?;
    if (count_valid(&digest(TAG_CONFIG, &body), &sigs)?.len() as u64) < roots.threshold {
        return Err(Refused::new("threshold"));
    }
    Ok(c)
}

// ---------------------------------------------------------------------------------------------------------------
// The chain beacon (§8.7): decoding and the reader's pre-filter. The walk itself is B3's.
// ---------------------------------------------------------------------------------------------------------------

/// `(kind, document)` of a transaction to the beacon address. Codes: `beacon-to`, `beacon-prefix`, `beacon-kind`,
/// `size`. The sender, value and receipt status grant nothing and are not inputs.
pub fn decode_beacon<'a>(to: &[u8], calldata: &'a [u8]) -> Result<(u8, &'a [u8]), Refused> {
    if to != beacon_address() {
        return Err(Refused::new("beacon-to"));
    }
    if !calldata.starts_with(BEACON_PREFIX) || calldata.len() < BEACON_PREFIX.len() + 2 {
        return Err(Refused::new("beacon-prefix"));
    }
    let kind = calldata[BEACON_PREFIX.len()];
    if kind != KIND_CONFIG && kind != KIND_REVOCATION {
        return Err(Refused::new("beacon-kind"));
    }
    let doc = &calldata[BEACON_PREFIX.len() + 1..];
    if doc.len() > json::MAX_DOCUMENT {
        return Err(Refused::new("size"));
    }
    Ok((kind, doc))
}

/// Revision 5 §2.3, VA-SPEC §8.7: what the reader skips before recovering any signature, in this order: `epoch`,
/// `sequence`, `revoked`, `roots`. A document that does not parse is not skipped (None): full verification refuses
/// it with its code.
pub fn beacon_prefilter(kind: u8, doc: &[u8], ctx: &Context) -> Option<&'static str> {
    let (raw, sigs) = parse_envelope(doc).ok()?;
    let body = parse_canonical(&raw, "body-canonical").ok()?;
    body.obj()?;
    let schema = body.get("schema").and_then(Json::str);
    if kind == KIND_CONFIG && schema == Some(SCHEMA_CONFIG) {
        if body.get("rootEpoch").and_then(Json::int).is_some_and(|e| e != ctx.root_epoch) {
            return Some("epoch");
        }
        let stored = ctx.stored_sequence;
        if body.get("sequence").and_then(Json::int).is_some_and(|s| !(s > stored && s <= stored.saturating_add(MAX_SEQUENCE_JUMP))) {
            return Some("sequence");
        }
    }
    if kind == KIND_REVOCATION
        && schema == Some(SCHEMA_REVOCATION)
        && body.get("key").and_then(hex_of::<20>).is_some_and(|k| ctx.revoked.contains_key(&k))
    {
        return Some("revoked");
    }
    if sigs.iter().any(|(r, _)| !ctx.roots.keys.contains(r)) {
        return Some("roots");
    }
    None
}

/// The outcome of one beacon transaction: skipped by the pre-filter, a verified document, or a refusal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BeaconVerdict {
    Skip(&'static str),
    Config(Box<Accepted>),
    Revocation(Revocation),
}

/// Decoding, pre-filter and full verification of one beacon transaction (`ctx.channel` must be `Beacon`).
pub fn beacon_verdict(to: &[u8], calldata: &[u8], ctx: &Context) -> Result<BeaconVerdict, Refused> {
    debug_assert_eq!(ctx.channel, Channel::Beacon);
    let (kind, doc) = decode_beacon(to, calldata)?;
    if let Some(skip) = beacon_prefilter(kind, doc, ctx) {
        return Ok(BeaconVerdict::Skip(skip));
    }
    if kind == KIND_REVOCATION {
        return verify_revocation(doc, ctx).map(BeaconVerdict::Revocation);
    }
    verify_config(doc, ctx).map(|a| BeaconVerdict::Config(Box::new(a)))
}

/// The calldata of a beacon transaction: `"PoCol beacon v1\n" ‖ kind ‖ document`.
pub fn beacon_calldata(kind: u8, doc: &[u8]) -> Vec<u8> {
    [BEACON_PREFIX, &[kind], doc].concat()
}

/// The intrinsic gas of a call carrying `data` under the chain's Cancun rules: 21,000 + 16 per non-zero byte + 4 per
/// zero byte. A call to an address with no code uses exactly this.
pub fn intrinsic_gas(data: &[u8]) -> u64 {
    21_000 + data.iter().map(|&b| if b == 0 { 4u64 } else { 16 }).sum::<u64>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn month_index_and_url_grammar() {
        assert_eq!(month_index("2026-12"), Some(2026 * 12 + 11));
        for bad in ["2019-12", "2100-01", "2026-13", "2026-00", "2026-1", "2026/12", "２026-12"] {
            assert_eq!(month_index(bad), None, "{bad}");
        }
        assert!(url_ok("https://explorer.pocol.net/a_b~c.d-e/f"));
        let long = format!("https://a.example/{}", "x".repeat(200 - 18));
        assert!(url_ok(&long));
        assert!(!url_ok(&format!("{long}x")));
    }

    #[test]
    fn gas_and_calldata() {
        assert_eq!(intrinsic_gas(&[0, 1]), 21_020);
        assert_eq!(beacon_calldata(KIND_REVOCATION, b"{}"), b"PoCol beacon v1\n\x02{}".to_vec());
    }
}
