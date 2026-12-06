//! The adopted observer-configuration state (VA-SPEC §8.5, §8.6; revision 5 §2.4): the root epoch, the root set
//! reached by rotation, the highest adopted sequence, the adopted signed document and the revoked set, kept together
//! in one file of the engine home. One process owns the file: two `State`s on one home overwrite each other's changes.
//!
//! - **Isolation.** Every failure here is returned as a [`Refused`] code for presence alone (no panic, no exit, no
//!   global state); the node turns presence off and keeps mining, consensus, transactions, wallets and chain
//!   synchronization running (VA-SPEC §8.18 item 6).
//! - **Durable writes** ([`write_atomic`]). A new temporary file is written and flushed; on Unix the directory is
//!   synced before and after the rename, on Windows the rename is write-through and the renamed file is flushed. A
//!   failed sync after the rename is reported ([`Note::DurabilityUnconfirmed`]), never silently ignored.
//! - **Recovery** ([`State::load`]). A temporary file left by a power loss is merged only after it is validated as a
//!   successor (revocations are added; roots, position and sequence never go back; nothing is trusted merely because
//!   it decodes). A main file that vanished is told from a first installation by [`MARKER_FILE`]; when safe recovery
//!   cannot be established, presence fails closed (`state` or `state-lost`).
//! - **Anti-rollback.** A configuration is adopted only with a higher sequence than the stored one, and only after
//!   the new state is written; `now = max(wall clock, synced head time)`. A release with a higher compiled root epoch
//!   replaces the roots and resets the sequence to 0 (an attacker who pushed the sequence to its maximum cannot
//!   freeze clients) and keeps the revoked set; that raise is written at once, so going back to an older binary never
//!   brings back the old epoch's roots or adopted file, and a binary with a lower compiled epoch keeps the stored
//!   state ([`Note::OlderEpochRelease`]).
//! - **Rotation position and known chain.** A release of the same epoch whose compiled default carries a rotation
//!   from the stored root set to the compiled one moves the stored set along it (only while nothing is adopted). The
//!   state records the stored set's position in the epoch's chain (`rotationIndex`, the length of the longest chain
//!   known to end at it; it only grows, also from the running release's default whether or not anything is adopted).
//!   A chain may return to an earlier set (VA-SPEC §8.5 allows it), so that walk, and any adopted configuration that
//!   moves the stored set (`rotation-back` otherwise), must start at or after it. When the running release shows the
//!   stored set retired, only a configuration extending the release's chain is adopted (`rotation-behind`), so a
//!   retired set never keeps or regains authority over the node; [`State::notes`] reports a stored set behind or off
//!   the release's chain. A release without a default knows no position (0), so it may compile only the epoch's first
//!   root set (KEYS.md). Beacon-carried rotations stay prohibited (§8.7 rule 1, owner decision D7-A).
//! - **Revocation is permanent.** A verified notice adds its key with the epoch it was revoked under; nothing removes
//!   it. Unlisted keys are bounded per root epoch ([`REVOKED_UNLISTED_MAX`]). A notice for a key the adopted
//!   configuration (or, before any adoption, the compiled default of the epoch) lists is accepted. The default's keys
//!   stay listed even when its rotation does not lead from the stored set; it is then no beacon baseline, which
//!   [`State::baseline_note`] and [`State::notes`] report.
//! - **Bounded per root epoch, never silently weakened.** The keys revoked under one root epoch are bounded too
//!   ([`EPOCH_REVOKED_MAX`]), a limit that only stolen roots can reach (by adopting configurations that list fresh
//!   keys and revoking them). Room is reserved for every key the baseline lists: a configuration is adopted only if
//!   all its unrevoked keys still fit (`revoked-store-full`), and an unlisted notice only if it leaves that room
//!   (`revoked-full`). So a listed key stays revocable, and a release with a higher root epoch starts with an empty
//!   allowance: junk under a compromised epoch does not block the next one. No limit drops a revoked key or lets a
//!   configuration re-admit one. Two exceptions, both refused with `revoked-store-full` rather than weakened: the
//!   file as a whole is bounded by [`MAX_STATE_BYTES`], which some 40 to 50 separately compromised root epochs, each
//!   filled to its bound, would reach (every change that grows the file is then refused, a listed revocation
//!   included); and the compiled-default path below. The rewrites at load (a raised epoch, a rotation followed, a
//!   recovery) may use [`LOAD_SLACK`] bytes more, so a recovery release still starts at the bound. The writer never
//!   writes a file the reader would refuse.
//! - **Fail-safe reader.** A state file that is oversized, not canonical, inconsistent, for another network, or whose
//!   adopted document no longer verifies under the stored root set is refused with code `state`, never reset or
//!   repaired: presence stays off until the owner restores a good copy. Deleting it is not a repair: the marker then
//!   reports `state-lost`, and only the explicit [`State::reset_after_loss`] starts afresh, after which every sealed
//!   notice must be imported again (KEYS.md).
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
/// The temporary file of a normal write: present after a crash or power loss before its rename was durable.
pub const TMP_FILE: &str = "observers-state.json.tmp";
/// The temporary file of a recovery write (so recovery never overwrites the unfinished write it recovers).
pub const MERGE_FILE: &str = "observers-state.json.merge";
/// Written once, after the first state file: its presence with no state file means the state was lost, not that this
/// is a first installation (see [`State::load`]).
pub const MARKER_FILE: &str = "observers-state.created";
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
const STATE_KEYS: [&str; 10] =
    ["adopted", "beacon", "chainId", "genesisHash", "revoked", "rootEpoch", "roots", "rotationIndex", "schema", "sequence"];
const BEACON_KEYS: [&str; 9] = ["admin", "anchors", "floorReasons", "held", "lastSync", "pending", "rescan", "rescanFloor", "rescanMark"];
/// Processed points the beacon reader keeps (the cursor and older points thinned to about two per power of two of
/// distance), so it can rewind to a canonical one after a reorg or a crash that shortened the chain.
pub const BEACON_ANCHORS_MAX: usize = 64;
/// Blocks kept for re-checking (candidates that may verify once a condition of acceptance changes); beyond it,
/// [`Beacon::rescan_floor`] covers the rest.
pub const BEACON_RESCAN_MAX: usize = 512;
/// Room kept in [`MAX_STATE_BYTES`] for the beacon section, whatever the revoked set holds, so the reader's progress
/// can always be written: 64 points of at most 106 bytes and 512 re-check entries of at most 120, one held
/// configuration (hex, 2 + 2 × 65,536 characters), plus the other keys.
pub const BEACON_RESERVE: usize = 196 << 10;
const _: () = assert!(BEACON_ANCHORS_MAX * 106 + BEACON_RESCAN_MAX * 120 + 2 * json::MAX_DOCUMENT + 896 <= BEACON_RESERVE);

/// Owner decision 2026-12-03 (administrative end of the hold): a configuration it imports must have been issued at
/// most this long ago. This rule and the administrator's acknowledgement do not prove that the document is the
/// latest publication: a valid signature shows who signed it, not that nothing newer exists.
pub const ADMIN_MAX_AGE: u64 = 100 * 86_400;

/// Why a beacon candidate may verify later (owner decision 2026-12-03, scoped re-checks): each re-check entry and
/// the floor carry the conditions that could make theirs acceptable, and a pass re-checks only what a changed
/// condition can unlock.
/// - Signed by other roots, or under another root set (`skip:roots`, `root-set`): a new root set or epoch.
pub const REASON_ROOTS: u8 = 1;
/// - Of a newer root epoch (`skip:epoch`, `epoch`): a root-epoch release.
pub const REASON_EPOCH: u8 = 2;
/// - Refused for room (`revoked-full`, `revoked-store-full`): a change of the listed keys (an adoption, another
///   default) or of the epoch (a new allowance).
pub const REASON_ROOM: u8 = 4;
pub const REASONS: u8 = REASON_ROOTS | REASON_EPOCH | REASON_ROOM;

/// The beacon reader's progress (PR B3, VA-SPEC §8.19), kept in the state file with the security state, so a state
/// that goes back after a power loss takes the cursor back with it and the chain delivers the same documents again.
/// Its methods keep the invariants the reader checks: points ascending, every re-check entry and the floor at or below
/// the cursor, and the bounds above.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Beacon {
    anchors: Vec<(u64, [u8; 32])>,
    /// (height, block hash, reasons), ascending.
    rescan: Vec<(u64, [u8; 32], u8)>,
    rescan_floor: u64,
    /// The reasons of the candidates the floor covers (0 exactly when there is no floor).
    floor_reasons: u8,
    /// Per reason (roots, epoch, room): the generation of that condition when its entries were last re-checked.
    rescan_marks: [[u8; 32]; 3],
    last_sync: u64,
    held: bool,
    /// While held: the highest-sequence beacon configuration that verified (signatures, sequence, non-expansion)
    /// but was not adopted; adopted (after a fresh verification) when the hold ends. Empty: none.
    pending: Vec<u8>,
    /// The last administrative request processed: its creation time and id (each later one must be newer), the
    /// sequence it left and the document's SHA-256 (so it can be answered again after a restart), and the id of the
    /// one before it. Kept apart from the cursor in a recovery ([`Beacon::merge_admin`]).
    admin_at: u64,
    admin_id: [u8; 32],
    admin_prev: [u8; 32],
    admin_sequence: u64,
    admin_sha256: [u8; 32],
}

impl Default for Beacon {
    /// Nothing processed, and beacon configurations held: a node with no history waits for a successful HTTPS or
    /// check-in round before it takes one from the beacon (VA-SPEC §8.18 item 6).
    fn default() -> Self {
        Beacon {
            anchors: Vec::new(),
            rescan: Vec::new(),
            rescan_floor: 0,
            floor_reasons: 0,
            rescan_marks: [[0; 32]; 3],
            last_sync: 0,
            held: true,
            pending: Vec::new(),
            admin_at: 0,
            admin_id: [0; 32],
            admin_prev: [0; 32],
            admin_sequence: 0,
            admin_sha256: [0; 32],
        }
    }
}

impl Beacon {
    /// The last processed canonical block (every canonical block from the start height up to it was processed); None
    /// before the first.
    pub fn cursor(&self) -> Option<(u64, [u8; 32])> {
        self.anchors.last().copied()
    }
    /// Processed points, ascending; the last is the cursor.
    pub fn anchors(&self) -> &[(u64, [u8; 32])] {
        &self.anchors
    }
    /// The last administrative request processed: (creation time, id).
    pub fn admin(&self) -> (u64, [u8; 32]) {
        (self.admin_at, self.admin_id)
    }
    /// The outcome of the last administrative request processed: (sequence, document SHA-256).
    pub fn admin_outcome(&self) -> (u64, [u8; 32]) {
        (self.admin_sequence, self.admin_sha256)
    }
    /// The id of the request processed before the last one.
    pub fn admin_prev(&self) -> [u8; 32] {
        self.admin_prev
    }
    /// Whether a request with this id was processed (the last one or the one before it).
    pub fn admin_seen(&self, id: &[u8; 32]) -> bool {
        *id != [0; 32] && (*id == self.admin_id || *id == self.admin_prev)
    }

    /// The administrative record after a recovery merges two writes (Codex review, PR #132): whichever beacon section
    /// the cursor rule keeps, the replay record is merged on its own. The last request is that of the record with the
    /// higher creation time (then the higher id), with its outcome; that time is the higher of the two, so the replay
    /// floor never goes back; the one before it is the other record's last request, else the earlier ones in order.
    /// So both writes' last requests stay refused; only with three distinct requests in flight across a stop is one of
    /// the two earlier ones left to the floor and the read window alone.
    fn merge_admin(&mut self, a: &Beacon, b: &Beacon) {
        let (hi, lo) = if (b.admin_at, b.admin_id) > (a.admin_at, a.admin_id) { (b, a) } else { (a, b) };
        let id = hi.admin_id;
        let prev = [lo.admin_id, hi.admin_prev, lo.admin_prev].into_iter().find(|x| *x != [0; 32] && *x != id).unwrap_or([0; 32]);
        (self.admin_at, self.admin_id, self.admin_prev, self.admin_sequence, self.admin_sha256) =
            (hi.admin_at, id, prev, hi.admin_sequence, hi.admin_sha256);
    }

    /// Blocks to re-check, ascending: (height, hash, reasons).
    pub fn rescan(&self) -> &[(u64, [u8; 32], u8)] {
        &self.rescan
    }
    /// The reasons of the candidates the floor covers.
    pub fn floor_reasons(&self) -> u8 {
        self.floor_reasons
    }
    /// The lowest height whose block did not fit the re-check list (0: none).
    pub fn rescan_floor(&self) -> u64 {
        self.rescan_floor
    }
    /// Per reason (roots, epoch, room), the generation of that condition when its entries were last re-checked.
    pub fn rescan_marks(&self) -> [[u8; 32]; 3] {
        self.rescan_marks
    }
    /// `max(wall clock, head time)` when the walk last reached a fresh head (0: never).
    pub fn last_sync(&self) -> u64 {
        self.last_sync
    }
    /// Whether beacon configurations wait for a successful HTTPS or check-in round.
    pub fn held(&self) -> bool {
        self.held
    }

    /// The block (`height`, `hash`) is processed: it becomes the cursor. Older points are thinned so that a point at
    /// distance d stays only on a multiple of the largest power of two at most d / 2 (the 16 most recent always stay),
    /// then the oldest go beyond [`BEACON_ANCHORS_MAX`].
    pub fn advance(&mut self, height: u64, hash: [u8; 32]) {
        if self.cursor().is_some_and(|(h, _)| height <= h) {
            return;
        }
        self.anchors.push((height, hash));
        self.anchors.retain(|(h, _)| {
            let d = height - h;
            d < 16 || h % (1u64 << (63 - (d / 2).leading_zeros())) == 0
        });
        let over = self.anchors.len().saturating_sub(BEACON_ANCHORS_MAX);
        self.anchors.drain(..over);
    }

    /// Back to the processed point (`height`, `hash`) after a reorg (None: back to the start height). Points, re-check
    /// entries and a floor above it go; the walk processes those heights again.
    pub fn rewind_to(&mut self, to: Option<(u64, [u8; 32])>) {
        match to {
            None => {
                self.anchors.clear();
                self.rescan.clear();
                (self.rescan_floor, self.floor_reasons) = (0, 0);
            }
            Some((h, hash)) => {
                self.anchors.retain(|(x, _)| *x < h);
                self.anchors.push((h, hash));
                self.rescan.retain(|(x, _, _)| *x <= h);
                if self.rescan_floor > h {
                    (self.rescan_floor, self.floor_reasons) = (0, 0);
                }
            }
        }
    }

    /// The cursor's block holds candidates that may verify once a condition in `reasons` changes: it is re-checked
    /// then. A full list sets or widens the floor instead, so nothing is dropped.
    pub fn note_rescan(&mut self, reasons: u8) {
        let Some((h, hash)) = self.cursor() else { return };
        let reasons = reasons & REASONS;
        if reasons == 0 || (self.rescan_floor != 0 && self.rescan_floor <= h && reasons & !self.floor_reasons == 0) {
            return;
        }
        if !self.set_rescan(h, hash, reasons) {
            if self.rescan_floor == 0 {
                self.rescan_floor = h;
            }
            self.floor_reasons |= reasons;
        }
    }

    /// Records the processed block (`height`, `hash`), at or below the cursor, with the reasons its candidates wait for
    /// (replacing any earlier entry; 0 removes it). False when the list is full and the block is not on it (the caller
    /// then keeps a floor at or below it).
    pub fn set_rescan(&mut self, height: u64, hash: [u8; 32], reasons: u8) -> bool {
        let reasons = reasons & REASONS;
        if self.cursor().is_none_or(|(h, _)| height > h) {
            return true;
        }
        match self.rescan.binary_search_by_key(&height, |(h, _, _)| *h) {
            Ok(i) if reasons == 0 => {
                self.rescan.remove(i);
                true
            }
            Ok(i) => {
                self.rescan[i] = (height, hash, reasons);
                true
            }
            Err(_) if reasons == 0 => true,
            Err(_) if self.rescan.len() >= BEACON_RESCAN_MAX => false,
            Err(i) => {
                self.rescan.insert(i, (height, hash, reasons));
                true
            }
        }
    }

    /// The block at `height` holds nothing left to wait for (or it is no longer canonical).
    pub fn rescan_done(&mut self, height: u64) {
        self.rescan.retain(|(x, _, _)| *x != height);
    }

    /// A floor pass re-checked every block from the floor to the cursor: what still waits is in the list again, and
    /// `overflow` is the lowest height that did not fit it (0: none), with the reasons of what did not fit.
    pub fn floor_done(&mut self, overflow: u64, reasons: u8) {
        // Never above the cursor (the reader's invariant): a floor at the cursor re-checks at least as much.
        let top = self.cursor().map_or(0, |(h, _)| h);
        self.rescan_floor = overflow.min(top);
        self.floor_reasons = if self.rescan_floor == 0 { 0 } else { (reasons & REASONS).max(1) };
    }

    /// The entries waiting for the conditions in `reasons` were re-checked under these generations.
    pub fn set_marks(&mut self, reasons: u8, generations: [[u8; 32]; 3]) {
        for (i, g) in generations.iter().enumerate() {
            if reasons & (1 << i) != 0 {
                self.rescan_marks[i] = *g;
            }
        }
    }
    pub fn set_last_sync(&mut self, t: u64) {
        self.last_sync = self.last_sync.max(t.min(json::MAX_JSON_INT));
    }
    /// Replaces the sync time (a successful round, or a sync time found in the future after a clock correction).
    pub fn reset_last_sync(&mut self, t: u64) {
        self.last_sync = t.min(json::MAX_JSON_INT);
    }
    pub fn set_held(&mut self, held: bool) {
        self.held = held;
    }
    /// The held configuration (the signed document), if any.
    pub fn pending(&self) -> Option<&[u8]> {
        (!self.pending.is_empty()).then_some(self.pending.as_slice())
    }
    /// Takes the held configuration out (to verify and adopt it once the hold ends).
    pub fn take_pending(&mut self) -> Option<Vec<u8>> {
        (!self.pending.is_empty()).then(|| std::mem::take(&mut self.pending))
    }

    fn to_json(&self) -> Json {
        let points = |v: &[(u64, [u8; 32])]| {
            Json::Arr(
                v.iter()
                    .map(|(h, x)| Json::Obj([("hash".to_string(), Json::Str(hex(x))), ("height".to_string(), Json::Int(*h))].into()))
                    .collect(),
            )
        };
        Json::Obj(
            [
                (
                    "admin".to_string(),
                    Json::Obj(
                        [
                            ("at".to_string(), Json::Int(self.admin_at)),
                            ("id".to_string(), Json::Str(hex(&self.admin_id))),
                            ("prevId".to_string(), Json::Str(hex(&self.admin_prev))),
                            ("sequence".to_string(), Json::Int(self.admin_sequence)),
                            ("sha256".to_string(), Json::Str(hex(&self.admin_sha256))),
                        ]
                        .into(),
                    ),
                ),
                ("anchors".to_string(), points(&self.anchors)),
                ("floorReasons".to_string(), Json::Int(u64::from(self.floor_reasons))),
                ("held".to_string(), Json::Bool(self.held)),
                ("lastSync".to_string(), Json::Int(self.last_sync)),
                ("pending".to_string(), Json::Str(if self.pending.is_empty() { String::new() } else { hex(&self.pending) })),
                (
                    "rescan".to_string(),
                    Json::Arr(
                        self.rescan
                            .iter()
                            .map(|(h, x, r)| {
                                Json::Obj(
                                    [
                                        ("hash".to_string(), Json::Str(hex(x))),
                                        ("height".to_string(), Json::Int(*h)),
                                        ("reasons".to_string(), Json::Int(u64::from(*r))),
                                    ]
                                    .into(),
                                )
                            })
                            .collect(),
                    ),
                ),
                ("rescanFloor".to_string(), Json::Int(self.rescan_floor)),
                (
                    "rescanMark".to_string(),
                    Json::Obj(
                        [
                            ("epoch".to_string(), Json::Str(hex(&self.rescan_marks[1]))),
                            ("room".to_string(), Json::Str(hex(&self.rescan_marks[2]))),
                            ("roots".to_string(), Json::Str(hex(&self.rescan_marks[0]))),
                        ]
                        .into(),
                    ),
                ),
            ]
            .into(),
        )
    }

    fn from_json(v: &Json) -> Option<Beacon> {
        if !v.has_exactly(&BEACON_KEYS) {
            return None;
        }
        let points = |k: &str, max: usize| -> Option<Vec<(u64, [u8; 32])>> {
            let a = v.get(k)?.arr()?;
            if a.len() > max {
                return None;
            }
            let out: Option<Vec<_>> = a
                .iter()
                .map(|p| p.has_exactly(&["hash", "height"]).then(|| Some((p.get("height")?.int()?, hex_of::<32>(p.get("hash")?)?)))?)
                .collect();
            let out = out?;
            out.windows(2).all(|w| w[0].0 < w[1].0).then_some(out)
        };
        let rescan = {
            let a = v.get("rescan")?.arr()?;
            if a.len() > BEACON_RESCAN_MAX {
                return None;
            }
            let out: Option<Vec<_>> = a
                .iter()
                .map(|p| {
                    if !p.has_exactly(&["hash", "height", "reasons"]) {
                        return None;
                    }
                    let r = p.get("reasons")?.int()?;
                    (1..=u64::from(REASONS)).contains(&r).then_some(())?;
                    Some((p.get("height")?.int()?, hex_of::<32>(p.get("hash")?)?, r as u8))
                })
                .collect();
            let out = out?;
            out.windows(2).all(|w| w[0].0 < w[1].0).then_some(out)?
        };
        let marks = v.get("rescanMark")?;
        let floor_reasons = v.get("floorReasons")?.int()?;
        let admin = v.get("admin")?;
        if !admin.has_exactly(&["at", "id", "prevId", "sequence", "sha256"]) {
            return None;
        }
        let b = Beacon {
            anchors: points("anchors", BEACON_ANCHORS_MAX)?,
            rescan,
            rescan_floor: v.get("rescanFloor")?.int()?,
            floor_reasons: (floor_reasons <= u64::from(REASONS)).then_some(floor_reasons as u8)?,
            rescan_marks: if marks.has_exactly(&["epoch", "room", "roots"]) {
                [hex_of::<32>(marks.get("roots")?)?, hex_of::<32>(marks.get("epoch")?)?, hex_of::<32>(marks.get("room")?)?]
            } else {
                return None;
            },
            last_sync: v.get("lastSync")?.int()?,
            held: v.get("held")?.bool()?,
            pending: match v.get("pending")?.str()? {
                "" => Vec::new(),
                x => unhex(x)?,
            },
            admin_at: admin.get("at")?.int()?,
            admin_id: hex_of::<32>(admin.get("id")?)?,
            admin_prev: hex_of::<32>(admin.get("prevId")?)?,
            admin_sequence: admin.get("sequence")?.int()?,
            admin_sha256: hex_of::<32>(admin.get("sha256")?)?,
        };
        let top = b.cursor().map_or(0, |(h, _)| h);
        let below = b.rescan.last().is_none_or(|(h, _, _)| *h <= top) && b.rescan_floor <= top && (b.rescan_floor == 0) == (b.floor_reasons == 0);
        (below && cjson(&b.to_json()).is_ok_and(|x| x.len() <= BEACON_RESERVE)).then_some(b)
    }
}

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
        Compiled::check_anchors(chain_id, root_epoch, &roots)?;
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

    fn check_anchors(chain_id: u64, root_epoch: u64, roots: &Roots) -> Result<(), Refused> {
        if chain_id > json::MAX_JSON_INT || !(1..=json::MAX_JSON_INT).contains(&root_epoch) {
            return Err(Refused::with("compiled", "chain id or root epoch out of range"));
        }
        if Roots::from_json(&roots.to_json()).as_ref() != Some(roots) {
            return Err(Refused::with("compiled", "the root set is not a valid set (2 to 7 sorted keys, threshold 2 or more)"));
        }
        Ok(())
    }

    /// Whether `roots` is on the default's chain: its old start set or a later set (an empty chain holds only the
    /// release's own set).
    fn on_chain(d: &Config, roots: &Roots) -> bool {
        if d.rotation.is_empty() {
            *roots == d.roots
        } else {
            config::rotation_start(&d.rotation, roots).is_some()
        }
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
/// Two states are equal when they hold the same file content for the same release (load-time notes aside).
#[derive(Clone, Debug)]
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
    /// The beacon reader's progress (B3), written with every change and on its own (never ahead of the effects it
    /// covers: a revocation or adoption is written with the cursor of the block before its own).
    beacon: Beacon,
    /// The compiled default, kept only when it belongs to `root_epoch`.
    default: Option<Config>,
    /// The running release compiles a lower root epoch than the stored one (a binary run after a root-epoch release).
    older_release: bool,
    /// Load-time facts and the last write's durability, for [`State::notes`] (never written to the file).
    recovered: bool,
    fresh: bool,
    durability: Option<String>,
}

impl PartialEq for State {
    fn eq(&self, o: &Self) -> bool {
        (&self.path, self.encode(), &self.default, self.older_release) == (&o.path, o.encode(), &o.default, o.older_release)
    }
}
impl Eq for State {}

/// What the node reports about its presence state (shown by status; none of these stops mining, consensus,
/// transactions, wallets or chain synchronization).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    /// The stored root set appears in the running release's rotation chain before its end: the release shows it
    /// retired. Only configurations extending that chain are adopted (`rotation-behind`).
    RootsBehindRelease,
    /// The stored root set is not on the running release's rotation chain at all, and the adopted configuration's
    /// chain does not extend it either (a fork, or a release whose default lacks earlier statements).
    RootsOffReleaseChain,
    /// The adopted configuration's chain extends the running release's past its end: the node is ahead of an older
    /// release (or, with stolen roots of that release's set, captured; only a root-epoch release tells them apart).
    RootsAheadOfRelease,
    /// The running release compiles a lower root epoch than the stored one.
    OlderEpochRelease,
    /// The compiled default is not on the stored root set, so the beacon has no baseline until an adoption.
    DefaultNotBaseline,
    /// An unfinished write was found at load and merged after full validation.
    RecoveredUnfinishedWrite,
    /// No state existed: a first installation (indistinguishable from the loss of every presence file).
    FreshState,
    /// The last write was renamed into place but its directory sync failed: it may not survive a power loss.
    DurabilityUnconfirmed(String),
}

impl State {
    /// The state in `home`, or `state` / `state-lost` (presence stays off; nothing else is affected).
    ///
    /// - The main file is read and fully decoded; one that is unreadable, oversized, inconsistent or for another
    ///   network is refused and left untouched.
    /// - A leftover temporary file ([`TMP_FILE`], [`MERGE_FILE`]) is an unfinished write. One that does not decode was
    ///   never acknowledged and is discarded. One that decodes is merged only after it is validated against the main
    ///   file (or, without one, the compiled anchors): its revoked keys are added (revocation only ever restricts), and
    ///   its root set, position, sequence and adopted document are taken only when they verify as a successor (same
    ///   network, no higher root epoch than this release, a higher or equal sequence, and a root set that is the
    ///   stored one or is reached from it by signed rotation statements walked forward). Anything else is refused:
    ///   a file that merely decodes is never trusted.
    /// - No main file and no usable temporary file: a first installation, unless [`MARKER_FILE`] exists, which means
    ///   the state was lost (`state-lost`, until the owner restores it or calls [`State::reset_after_loss`]).
    /// - A raised root epoch, a rotation followed, a recovery and a fresh state are written before they are returned
    ///   (`store` if that write fails), so the stored epoch, position, sequence and revocations never go back.
    pub fn load(home: &Path, compiled: &Compiled) -> Result<State, Refused> {
        Compiled::check_anchors(compiled.chain_id, compiled.root_epoch, &compiled.roots)?;
        let path = home.join(STATE_FILE);
        let named = |e: Refused| Refused::with(e.code, format!("{}: {}", STATE_FILE, e.detail));
        let main = read_bounded(&path)?;
        let mut candidates = Vec::new();
        let mut garbage = Vec::new();
        // Classified one at a time (each decoded state is dropped at once): only the paths are kept.
        for name in [MERGE_FILE, TMP_FILE] {
            let p = home.join(name);
            if let Some(raw) = read_bounded(&p)? {
                match State::decode(path.clone(), &raw) {
                    Ok(_) => candidates.push(p),
                    Err(_) => garbage.push(p),
                }
            }
        }
        let marker = home.join(MARKER_FILE);
        let main_missing = main.is_none();
        let (mut s, mut dirty) = match main {
            Some(raw) => (State::decode(path.clone(), &raw).map_err(named)?, false),
            None if candidates.is_empty() => {
                if marker.exists() {
                    return Err(Refused::with(
                        "state-lost",
                        "the presence state file is missing although one existed: restore it (KEYS.md) or reset it after loss",
                    ));
                }
                // A first installation: nothing to recover and no sign that a state ever existed.
                let mut s = State::fresh(path, compiled);
                s.fresh = true;
                s.durability = s.write_with(MAX_STATE_BYTES, TMP_FILE)?;
                remove_all(&garbage);
                s.durability = s.durability.take().or(write_marker(&marker));
                return Ok(s);
            }
            // The main file is gone but an unfinished write remains: rebuild from the compiled anchors and merge it.
            None => (State::fresh(path.clone(), compiled), true),
        };
        if s.chain_id != compiled.chain_id || s.genesis_hash != compiled.genesis_hash {
            return Err(named(Refused::with("state", "the state belongs to another network")));
        }
        if compiled.root_epoch > s.root_epoch {
            // A release with a higher root epoch: its roots, sequence 0, nothing adopted; the revoked set survives.
            s.root_epoch = compiled.root_epoch;
            s.roots = compiled.roots.clone();
            s.rotation_index = compiled.rotation_index();
            s.sequence = 0;
            s.adopted = None;
            dirty = true;
        }
        // Unfinished writes whose root set this release cannot confirm, to be checked once the release has moved the
        // stored set as far as it can.
        let mut pending = Vec::new();
        for p in &candidates {
            let name = |e: Refused| Refused::with(e.code, format!("{}: {}", p.display(), e.detail));
            // Read and decoded again, one at a time; one that no longer decodes refuses the load (it changed meanwhile).
            let raw = read_bounded(p)?.ok_or_else(|| name(Refused::with("state", "the unfinished write vanished during the load")))?;
            let c = State::decode(path.clone(), &raw).map_err(name)?;
            drop(raw);
            // The merged revoked set is held to the writer's bound as it grows (the write would refuse it anyway), so
            // a recovery never holds more than one state file's worth of keys besides the write being read.
            // Plus the bytes the write's authority may free (a successor's adopted document can be smaller than this
            // one's, review finding): the merged state's exact bound is checked once more when it is written.
            let room = s.revoked_room(MAX_STATE_BYTES + LOAD_SLACK) + s.adopted.as_ref().map_or(0, |(d, _)| 2 * d.len()) + 1024;
            let (changed, unconfirmed) = s.absorb(&c, compiled, main_missing, room).map_err(name)?;
            dirty |= changed;
            if unconfirmed {
                pending.push((p, c.roots.clone(), c.rotation_index));
            }
        }
        if compiled.root_epoch == s.root_epoch {
            // The running release's chain may show the stored set further along than recorded (the chain returned to
            // it since): record that position, adopted or not, so nothing can walk back from an earlier one. The
            // release is trusted for this (it only ever blocks walks, never moves the set).
            if let Some(k) = compiled.default.as_ref().and_then(|d| config::rotation_start(&d.rotation, &s.roots)) {
                if k as u64 > s.rotation_index {
                    s.rotation_index = k as u64;
                    dirty = true;
                }
            }
        }
        if compiled.root_epoch == s.root_epoch && s.adopted.is_none() && s.roots != compiled.roots {
            // A release of the same epoch after a rotation: when its default's statements lead from the stored set to
            // the compiled one (signatures checked here), starting at or after the stored position in the chain, the
            // stored set moves with it.
            if let Some(d) = compiled.default.as_ref() {
                if s.walks_forward(&d.rotation, &compiled.roots) {
                    s.roots = compiled.roots.clone();
                    s.rotation_index = compiled.rotation_index();
                    dirty = true;
                }
            }
        }
        for (p, c_roots, c_index) in pending {
            // Its revocations are kept; its root set may be left behind only when the stored set is that set or
            // strictly further along the chain: never a rollback of the root set or position it recorded.
            if !(s.roots == c_roots || s.rotation_index > c_index) {
                return Err(Refused::with(
                    "state",
                    format!(
                        "{}: unfinished write not recovered: it records a root set this release cannot confirm, at a position the stored state has not passed (run the newer release, or see KEYS.md)",
                        p.display()
                    ),
                ));
            }
        }
        // The default of this epoch lists the keys; it is the beacon's baseline only on the stored root set.
        s.default = compiled.default.clone().filter(|d| d.root_epoch == s.root_epoch);
        s.older_release = compiled.root_epoch < s.root_epoch;
        // A held beacon configuration of another root epoch or root set can never be adopted (the beacon carries no
        // rotation): it goes, so it cannot displace a current one.
        let stale = s.beacon.pending().is_some_and(|p| {
            !json::parse_envelope(p).ok().and_then(|(b, _)| config::parse_body(&b).ok()).is_some_and(|c| c.root_epoch == s.root_epoch && c.roots == s.roots)
        });
        if stale {
            s.beacon.pending.clear();
            dirty = true;
        }
        s.recovered = !candidates.is_empty();
        if dirty {
            // A recovery writes through its own temporary file, so the unfinished write stays intact until the merged
            // state is in place; the merged state is checked by the reader's own rules first.
            let tmp = if candidates.is_empty() { TMP_FILE } else { MERGE_FILE };
            // Encoded once: the same bytes are checked by the reader's rules and then written.
            let bytes = s.encode();
            drop(State::decode(s.path.clone(), &bytes)
                .map_err(|e| Refused::with("state", format!("recovery: the merged state would not load again ({e}); no file was changed")))?);
            s.durability = s.write_bytes(bytes, MAX_STATE_BYTES + LOAD_SLACK, tmp)?;
        }
        // The unfinished writes go only once their content is in a state file whose durability is confirmed; otherwise
        // they stay, and the next load merges them again (a no-op by then).
        if !candidates.is_empty() && !dirty {
            // Nothing new to write: the main file already holds everything, but an earlier rename may not be durable
            // yet, so the directory is synced before the unfinished writes go.
            if let Err(e) = sync_dir(home) {
                s.durability = Some(format!("directory sync before removing the unfinished writes: {e}"));
            }
        }
        if s.durability.is_none() {
            remove_all(&candidates);
        }
        remove_all(&garbage);
        if !marker.exists() {
            s.durability = s.durability.take().or(write_marker(&marker));
        }
        Ok(s)
    }

    /// The owner's explicit reset after the state was lost ([`MARKER_FILE`] present, no state file, no unfinished
    /// write): a fresh state from the compiled anchors. Every revocation is forgotten, so every sealed notice must be
    /// imported again (KEYS.md); a state file or an unfinished write that still exists is never overwritten.
    pub fn reset_after_loss(home: &Path, compiled: &Compiled) -> Result<State, Refused> {
        Compiled::check_anchors(compiled.chain_id, compiled.root_epoch, &compiled.roots)?;
        for name in [STATE_FILE, TMP_FILE, MERGE_FILE] {
            if home.join(name).exists() {
                return Err(Refused::with("state", format!("{name} exists: move it away first, or let the node load it")));
            }
        }
        let mut s = State::fresh(home.join(STATE_FILE), compiled);
        s.fresh = true;
        s.durability = s.write_with(MAX_STATE_BYTES, TMP_FILE)?;
        s.durability = s.durability.take().or(write_marker(&home.join(MARKER_FILE)));
        Ok(s)
    }

    /// Merges a decoded unfinished write `c` into `self` (see [`State::load`]); returns whether anything changed.
    /// `from_anchors`: `self` is the compiled anchors (the main file is missing), so `c`'s root set may also be one of
    /// the running release's own chain.
    /// Returns (changed, unconfirmed): `unconfirmed` when only the revocations were taken from a write that adopted
    /// nothing and whose root set the release cannot confirm; [`State::load`] then checks that the stored set ends up
    /// at or past it.
    /// `room`: the bytes the revoked list may grow by ([`State::revoked_room`]); beyond it, `revoked-store-full`.
    fn absorb(&mut self, c: &State, compiled: &Compiled, from_anchors: bool, room: usize) -> Result<(bool, bool), Refused> {
        let refuse = |d: &str| Err(Refused::with("state", format!("unfinished write not recovered: {d}")));
        if c.chain_id != self.chain_id || c.genesis_hash != self.genesis_hash {
            return refuse("another network");
        }
        if c.root_epoch > self.root_epoch {
            return refuse("it belongs to a newer root epoch than this release: run that release");
        }
        let mut changed = false;
        let mut room = room;
        for (k, r) in &c.revoked {
            if !self.revoked.contains_key(k) {
                let n = revoked_row(k, r).len() + usize::from(!self.revoked.is_empty());
                if n > room {
                    return Err(Refused::with("revoked-store-full", "the state file would exceed its bound"));
                }
                room -= n;
                self.revoked.insert(*k, *r);
                changed = true;
            }
        }
        // The beacon section of the write whose cursor is lower (its re-check entries with it): the walk then goes
        // over the other's blocks again, which only repeats verdicts. Held if either was; the earlier sync time.
        let beacon = {
            let lower = |b: &Beacon| b.cursor().map(|(h, _)| h);
            let mut b = if lower(&c.beacon) < lower(&self.beacon) { c.beacon.clone() } else { self.beacon.clone() };
            b.held = self.beacon.held || c.beacon.held;
            b.last_sync = self.beacon.last_sync.min(c.beacon.last_sync);
            // The held configuration of the higher (root epoch, sequence); both were verified when held, one of another
            // epoch or root set is dropped at the end of the load, and the one kept is verified again when released.
            let seq = |x: &Beacon| x.pending().and_then(|p| config::parse_body(&json::parse_envelope(p).ok()?.0).ok().map(|c| (c.root_epoch, c.sequence)));
            for o in [&self.beacon, &c.beacon] {
                if seq(o) > seq(&b) {
                    b.pending = o.pending.clone();
                }
            }
            // The administrative replay record, independently of the cursor.
            b.merge_admin(&self.beacon, &c.beacon);
            b
        };
        if beacon != self.beacon {
            self.beacon = beacon;
            changed = true;
        }
        if c.root_epoch < self.root_epoch || c.sequence < self.sequence {
            // An older write: its revocations count, its authority does not.
            return Ok((changed, false));
        }
        let verified = c.roots == self.roots
            || c.adopted.as_ref().is_some_and(|(_, a)| self.walks_forward(&a.rotation, &c.roots))
            || (c.adopted.is_none() && compiled.default.as_ref().is_some_and(|d| self.walks_forward(&d.rotation, &c.roots)))
            || (from_anchors
                && c.root_epoch == compiled.root_epoch
                && compiled.default.as_ref().is_some_and(|d| Compiled::on_chain(d, &c.roots)));
        if !verified {
            if c.adopted.is_none() && c.sequence == self.sequence {
                // A write that adopted nothing (a revocation, or a root set followed at load from a release) and that
                // the running release cannot confirm: its revocations count now; whether its root set may be left
                // behind is decided after the release's own walk.
                return Ok((changed, true));
            }
            return refuse("its root set is neither the stored one nor reached from it by signed rotation statements");
        }
        if c.sequence == self.sequence && c.adopted.as_ref().map(|a| &a.0) != self.adopted.as_ref().map(|a| &a.0) && self.adopted.is_some() {
            return refuse("another adopted document under the same sequence");
        }
        let index = if c.roots == self.roots { self.rotation_index.max(c.rotation_index) } else { c.rotation_index };
        if (c.roots.clone(), index, c.sequence) != (self.roots.clone(), self.rotation_index, self.sequence) || c.adopted != self.adopted {
            self.roots = c.roots.clone();
            self.rotation_index = index;
            self.sequence = c.sequence;
            self.adopted = c.adopted.clone();
            changed = true;
        }
        Ok((changed, false))
    }

    /// Whether `stmts` lead from the stored root set to `to`, starting at or after the stored position, every walked
    /// statement signed by the old and new thresholds (§8.5 step 6).
    fn walks_forward(&self, stmts: &[Json], to: &Roots) -> bool {
        if !config::rotation_start(stmts, &self.roots).is_some_and(|k| k as u64 >= self.rotation_index) {
            return false;
        }
        let empty = BTreeSet::new();
        matches!(config::walk_rotation(stmts, &self.roots, &self.walk_context(&self.roots, &empty)), Ok(r) if r == *to)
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
            beacon: Beacon::default(),
            default: c.default.clone(),
            older_release: false,
            recovered: false,
            fresh: false,
            durability: None,
        }
    }

    /// The reference decoder: the whole file parsed into one JSON tree, checked canonical by re-serializing it, then
    /// the same field rules. The node never calls it (it needs about ten times the file size in memory); the tests
    /// check that [`State::decode_bytes`] decides every input exactly as it does (owner decision 2026-12-03).
    pub fn decode_reference(path: PathBuf, raw: &[u8]) -> Result<State, Refused> {
        let v = parse_canonical(raw, "state")?;
        State::decode_fields(path, &v, v.get("revoked").and_then(Json::arr).map(|a| a.iter().map(|e| Ok(e.clone()))))
    }

    /// Decodes state-file bytes as the reader does (no file is touched).
    pub fn decode_bytes(path: PathBuf, raw: &[u8]) -> Result<State, Refused> {
        State::decode(path, raw)
    }

    /// The streaming decoder (owner decision 2026-12-03, memory): the top-level members and each revoked entry are
    /// parsed one at a time, so no tree of the whole file is ever built, and the same field rules as the reference
    /// apply. The file is accepted only if the decoded state encodes back to exactly its bytes (compared piece by
    /// piece, without a second copy): exactly the canonical files the reference accepts, with the same code (`state`).
    fn decode(path: PathBuf, raw: &[u8]) -> Result<State, Refused> {
        let bad = |d: &str| Refused::with("state", d.to_string());
        // Everything is bounded before it is built (review: a crafted file must not exceed the A13 term either): at
        // most the ten members, each a known key, each value within what a valid state can hold, and the revoked
        // list read one element at a time. Whatever is refused here, the reference decoder refuses too.
        let members = split_object(raw, STATE_KEYS.len()).ok_or_else(|| bad("not a canonical object"))?;
        let mut top = BTreeMap::new();
        let mut list = None;
        for (k, slice) in &members {
            let cap = match *k {
                "revoked" => usize::MAX,
                "adopted" => 2 * json::MAX_DOCUMENT + 4,
                "beacon" => BEACON_RESERVE,
                "roots" => 1024,
                k if STATE_KEYS.contains(&k) => 128,
                _ => return Err(bad("schema or keys")),
            };
            if slice.len() > cap {
                return Err(bad(k));
            }
            if *k == "revoked" {
                list = Some(*slice);
                top.insert(k.to_string(), Json::Arr(Vec::new()));
            } else {
                top.insert(k.to_string(), json::parse(slice).map_err(|d| Refused::with("state", d))?);
            }
        }
        if top.len() != members.len() {
            return Err(bad("duplicate key"));
        }
        let v = Json::Obj(top);
        let elems = ArrayIter::new(list.ok_or_else(|| bad("schema or keys"))?).ok_or_else(|| bad("revoked"))?;
        let st = State::decode_fields(
            path,
            &v,
            // A canonical row is at most 92 bytes; anything longer is refused before it is parsed (second review).
            Some(elems.map(|e| {
                e.filter(|e| e.len() <= REVOKED_ROW_MAX).ok_or_else(|| bad("revoked")).and_then(|e| json::parse(e).map_err(|d| Refused::with("state", d)))
            })),
        )?;
        let mut cmp = Cmp { raw, at: 0, ok: true };
        if !st.write_to(&mut cmp) || !cmp.ok || cmp.at != raw.len() {
            return Err(bad("not the canonical form"));
        }
        Ok(st)
    }

    fn decode_fields(path: PathBuf, v: &Json, list: Option<impl Iterator<Item = Result<Json, Refused>>>) -> Result<State, Refused> {
        let bad = |d: &str| Refused::with("state", d.to_string());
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
        let list = list.ok_or_else(|| bad("revoked"))?;
        let (mut unlisted, mut per_epoch): (BTreeMap<u64, usize>, BTreeMap<u64, usize>) = Default::default();
        let mut last = None;
        for e in list {
            let e = e?;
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
        let beacon = v.get("beacon").and_then(Beacon::from_json).ok_or_else(|| bad("beacon"))?;
        Ok(State { path, chain_id, genesis_hash, root_epoch, roots, rotation_index, sequence, adopted, revoked, beacon, default: None, older_release: false, recovered: false, fresh: false, durability: None })
    }

    /// The canonical bytes of the state file, written piece by piece in the file's key order (no JSON tree), sized
    /// exactly first; empty if an anchor were out of canonical range (which [`Compiled::new`] prevents; the writer then
    /// refuses with `compiled` instead of panicking).
    pub fn encode(&self) -> Vec<u8> {
        let mut n = Count(0);
        if !self.write_to(&mut n) {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(n.0);
        self.write_to(&mut out);
        out
    }

    /// Writes the canonical bytes of the state (the same bytes as `cjson` of its JSON value) piece by piece; false if
    /// a value is outside the canonical range (then nothing usable was written).
    fn write_to(&self, out: &mut impl Sink) -> bool {
        let max = json::MAX_JSON_INT;
        if [self.chain_id, self.root_epoch, self.rotation_index, self.sequence].iter().any(|x| *x > max) || self.revoked.values().any(|r| r.epoch > max) {
            return false;
        }
        let (Ok(beacon), Ok(roots)) = (cjson(&self.beacon.to_json()), cjson(&self.roots.to_json())) else { return false };
        out.put(b"{\"adopted\":\"");
        if let Some((d, _)) = &self.adopted {
            out.put(hex(d).as_bytes());
        }
        out.put(b"\",\"beacon\":");
        out.put(&beacon);
        out.put(format!(",\"chainId\":{},\"genesisHash\":\"{}\",\"revoked\":[", self.chain_id, hex(&self.genesis_hash)).as_bytes());
        for (i, (k, r)) in self.revoked.iter().enumerate() {
            if i > 0 {
                out.put(b",");
            }
            out.put(revoked_row(k, r).as_bytes());
        }
        out.put(b"],\"rootEpoch\":");
        out.put(format!("{},\"roots\":", self.root_epoch).as_bytes());
        out.put(&roots);
        out.put(format!(",\"rotationIndex\":{},\"schema\":\"{}\",\"sequence\":{}}}", self.rotation_index, SCHEMA_STATE, self.sequence).as_bytes());
        true
    }

    /// The reference encoder (one JSON tree, then `cjson`): the tests check that [`State::encode`] writes the same bytes.
    /// The node never calls it.
    pub fn encode_reference(&self) -> Vec<u8> {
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
                ("beacon".to_string(), self.beacon.to_json()),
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
        cjson(&v).unwrap_or_default()
    }

    /// Writes the state through `tmp_name`: `revoked-store-full` when the file without its beacon section, plus
    /// [`BEACON_RESERVE`], would exceed `limit` (so a file the reader would refuse is never written, and the beacon
    /// section always has its room); `store` on a failure before the rename; Ok(Some(reason)) when it was renamed
    /// into place but its durability is not confirmed.
    fn write_with(&self, limit: usize, tmp_name: &str) -> Result<Option<String>, Refused> {
        self.write_bytes(self.encode(), limit, tmp_name)
    }

    /// The bytes the revoked list may still grow by before [`State::write_bytes`] would refuse the state under `limit`
    /// (its rule: the file without its beacon section, plus [`BEACON_RESERVE`]).
    fn revoked_room(&self, limit: usize) -> usize {
        let mut n = Count(0);
        let section = cjson(&self.beacon.to_json()).map_or(usize::MAX, |b| b.len());
        if !self.write_to(&mut n) || section > BEACON_RESERVE {
            return 0;
        }
        limit.saturating_sub((n.0 - section).saturating_add(BEACON_RESERVE))
    }

    /// `write_with` of bytes already encoded from this state.
    fn write_bytes(&self, bytes: Vec<u8>, limit: usize, tmp_name: &str) -> Result<Option<String>, Refused> {
        let section = cjson(&self.beacon.to_json()).map_or(usize::MAX, |b| b.len());
        if bytes.is_empty() || section > BEACON_RESERVE {
            return Err(Refused::with("compiled", "the state cannot be written in canonical form (anchors out of range)"));
        }
        if bytes.len() - section + BEACON_RESERVE > limit {
            return Err(Refused::with("revoked-store-full", "the state file would exceed its bound"));
        }
        let tmp = self.path.with_file_name(tmp_name);
        write_atomic(&self.path, &tmp, &bytes).map_err(|e| Refused::with("store", format!("{}: {e}", self.path.display())))
    }

    /// Writes `next`, then makes it the state; when the write fails both the state in memory and the file are
    /// unchanged (the rename is the last step that can fail). An unconfirmed durability is kept for [`State::notes`].
    fn commit(&mut self, mut next: State) -> Result<(), Refused> {
        next.durability = next.write_with(MAX_STATE_BYTES, TMP_FILE)?;
        *self = next;
        Ok(())
    }

    /// Everything the node should report about this state (empty when all is well).
    pub fn notes(&self) -> Vec<Note> {
        let mut out = Vec::new();
        if self.older_release {
            out.push(Note::OlderEpochRelease);
        }
        if let Some(d) = &self.default {
            let statement = |st: &Json| st.get("statement").cloned();
            let start = config::rotation_start(&d.rotation, &self.roots);
            let on_chain = Compiled::on_chain(d, &self.roots);
            // Ahead: the recorded position is past the release's chain, or the adopted chain extends it.
            let ahead = self.rotation_index > d.rotation.len() as u64
                || self.adopted.as_ref().is_some_and(|(_, a)| {
                    a.rotation.len() > d.rotation.len()
                        && d.rotation.iter().zip(&a.rotation).all(|(x, y)| statement(x).is_some() && statement(x) == statement(y))
                });
            if ahead && self.roots != d.roots {
                out.push(Note::RootsAheadOfRelease);
            } else if on_chain && start.is_some_and(|k| k < d.rotation.len()) {
                out.push(Note::RootsBehindRelease);
            } else if !on_chain {
                out.push(Note::RootsOffReleaseChain);
            }
            if self.adopted.is_none() && d.roots != self.roots {
                out.push(Note::DefaultNotBaseline);
            }
        }
        if self.recovered {
            out.push(Note::RecoveredUnfinishedWrite);
        }
        if self.fresh {
            out.push(Note::FreshState);
        }
        if let Some(e) = &self.durability {
            out.push(Note::DurabilityUnconfirmed(e.clone()));
        }
        out
    }

    /// The running release's default when it shows the stored root set retired (the set appears in its chain before
    /// the end).
    fn behind_release(&self) -> Option<&Config> {
        let d = self.default.as_ref()?;
        config::rotation_start(&d.rotation, &self.roots).filter(|k| *k < d.rotation.len()).map(|_| d)
    }

    /// A context for walking rotation statements of this network and epoch (no time rule applies to a walk).
    fn walk_context<'a>(&self, roots: &'a Roots, empty: &'a BTreeSet<[u8; 20]>) -> Context<'a> {
        Context {
            chain_id: self.chain_id,
            genesis_hash: self.genesis_hash,
            root_epoch: self.root_epoch,
            roots,
            stored_sequence: 0,
            wall_clock: 0,
            head_time: 0,
            revoked: empty,
            channel: Channel::Import,
            baseline: None,
            listed: empty,
            unlisted_in_epoch: 0,
        }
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
        self.adoptable(&a)?;
        let mut next = self.clone();
        next.roots = a.roots.clone();
        // The chain ends at the adopted set, so its length is that set's position (never lowered).
        next.rotation_index = self.rotation_index.max(a.config.rotation.len() as u64);
        next.sequence = a.config.sequence;
        next.adopted = Some((doc.to_vec(), a.config.clone()));
        self.commit(next)?;
        Ok(a)
    }

    /// The store's rules for adopting a verified configuration (no effect): the known chain (`rotation-behind`), the
    /// forward position (`rotation-back`) and room to revoke every key it lists (`revoked-store-full`).
    fn adoptable(&self, a: &Accepted) -> Result<(), Refused> {
        // Forward only along the epoch's chain: a configuration that moves the root set must walk from at or after the
        // position this node has reached. §8.5 alone would let a chain cut short before a return to an earlier set
        // (signed by the set retired since) move the node back onto it.
        // Known chain (owner decision 2026-12-01, R2): when the running release shows the stored set retired, only a
        // configuration whose rotation extends the release's chain (the same statements, in order) is adopted, so the
        // retired set cannot keep or regain authority over this node on any channel.
        if let Some(d) = self.behind_release() {
            let chain = &d.rotation;
            let statement = |st: &Json| st.get("statement").cloned();
            let empty = BTreeSet::new();
            // The same statements as the release's chain, then every further statement walked, with its signatures,
            // from the release's end set (no shortcut past a statement that returns to an earlier set).
            let extends = a.config.rotation.len() >= chain.len()
                && chain.iter().zip(&a.config.rotation).all(|(x, y)| statement(x).is_some() && statement(x) == statement(y))
                && matches!(
                    config::walk_rotation_from(&a.config.rotation, chain.len(), &d.roots, &self.walk_context(&d.roots, &empty)),
                    Ok(r) if r == a.roots
                );
            if !extends {
                return Err(Refused::with(
                    "rotation-behind",
                    "the running release shows this node's root set retired: only a configuration extending its chain is adopted",
                ));
            }
        }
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
        Ok(())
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

    /// [`State::accept_beacon`] for the reader (B3). While configurations are held (VA-SPEC §8.18 item 6), a beacon
    /// configuration is verified in full, the store's adoption rules included (so junk and configurations that could
    /// not be adopted are refused at once, with the codes the walk classifies), but not adopted: the highest-sequence
    /// one that would be adopted is kept in the beacon section (in memory; written with the next write) and answered
    /// `Skip("held")`. A kept one that no longer verifies under the current state (another root set or epoch, an
    /// adoption meanwhile) is replaced whatever its sequence. [`State::release_held`] adopts it once the hold ends.
    /// Notices are never held.
    pub fn accept_beacon_gated(&mut self, to: &[u8], calldata: &[u8], wall: u64, head: u64) -> Result<BeaconVerdict, Refused> {
        if !self.beacon.held || !matches!(config::decode_beacon(to, calldata), Ok((config::KIND_CONFIG, _))) {
            return self.accept_beacon(to, calldata, wall, head);
        }
        let listed = self.listed_keys();
        match beacon_verdict(to, calldata, &self.context(&listed, Channel::Beacon, wall, head))? {
            BeaconVerdict::Config(a) => {
                self.adoptable(&a)?;
                let (_, doc) = config::decode_beacon(to, calldata)?;
                let kept = self.pending_still_adoptable(wall, head);
                if kept.is_none_or(|k| a.config.sequence > k) {
                    self.beacon.pending = doc.to_vec();
                }
                Ok(BeaconVerdict::Skip("held"))
            }
            v => Ok(v),
        }
    }

    /// A revocation notice from a canonical block the reader has not reached yet (owner decision 2026-12-03,
    /// tip-first notices during catch-up): verified in full under the current state like any beacon candidate, and
    /// applied at once only when its key is listed now (or already revoked) and the epoch's revoked keys are at least
    /// [`MAX_LISTED_KEYS`] below their bound. Anything else returns None and waits for the walk, in chain order:
    /// configurations (never adopted out of order), skipped or refused notices, notices for unlisted keys (a
    /// configuration the walk has not reached may list that key; applied now, it would take a place of the unlisted
    /// bound that chain order would not give it), and any notice near the epoch's bound (one taken early there could
    /// leave a configuration the walk has not reached without room for its keys).
    pub fn accept_notice_early(&mut self, to: &[u8], calldata: &[u8], wall: u64, head: u64) -> Result<Option<Revocation>, Refused> {
        if !matches!(config::decode_beacon(to, calldata), Ok((config::KIND_REVOCATION, _))) {
            return Ok(None);
        }
        let listed = self.listed_keys();
        // Away from the epoch's bound only (review finding): a revocation taken early must leave room for every key
        // any configuration may list, so no configuration the walk has not reached yet can be refused for it.
        let far = self.revoked_in_epoch() + 1 + MAX_LISTED_KEYS <= EPOCH_REVOKED_MAX;
        match beacon_verdict(to, calldata, &self.context(&listed, Channel::Beacon, wall, head)) {
            Ok(BeaconVerdict::Revocation(r)) if r.already_revoked => Ok(Some(r)),
            Ok(BeaconVerdict::Revocation(r)) if r.listed && far => self.revoke(r).map(Some),
            _ => Ok(None),
        }
    }

    /// Owner decision 2026-12-03: the administrative end of the hold (`pocold presence-import --end-hold`), for observer
    /// and non-mining nodes too, without a check-in. `doc` is verified in full under the current state like an import
    /// (network, epoch, rotation walk and position, signatures and threshold, expiry, a future issue time, the store's
    /// adoption rules), then:
    /// - its sequence must be at or above the stored one, and at or above the held beacon configuration's when that
    ///   one still verifies in full under the current state (merely parsed or unverified candidates never count);
    /// - at the stored sequence, only the adopted document itself is accepted (and verified again); at the held
    ///   configuration's sequence, only that document;
    /// - it must have been issued at most [`ADMIN_MAX_AGE`] ago;
    /// - the request (`at`, `id`) must be newer than the last one processed (one-time processing).
    ///
    /// On success one write adopts it (if newer), ends the hold, drops the held configuration (superseded), records
    /// the sync time and the request, so nothing goes back: roots, position, sequence and revocations only move
    /// forward. Returns (the sequence, whether it was adopted now). On any refusal nothing changes.
    pub fn end_hold(&mut self, doc: &[u8], wall: u64, head: u64, request: (u64, [u8; 32])) -> Result<(u64, bool), Refused> {
        if !self.beacon.held {
            return Err(Refused::with("not-held", "configurations are not held: nothing to end"));
        }
        // A recorded time more than a minute ahead of the clock (one that was ahead and was corrected) is not
        // trusted, as for the sync time: the id and the caller's window of a few minutes still make each request
        // count once (review finding: otherwise no request could pass until the clock caught up).
        let floor = if self.beacon.admin_at > wall.saturating_add(60) { 0 } else { self.beacon.admin_at };
        if request.0 <= floor || self.beacon.admin_seen(&request.1) {
            return Err(Refused::with("replay", "the request is not newer than the last one processed"));
        }
        let listed = self.listed_keys();
        let same = self.adopted.as_ref().is_some_and(|(d, _)| d == doc);
        let mut ctx = self.context(&listed, Channel::Import, wall, head);
        if same {
            // The adopted document, verified again under the current time (expiry, issue time) and state.
            ctx.stored_sequence = self.sequence.saturating_sub(1);
        }
        let a = verify_config(doc, &ctx)?;
        let now = ctx.now();
        if !same {
            self.adoptable(&a)?;
        }
        if let Some(held) = self.pending_still_adoptable(wall, head) {
            if held > a.config.sequence {
                return Err(Refused::with("below-held", "a verified held configuration has a higher sequence"));
            }
            if held == a.config.sequence && self.beacon.pending() != Some(doc) {
                return Err(Refused::with("conflict", "another verified configuration is held at this sequence"));
            }
        }
        if a.config.issued_at.saturating_add(ADMIN_MAX_AGE) < now {
            return Err(Refused::with("stale", "issued more than 100 days ago"));
        }
        let mut next = self.clone();
        if !same {
            next.roots = a.roots.clone();
            next.rotation_index = self.rotation_index.max(a.config.rotation.len() as u64);
            next.sequence = a.config.sequence;
            next.adopted = Some((doc.to_vec(), a.config.clone()));
        }
        next.beacon.held = false;
        next.beacon.pending.clear();
        next.beacon.last_sync = next.beacon.last_sync.max(wall);
        next.beacon.admin_prev = self.beacon.admin_id;
        (next.beacon.admin_at, next.beacon.admin_id) = request;
        next.beacon.admin_sequence = a.config.sequence;
        next.beacon.admin_sha256 = super::admin::document_sha256(doc);
        self.commit(next)?;
        Ok((a.config.sequence, !same))
    }

    /// The sequence of the held configuration if it would still be adopted under the current state.
    fn pending_still_adoptable(&self, wall: u64, head: u64) -> Option<u64> {
        let p = self.beacon.pending()?;
        let listed = self.listed_keys();
        let call = config::beacon_calldata(config::KIND_CONFIG, p);
        match beacon_verdict(&config::beacon_address(), &call, &self.context(&listed, Channel::Beacon, wall, head)) {
            Ok(BeaconVerdict::Config(a)) if self.adoptable(&a).is_ok() => Some(a.config.sequence),
            _ => None,
        }
    }

    /// Adopts the held beacon configuration, if any, after verifying it again under the current state (B6: once a
    /// successful HTTPS or check-in round ends the hold, which the caller clears). It stays held when the attempt
    /// fails locally (`store`, `compiled`), so a failed write loses nothing; any other verdict ends it.
    pub fn release_held(&mut self, wall: u64, head: u64) -> Option<Result<BeaconVerdict, Refused>> {
        let doc = self.beacon.pending()?.to_vec();
        let r = self.accept_beacon(&config::beacon_address(), &config::beacon_calldata(config::KIND_CONFIG, &doc), wall, head);
        if !matches!(&r, Err(e) if matches!(e.code, "store" | "compiled")) {
            self.beacon.pending.clear();
        }
        Some(r)
    }

    /// Whether a beacon document names a root epoch above the stored one (it may verify after a root-epoch release).
    pub fn newer_epoch(&self, to: &[u8], calldata: &[u8]) -> bool {
        let epoch = || -> Option<u64> {
            let (_, doc) = config::decode_beacon(to, calldata).ok()?;
            let (raw, _) = json::parse_envelope(doc).ok()?;
            parse_canonical(&raw, "body-canonical").ok()?.get("rootEpoch")?.int()
        };
        epoch().is_some_and(|e| e > self.root_epoch)
    }

    /// The generations of the three conditions a skipped candidate may wait for (roots, epoch, room; see
    /// [`REASON_ROOTS`]): the root set with its position and epoch; the epoch; the listed keys (the sequence and the
    /// compiled default of this epoch) with the epoch.
    pub fn generations(&self) -> [[u8; 32]; 3] {
        let h = |parts: &[&[u8]]| crate::hashes::keccak256(&parts.concat());
        let epoch = self.root_epoch.to_be_bytes();
        let default = self.default.as_ref().map(|d| [&d.sequence.to_be_bytes()[..], &d.issued_at.to_be_bytes(), &d.not_after.to_be_bytes(), &d.roots.hash()].concat()).unwrap_or_default();
        [
            h(&[b"roots", &epoch, &self.roots.hash(), &self.rotation_index.to_be_bytes()]),
            h(&[b"epoch", &epoch]),
            h(&[b"room", &epoch, &self.sequence.to_be_bytes(), &default]),
        ]
    }

    /// The reasons whose condition changed since their entries were last re-checked.
    pub fn rescan_due(&self) -> u8 {
        let (g, m) = (self.generations(), self.beacon.rescan_marks);
        (0..3).filter(|i| g[*i] != m[*i]).fold(0, |a, i| a | (1 << i))
    }

    /// A digest of everything a beacon document's verdict depends on besides the document and the clock: the epoch,
    /// the root set and its position, the sequence (so the adopted configuration, the baseline and the listed keys), and
    /// the compiled default of this epoch. The reader republishes its view whenever it changes. (The hold is not part
    /// of it: held configurations are kept apart, already verified.)
    pub fn generation(&self) -> [u8; 32] {
        let mut b = Vec::with_capacity(128);
        for x in [self.root_epoch, self.rotation_index, self.sequence] {
            b.extend_from_slice(&x.to_be_bytes());
        }
        b.extend_from_slice(&self.roots.hash());
        if let Some(d) = &self.default {
            b.extend_from_slice(&[1]);
            for x in [d.sequence, d.issued_at, d.not_after] {
                b.extend_from_slice(&x.to_be_bytes());
            }
            b.extend_from_slice(&d.roots.hash());
        }
        crate::hashes::keccak256(&b)
    }

    /// The beacon reader's progress.
    pub fn beacon(&self) -> &Beacon {
        &self.beacon
    }
    /// The beacon reader's progress, changed in memory only: it is written with the next change of the state or by
    /// [`State::save_beacon`]. The reader changes it only after every candidate before the new cursor has its verdict.
    pub fn beacon_mut(&mut self) -> &mut Beacon {
        &mut self.beacon
    }
    /// Writes the state with its current beacon section. Nothing else changes, so the load-time room applies.
    pub fn save_beacon(&mut self) -> Result<(), Refused> {
        self.durability = self.write_with(MAX_STATE_BYTES + LOAD_SLACK, TMP_FILE)?;
        Ok(())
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

pub(super) fn unhex(s: &str) -> Option<Vec<u8>> {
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

/// Replaces `path` with `bytes` through the temporary file `tmp` in the same directory, durably where the platform
/// allows (VA-SPEC §8.18 item 2):
/// - the temporary file is created new (any stale one removed first; mode 0600 on Unix, write-through on Windows),
///   written and flushed (`fsync`, F_FULLFSYNC on Apple, FlushFileBuffers on Windows);
/// - Unix: the directory is synced before the rename (so the unfinished write survives for recovery) and after it;
/// - Windows: the rename is MoveFileExW with MOVEFILE_WRITE_THROUGH (std's rename as the fallback, which also
///   handles a target held open by a scanner), then the renamed file is flushed.
///
/// An error before the rename leaves `path` unchanged and removes the temporary file. After the rename the new file
/// is the state, so a failed sync is returned as Ok(Some(reason)) — durability unconfirmed — never as an error that
/// would let memory and disk disagree.
pub fn write_atomic(path: &Path, tmp: &Path, bytes: &[u8]) -> std::io::Result<Option<String>> {
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let mut unconfirmed: Vec<String> = Vec::new();
    let written = (|| {
        match std::fs::remove_file(tmp) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let mut f = new_file(tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        if let Err(e) = sync_dir(&dir) {
            unconfirmed.push(format!("directory sync before the rename: {e}"));
        }
        if let Some(note) = rename_durably(tmp, path)? {
            unconfirmed.push(note);
        }
        Ok(())
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(tmp);
        return Err(e);
    }
    if let Err(e) = sync_dir(&dir) {
        unconfirmed.push(format!("directory sync after the rename: {e}"));
    }
    if cfg!(windows) {
        if let Err(e) = std::fs::OpenOptions::new().write(true).open(path).and_then(|f| f.sync_all()) {
            unconfirmed.push(format!("flush of the renamed file: {e}"));
        }
    }
    Ok((!unconfirmed.is_empty()).then(|| unconfirmed.join("; ")))
}

#[cfg(unix)]
fn new_file(p: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(p)
}

#[cfg(windows)]
fn new_file(p: &Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_WRITE_THROUGH)
        .open(p)
}

#[cfg(not(any(unix, windows)))]
fn new_file(p: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new().write(true).create_new(true).open(p)
}

#[cfg(unix)]
pub(crate) fn sync_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY).open(dir)?.sync_all()
}

/// Windows has no directory sync through std; the write-through rename and the flush of the renamed file stand in.
#[cfg(not(unix))]
fn sync_dir(_dir: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Renames `from` over `to`; Ok(Some(reason)) when it fell back to a rename without write-through.
#[cfg(windows)]
fn rename_durably(from: &Path, to: &Path) -> std::io::Result<Option<String>> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH};
    let wide = |p: &Path| p.as_os_str().encode_wide().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (f, t) = (wide(from), wide(to));
    // SAFETY: both are NUL-terminated UTF-16 paths that outlive the call.
    if unsafe { MoveFileExW(f.as_ptr(), t.as_ptr(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) } != 0 {
        return Ok(None);
    }
    let first = std::io::Error::last_os_error();
    std::fs::rename(from, to)?;
    Ok(Some(format!("write-through rename failed ({first}); renamed without write-through")))
}

#[cfg(not(windows))]
fn rename_durably(from: &Path, to: &Path) -> std::io::Result<Option<String>> {
    std::fs::rename(from, to).map(|_| None)
}

/// Reads `path` within the reader's bound: None when it does not exist, `state` when it cannot be read or is too large.
fn read_bounded(path: &Path) -> Result<Option<Vec<u8>>, Refused> {
    let f = match std::fs::File::open(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Refused::with("state", format!("cannot open {}: {e}", path.display()))),
        Ok(f) => f,
    };
    let mut raw = Vec::new();
    f.take((MAX_STATE_BYTES + LOAD_SLACK) as u64 + 1)
        .read_to_end(&mut raw)
        .map_err(|e| Refused::with("state", format!("cannot read {}: {e}", path.display())))?;
    if raw.len() > MAX_STATE_BYTES + LOAD_SLACK {
        return Err(Refused::with("state", format!("{} is too large", path.display())));
    }
    Ok(Some(raw))
}

/// Writes the creation marker once (best effort: a failure is reported as unconfirmed durability).
fn write_marker(marker: &Path) -> Option<String> {
    if marker.exists() {
        return None;
    }
    let done = new_file(marker).and_then(|mut f| {
        f.write_all(b"pocol presence state created\n")?;
        f.sync_all()
    });
    match done.and_then(|_| sync_dir(marker.parent().unwrap_or(Path::new(".")))) {
        Ok(()) => None,
        Err(e) => Some(format!("creation marker: {e}")),
    }
}

fn remove_all(paths: &[PathBuf]) {
    for p in paths {
        let _ = std::fs::remove_file(p);
    }
}

/// Where the streaming encoder writes.
trait Sink {
    fn put(&mut self, b: &[u8]);
}
impl Sink for Vec<u8> {
    fn put(&mut self, b: &[u8]) {
        self.extend_from_slice(b);
    }
}
/// Counts the bytes (to size the output exactly).
struct Count(usize);
impl Sink for Count {
    fn put(&mut self, b: &[u8]) {
        self.0 += b.len();
    }
}
/// Compares against existing bytes (the decoder's canonical check, without a second copy).
struct Cmp<'a> {
    raw: &'a [u8],
    at: usize,
    ok: bool,
}
impl Sink for Cmp<'_> {
    fn put(&mut self, b: &[u8]) {
        if self.ok && self.raw.get(self.at..self.at + b.len()) == Some(b) {
            self.at += b.len();
        } else {
            self.ok = false;
        }
    }
}

/// The end (exclusive) of the JSON value starting at `i` in canonical-form bytes (no whitespace, strings without
/// escapes): strings, nesting and scalars are skipped without building anything. Depth is bounded as in `json`.
fn value_end(b: &[u8], mut i: usize) -> Option<usize> {
    let mut depth = 0usize;
    loop {
        match *b.get(i)? {
            b'"' => {
                i += 1 + b[i + 1..].iter().position(|c| *c == b'"')? + 1;
            }
            b'{' | b'[' => {
                depth += 1;
                if depth > json::MAX_DEPTH {
                    return None;
                }
                i += 1;
                continue;
            }
            b'}' | b']' => {
                depth = depth.checked_sub(1)?;
                i += 1;
            }
            _ => {
                while i < b.len() && !matches!(b[i], b',' | b'}' | b']' | b':') {
                    i += 1;
                }
            }
        }
        if depth == 0 {
            return Some(i);
        }
        while i < b.len() && matches!(b[i], b',' | b':') {
            i += 1;
        }
    }
}

/// The members of a top-level object in canonical-form bytes: (key, value bytes), in order; None beyond `max`.
fn split_object(b: &[u8], max: usize) -> Option<Vec<(&str, &[u8])>> {
    if b.first() != Some(&b'{') || b.last() != Some(&b'}') {
        return None;
    }
    let mut out = Vec::new();
    let mut i = 1;
    if b.get(i) == Some(&b'}') {
        return (i + 1 == b.len()).then_some(out);
    }
    loop {
        if b.get(i) != Some(&b'"') {
            return None;
        }
        let end = i + 1 + b[i + 1..].iter().position(|c| *c == b'"')?;
        let key = std::str::from_utf8(&b[i + 1..end]).ok()?;
        if b.get(end + 1) != Some(&b':') {
            return None;
        }
        let v = end + 2;
        let e = value_end(b, v)?;
        if out.len() == max {
            return None;
        }
        out.push((key, &b[v..e]));
        match b.get(e)? {
            b',' => i = e + 1,
            b'}' if e + 1 == b.len() => return Some(out),
            _ => return None,
        }
    }
}

/// The elements of an array in canonical-form bytes, one at a time: `Some(bytes)`, or `None` once for a malformed
/// array (after which nothing more). Nothing is collected.
struct ArrayIter<'a> {
    b: &'a [u8],
    i: usize,
    done: bool,
}

impl<'a> ArrayIter<'a> {
    fn new(b: &'a [u8]) -> Option<ArrayIter<'a>> {
        if b.first() != Some(&b'[') || b.last() != Some(&b']') || b.len() < 2 {
            return None;
        }
        Some(ArrayIter { b, i: 1, done: b.len() == 2 })
    }
}

impl<'a> Iterator for ArrayIter<'a> {
    type Item = Option<&'a [u8]>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let b = self.b;
        let at = self.i;
        let next = value_end(b, at).and_then(|e| match b.get(e)? {
            b',' if e + 1 < b.len() - 1 => Some((e, false)),
            b']' if e + 1 == b.len() => Some((e, true)),
            _ => None,
        });
        match next {
            Some((e, last)) => {
                self.i = e + 1;
                self.done = last;
                Some(Some(&b[at..e]))
            }
            None => {
                self.done = true;
                Some(None)
            }
        }
    }
}

/// The longest canonical revoked row ({"epoch":<16 digits>,"key":"<0x + 40>","listed":false} is 92 bytes).
const REVOKED_ROW_MAX: usize = 128;

/// One entry of the stored revoked list, in canonical form.
fn revoked_row(k: &[u8; 20], r: &RevokedKey) -> String {
    format!("{{\"epoch\":{},\"key\":\"{}\",\"listed\":{}}}", r.epoch, hex(k), r.listed)
}
