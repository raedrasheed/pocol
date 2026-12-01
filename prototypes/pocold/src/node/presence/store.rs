//! The adopted observer-configuration state (VA-SPEC §8.5, §8.6; revision 5 §2.4): the root epoch, the root set
//! reached by rotation, the highest adopted sequence, the adopted signed document and the revoked set, kept together
//! in one file of the engine home and replaced atomically (temporary file, fsync, rename, directory fsync).
//!
//! - **Anti-rollback.** A configuration is adopted only with a higher sequence than the stored one, and only after
//!   the new state is durable; `now = max(wall clock, synced head time)`. A release with a higher compiled root epoch
//!   replaces the roots and resets the sequence to 0 (an attacker who pushed the sequence to its maximum cannot
//!   freeze clients) and keeps the revoked set; a binary with a lower compiled epoch keeps the stored state.
//! - **Revocation is permanent.** A verified notice adds its key with the epoch it was revoked under; nothing removes
//!   it. Unlisted keys are bounded per root epoch ([`REVOKED_UNLISTED_MAX`]). A notice for a key the adopted
//!   configuration (or, before any adoption, the compiled default) lists is always accepted.
//! - **Bounded, never silently weakened.** The whole set is also bounded ([`MAX_REVOKED`]), a limit that only
//!   repeated root compromise can reach. At that limit, unlisted notices are refused with `revoked-full` and new
//!   configurations with `revoked-store-full`, while notices for the keys the adopted configuration lists are still
//!   accepted (at most [`MAX_LISTED_KEYS`] more). No limit ever drops a revoked key or lets a configuration re-admit one.
//! - **Fail-safe reader.** A state file that is oversized, not canonical, inconsistent, for another network, or whose
//!   adopted document no longer verifies is refused with code `state`, never reset or repaired: presence stays off
//!   until the owner restores or removes it.
use super::config::{
    self, beacon_verdict, verify_config, verify_revocation, Accepted, BeaconVerdict, Channel, Config, Context,
    Revocation, Roots, REVOKED_UNLISTED_MAX,
};
use super::json::{self, cjson, hex, hex_of, parse_canonical, Json};
use super::Refused;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// The state file in the engine home.
pub const STATE_FILE: &str = "observers-state.json";
pub const SCHEMA_STATE: &str = "pocol-presence-state-v1";
/// At most 64 observers of at most 2 keys.
pub const MAX_LISTED_KEYS: usize = 2 * config::MAX_OBSERVERS;
/// The whole revoked set: 32 root epochs' worth of unlisted keys. Listed keys beyond it are still accepted, at most
/// [`MAX_LISTED_KEYS`] more, because no configuration is adopted once the set has reached it.
pub const MAX_REVOKED: usize = 32 * REVOKED_UNLISTED_MAX;
/// One revoked entry is at most 93 bytes in the file; the adopted document at most 2 + 2 × 65,536 hex characters.
pub const MAX_STATE_BYTES: usize = 4 << 20;
const STATE_KEYS: [&str; 8] = ["adopted", "chainId", "genesisHash", "revoked", "rootEpoch", "roots", "schema", "sequence"];

/// What a release compiles in: the network, its root epoch and root set, and the signed default configuration.
#[derive(Clone, Debug)]
pub struct Compiled {
    pub chain_id: u64,
    pub genesis_hash: [u8; 32],
    pub root_epoch: u64,
    pub roots: Roots,
    /// The default configuration's body (the beacon's baseline before any adoption, even once expired).
    pub default: Option<Config>,
}

impl Compiled {
    /// The compiled anchors; a default document must verify under them (as at its own issue time).
    pub fn new(chain_id: u64, genesis_hash: [u8; 32], root_epoch: u64, roots: Roots, default_doc: Option<&[u8]>) -> Result<Self, Refused> {
        let default = match default_doc {
            None => None,
            Some(doc) => {
                let (body, _) = json::parse_envelope(doc)?;
                let issued = config::parse_body(&body)?.issued_at;
                let empty = BTreeSet::new();
                let ctx = Context {
                    chain_id,
                    genesis_hash,
                    root_epoch,
                    roots: &roots,
                    stored_sequence: 0,
                    wall_clock: issued,
                    head_time: 0,
                    revoked: &empty,
                    channel: Channel::Import,
                    baseline: None,
                    listed: &empty,
                    unlisted_in_epoch: 0,
                };
                Some(verify_config(doc, &ctx)?.config)
            }
        };
        Ok(Compiled { chain_id, genesis_hash, root_epoch, roots, default })
    }
}

/// One revoked key: the root epoch its notice was accepted under, and whether the adopted configuration listed it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RevokedKey {
    pub epoch: u64,
    pub listed: bool,
}

/// The adopted state. Every change is written durably before it takes effect in memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    path: PathBuf,
    chain_id: u64,
    genesis_hash: [u8; 32],
    root_epoch: u64,
    roots: Roots,
    sequence: u64,
    /// The adopted signed document and its body (always of `root_epoch`).
    adopted: Option<(Vec<u8>, Config)>,
    revoked: BTreeMap<[u8; 20], RevokedKey>,
    /// The compiled default, kept only when it belongs to `root_epoch`.
    default: Option<Config>,
}

impl State {
    /// The state in `home`: a missing file is a fresh state from the compiled anchors (written at the first change);
    /// any other unreadable, oversized or inconsistent file is refused with code `state`.
    pub fn load(home: &Path, compiled: &Compiled) -> Result<State, Refused> {
        let path = home.join(STATE_FILE);
        let raw = match std::fs::File::open(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(State::fresh(path, compiled)),
            Err(e) => return Err(Refused::with("state", format!("cannot open {}: {e}", path.display()))),
            Ok(f) => {
                let mut raw = Vec::new();
                f.take(MAX_STATE_BYTES as u64 + 1)
                    .read_to_end(&mut raw)
                    .map_err(|e| Refused::with("state", format!("cannot read {}: {e}", path.display())))?;
                raw
            }
        };
        if raw.len() > MAX_STATE_BYTES {
            return Err(Refused::with("state", "file too large"));
        }
        let mut s = State::decode(path, &raw)?;
        if s.chain_id != compiled.chain_id || s.genesis_hash != compiled.genesis_hash {
            return Err(Refused::with("state", "the state belongs to another network"));
        }
        if compiled.root_epoch > s.root_epoch {
            // A release with a higher root epoch: its roots, sequence 0, nothing adopted; the revoked set survives.
            s.root_epoch = compiled.root_epoch;
            s.roots = compiled.roots.clone();
            s.sequence = 0;
            s.adopted = None;
        }
        s.default = compiled.default.clone().filter(|d| d.root_epoch == s.root_epoch);
        Ok(s)
    }

    fn fresh(path: PathBuf, c: &Compiled) -> State {
        State {
            path,
            chain_id: c.chain_id,
            genesis_hash: c.genesis_hash,
            root_epoch: c.root_epoch,
            roots: c.roots.clone(),
            sequence: 0,
            adopted: None,
            revoked: BTreeMap::new(),
            default: c.default.clone(),
        }
    }

    fn decode(path: PathBuf, raw: &[u8]) -> Result<State, Refused> {
        let bad = |d: &str| Refused::with("state", d.to_string());
        let v = parse_canonical(raw, "state")?;
        if v.get("schema").and_then(Json::str) != Some(SCHEMA_STATE) || !v.has_exactly(&STATE_KEYS) {
            return Err(bad("schema or keys"));
        }
        let int = |k: &str| v.get(k).and_then(Json::int).ok_or_else(|| bad(k));
        let (chain_id, root_epoch, sequence) = (int("chainId")?, int("rootEpoch")?, int("sequence")?);
        let genesis_hash = v.get("genesisHash").and_then(hex_of::<32>).ok_or_else(|| bad("genesisHash"))?;
        let roots = v.get("roots").and_then(Roots::from_json).ok_or_else(|| bad("roots"))?;
        if root_epoch < 1 {
            return Err(bad("rootEpoch"));
        }
        let mut revoked = BTreeMap::new();
        let list = v.get("revoked").and_then(Json::arr).ok_or_else(|| bad("revoked"))?;
        if list.len() > MAX_REVOKED + MAX_LISTED_KEYS {
            return Err(bad("too many revoked keys"));
        }
        let mut unlisted: BTreeMap<u64, usize> = BTreeMap::new();
        let mut last = None;
        for e in list {
            let (key, epoch, listed) = match (
                e.has_exactly(&["epoch", "key", "listed"]),
                e.get("key").and_then(hex_of::<20>),
                e.get("epoch").and_then(Json::int),
                e.get("listed").and_then(Json::bool),
            ) {
                (true, Some(k), Some(ep), Some(l)) if (1..=root_epoch).contains(&ep) => (k, ep, l),
                _ => return Err(bad("revoked entry")),
            };
            if last.is_some_and(|l| l >= key) {
                return Err(bad("revoked keys not sorted and unique"));
            }
            last = Some(key);
            if !listed {
                let n = unlisted.entry(epoch).or_default();
                *n += 1;
                if *n > REVOKED_UNLISTED_MAX {
                    return Err(bad("unlisted revoked keys over the per-epoch bound"));
                }
            }
            revoked.insert(key, RevokedKey { epoch, listed });
        }
        let adopted_hex = v.get("adopted").and_then(Json::str).ok_or_else(|| bad("adopted"))?;
        let adopted = if adopted_hex.is_empty() {
            None
        } else {
            let doc = unhex(adopted_hex).ok_or_else(|| bad("adopted"))?;
            let c = config::verify_stored(&doc, chain_id, &genesis_hash, root_epoch, sequence, &roots)
                .map_err(|e| Refused::with("state", format!("the adopted configuration no longer verifies: {e}")))?;
            Some((doc, c))
        };
        if adopted.is_none() != (sequence == 0) {
            return Err(bad("sequence without an adopted configuration"));
        }
        Ok(State { path, chain_id, genesis_hash, root_epoch, roots, sequence, adopted, revoked, default: None })
    }

    /// The canonical bytes of the state file.
    pub fn encode(&self) -> Vec<u8> {
        let revoked = self
            .revoked
            .iter()
            .map(|(k, r)| {
                Json::Obj(
                    [
                        ("epoch".to_string(), Json::Int(r.epoch)),
                        ("key".to_string(), Json::Str(hex(k))),
                        ("listed".to_string(), Json::Bool(r.listed)),
                    ]
                    .into(),
                )
            })
            .collect();
        let adopted = self.adopted.as_ref().map(|(d, _)| hex(d)).unwrap_or_default();
        let v = Json::Obj(
            [
                ("adopted".to_string(), Json::Str(adopted)),
                ("chainId".to_string(), Json::Int(self.chain_id)),
                ("genesisHash".to_string(), Json::Str(hex(&self.genesis_hash))),
                ("revoked".to_string(), Json::Arr(revoked)),
                ("rootEpoch".to_string(), Json::Int(self.root_epoch)),
                ("roots".to_string(), self.roots.to_json()),
                ("schema".to_string(), Json::Str(SCHEMA_STATE.into())),
                ("sequence".to_string(), Json::Int(self.sequence)),
            ]
            .into(),
        );
        cjson(&v).expect("the state is canonical")
    }

    /// Writes `next` durably, then makes it the state; on a write failure nothing changes.
    fn commit(&mut self, next: State) -> Result<(), Refused> {
        write_atomic(&self.path, &next.encode()).map_err(|e| Refused::with("store", format!("{}: {e}", self.path.display())))?;
        *self = next;
        Ok(())
    }

    /// The beacon's baseline: the adopted configuration of this epoch, else the compiled default of this epoch.
    pub fn baseline(&self) -> Option<&Config> {
        self.adopted.as_ref().map(|(_, c)| c).or(self.default.as_ref())
    }

    /// Keys the adopted configuration lists (the compiled default's before any adoption).
    pub fn listed_keys(&self) -> BTreeSet<[u8; 20]> {
        self.baseline().map(Config::listed_keys).unwrap_or_default()
    }

    /// Unlisted keys revoked under the current root epoch.
    pub fn unlisted_in_epoch(&self) -> usize {
        self.revoked.values().filter(|r| !r.listed && r.epoch == self.root_epoch).count()
    }

    fn context<'a>(&'a self, listed: &'a BTreeSet<[u8; 20]>, channel: Channel, wall: u64, head: u64) -> Context<'a> {
        Context {
            chain_id: self.chain_id,
            genesis_hash: self.genesis_hash,
            root_epoch: self.root_epoch,
            roots: &self.roots,
            stored_sequence: self.sequence,
            wall_clock: wall,
            head_time: head,
            revoked: &self.revoked,
            channel,
            baseline: self.baseline(),
            listed,
            unlisted_in_epoch: self.unlisted_in_epoch(),
        }
    }

    /// Verifies a configuration from `channel` and adopts it durably (VA-SPEC §8.5).
    pub fn accept_config(&mut self, doc: &[u8], channel: Channel, wall: u64, head: u64) -> Result<Accepted, Refused> {
        let listed = self.listed_keys();
        let a = verify_config(doc, &self.context(&listed, channel, wall, head))?;
        self.adopt(doc, a)
    }

    fn adopt(&mut self, doc: &[u8], a: Accepted) -> Result<Accepted, Refused> {
        if self.revoked.len() >= MAX_REVOKED {
            return Err(Refused::with("revoked-store-full", "the revoked set is at its bound; no configuration is adopted"));
        }
        let mut next = self.clone();
        next.roots = a.roots.clone();
        next.sequence = a.config.sequence;
        next.adopted = Some((doc.to_vec(), a.config.clone()));
        self.commit(next)?;
        Ok(a)
    }

    /// Verifies a revocation notice and adds its key to the revoked set durably (VA-SPEC §8.6). A notice for a key
    /// already revoked changes nothing.
    pub fn accept_revocation(&mut self, doc: &[u8], wall: u64, head: u64) -> Result<Revocation, Refused> {
        let listed = self.listed_keys();
        let r = verify_revocation(doc, &self.context(&listed, Channel::Import, wall, head))?;
        self.revoke(r)
    }

    fn revoke(&mut self, r: Revocation) -> Result<Revocation, Refused> {
        if r.already_revoked {
            return Ok(r);
        }
        if !r.listed && self.revoked.len() >= MAX_REVOKED {
            return Err(Refused::with("revoked-full", "the revoked set is at its bound; only listed keys are accepted"));
        }
        let mut next = self.clone();
        next.revoked.insert(r.key, RevokedKey { epoch: self.root_epoch, listed: r.listed });
        self.commit(next)?;
        Ok(r)
    }

    /// One beacon transaction (B3's reader calls this for each candidate, in chain order): skipped, adopted or
    /// refused.
    pub fn accept_beacon(&mut self, to: &[u8], calldata: &[u8], wall: u64, head: u64) -> Result<BeaconVerdict, Refused> {
        let listed = self.listed_keys();
        let v = beacon_verdict(to, calldata, &self.context(&listed, Channel::Beacon, wall, head))?;
        match v {
            BeaconVerdict::Skip(_) => Ok(v),
            BeaconVerdict::Revocation(r) => self.revoke(r).map(BeaconVerdict::Revocation),
            BeaconVerdict::Config(a) => {
                let (_, doc) = config::decode_beacon(to, calldata)?;
                self.adopt(doc, *a).map(|a| BeaconVerdict::Config(Box::new(a)))
            }
        }
    }

    pub fn root_epoch(&self) -> u64 {
        self.root_epoch
    }
    pub fn roots(&self) -> &Roots {
        &self.roots
    }
    pub fn sequence(&self) -> u64 {
        self.sequence
    }
    /// The adopted signed document and its body.
    pub fn adopted(&self) -> Option<(&[u8], &Config)> {
        self.adopted.as_ref().map(|(d, c)| (d.as_slice(), c))
    }
    /// The adopted configuration while unexpired at `now = max(wall clock, synced head time)`.
    pub fn current(&self, wall: u64, head: u64) -> Option<&Config> {
        let now = wall.max(head);
        self.adopted.as_ref().map(|(_, c)| c).filter(|c| now < c.not_after)
    }
    pub fn is_revoked(&self, key: &[u8; 20]) -> bool {
        self.revoked.contains_key(key)
    }
    pub fn revoked(&self) -> &BTreeMap<[u8; 20], RevokedKey> {
        &self.revoked
    }
    /// Observers eligible at `now` under the unexpired adopted configuration (VA-SPEC §8.8); none without one.
    pub fn eligible(&self, wall: u64, head: u64) -> Vec<String> {
        let now = wall.max(head);
        self.current(wall, head).map(|c| config::eligible_ids(c, now, &self.revoked)).unwrap_or_default()
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    let d = s.strip_prefix("0x")?.as_bytes();
    if d.is_empty() || d.len() % 2 != 0 || d.len() > 2 * json::MAX_DOCUMENT {
        return None;
    }
    let v = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    d.chunks(2).map(|p| Some(v(p[0])? << 4 | v(p[1])?)).collect()
}

/// Temporary file in the same directory, fsync, rename over `path`, directory fsync (Unix).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().ok_or_else(|| std::io::Error::other("no parent directory"))?;
    let tmp = path.with_extension("json.tmp");
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    if cfg!(unix) {
        std::fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}
