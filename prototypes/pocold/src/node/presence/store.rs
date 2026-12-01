//! The adopted observer-configuration state (VA-SPEC §8.5, §8.6; revision 5 §2.4): the root epoch, the root set
//! reached by rotation, the highest adopted sequence, the adopted signed document and the revoked set, kept together
//! in one file of the engine home and replaced atomically (temporary file, fsync, rename, then a best-effort
//! directory fsync on Unix). One process owns the file: two `State`s on one home overwrite each other's changes.
//!
//! - **Anti-rollback.** A configuration is adopted only with a higher sequence than the stored one, and only after
//!   the new state is written; `now = max(wall clock, synced head time)`. The write survives a power loss when the
//!   directory fsync succeeds; where it fails, and on Windows, which has none, a power loss right after the rename
//!   can bring back the previous file (a lower sequence, or a revocation lost until its notice comes again). A release with a higher compiled root epoch
//!   replaces the roots and resets the sequence to 0 (an attacker who pushed the sequence to its maximum cannot
//!   freeze clients) and keeps the revoked set. That raise is written at once, so going back to an older binary
//!   never brings back the old epoch's roots or adopted file; a binary with a lower compiled epoch keeps the stored
//!   state. A release of the same epoch whose compiled default carries a rotation from the stored root set to the
//!   compiled one moves the stored set along it (only while nothing is adopted; an adopted configuration carries
//!   its own rotation), so the default can serve as the beacon's baseline. The state records the stored set's
//!   position in the epoch's chain (`rotationIndex`, the length of the longest chain known to end at it; it only
//!   grows, also from the running release's default whether or not anything is adopted). A chain may return to an
//!   earlier set (VA-SPEC §8.5 allows it), so that walk, and any adopted configuration that moves the stored set
//!   (`rotation-back` otherwise), must start at or after it: neither an older release nor a chain cut short before a
//!   return walks the stored set back onto a retired one. A release without a default knows no position (0), so it
//!   may compile only the epoch's first root set (KEYS.md).
//! - **Revocation is permanent.** A verified notice adds its key with the epoch it was revoked under; nothing removes
//!   it. Unlisted keys are bounded per root epoch ([`REVOKED_UNLISTED_MAX`]). A notice for a key the adopted
//!   configuration (or, before any adoption, the compiled default of the epoch) lists is accepted. The default's keys
//!   stay listed even when its rotation does not lead from the stored set; it is then no beacon baseline, which
//!   [`State::baseline_note`] reports.
//! - **Bounded per root epoch, never silently weakened.** The keys revoked under one root epoch are bounded too
//!   ([`EPOCH_REVOKED_MAX`]), a limit that only stolen roots can reach (by adopting configurations that list fresh
//!   keys and revoking them). Room is reserved for every key the baseline lists: a configuration is adopted only if
//!   all its unrevoked keys still fit (`revoked-store-full`), and an unlisted notice only if it leaves that room
//!   (`revoked-full`). So a listed key stays revocable, and a release with a higher root epoch starts with an empty
//!   allowance: junk under a compromised epoch does not block the next one. No limit drops a revoked key or lets a
//!   configuration re-admit one. Two exceptions, both refused with `revoked-store-full` rather than weakened: the
//!   file as a whole is bounded by [`MAX_STATE_BYTES`], which some 40 to 50 separately compromised root epochs, each
//!   filled to its bound, would reach (every change that grows the file is then refused, a listed revocation
//!   included); and the compiled-default path below. The rewrites at load (a raised epoch, a rotation followed) add
//!   no revoked key and may use [`LOAD_SLACK`] bytes more, so a recovery release still starts at the bound. The
//!   writer never writes a file the reader would refuse.
//! - **Fail-safe reader.** A state file that is oversized, not canonical, inconsistent, for another network, or whose
//!   adopted document no longer verifies under the stored root set is refused with code `state`, never reset or
//!   repaired: presence stays off until the owner restores a good copy. Removing the file is not a repair: the fresh
//!   state it leads to has forgotten every revocation, so every sealed notice must then be imported again.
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
/// Keys revoked under one root epoch, listed and unlisted together (the unlisted ones also stay within
/// [`REVOKED_UNLISTED_MAX`]). Adoption reserves room for the keys it lists, but a compiled default is not adopted:
/// while nothing is adopted, each same-epoch release that changes the default can bring up to [`MAX_LISTED_KEYS`]
/// new listed keys. A listed notice is therefore accepted up to [`MAX_LISTED_KEYS`] above this bound (the reader
/// accepts the same), which only some 24 such releases in one epoch without any adoption could exhaust.
pub const EPOCH_REVOKED_MAX: usize = 4 * REVOKED_UNLISTED_MAX;
/// One revoked entry is at most 93 bytes in the file, so an epoch filled to its bound takes under 0.4 MB; the adopted
/// document at most 2 + 2 × 65,536 hex characters.
pub const MAX_STATE_BYTES: usize = 16 << 20;
/// Extra room for the rewrites at load, which only change the root set, the epoch, `rotationIndex` and the sequence and
/// drop nothing but the adopted document: a root set is at most about 350 bytes.
pub const LOAD_SLACK: usize = 4096;
const STATE_KEYS: [&str; 9] =
    ["adopted", "chainId", "genesisHash", "revoked", "rootEpoch", "roots", "rotationIndex", "schema", "sequence"];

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
    /// The compiled anchors (code `compiled` unless the state file could hold them); a default document must verify
    /// under them (as at its own issue time).
    pub fn new(chain_id: u64, genesis_hash: [u8; 32], root_epoch: u64, roots: Roots, default_doc: Option<&[u8]>) -> Result<Self, Refused> {
        if chain_id > json::MAX_JSON_INT || !(1..=json::MAX_JSON_INT).contains(&root_epoch) {
            return Err(Refused::with("compiled", "chain id or root epoch out of range"));
        }
        if Roots::from_json(&roots.to_json()).as_ref() != Some(&roots) {
            return Err(Refused::with("compiled", "the root set is not a valid set (2 to 7 sorted keys, threshold 2 or more)"));
        }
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
                let a = verify_config(doc, &ctx)?;
                if a.roots != roots {
                    return Err(Refused::with("roots-mismatch", "the default's rotation leads away from the compiled root set"));
                }
                Some(a.config)
            }
        };
        Ok(Compiled { chain_id, genesis_hash, root_epoch, roots, default })
    }

    /// The compiled set's position in the epoch's chain: the default's statements (it lists every one since the
    /// epoch's first compiled set and ends at the compiled set), 0 without a default.
    fn rotation_index(&self) -> u64 {
        self.default.as_ref().map_or(0, |d| d.rotation.len() as u64)
    }
}

/// One revoked key: the root epoch its notice was accepted under, and whether the adopted configuration listed it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RevokedKey {
    pub epoch: u64,
    pub listed: bool,
}

/// The adopted state. Every change is written (see the module doc on durability) before it takes effect in memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    path: PathBuf,
    chain_id: u64,
    genesis_hash: [u8; 32],
    root_epoch: u64,
    roots: Roots,
    /// The position of `roots` in this epoch's rotation chain: the length (the last statement's `index`) of the
    /// longest chain known to end at it, 0 without one. It only grows within an epoch.
    rotation_index: u64,
    sequence: u64,
    /// The adopted signed document and its body (always of `root_epoch`).
    adopted: Option<(Vec<u8>, Config)>,
    revoked: BTreeMap<[u8; 20], RevokedKey>,
    /// The compiled default, kept only when it belongs to `root_epoch`.
    default: Option<Config>,
    /// The running release compiles a lower root epoch than the stored one (a binary run after a root-epoch release).
    older_release: bool,
}

impl State {
    /// The state in `home`. A missing file is a fresh state from the compiled anchors; any other unreadable, oversized
    /// or inconsistent file is refused with code `state`. A fresh state, a raised root epoch and a rotation followed are
    /// written before they are returned (`store` if that write fails, `revoked-store-full` past the load slack), so the
    /// stored epoch and position never go back.
    pub fn load(home: &Path, compiled: &Compiled) -> Result<State, Refused> {
        let path = home.join(STATE_FILE);
        let raw = match std::fs::File::open(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let s = State::fresh(path, compiled);
                s.write()?;
                return Ok(s);
            }
            Err(e) => return Err(Refused::with("state", format!("cannot open {}: {e}", path.display()))),
            Ok(f) => {
                let mut raw = Vec::new();
                f.take((MAX_STATE_BYTES + LOAD_SLACK) as u64 + 1)
                    .read_to_end(&mut raw)
                    .map_err(|e| Refused::with("state", format!("cannot read {}: {e}", path.display())))?;
                raw
            }
        };
        if raw.len() > MAX_STATE_BYTES + LOAD_SLACK {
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
            s.rotation_index = compiled.rotation_index();
            s.sequence = 0;
            s.adopted = None;
            s.write_within(MAX_STATE_BYTES + LOAD_SLACK)?;
        }
        if compiled.root_epoch == s.root_epoch {
            // The running release's chain may show the stored set further along than recorded (the chain returned to
            // it since): record that position, adopted or not, so nothing can walk back from an earlier one. The
            // release is trusted for this (it only ever blocks walks, never moves the set).
            if let Some(k) = compiled.default.as_ref().and_then(|d| config::rotation_start(&d.rotation, &s.roots)) {
                if k as u64 > s.rotation_index {
                    s.rotation_index = k as u64;
                    s.write_within(MAX_STATE_BYTES + LOAD_SLACK)?;
                }
            }
        }
        if compiled.root_epoch == s.root_epoch && s.adopted.is_none() && s.roots != compiled.roots {
            // A release of the same epoch after a rotation: when its default's statements lead from the stored set to
            // the compiled one (signatures checked here), starting at or after the stored position in the chain, the
            // stored set moves with it.
            let forward = |d: &Config| config::rotation_start(&d.rotation, &s.roots).is_some_and(|k| k as u64 >= s.rotation_index);
            if let Some(d) = compiled.default.as_ref().filter(|d| forward(d)) {
                let empty = BTreeSet::new();
                let ctx = Context {
                    chain_id: s.chain_id,
                    genesis_hash: s.genesis_hash,
                    root_epoch: s.root_epoch,
                    roots: &s.roots,
                    stored_sequence: 0,
                    wall_clock: d.issued_at,
                    head_time: 0,
                    revoked: &empty,
                    channel: Channel::Import,
                    baseline: None,
                    listed: &empty,
                    unlisted_in_epoch: 0,
                };
                if matches!(config::walk_rotation(&d.rotation, &s.roots, &ctx), Ok(r) if r == compiled.roots) {
                    s.roots = compiled.roots.clone();
                    s.rotation_index = compiled.rotation_index();
                    s.write_within(MAX_STATE_BYTES + LOAD_SLACK)?;
                }
            }
        }
        // The default of this epoch lists the keys; it is the beacon's baseline only on the stored root set.
        s.default = compiled.default.clone().filter(|d| d.root_epoch == s.root_epoch);
        s.older_release = compiled.root_epoch < s.root_epoch;
        Ok(s)
    }

    fn fresh(path: PathBuf, c: &Compiled) -> State {
        State {
            path,
            chain_id: c.chain_id,
            genesis_hash: c.genesis_hash,
            root_epoch: c.root_epoch,
            roots: c.roots.clone(),
            rotation_index: c.rotation_index(),
            sequence: 0,
            adopted: None,
            revoked: BTreeMap::new(),
            default: c.default.clone(),
            older_release: false,
        }
    }

    fn decode(path: PathBuf, raw: &[u8]) -> Result<State, Refused> {
        let bad = |d: &str| Refused::with("state", d.to_string());
        let v = parse_canonical(raw, "state")?;
        if v.get("schema").and_then(Json::str) != Some(SCHEMA_STATE) || !v.has_exactly(&STATE_KEYS) {
            return Err(bad("schema or keys"));
        }
        let int = |k: &str| v.get(k).and_then(Json::int).ok_or_else(|| bad(k));
        let (chain_id, root_epoch, sequence, rotation_index) = (int("chainId")?, int("rootEpoch")?, int("sequence")?, int("rotationIndex")?);
        if rotation_index > config::MAX_ROTATION as u64 {
            return Err(bad("rotationIndex"));
        }
        let genesis_hash = v.get("genesisHash").and_then(hex_of::<32>).ok_or_else(|| bad("genesisHash"))?;
        let roots = v.get("roots").and_then(Roots::from_json).ok_or_else(|| bad("roots"))?;
        if root_epoch < 1 {
            return Err(bad("rootEpoch"));
        }
        let mut revoked = BTreeMap::new();
        let list = v.get("revoked").and_then(Json::arr).ok_or_else(|| bad("revoked"))?;
        let (mut unlisted, mut per_epoch): (BTreeMap<u64, usize>, BTreeMap<u64, usize>) = Default::default();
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
            let n = per_epoch.entry(epoch).or_default();
            *n += 1;
            if *n > EPOCH_REVOKED_MAX + MAX_LISTED_KEYS {
                return Err(bad("revoked keys over the per-epoch bound"));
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
        if adopted.as_ref().is_some_and(|(_, c)| c.rotation.len() as u64 > rotation_index) {
            return Err(bad("rotationIndex behind the adopted configuration's chain"));
        }
        Ok(State { path, chain_id, genesis_hash, root_epoch, roots, rotation_index, sequence, adopted, revoked, default: None, older_release: false })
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
                ("rotationIndex".to_string(), Json::Int(self.rotation_index)),
                ("schema".to_string(), Json::Str(SCHEMA_STATE.into())),
                ("sequence".to_string(), Json::Int(self.sequence)),
            ]
            .into(),
        );
        cjson(&v).expect("the state is canonical")
    }

    /// Writes the state file: `revoked-store-full` above [`MAX_STATE_BYTES`] (a file the reader would refuse is
    /// never written), `store` on an I/O failure.
    fn write(&self) -> Result<(), Refused> {
        self.write_within(MAX_STATE_BYTES)
    }

    fn write_within(&self, limit: usize) -> Result<(), Refused> {
        let bytes = self.encode();
        if bytes.len() > limit {
            return Err(Refused::with("revoked-store-full", "the state file would exceed its bound"));
        }
        write_atomic(&self.path, &bytes).map_err(|e| Refused::with("store", format!("{}: {e}", self.path.display())))
    }

    /// Writes `next`, then makes it the state; when the write fails both the state in memory and the file are
    /// unchanged (the rename is the last step that can fail).
    fn commit(&mut self, next: State) -> Result<(), Refused> {
        next.write()?;
        *self = next;
        Ok(())
    }

    /// The beacon's baseline: the adopted configuration of this epoch, else the compiled default of this epoch when
    /// it is on the stored root set.
    pub fn baseline(&self) -> Option<&Config> {
        self.adopted.as_ref().map(|(_, c)| c).or(self.default.as_ref().filter(|d| d.roots == self.roots))
    }

    /// Why the compiled default is no beacon baseline, when there is one and nothing is adopted: its rotation does not
    /// lead from the stored root set (a default missing earlier statements, an older release run after a rotation).
    /// The node reports it; HTTPS, check-ins and import still work, and the default's keys stay listed.
    pub fn baseline_note(&self) -> Option<&'static str> {
        match (&self.adopted, &self.default) {
            (None, _) if self.older_release => {
                Some("this release is for an older root epoch: no beacon baseline and no listed keys until a configuration of the stored epoch is adopted")
            }
            (None, Some(d)) if d.roots != self.roots => {
                Some("the compiled default's rotation does not lead from the stored root set: no beacon baseline until a configuration is adopted")
            }
            _ => None,
        }
    }

    /// Keys the adopted configuration lists (the compiled default's of this epoch before any adoption, whatever its
    /// root set).
    pub fn listed_keys(&self) -> BTreeSet<[u8; 20]> {
        self.adopted.as_ref().map(|(_, c)| c).or(self.default.as_ref()).map(Config::listed_keys).unwrap_or_default()
    }

    /// Unlisted keys revoked under the current root epoch.
    pub fn unlisted_in_epoch(&self) -> usize {
        self.revoked.values().filter(|r| !r.listed && r.epoch == self.root_epoch).count()
    }

    /// Keys revoked under the current root epoch, listed and unlisted.
    pub fn revoked_in_epoch(&self) -> usize {
        self.revoked.values().filter(|r| r.epoch == self.root_epoch).count()
    }

    /// Room kept for revoking the keys of `listed` that are not revoked yet.
    fn reserve(&self, listed: &BTreeSet<[u8; 20]>) -> usize {
        listed.iter().filter(|k| !self.revoked.contains_key(*k)).count()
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
        // Forward only along the epoch's chain: a configuration that moves the root set must walk from at or after the
        // position this node has reached. §8.5 alone would let a chain cut short before a return to an earlier set
        // (signed by the set retired since) move the node back onto it.
        let moves = a.roots != self.roots;
        if moves && config::rotation_start(&a.config.rotation, &self.roots).is_none_or(|k| (k as u64) < self.rotation_index) {
            return Err(Refused::with(
                "rotation-back",
                "the configuration's rotation walks from a point of the chain this node has already passed",
            ));
        }
        // Room to revoke every key it lists, under this epoch's bound (a configuration whose keys are all revoked
        // already needs none).
        let reserve = self.reserve(&a.config.listed_keys());
        if reserve > 0 && self.revoked_in_epoch() + reserve > EPOCH_REVOKED_MAX {
            return Err(Refused::with(
                "revoked-store-full",
                "the revoked keys of this root epoch leave no room to revoke every key this configuration lists",
            ));
        }
        let mut next = self.clone();
        next.roots = a.roots.clone();
        // The chain ends at the adopted set, so its length is that set's position (never lowered).
        next.rotation_index = self.rotation_index.max(a.config.rotation.len() as u64);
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
        let count = self.revoked_in_epoch();
        if !r.listed && count + 1 + self.reserve(&self.listed_keys()) > EPOCH_REVOKED_MAX {
            return Err(Refused::with("revoked-full", "the rest of this root epoch's bound is kept for the listed keys"));
        }
        if r.listed && count >= EPOCH_REVOKED_MAX + MAX_LISTED_KEYS {
            return Err(Refused::with("revoked-store-full", "this root epoch's revoked keys are at their bound"));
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
    /// Rotation statements of this epoch's chain behind the stored root set.
    pub fn rotation_index(&self) -> u64 {
        self.rotation_index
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

/// Temporary file in the same directory, fsync, rename over `path`, then a best-effort directory fsync (Unix). An
/// error before the rename leaves `path` unchanged and removes the temporary file; once the rename has happened the
/// new file is the state, so a failing directory fsync is not reported as a failed write (it only weakens durability
/// across a power loss, as in the node's other stores).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().ok_or_else(|| std::io::Error::other("no parent directory"))?;
    let tmp = path.with_extension("json.tmp");
    let written = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if cfg!(unix) {
        if let Ok(d) = std::fs::File::open(dir) {
            let _ = d.sync_all();
        }
    }
    Ok(())
}
