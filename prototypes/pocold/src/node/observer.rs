//! Observer mode (Stage 4 PR B5; VA-SPEC §8.10–§8.12, §8.21). Node-local, never consensus. Off by default.
//!
//! With `node::Limits::observer` set (and the chain beacon reader of B3 running, whose adopted configuration and
//! revoked set it reads), the node runs a presence observer:
//! - **The check-in listener** (`observer` thread, Unix only: one `poll` loop over non-blocking sockets, never a thread
//!   per connection; `listen`): Hello → Challenge → Presence → Result, or Hello → Challenge → GetConfig → Config…,
//!   under admission per source group (hashed under an hourly key; no address is ever stored), a global and a
//!   per-group challenge budget with a share reserved for ticket holders, and the 256 places of about 3 s each.
//! - **Attestations and batches**: an accepted Presence becomes an attestation (the country from the GeoIP reader's
//!   `locate`, never `lookup`); the loopback-only `pocol_presence` call ([`rpc`]) hands out at most one signed batch
//!   at a time, its `batchSeq` persisted before it is handed out, and deletes it on `ackThrough` (D2).
//! - **`pocol_presenceVerify`** ([`rpc`]): the stateless check of a batch against the node's adopted configuration,
//!   revoked set and canonical anchors (D3); the caller keeps the replay and nonce state.
//! - **The GeoIP manager** (`observer-geoip` thread): opens the database under the provenance rule (D5), checks it for
//!   replacement every ten minutes and when the adopted configuration changes, and swaps it only after full
//!   validation (D6).
//! - **The notice archive** (`observer-notices.json`, D7): the last verified revocation notices, served to miners
//!   in configuration fetches after being verified again; it never grants trust and never restores anything.
//!
//! Isolation: the consensus thread does one bounded, panic-guarded thing per new head ([`Link::on_head`]): it reads
//! the head state's active list and each member's status word, and the newly canonical (hash, time) pairs, and
//! publishes them. Everything else runs on the observer's own threads or the work port's connection threads; every
//! failure changes only this module's status.
// The listener's helpers are unused where the listener is not built (observer mode is Unix only in B5).
#![cfg_attr(not(unix), allow(dead_code))]
pub mod wire;
#[cfg(unix)]
mod listen;

use super::beacon::{NoticeSink, View, ViewSource};
use super::geoip::{self, Database};
use super::presence::config::{self, Channel, Config, Context, Observer};
use super::presence::store::write_atomic;
use super::{now_s, Node};
use pocol_lp4_execution::txsign::Key;
use revm::primitives::B256;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv6Addr, SocketAddr, SocketAddrV6};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use wire::{Attestation, Batch};

/// Places: connections held at once (revision 4 §7.5).
pub const PLACES: usize = 256;
/// Places one source group (IPv4 /16, IPv6 /32) may hold (provisionally approved, 2026-12-04).
pub const PER_GROUP: usize = 16;
/// The share of the challenge budget reserved for ticket holders, in percent (provisionally approved).
pub const TICKET_SHARE_PCT: u64 = 25;
/// A ticket's lifetime, seconds (owner decision 2026-12-05: two hours).
pub const TICKET_LIFETIME: u64 = 7_200;
/// Consumed ticket ids remembered until their expiry (approved 2026-12-04, kept 2026-12-05). When full, a new ticket
/// is not honoured (its holder is admitted as one without a ticket): no unexpired id is ever forgotten.
pub const TICKET_IDS: usize = 32_768;
/// At most one ticket is issued to an eligible record per this many seconds (owner decision 2026-12-05), whether or
/// not its attestations are accepted more often; an accepted Presence within it gets Result 0 without a ticket. So a
/// record holds at most TICKET_LIFETIME / TICKET_GAP = 24 unexpired ids in the table.
pub const TICKET_GAP: u64 = 300;
/// The pre-ticket stage: a Hello must arrive within this time of the accept.
pub const PRE_TICKET: Duration = Duration::from_millis(500);
/// How long a check-in connection is held at most.
pub const PLACE_HOLD: Duration = Duration::from_secs(3);
/// How long a configuration fetch may take at most (up to 17 frames of at most 65,552 bytes).
pub const CONFIG_HOLD: Duration = Duration::from_secs(15);
/// Configuration fetches served at once (each holds at most one frame buffer).
pub const CONFIG_SERVING_MAX: usize = 16;
/// Challenges issued per second overall, and the bucket's depth.
pub const CHALLENGE_RATE: u64 = 128;
pub const CHALLENGE_BURST: u64 = 256;
/// Challenges per second for one source group without a ticket, and that bucket's depth.
pub const GROUP_RATE: u64 = 4;
pub const GROUP_BURST: u64 = 16;
/// Source groups tracked at once; beyond, new groups share one overflow entry under the same limits.
pub const GROUPS_MAX: usize = 8192;
/// Answered sNonces remembered until their Challenge's notAfter (at most CHALLENGE_LIFETIME plus the anchor's clock
/// tolerance ahead, plus the whole-second pruning lag): the challenge budget bounds them to this. A full table answers
/// retry (never forgets one early).
pub const SNONCES_MAX: usize = (CHALLENGE_BURST + CHALLENGE_RATE * (wire::CHALLENGE_LIFETIME + wire::CLOCK_TOLERANCE + 4)) as usize + PLACES;
/// Tokens a group's bucket loses for a Presence that is provably not the miner's (a bad signature, another record, a
/// replayed sNonce, another record's ticket).
pub const FAIL_PENALTY: f64 = 3.0;
/// Configuration fetches one group may be served at once (of CONFIG_SERVING_MAX), so eight groups are needed to hold
/// them all.
pub const CONFIG_PER_GROUP: usize = 2;
/// Seconds before an accepted record is attested again (a miner checks in once per intervalSec, at least 60 s).
pub const RECORD_GAP: u64 = 60;
/// Connections accepted per turn of the loop, and the pause after an accept error (no descriptor left, …).
pub const ACCEPT_BATCH: usize = 64;
pub const ACCEPT_PAUSE: Duration = Duration::from_millis(100);
/// Attestations waiting for a batch; beyond, check-ins are answered Result 1 (retry).
pub const PENDING_MAX: usize = 2_000;
/// Public check-in addresses (`--checkin-public`).
pub const PUBLIC_MAX: usize = 4;
/// The GeoIP replacement and eligibility check (D6).
pub const RELOAD: Duration = Duration::from_secs(600);
/// Canonical anchors remembered for `pocol_presenceVerify`: an attestation is fresh for at most the compiled maximum
/// freshSec (11,700 s) plus 300 s, so this covers every acceptable anchor at one block a second.
pub const RING: usize = 12_288;
/// Active-list members whose status word is read per head (the registry bounds the list far below it).
pub const ELIGIBLE_MAX: usize = 65_536;
/// The notice archive: documents and file bytes (D7).
pub const NOTICES_MAX: usize = 16;
pub const NOTICES_FILE_MAX: usize = 1 << 20;
/// `pocol_presenceVerify` calls running at once (each holds one batch and its anchors).
pub const VERIFY_ACTIVE: usize = 2;
/// `acceptedSNonces` a verify call may pass (below the RPC parser's JSON_VALUES_MAX).
pub const ACCEPTED_SNONCES_MAX: usize = 1_024;
/// A batch is re-signed this long before it would be stale at the aggregator.
pub const RESIGN_MARGIN: u64 = 120;
/// The observer threads' stack (signing and recovery need little).
pub const STACK: usize = 1 << 20;
/// Files in the engine home.
pub const FILE_BATCHES: &str = "observer-batches.json";
/// Written once, before the first batch state is persisted (the B2/B3 creation-marker approach; no batch is handed
/// out while it cannot be written): with it present, a missing batch file means the sequence state was lost (or the
/// first write failed), never a first start (batching then fails closed).
pub const FILE_BATCHES_MARKER: &str = "observer-batches.created";
pub const FILE_NOTICES: &str = "observer-notices.json";
/// A13: one attestation held in memory (its fields, the country Vec, the queue slot and the allocator's rounding).
pub const ATTESTATION_BYTES: usize = 512;
/// A13: one source group's entry, one remembered ticket id, one remembered sNonce, one anchor (map and ring); each
/// table entry at twice its slot (a hash map's capacity runs up to twice its length, and both copies live while it
/// grows).
pub const GROUP_BYTES: usize = 256;
pub const TICKET_ID_BYTES: usize = 128;
pub const SNONCE_BYTES: usize = 192;
pub const ANCHOR_BYTES: usize = 160;
/// A13: one connection's state besides its frame buffers (its socket, stage, Challenge, ticket and timers).
pub const CONN_BYTES: usize = 2_048;
/// A13: the validation overhead of a GeoIP load besides its own buffer (the reader hashes in place; the Database and
/// its strings), and the eligible-record snapshot per member.
pub const GEOIP_OVERHEAD: usize = 64 << 10;
pub const ELIGIBLE_BYTES: usize = 64;

/// Whether this build carries compiled presence anchors (gate G3). None exists yet, so `pocold run` refuses every
/// observer option (D1); tests set `node::Limits::observer` directly.
pub const RELEASE_HAS_ANCHORS: bool = false;

/// Test knobs (the defaults are the constants above; a test shrinks them to reach the bounds quickly).
#[derive(Clone, Debug)]
pub struct Tune {
    pub places: usize,
    pub per_group: usize,
    pub challenge_rate: u64,
    pub challenge_burst: u64,
    pub group_rate: u64,
    pub group_burst: u64,
    pub pending_max: usize,
    pub ticket_ids: usize,
    pub reload: Duration,
    /// Tests only: accept loopback and private public addresses and sources (a local test has no public address).
    pub allow_local: bool,
    /// Tests only: the address `locate` is asked about instead of the connection's (a loopback test has no public
    /// source). Never set outside tests; the CLI has no way to set it.
    pub test_source: Option<IpAddr>,
    /// Seconds before an accepted record is attested again (RECORD_GAP; tests shorten it).
    pub record_gap: u64,
    /// Seconds between two tickets issued to one record (TICKET_GAP; tests shorten it).
    pub ticket_gap: u64,
}

impl Default for Tune {
    fn default() -> Self {
        Tune {
            places: PLACES,
            per_group: PER_GROUP,
            challenge_rate: CHALLENGE_RATE,
            challenge_burst: CHALLENGE_BURST,
            group_rate: GROUP_RATE,
            group_burst: GROUP_BURST,
            pending_max: PENDING_MAX,
            ticket_ids: TICKET_IDS,
            reload: RELOAD,
            allow_local: false,
            test_source: None,
            record_gap: RECORD_GAP,
            ticket_gap: TICKET_GAP,
        }
    }
}

/// What observer mode runs with (`--observer-key-credential`, `--checkin-listen`, `--checkin-public`, `--geoip`,
/// `--observer-id`).
#[derive(Clone)]
pub struct Settings {
    /// The engine home (the presence state's directory): `observer-batches.json` and `observer-notices.json`.
    pub home: PathBuf,
    pub key: Arc<Key>,
    pub id: String,
    pub listen: SocketAddr,
    pub public: Vec<SocketAddr>,
    pub geoip: PathBuf,
    pub chain_id: u64,
    pub genesis_hash: [u8; 32],
    pub tune: Tune,
}

impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("observer::Settings").field("id", &self.id).field("key", &hex(&self.key.address().0 .0)).finish_non_exhaustive()
    }
}

/// Whether an address may be one of the observer's public check-in addresses (D4): the answer filter of §8.9 for
/// a native address (a NAT64 literal is refused here and added by the node itself), unless `allow_local`.
pub fn public_ok(a: &SocketAddr, allow_local: bool) -> Result<(), String> {
    if a.port() == 0 {
        return Err(format!("{a}: port 0"));
    }
    let ip = canonical_ip(a.ip());
    if let IpAddr::V6(v) = ip {
        if v.segments()[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
            return Err(format!("{a}: a NAT64 form; give the IPv4 address (its 64:ff9b::/96 form is added automatically)"));
        }
    }
    if allow_local {
        return Ok(());
    }
    match config::parse_endpoint(&endpoint_text(a)) {
        Ok(config::Endpoint::Ip(..)) => Ok(()),
        _ => Err(format!("{a}: not a public address (the endpoint filter of VA-SPEC §8.9)")),
    }
}

/// An address in the endpoint grammar (`IPv4:port`, `[IPv6]:port`, RFC 5952).
fn endpoint_text(a: &SocketAddr) -> String {
    match canonical_ip(a.ip()) {
        IpAddr::V4(v) => format!("{v}:{}", a.port()),
        IpAddr::V6(v) => format!("[{v}]:{}", a.port()),
    }
}

/// IPv4-mapped IPv6 as IPv4 (what `x_bytes` writes as `::ffff:a.b.c.d`).
fn canonical_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v) => v.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(IpAddr::V6(v)),
        v => v,
    }
}

/// S (§8.9, D4): each public address's X, and for an IPv4 address also the X of its `64:ff9b::/96` form.
pub fn s_set(public: &[SocketAddr]) -> Vec<[u8; 18]> {
    let mut s = Vec::new();
    for a in public {
        let a = SocketAddr::new(canonical_ip(a.ip()), a.port());
        s.push(wire::x_bytes(&a));
        if let IpAddr::V4(v) = a.ip() {
            let o = v.octets();
            let nat64 = Ipv6Addr::new(0x64, 0xff9b, 0, 0, 0, 0, u16::from_be_bytes([o[0], o[1]]), u16::from_be_bytes([o[2], o[3]]));
            s.push(wire::x_bytes(&SocketAddr::V6(SocketAddrV6::new(nat64, a.port(), 0, 0))));
        }
    }
    s.sort();
    s.dedup();
    s
}

impl Settings {
    /// The checks `pocold run` and `Node::open` apply.
    pub fn check(&self) -> Result<(), String> {
        if !config::id_ok(&self.id) {
            return Err(format!("--observer-id {:?}: not an observer id (1 to 32 of a-z 0-9 -)", self.id));
        }
        if self.public.is_empty() || self.public.len() > PUBLIC_MAX {
            return Err(format!("--checkin-public: give 1 to {PUBLIC_MAX} public IP:PORT addresses"));
        }
        for a in &self.public {
            public_ok(a, self.tune.allow_local).map_err(|e| format!("--checkin-public {e}"))?;
        }
        if self.tune.places == 0 || self.tune.places > PLACES || self.tune.per_group == 0 {
            return Err("observer admission bounds out of range".into());
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------------------------
// What the consensus thread publishes.
// ---------------------------------------------------------------------------------------------------------------

/// The head and its eligible records (status 1, not a tomb, bond held or accruing), published per new head.
#[derive(Debug, Default)]
pub struct Snapshot {
    pub height: u64,
    pub hash: [u8; 32],
    pub ts: u64,
    pub eligible: HashSet<[u8; 20]>,
    /// The active list was longer than ELIGIBLE_MAX (never on a real registry).
    pub truncated: bool,
}

/// Recent canonical blocks: height → (hash, time), and hash → height.
#[derive(Default)]
struct Ring {
    by_height: std::collections::BTreeMap<u64, ([u8; 32], u64)>,
    by_hash: HashMap<[u8; 32], u64>,
}

impl Ring {
    fn drop_above(&mut self, h: u64) {
        let gone = self.by_height.split_off(&(h + 1));
        for (_, (x, _)) in gone {
            self.by_hash.remove(&x);
        }
    }
    fn put(&mut self, h: u64, hash: [u8; 32], ts: u64) {
        if let Some((old, _)) = self.by_height.insert(h, (hash, ts)) {
            self.by_hash.remove(&old);
        }
        self.by_hash.insert(hash, h);
        while self.by_height.len() > RING {
            if let Some((_, (x, _))) = self.by_height.pop_first() {
                self.by_hash.remove(&x);
            }
        }
    }
    fn time_of(&self, hash: &[u8; 32]) -> Option<u64> {
        self.by_hash.get(hash).and_then(|h| self.by_height.get(h)).filter(|(x, _)| x == hash).map(|(_, t)| *t)
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Batches (D2).
// ---------------------------------------------------------------------------------------------------------------

struct Batches {
    path: PathBuf,
    tmp: PathBuf,
    marker: PathBuf,
    /// The highest batchSeq persisted (for any key of this observer: one sequence serves all, so it only grows).
    last_seq: u64,
    /// Set when the sequence state could not be established (lost or unreadable): no batch is made and no attestation
    /// is taken until the owner recovers it (VA-SPEC §8.21 item 6). The rest of the observer and the node run on.
    failed: Option<(&'static str, String)>,
    /// Whether the creation marker is known to exist (written once, before the first persisted state).
    marked: bool,
    /// The batch handed out and not yet acknowledged (at most one), with its bytes.
    outstanding: Option<(Batch, Vec<u8>)>,
    /// The highest batchSeq handed out since this start (an ack above it is refused: never delete what was not sent).
    served_max: u64,
    acked_through: u64,
    pending: VecDeque<Attestation>,
    last_created: u64,
    created: u64,
    resigned: u64,
    dropped_stale: u64,
    /// Outstanding batches dropped because the adopted state disqualifies their own key or entry, and the last reason.
    dropped_invalid: u64,
    last_dropped: Option<&'static str>,
    write_error: Option<String>,
}

fn batches_json(last_seq: u64, outstanding: Option<&[u8]>) -> Vec<u8> {
    serde_json::to_vec(&json!({"version":1,"lastBatchSeq":last_seq,"outstanding":outstanding.map(hex)})).unwrap_or_default()
}

/// The owner's recovery of a lost or unreadable sequence state (VA-SPEC §8.21 item 6), named in status and errors.
pub const BATCH_RECOVERY: &str = "stop the node; write observer-batches.json as {\"version\":1,\"lastBatchSeq\":N,\"outstanding\":null} \
with N at least the highest batchSeq this observer ever issued under any key: the largest of the aggregator's highest accepted, \
any batchSeq the gateway or aggregator received or holds in any state, any surviving copy (observer-batches.json.tmp, backups, \
logs) and, if the clock may have run ahead, (t + 1) * 2^16 for the latest Unix time t in seconds it may have shown; start the node \
(VA-SPEC §8.21 item 6)";

/// Writes the creation marker once (the B2/B3 pattern): a new file, synced, and its directory synced. Ok(None) when
/// written or already there; Ok(Some(note)) when written but its durability is unconfirmed; Err when not written.
fn write_marker(marker: &Path) -> Result<Option<String>, String> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    match o.open(marker) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(None),
        Err(e) => Err(format!("{FILE_BATCHES_MARKER}: {e}")),
        Ok(mut f) => {
            f.write_all(b"pocol observer batch state created\n").and_then(|_| f.sync_all()).map_err(|e| format!("{FILE_BATCHES_MARKER}: {e}"))?;
            let dir = marker.parent().unwrap_or(Path::new("."));
            match std::fs::File::open(dir).and_then(|d| d.sync_all()) {
                Ok(()) => Ok(None),
                Err(e) => Ok(Some(format!("{FILE_BATCHES_MARKER}: directory sync: {e}"))),
            }
        }
    }
}

impl Batches {
    fn empty(home: &Path) -> Batches {
        Batches {
            path: home.join(FILE_BATCHES),
            tmp: home.join(format!("{FILE_BATCHES}.tmp")),
            marker: home.join(FILE_BATCHES_MARKER),
            last_seq: 0,
            failed: None,
            marked: false,
            outstanding: None,
            served_max: 0,
            acked_through: 0,
            pending: VecDeque::new(),
            last_created: 0,
            created: 0,
            resigned: 0,
            dropped_stale: 0,
            dropped_invalid: 0,
            last_dropped: None,
            write_error: None,
        }
    }

    /// Loads `observer-batches.json`. Missing without the creation marker: a first start (0). Missing with the marker
    /// (`batch-state-lost`), unreadable or malformed (`batch-state`): the last batchSeq is unknown, and a lost state
    /// with a clock set back could reuse one, so batching fails closed (never a silent reset); the owner recovers it
    /// (BATCH_RECOVERY). A loaded state without the marker (the marker's own write was lost) gets it now.
    fn load(home: &Path) -> Batches {
        let mut b = Batches::empty(home);
        match Batches::read(&mut b) {
            Ok(()) => {}
            Err((code, detail)) => b.failed = Some((code, detail)),
        }
        b
    }

    fn read(b: &mut Batches) -> Result<(), (&'static str, String)> {
        let bad = |d: String| ("batch-state", format!("{FILE_BATCHES}: {d}"));
        let raw = match read_bounded(&b.path, 2 * wire::BATCH_MAX_BYTES + 4096) {
            Ok(Some(r)) => r,
            Ok(None) => {
                return match b.marker.try_exists() {
                    Ok(false) => Ok(()),
                    Ok(true) => Err(("batch-state-lost", format!("{FILE_BATCHES} is missing but {FILE_BATCHES_MARKER} exists: the batch sequence state was lost"))),
                    Err(e) => Err(bad(format!("cannot check {FILE_BATCHES_MARKER}: {e}"))),
                };
            }
            Err(e) => return Err(bad(e)),
        };
        let v: Value = serde_json::from_slice(&raw).map_err(|_| bad("not JSON".into()))?;
        if v["version"] != 1 {
            return Err(bad("unknown version".into()));
        }
        b.last_seq = v["lastBatchSeq"].as_u64().filter(|s| *s < u64::MAX).ok_or(bad("lastBatchSeq".into()))?;
        match &v["outstanding"] {
            Value::Null => {}
            Value::String(h) => {
                let raw = unhex(h).ok_or(bad("outstanding".into()))?;
                // A batch that no longer decodes, or names a sequence above the file's, is dropped (its attestations
                // are lost; nothing is ever handed out under a sequence that was not persisted).
                if let Ok(batch) = wire::decode_batch(&raw) {
                    if batch.batch_seq <= b.last_seq {
                        b.outstanding = Some((batch, raw));
                    }
                }
            }
            _ => return Err(bad("outstanding".into())),
        }
        b.mark();
        Ok(())
    }

    /// The creation marker, once (a failure is reported in status and retried at the next write).
    fn mark(&mut self) {
        if self.marked {
            return;
        }
        match write_marker(&self.marker) {
            Ok(note) => {
                self.marked = true;
                if note.is_some() {
                    self.write_error = note;
                }
            }
            Err(e) => self.write_error = Some(e),
        }
    }

    /// Ok(None): written and synced; Ok(Some(note)): written, durability unconfirmed; Err: not written. `presence`
    /// makes sure the creation marker exists before it persists a batch; a state written otherwise (an acknowledgement)
    /// tries to write it too.
    fn persist(&mut self, last_seq: u64, outstanding: Option<&[u8]>) -> Result<Option<String>, String> {
        match write_atomic(&self.path, &self.tmp, &batches_json(last_seq, outstanding)) {
            Ok(note) => {
                self.write_error = note.clone();
                self.mark();
                Ok(note)
            }
            Err(e) => {
                self.write_error = Some(e.to_string());
                Err(format!("{FILE_BATCHES}: {e}"))
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The notice archive (D7).
// ---------------------------------------------------------------------------------------------------------------

/// The last verified revocation notices, newest last. Written by the beacon worker (through its sink), read by the
/// listener. Never authoritative: the presence state holds the revocations.
pub struct Archive {
    path: PathBuf,
    tmp: PathBuf,
    docs: Mutex<Vec<Arc<Vec<u8>>>>,
    /// Bumped on every change (the listener's validated copy follows it).
    generation: AtomicU64,
    status: Mutex<Value>,
}

impl Archive {
    fn open(home: &Path) -> Archive {
        let a = Archive {
            path: home.join(FILE_NOTICES),
            tmp: home.join(format!("{FILE_NOTICES}.tmp")),
            docs: Mutex::new(Vec::new()),
            generation: AtomicU64::new(1),
            status: Mutex::new(json!({"state":"empty"})),
        };
        // A missing or corrupted archive is an empty one (D7): it only serves, so nothing is lost but the copies.
        let loaded = match read_bounded(&a.path, NOTICES_FILE_MAX) {
            Ok(None) => json!({"state":"empty"}),
            Ok(Some(raw)) => match Archive::decode(&raw) {
                Some(d) => {
                    let n = d.len();
                    *lock(&a.docs) = d;
                    json!({"state":"loaded","notices":n})
                }
                None => json!({"state":"corrupt","detail":"ignored; rebuilt from the notices verified from now on"}),
            },
            Err(e) => json!({"state":"unreadable","detail":e}),
        };
        *lock(&a.status) = loaded;
        a
    }

    fn decode(raw: &[u8]) -> Option<Vec<Arc<Vec<u8>>>> {
        let v: Value = serde_json::from_slice(raw).ok()?;
        if v["version"] != 1 {
            return None;
        }
        let list = v["notices"].as_array()?;
        if list.len() > NOTICES_MAX {
            return None;
        }
        list.iter().map(|x| x.as_str().and_then(unhex).filter(|d| !d.is_empty() && d.len() <= super::presence::json::MAX_DOCUMENT).map(Arc::new)).collect()
    }

    fn encode(docs: &[Arc<Vec<u8>>]) -> Vec<u8> {
        serde_json::to_vec(&json!({"version":1,"notices":docs.iter().map(|d|hex(d)).collect::<Vec<_>>()})).unwrap_or_default()
    }

    /// A notice verified by the beacon worker (in effect in the state already): kept once, newest last, at most
    /// NOTICES_MAX and NOTICES_FILE_MAX bytes of file, written atomically. A write failure leaves the copy in memory
    /// and is reported; it changes nothing else.
    pub fn add(&self, doc: &[u8]) {
        let bytes = {
            let mut docs = lock(&self.docs);
            if docs.iter().any(|d| d.as_slice() == doc) {
                return;
            }
            docs.push(Arc::new(doc.to_vec()));
            while docs.len() > NOTICES_MAX || (docs.len() > 1 && Archive::encode(&docs).len() > NOTICES_FILE_MAX) {
                docs.remove(0);
            }
            if Archive::encode(&docs).len() > NOTICES_FILE_MAX {
                docs.clear();
            }
            self.generation.fetch_add(1, Ordering::SeqCst);
            Archive::encode(&docs)
        };
        let st = match write_atomic(&self.path, &self.tmp, &bytes) {
            Ok(None) => json!({"state":"written","notices":lock(&self.docs).len()}),
            Ok(Some(note)) => json!({"state":"written","notices":lock(&self.docs).len(),"durability":note}),
            Err(e) => json!({"state":"write-failed","detail":e.to_string(),"notices":lock(&self.docs).len()}),
        };
        *lock(&self.status) = st;
    }

    fn snapshot(&self) -> (u64, Vec<Arc<Vec<u8>>>) {
        let d = lock(&self.docs).clone();
        (self.generation.load(Ordering::SeqCst), d)
    }
}

/// The archived notices that verify under the current adopted state and whose key that state holds as revoked (so
/// serving one can never tell a miner more than the node itself has applied), newest first.
fn validated_notices(docs: &[Arc<Vec<u8>>], v: &View, chain_id: u64, genesis_hash: [u8; 32]) -> Vec<Arc<Vec<u8>>> {
    let listed: BTreeSet<[u8; 20]> = v.adopted.as_ref().map(|c| c.listed_keys()).unwrap_or_default();
    let ctx = Context {
        chain_id,
        genesis_hash,
        root_epoch: v.root_epoch,
        roots: &v.roots,
        stored_sequence: v.sequence,
        wall_clock: now_s(),
        head_time: 0,
        revoked: &v.revoked,
        channel: Channel::CheckIn,
        baseline: v.adopted.as_ref(),
        listed: &listed,
        unlisted_in_epoch: 0,
    };
    let mut out: Vec<Arc<Vec<u8>>> =
        docs.iter().filter(|d| matches!(config::verify_revocation(d, &ctx), Ok(r) if v.revoked.contains_key(&r.key))).cloned().collect();
    out.reverse();
    out.truncate(NOTICES_MAX);
    out
}

/// For tests: how many of `docs` would be served under `v`.
pub fn served_notice_count(docs: &[Vec<u8>], v: &View, chain_id: u64, genesis_hash: [u8; 32]) -> usize {
    validated_notices(&docs.iter().cloned().map(Arc::new).collect::<Vec<_>>(), v, chain_id, genesis_hash).len()
}

// ---------------------------------------------------------------------------------------------------------------
// Shared state.
// ---------------------------------------------------------------------------------------------------------------

/// The GeoIP database in use and why (or why none is).
#[derive(Default)]
struct Geo {
    db: Option<Arc<Database>>,
    /// The identity (device, inode, size, mtime, ctime) of the file the database in use was adopted from. A refused
    /// candidate never sets it, so it is read again at every later check (Codex review, PR #134).
    ident: Option<[i128; 5]>,
    status: Value,
    loads: u64,
    /// Candidates refused (each a full load: at most one per check, every RELOAD or on a configuration change).
    refused: u64,
}

/// Counters for status (no address, record or nonce in any of them).
#[derive(Default)]
pub struct Counters {
    pub accepted_conns: AtomicU64,
    pub refused_places: AtomicU64,
    pub refused_group: AtomicU64,
    pub hello_timeouts: AtomicU64,
    pub frame_errors: AtomicU64,
    pub x_not_local: AtomicU64,
    pub retry: AtomicU64,
    pub budget_refused: AtomicU64,
    pub challenges: AtomicU64,
    pub tickets_honoured: AtomicU64,
    pub tickets_refused: AtomicU64,
    pub presences_ok: AtomicU64,
    pub presences_refused: AtomicU64,
    pub not_eligible: AtomicU64,
    pub located: AtomicU64,
    pub not_locatable: AtomicU64,
    pub config_fetches: AtomicU64,
    pub notices_served: AtomicU64,
    pub revoked_closed: AtomicU64,
    pub verify_calls: AtomicU64,
    pub verify_busy: AtomicU64,
    pub hook_panics: AtomicU64,
    pub hook_micros_max: AtomicU64,
    pub hook_micros_total: AtomicU64,
    pub hook_calls: AtomicU64,
    pub loop_micros_max: AtomicU64,
    pub unanswered: AtomicU64,
    pub late: AtomicU64,
    pub record_gap: AtomicU64,
    pub withheld: AtomicU64,
    /// Tickets not looked at because the observer could not attest when the Hello came (its standing, its database,
    /// batching, a full record table): the Challenge is granted as one without a ticket, the ticket kept.
    pub tickets_deferred: AtomicU64,
    /// Accepted Presences answered without a new ticket (TICKET_GAP, or the issuance table full).
    pub tickets_withheld: AtomicU64,
    /// Presences answered retry because batching is off (`Batches::failed`).
    pub batching_off: AtomicU64,
}

pub(crate) struct Shared {
    s: Settings,
    view: ViewSource,
    snap: Mutex<Arc<Snapshot>>,
    ring: Mutex<Ring>,
    batches: Mutex<Batches>,
    /// Attestations the listener made, waiting to be moved into `batches` (never held across a write).
    inbox: Mutex<VecDeque<Attestation>>,
    inbox_len: AtomicUsize,
    pending_len: AtomicUsize,
    geo: Mutex<Geo>,
    /// The listener asks the GeoIP manager for a check now (the adopted configuration changed).
    geo_wake: AtomicBool,
    archive: Arc<Archive>,
    stop: AtomicBool,
    verifying: AtomicUsize,
    /// False while the batch sequence state is not established (`Batches::failed`): no attestation is taken.
    batching: AtomicBool,
    pub(crate) counters: Counters,
    state: Mutex<Value>,
}

/// The handle the work port's connection threads use for `pocol_presence` and `pocol_presenceVerify`.
#[derive(Clone)]
pub struct Handle(Arc<Shared>);

impl std::fmt::Debug for Handle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("observer::Handle")
    }
}

/// The node's side. Dropping it stops the observer's threads.
pub struct Link {
    shared: Arc<Shared>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn hex(b: &[u8]) -> String {
    const D: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(2 + 2 * b.len());
    s.push_str("0x");
    for x in b {
        s.push(D[(x >> 4) as usize] as char);
        s.push(D[(x & 15) as usize] as char);
    }
    s
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    let s = s.strip_prefix("0x")?;
    if s.len() % 2 != 0 || !s.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

/// A regular file of at most `max` bytes (opened without blocking on Unix, so a FIFO cannot stall the start); None
/// when absent.
fn read_bounded(path: &Path, max: usize) -> Result<Option<Vec<u8>>, String> {
    use std::io::Read;
    let f = match open_nonblocking(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let m = f.metadata().map_err(|e| e.to_string())?;
    if !m.is_file() || m.len() > max as u64 {
        return Err("not a regular file within its bound".into());
    }
    let mut raw = Vec::with_capacity(m.len() as usize);
    f.take(max as u64 + 1).read_to_end(&mut raw).map_err(|e| e.to_string())?;
    if raw.len() > max {
        return Err("grew past its bound".into());
    }
    Ok(Some(raw))
}

#[cfg(unix)]
fn open_nonblocking(p: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY).open(p)
}

#[cfg(not(unix))]
fn open_nonblocking(p: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::open(p)
}

/// Whether the observer's key is its entry's active key, its standby key, or why it may not answer at all (no
/// adopted configuration, no entry, the entry or the key revoked, the key not listed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyRole {
    Active,
    Standby,
}

pub(crate) fn key_role(v: &View, id: &str, key: &[u8; 20]) -> Result<(KeyRole, Observer), &'static str> {
    let c = v.adopted.as_ref().ok_or("no-config")?;
    let e = c.observers.iter().find(|o| o.id == id).ok_or("not-listed")?;
    if e.revoked {
        return Err("entry-revoked");
    }
    if v.revoked.contains_key(key) {
        return Err("key-revoked");
    }
    match e.keys.iter().position(|k| k == key) {
        Some(0) => Ok((KeyRole::Active, e.clone())),
        Some(_) => Ok((KeyRole::Standby, e.clone())),
        None => Err("key-not-listed"),
    }
}

/// Whether the configuration is unexpired and the entry within its window at `now`: a Presence needs both.
pub(crate) fn may_attest(c: &Config, e: &Observer, now: u64) -> bool {
    now < c.not_after && e.active_from <= now && now < e.not_after
}

impl Link {
    /// Loads the batch state, opens the notice archive, and starts the listener (Unix) and the GeoIP manager. A
    /// failure is reported in status; the node runs on either way.
    pub fn start(s: Settings, view: ViewSource) -> Link {
        let archive = Arc::new(Archive::open(&s.home));
        // A batch state that cannot be established fails batching only (Batches::failed): the listener still serves
        // configuration fetches and answers Presences retry, and pocol_presenceVerify runs.
        let batches = Batches::load(&s.home);
        let batching = batches.failed.is_none();
        let shared = Arc::new(Shared {
            s,
            view,
            snap: Mutex::new(Arc::new(Snapshot::default())),
            ring: Mutex::new(Ring::default()),
            batches: Mutex::new(batches),
            inbox: Mutex::new(VecDeque::new()),
            inbox_len: AtomicUsize::new(0),
            pending_len: AtomicUsize::new(0),
            geo: Mutex::new(Geo { status: json!({"state":"not loaded"}), ..Default::default() }),
            geo_wake: AtomicBool::new(false),
            archive,
            stop: AtomicBool::new(false),
            verifying: AtomicUsize::new(0),
            batching: AtomicBool::new(batching),
            counters: Counters::default(),
            state: Mutex::new(json!({"state":"starting"})),
        });
        let mut link = Link { shared: shared.clone(), threads: Vec::new() };
        if let Err(e) = shared.s.check() {
            *lock(&shared.state) = json!({"state":"failed","code":"settings","detail":e});
            return link;
        }
        if cfg!(not(unix)) {
            *lock(&shared.state) = json!({"state":"failed","code":"platform","detail":"observer mode runs on Unix only in this release"});
            return link;
        }
        let sh = shared.clone();
        match crate::threads::spawn("observer-geoip", STACK, move || geo_manager(sh)) {
            Ok(h) => link.threads.push(h),
            Err(e) => {
                *lock(&shared.state) = json!({"state":"failed","code":"thread","detail":e.to_string()});
                return link;
            }
        }
        #[cfg(unix)]
        {
            let sh = shared.clone();
            match std::net::TcpListener::bind(shared.s.listen) {
                Err(e) => *lock(&shared.state) = json!({"state":"failed","code":"bind","detail":e.to_string()}),
                Ok(l) => {
                    let local = l.local_addr().ok();
                    // Set before the thread starts, so a failure it reports (randomness, the listener) is never
                    // overwritten.
                    *lock(&shared.state) = json!({"state":"listening","listen":local.map(|a|a.to_string())});
                    match crate::threads::spawn("observer", STACK, move || listen::run(sh, l)) {
                        Ok(h) => {
                            link.threads.push(h);
                        }
                        Err(e) => *lock(&shared.state) = json!({"state":"failed","code":"thread","detail":e.to_string()}),
                    }
                }
            }
        }
        link
    }

    /// The sink the beacon reader hands verified notices to (D7).
    pub fn notice_sink(&self) -> NoticeSink {
        let a = self.shared.archive.clone();
        Arc::new(move |doc: &[u8]| a.add(doc))
    }

    /// The handle for the work port.
    pub fn handle(&self) -> Handle {
        Handle(self.shared.clone())
    }

    /// The consensus thread's hook after a new head (`fork_h`: the last height the old and new heads share; 0 at
    /// start). Bounded (one status word per active-list member, at most RING anchors), panic-guarded, and never
    /// waiting on the observer (each lock it takes is held by others only for a copy or a swap).
    pub fn on_head(&self, n: &Node, fork_h: u64) {
        let t = std::time::Instant::now();
        let r = catch_unwind(AssertUnwindSafe(|| {
            let head = n.chain.head();
            let (height, hash, ts) = (head.height, head.hash, head.ts);
            // Eligibility from the head state (§8.11 `not-eligible`): the active list, each member's status word.
            let mut snap = Snapshot { height, hash, ts, ..Default::default() };
            if let Some(view) = n.chain.view_of(&hash) {
                use pocol_lp4_execution::apply;
                let v = view.v();
                let ids = apply::active_list(v);
                snap.truncated = ids.len() > ELIGIBLE_MAX;
                let reg = apply::registry();
                for id in ids.into_iter().take(ELIGIBLE_MAX) {
                    let w0 = v.slot(&reg, &apply::record_slot(id)).to_le_bytes::<32>();
                    // status (bits 0..8) = 1, tomb (8..16) = 0, bond state (16..24) HELD (1) or ACCRUING (4).
                    if w0[0] == 1 && w0[1] == 0 && (w0[2] == 1 || w0[2] == 4) {
                        snap.eligible.insert(id.0 .0);
                    }
                }
            }
            *lock(&self.shared.snap) = Arc::new(snap);
            // The anchors: the newly canonical blocks (a reorg drops what it abandoned).
            let mut ring = lock(&self.shared.ring);
            let low = height.saturating_sub(RING as u64 - 1);
            let from = if ring.by_height.is_empty() { low } else { fork_h.saturating_add(1).max(low) };
            ring.drop_above(from.saturating_sub(1));
            for h in from..=height {
                if let Some(e) = n.chain.canonical_at(h) {
                    ring.put(h, e.hash, e.ts);
                }
            }
        }));
        let us = t.elapsed().as_micros() as u64;
        let c = &self.shared.counters;
        c.hook_calls.fetch_add(1, Ordering::Relaxed);
        c.hook_micros_total.fetch_add(us, Ordering::Relaxed);
        c.hook_micros_max.fetch_max(us, Ordering::Relaxed);
        if r.is_err() {
            c.hook_panics.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Status for `pocol_status` (`observer`): no address, record, nonce or ticket.
    pub fn status(&self) -> Value {
        status_of(&self.shared)
    }
}

fn status_of(sh: &Shared) -> Value {
    let c = &sh.counters;
    let l = |a: &AtomicU64| a.load(Ordering::Relaxed);
    let mut st = lock(&sh.state).clone();
    let key = sh.s.key.address().0 .0;
    let role = sh.view.view().map(|v| match key_role(&v, &sh.s.id, &key) {
        Ok((KeyRole::Active, _)) => "active",
        Ok((KeyRole::Standby, _)) => "standby",
        Err(e) => e,
    });
    // Never waits on the batch lock (pocol_presence holds it across a synced write; status runs on the consensus
    // thread).
    let batches = match sh.batches.try_lock() {
        Err(std::sync::TryLockError::WouldBlock) => json!({"busy":true}),
        r => {
        let b = match r {
            Ok(g) => g,
            Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => unreachable!(),
        };
        let failed = b.failed.as_ref().map(|(code, detail)| json!({"state":"failed","code":code,"detail":detail,"recovery":BATCH_RECOVERY}));
        json!({"state":failed.is_none().then_some("ready"),"failed":failed,"lastBatchSeq":b.failed.is_none().then_some(b.last_seq),"outstanding":b.outstanding.as_ref().map(|(x,_)|x.batch_seq),
            "pending":b.pending.len()+sh.inbox_len.load(Ordering::Relaxed),"ackedThrough":b.acked_through,"created":b.created,"resigned":b.resigned,
            "droppedStale":b.dropped_stale,"droppedInvalid":b.dropped_invalid,"lastDropped":b.last_dropped,"writeError":b.write_error})
        }
    };
    let snap = lock(&sh.snap).clone();
    let anchors = lock(&sh.ring).by_height.len();
    let geo = {
        let g = lock(&sh.geo);
        let mut v = g.status.clone();
        if let Value::Object(m) = &mut v {
            m.insert("loads".into(), json!(g.loads));
            m.insert("refusedLoads".into(), json!(g.refused));
        }
        v
    };
    if let Value::Object(m) = &mut st {
        m.insert("observerId".into(), json!(sh.s.id));
        m.insert("key".into(), json!(hex(&key)));
        m.insert("keyRole".into(), json!(role.unwrap_or("no-view")));
        m.insert("geoip".into(), geo);
        m.insert("notices".into(), lock(&sh.archive.status).clone());
        m.insert("batches".into(), batches);
        m.insert("head".into(), json!({"height":snap.height,"time":snap.ts,"eligibleRecords":snap.eligible.len(),"truncated":snap.truncated,"anchors":anchors}));
        m.insert(
            "counters".into(),
            json!({"accepted":l(&c.accepted_conns),"refusedPlaces":l(&c.refused_places),"refusedGroup":l(&c.refused_group),"helloTimeouts":l(&c.hello_timeouts),
                "frameErrors":l(&c.frame_errors),"xNotLocal":l(&c.x_not_local),"retry":l(&c.retry),"budgetRefused":l(&c.budget_refused),"challenges":l(&c.challenges),
                "ticketsHonoured":l(&c.tickets_honoured),"ticketsRefused":l(&c.tickets_refused),"presencesOk":l(&c.presences_ok),"presencesRefused":l(&c.presences_refused),
                "notEligible":l(&c.not_eligible),"located":l(&c.located),"notLocatable":l(&c.not_locatable),"configFetches":l(&c.config_fetches),
                "noticesServed":l(&c.notices_served),"revokedClosed":l(&c.revoked_closed),"verifyCalls":l(&c.verify_calls),"verifyBusy":l(&c.verify_busy),
                "loopMicrosMax":l(&c.loop_micros_max),"unanswered":l(&c.unanswered),"late":l(&c.late),"recordGap":l(&c.record_gap),"withheld":l(&c.withheld),
                "ticketsDeferred":l(&c.tickets_deferred),"ticketsWithheld":l(&c.tickets_withheld),"batchingOff":l(&c.batching_off)}),
        );
        let calls = l(&c.hook_calls).max(1);
        m.insert("hook".into(), json!({"calls":l(&c.hook_calls),"panics":l(&c.hook_panics),"microsMax":l(&c.hook_micros_max),"microsMean":l(&c.hook_micros_total)/calls}));
    }
    st
}

// ---------------------------------------------------------------------------------------------------------------
// The GeoIP manager (D5, D6).
// ---------------------------------------------------------------------------------------------------------------

/// The provenance rule on an opened file or a directory (D5): owned by this process's user or by root, and writable
/// by neither its group nor others.
#[cfg(unix)]
pub fn trusted(m: &std::fs::Metadata) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid has no preconditions.
    let euid = unsafe { libc::geteuid() };
    if m.uid() != euid && m.uid() != 0 {
        return Err("owned by another user (it must be owned by the node's user or by root)".into());
    }
    if m.mode() & 0o022 != 0 {
        return Err("writable by its group or by others".into());
    }
    Ok(())
}

#[cfg(not(unix))]
pub fn trusted(_: &std::fs::Metadata) -> Result<(), String> {
    Err("observer mode runs on Unix only in this release".into())
}

/// The file's identity (D6: an atomic replacement changes the inode; an in-place write changes ctime, which no
/// writer can set back).
#[cfg(unix)]
fn ident(m: &std::fs::Metadata) -> [i128; 5] {
    use std::os::unix::fs::MetadataExt;
    [m.dev() as i128, m.ino() as i128, m.size() as i128, m.mtime() as i128 * 1_000_000_000 + m.mtime_nsec() as i128, m.ctime() as i128 * 1_000_000_000 + m.ctime_nsec() as i128]
}

#[cfg(not(unix))]
fn ident(m: &std::fs::Metadata) -> [i128; 5] {
    [0, 0, m.len() as i128, 0, 0]
}

/// Every directory on the way to the database must be trusted too, else its owner could swap the file, and so must
/// every symlink on the way (its owner could repoint it): the literal path is walked component by component from the
/// root; a directory must be trusted (or sticky with a trusted owner, as `/tmp`: others cannot rename or remove what
/// they do not own); a symlink must be owned by a trusted user, and its target is walked the same way (at most 16
/// links). The opened descriptor is checked again at the open.
fn trusted_dirs(path: &Path) -> Result<(), String> {
    let mut links = 0;
    walk_trusted(path, &mut links)
}

fn walk_trusted(path: &Path, links: &mut usize) -> Result<(), String> {
    let abs = if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir().map_err(|e| e.to_string())?.join(path) };
    let mut cur = PathBuf::new();
    let comps: Vec<_> = abs.components().collect();
    for (i, c) in comps.iter().enumerate() {
        match c {
            std::path::Component::ParentDir => {
                cur.pop();
                continue;
            }
            std::path::Component::CurDir => continue,
            _ => cur.push(c.as_os_str()),
        }
        let last = i + 1 == comps.len();
        let m = std::fs::symlink_metadata(&cur).map_err(|e| format!("{}: {e}", cur.display()))?;
        if m.file_type().is_symlink() {
            *links += 1;
            if *links > 16 {
                return Err(format!("{}: too many symlinks", abs.display()));
            }
            // A symlink's own mode bits mean nothing (Linux: always 0777); its owner decides where it points.
            if !owner_trusted(&m) {
                return Err(format!("symlink {}: owned by another user", cur.display()));
            }
            let target = std::fs::read_link(&cur).map_err(|e| format!("{}: {e}", cur.display()))?;
            let base = cur.parent().map(Path::to_path_buf).unwrap_or_default();
            let next = if target.is_absolute() { target } else { base.join(target) };
            walk_trusted(&next, links)?;
            cur = std::fs::canonicalize(&cur).map_err(|e| format!("{}: {e}", cur.display()))?;
        } else if !last || m.is_dir() {
            if let Err(e) = trusted(&m) {
                if !sticky_and_owned(&m) {
                    return Err(format!("directory {}: {e}", cur.display()));
                }
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn owner_trusted(m: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid has no preconditions.
    let euid = unsafe { libc::geteuid() };
    m.uid() == 0 || m.uid() == euid
}

#[cfg(not(unix))]
fn owner_trusted(_: &std::fs::Metadata) -> bool {
    false
}

#[cfg(unix)]
fn sticky_and_owned(m: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid has no preconditions.
    let euid = unsafe { libc::geteuid() };
    m.mode() & 0o1000 != 0 && (m.uid() == 0 || m.uid() == euid)
}

#[cfg(not(unix))]
fn sticky_and_owned(_: &std::fs::Metadata) -> bool {
    false
}

/// The minimum release of the adopted configuration (empty: none).
fn min_release_of(v: Option<&View>) -> Option<String> {
    v.and_then(|v| v.adopted.as_ref()).map(|c| c.geoip_min_release.clone()).filter(|m| !m.is_empty())
}

fn geo_manager(sh: Arc<Shared>) {
    let mut next = std::time::Instant::now();
    let mut last: Option<(Option<String>, u64)> = None;
    while !sh.stop.load(Ordering::SeqCst) {
        let view = sh.view.view();
        let key = (min_release_of(view.as_deref()), view.as_ref().map_or(0, |v| v.sequence));
        let changed = last.as_ref() != Some(&key);
        if std::time::Instant::now() >= next || changed || sh.geo_wake.swap(false, Ordering::SeqCst) {
            if catch_unwind(AssertUnwindSafe(|| geo_check(&sh, key.0.as_deref()))).is_err() {
                lock(&sh.geo).status = json!({"state":"no-eligible-database","reason":"panic"});
            }
            last = Some(key);
            next = std::time::Instant::now() + sh.s.tune.reload;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// One check: the file's identity, a full load of a changed file (the old database serves meanwhile), and the
/// eligibility of what is in use, re-evaluated every time (D6).
fn geo_check(sh: &Shared, min: Option<&str>) {
    let now = now_s();
    let path = &sh.s.geoip;
    let (cur_ident, mut db) = {
        let g = lock(&sh.geo);
        (g.ident, g.db.clone())
    };
    let mut refusal: Option<Value> = None;
    let seen = std::fs::metadata(path).map(|m| ident(&m));
    let mut new_ident = cur_ident;
    let mut loaded = false;
    match &seen {
        Err(e) => refusal = Some(json!({"code":"io","detail":format!("{}: {e}", path.display())})),
        // A file other than the one the database in use came from, or any file while none is in use. A candidate
        // refused before is a candidate again: what refused it may have changed without the file changing (a
        // db-future release at a month boundary, a directory's owner or mode corrected, the adopted configuration, a
        // transient I/O error), so it is retried at every check, which runs every RELOAD and on each change of the
        // adopted configuration (never more often: one candidate buffer beside the database in use, as A13 counts).
        Ok(i) if Some(*i) != cur_ident || db.is_none() => {
            // A candidate: provenance (directories, then the opened descriptor), then the full validation; the
            // database in use keeps serving while it loads.
            let r = trusted_dirs(path).map_err(|d| geoip::Refused { code: "provenance", detail: d }).and_then(|_| Database::open_checked(path, &trusted));
            loaded = true;
            match r {
                Ok(cand) => match cand.check_release(min, now) {
                    // Adopted: only now is the file's identity the one in use.
                    Ok(()) => {
                        db = Some(Arc::new(cand));
                        new_ident = Some(*i);
                    }
                    Err(code) => refusal = Some(json!({"code":code,"detail":format!("release {} refused", cand.release())})),
                },
                Err(r) => refusal = Some(json!({"code":r.code,"detail":r.detail})),
            }
        }
        Ok(_) => {}
    }
    let mut g = lock(&sh.geo);
    if loaded && refusal.is_some() {
        g.refused += 1;
    }
    // The last refusal stays visible until a later one replaces it.
    let refusal = refusal.or_else(|| g.status.get("lastRefusal").cloned().filter(|v| !v.is_null()));
    g.status = match (&db, db.as_ref().map(|d| d.check_release(min, now))) {
        (Some(d), Some(Ok(()))) => json!({"state":"eligible","release":d.release(),"sourceSha256":hex(&d.source_sha256()),
            "recordsSha256":hex(&d.records_sha256()),"bytes":d.bytes(),"minRelease":min,"lastRefusal":refusal}),
        (Some(d), Some(Err(code))) => json!({"state":"no-eligible-database","reason":code,"release":d.release(),"minRelease":min,"lastRefusal":refusal}),
        _ => json!({"state":"no-eligible-database","reason":refusal.as_ref().and_then(|n|n["code"].as_str()).unwrap_or("not-loaded"),"minRelease":min,"lastRefusal":refusal}),
    };
    // A database that is no longer eligible is released (D6: kept only while eligible).
    g.db = db.filter(|d| d.check_release(min, now).is_ok());
    g.ident = new_ident;
    if loaded {
        g.loads += 1;
    }
}

/// The database to locate with, if one is eligible now under the adopted configuration (D6); else the reason.
pub(crate) fn geo_for(sh: &Shared, min: Option<&str>, now: u64) -> Result<Arc<Database>, &'static str> {
    let db = lock(&sh.geo).db.clone().ok_or("no-database")?;
    db.check_release(min, now)?;
    Ok(db)
}

// ---------------------------------------------------------------------------------------------------------------
// The listener's entry points.
// ---------------------------------------------------------------------------------------------------------------

/// Publishes the pending count under the inbox lock (the listener's push reads it under the same lock).
fn publish_pending(sh: &Shared, b: &Batches) {
    let _q = lock(&sh.inbox);
    sh.pending_len.store(b.pending.len(), Ordering::SeqCst);
}

impl Shared {
    /// Whether attestations can be batched (the batch sequence state is established).
    pub(crate) fn batching(&self) -> bool {
        self.batching.load(Ordering::Relaxed)
    }
    /// Whether a new attestation still fits (pending + inbox below the bound).
    pub(crate) fn room(&self) -> bool {
        self.pending_len.load(Ordering::SeqCst) + self.inbox_len.load(Ordering::SeqCst) < self.s.tune.pending_max
    }
    /// Queues an attestation if the waiting ones (pending and inbox) are below the bound, checked under the inbox
    /// lock (pocol_presence updates the pending count under the same lock when it drains the inbox).
    pub(crate) fn push(&self, a: Attestation) -> bool {
        let mut q = lock(&self.inbox);
        if self.pending_len.load(Ordering::SeqCst) + q.len() >= self.s.tune.pending_max {
            return false;
        }
        q.push_back(a);
        self.inbox_len.store(q.len(), Ordering::SeqCst);
        true
    }
    pub(crate) fn snapshot(&self) -> Arc<Snapshot> {
        lock(&self.snap).clone()
    }
    pub(crate) fn settings(&self) -> &Settings {
        &self.s
    }
    pub(crate) fn view(&self) -> Option<Arc<View>> {
        self.view.view()
    }
    pub(crate) fn stopping(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }
    pub(crate) fn min_release(&self, v: &View) -> Option<String> {
        min_release_of(Some(v))
    }
}

/// Validated notices for the listener, recomputed when the archive or the adopted state changes (D7: revalidated
/// before they are served), with their Config frames and the adopted configuration's, encoded once and shared by
/// every fetch.
pub(crate) struct NoticeCache {
    /// The archive generation and the view they were validated under (a weak reference: its address cannot be reused
    /// while held, and no superseded view is kept alive).
    key: Option<(u64, std::sync::Weak<View>)>,
    /// The notices' Config frames (kind 2), newest first.
    pub(crate) frames: Vec<Arc<Vec<u8>>>,
    /// The adopted configuration's sequence and Config frame (kind 1).
    pub(crate) config: Option<(u64, Arc<Vec<u8>>)>,
}

impl NoticeCache {
    pub(crate) fn new() -> NoticeCache {
        NoticeCache { key: None, frames: Vec::new(), config: None }
    }
    pub(crate) fn refresh(&mut self, sh: &Shared, v: &Arc<View>) {
        let (generation, docs) = sh.archive.snapshot();
        if self.key.as_ref().is_some_and(|(g, k)| *g == generation && std::sync::Weak::ptr_eq(k, &Arc::downgrade(v))) {
            return;
        }
        let frame = |kind: u64, d: &[u8]| Arc::new(wire::encode(&wire::Msg::Config { kind, document: d.to_vec() }));
        self.frames = validated_notices(&docs, v, sh.s.chain_id, sh.s.genesis_hash).iter().map(|d| frame(2, d)).collect();
        self.config = match (v.document.as_ref(), v.adopted.as_ref()) {
            (Some(doc), Some(c)) => Some((c.sequence, frame(1, doc))),
            _ => None,
        };
        self.key = Some((generation, Arc::downgrade(v)));
    }
}

// ---------------------------------------------------------------------------------------------------------------
// pocol_presence and pocol_presenceVerify (D2, D3): the work port only, off the consensus thread.
// ---------------------------------------------------------------------------------------------------------------

/// The methods served on the loopback work port with observer mode.
pub const RPC_METHODS: [&str; 2] = ["pocol_presence", "pocol_presenceVerify"];

/// Runs one call: Ok(result) or Err((code, message)).
pub fn rpc(h: &Handle, method: &str, params: &Value) -> Result<Value, (i64, String)> {
    let sh = &h.0;
    let p = match params {
        Value::Array(a) if a.len() <= 1 => a.first().cloned().unwrap_or(Value::Null),
        Value::Object(_) | Value::Null => params.clone(),
        _ => return Err((-32602, "params: one object".into())),
    };
    if !(p.is_null() || p.is_object()) {
        return Err((-32602, "params: one object".into()));
    }
    match method {
        "pocol_presence" => catch_unwind(AssertUnwindSafe(|| presence(sh, &p))).unwrap_or_else(|_| Err((-32603, "internal error".into()))),
        "pocol_presenceVerify" => {
            if sh.verifying.fetch_add(1, Ordering::SeqCst) >= VERIFY_ACTIVE {
                sh.verifying.fetch_sub(1, Ordering::SeqCst);
                sh.counters.verify_busy.fetch_add(1, Ordering::Relaxed);
                return Err((-32005, "busy: verify calls already running".into()));
            }
            sh.counters.verify_calls.fetch_add(1, Ordering::Relaxed);
            let r = catch_unwind(AssertUnwindSafe(|| verify(sh, &p))).unwrap_or_else(|_| Err((-32603, "internal error".into())));
            sh.verifying.fetch_sub(1, Ordering::SeqCst);
            r
        }
        _ => Err((-32601, "method not found".into())),
    }
}

fn u64_param(p: &Value, k: &str) -> Result<Option<u64>, (i64, String)> {
    match &p[k] {
        Value::Null => Ok(None),
        v => v.as_u64().map(Some).ok_or((-32602, format!("{k}: a non-negative integer"))),
    }
}

/// `pocol_presence {"ackThrough"?: batchSeq}` (D2): applies the acknowledgement, then returns the outstanding batch,
/// making one (its batchSeq persisted first) when none is outstanding and there are attestations or a heartbeat is
/// due. One call at a time (the batch lock), so concurrent calls never make two batches.
fn presence(sh: &Shared, p: &Value) -> Result<Value, (i64, String)> {
    if let Value::Object(m) = p {
        if m.keys().any(|k| k != "ackThrough") {
            return Err((-32602, "unknown parameter (only ackThrough)".into()));
        }
    }
    let ack = u64_param(p, "ackThrough")?;
    let key = sh.s.key.address().0 .0;
    let mut b = lock(&sh.batches);
    // Read under the batch lock: a call that waited behind another's write sees the newest view (a revocation).
    let now = now_s();
    let view = sh.view.view();
    if let Some((code, _)) = &b.failed {
        return Err((-32000, format!("{code}: batching is off until the batch state is recovered ({BATCH_RECOVERY})")));
    }
    {
        let mut q = lock(&sh.inbox);
        b.pending.extend(q.drain(..));
        // Counted under the inbox lock, so the listener's push sees them while this call signs and writes.
        sh.pending_len.store(b.pending.len(), Ordering::SeqCst);
        sh.inbox_len.store(0, Ordering::SeqCst);
        q.shrink_to(wire::BATCH_MAX_ITEMS);
    }
    // The acknowledgement: never above what this start handed out; idempotent at or below what was acknowledged or
    // superseded.
    if let Some(a) = ack {
        if a > b.served_max {
            publish_pending(sh, &b);
            return Err((-32602, format!("ackThrough {a} is above the last batch handed out ({})", b.served_max)));
        }
        if let Some(seq) = b.outstanding.as_ref().map(|(x, _)| x.batch_seq) {
            if a >= seq {
                b.outstanding = None;
                b.acked_through = b.acked_through.max(seq);
                let last = b.last_seq;
                // A failed write only means the acknowledged batch may be handed out again after a restart, which
                // the aggregator refuses as batch-replay and acknowledges again.
                let _ = b.persist(last, None);
            }
        }
    }
    let policy = view.as_ref().and_then(|v| v.adopted.as_ref()).map(|c| (c.policy.fresh_sec, c.policy.interval_sec));
    let (fresh_sec, interval) = policy.unwrap_or((1800, 900));
    // Old attestations go (the aggregator would refuse them as observed-stale).
    let before = b.pending.len();
    b.pending.retain(|a| a.observed_at + fresh_sec > now + 60);
    b.dropped_stale += (before - b.pending.len()) as u64;
    // The outstanding batch is judged by its own signer (its observer id and key), not by the key configured now: a
    // batch restored after a restart under another key (rotation), or signed by a key revoked or removed since, would
    // otherwise be handed out forever and block every new batch (Codex review, PR #134). It is dropped only when the
    // adopted state disqualifies its own key or entry; without a view or an adopted configuration it is withheld,
    // never deleted. Dropping it keeps the sequence floor (lastBatchSeq is unchanged).
    if let (Some(v), Some((ob, _))) = (view.as_ref(), b.outstanding.as_ref()) {
        if let Err(why @ ("key-revoked" | "entry-revoked" | "key-not-listed" | "not-listed")) = key_role(v, &ob.observer_id, &ob.key) {
            b.outstanding = None;
            b.dropped_invalid += 1;
            b.last_dropped = Some(why);
            let last = b.last_seq;
            let _ = b.persist(last, None);
        }
    }
    // The configured signing key's standing now. A revoked or unlisted key signs nothing more (a batch outstanding
    // under another, still valid key is still handed out). Without a view (the presence state not loaded yet) or an
    // adopted configuration, nothing is signed and the outstanding batch is withheld, never deleted (review).
    let role = view.as_ref().map(|v| key_role(v, &sh.s.id, &key));
    let may_sign = matches!(role, Some(Ok(_)));
    let disqualified = matches!(role, Some(Err("key-revoked" | "entry-revoked" | "key-not-listed" | "not-listed")));
    if !may_sign && !disqualified {
        sh.counters.withheld.fetch_add(1, Ordering::Relaxed);
        publish_pending(sh, &b);
        let r = match &role {
            Some(Err(e)) => *e,
            _ => "no-view",
        };
        return Ok(json!({"observerId":sh.s.id,"key":hex(&key),"batch":null,"batchSeq":null,"createdAt":null,"attestations":null,
            "pending":b.pending.len(),"ackedThrough":b.acked_through,"keyRole":r,"withheld":b.outstanding.as_ref().map(|(x,_)|x.batch_seq)}));
    }
    // An outstanding batch about to be stale at the aggregator (or dated ahead after a clock step) is re-signed
    // under a new batchSeq (§8.12).
    // The old batch is kept aside until the new one is persisted: if that fails, it stays outstanding.
    let mut replaced: Option<((Batch, Vec<u8>), usize)> = None;
    if let Some(created) = b.outstanding.as_ref().map(|(x, _)| x.created_at) {
        if created + fresh_sec <= now + RESIGN_MARGIN || created > now + 60 {
            if let Some(old) = b.outstanding.take() {
                let mut back = 0;
                for a in old.0.attestations.iter().rev() {
                    if a.observed_at + fresh_sec > now + 60 {
                        b.pending.push_front(a.clone());
                        back += 1;
                    }
                }
                replaced = Some((old, back));
            }
        }
    }
    if b.outstanding.is_none() && may_sign && (!b.pending.is_empty() || now >= b.last_created.saturating_add(interval)) {
        // The creation marker before the first batch is handed out (owner decision 2026-12-05 item 4): without it a
        // later loss of the file could not be told from a first start. If it cannot be written, nothing is handed
        // out (the attestations stay, a batch being re-signed stays outstanding). A crash between the marker and the
        // first state leaves `batch-state-lost` with nothing handed out (recovered with N = 0 only when that is known:
        // no `writeError` reported and no batch of this observer at the gateway or aggregator; VA-SPEC §8.21 item 6).
        if !b.marked {
            b.mark();
            if !b.marked {
                if let Some((old, back)) = replaced.take() {
                    let n = back.min(b.pending.len());
                    b.pending.drain(..n);
                    b.outstanding = Some(old);
                }
                publish_pending(sh, &b);
                return Err((-32000, format!("no batch is handed out before {FILE_BATCHES_MARKER} exists: {}", b.write_error.clone().unwrap_or_default())));
            }
        }
        // The sequence first: if it is exhausted nothing is drained, and a batch being re-signed stays outstanding.
        let Some(seq) = b.last_seq.checked_add(1).filter(|s| *s < u64::MAX).map(|s| s.max(now << 16)) else {
            if let Some((old, back)) = replaced.take() {
                let n = back.min(b.pending.len());
                b.pending.drain(..n);
                b.outstanding = Some(old);
            }
            publish_pending(sh, &b);
            return Err((-32000, "batchSeq exhausted".into()));
        };
        let n = b.pending.len().min(wire::BATCH_MAX_ITEMS);
        let atts: Vec<Attestation> = b.pending.drain(..n).collect();
        let mut batch = Batch { chain_id: sh.s.chain_id, genesis_hash: sh.s.genesis_hash, observer_id: sh.s.id.clone(), key, batch_seq: seq, created_at: now, attestations: atts, sig: [0; 65] };
        batch.sig = sh.s.key.sign_hash(&B256::from(batch.digest()));
        let mut raw = batch.encode();
        while raw.len() > wire::BATCH_MAX_BYTES {
            if let Some(a) = batch.attestations.pop() {
                b.pending.push_front(a);
            }
            batch.sig = sh.s.key.sign_hash(&B256::from(batch.digest()));
            raw = batch.encode();
        }
        // Persisted before it is handed out: a crash after this point never reuses the sequence. A write whose
        // durability is unconfirmed (renamed into place, a directory sync failed) is the state (write_atomic's
        // contract) and is reported in status (`writeError`); a failed write hands nothing out, and an outstanding
        // batch being re-signed stays outstanding.
        if let Err(e) = b.persist(seq, Some(&raw)) {
            for a in batch.attestations.into_iter().rev() {
                b.pending.push_front(a);
            }
            if let Some((old, back)) = replaced.take() {
                let n = back.min(b.pending.len());
                b.pending.drain(..n);
                b.outstanding = Some(old);
            }
            publish_pending(sh, &b);
            return Err((-32000, e));
        }
        if let Some((old, back)) = replaced.take() {
            b.dropped_stale += (old.0.attestations.len() - back) as u64;
            b.resigned += 1;
        }
        b.last_seq = seq;
        b.last_created = now;
        b.created += 1;
        b.outstanding = Some((batch, raw));
    }
    if let Some((old, back)) = replaced.take() {
        // No new batch was made (nothing left to re-sign, no heartbeat due, or the key may not sign): the stale one is
        // dropped, from the file too.
        b.dropped_stale += (old.0.attestations.len() - back) as u64;
        b.resigned += 1;
        let last = b.last_seq;
        let _ = b.persist(last, None);
    }
    let out = b.outstanding.as_ref().map(|(x, raw)| (x.batch_seq, x.created_at, x.attestations.len(), hex(raw), hex(&x.key)));
    if let Some((seq, ..)) = out {
        b.served_max = b.served_max.max(seq);
    }
    publish_pending(sh, &b);
    Ok(json!({
        "observerId": sh.s.id,
        "key": hex(&key),
        "batch": out.as_ref().map(|o| o.3.clone()),
        "batchSeq": out.as_ref().map(|o| o.0),
        "createdAt": out.as_ref().map(|o| o.1),
        "attestations": out.as_ref().map(|o| o.2),
        // The batch's own signing key (a batch restored after a key rotation is signed by the previous, still valid key).
        "batchKey": out.as_ref().map(|o| o.4.clone()),
        "pending": b.pending.len(),
        "ackedThrough": b.acked_through,
        "keyRole": match role { Some(Ok((KeyRole::Active, _))) => "active", Some(Ok((KeyRole::Standby, _))) => "standby", Some(Err(e)) => e, None => "no-view" },
    }))
}

/// `pocol_presenceVerify {"batch": hex, "lastBatchSeq": n|null, "acceptedSNonces"?: [hex]}` (D3): every check of
/// §8.12 that needs the node's adopted configuration, revoked set and canonical anchors; the caller supplies its
/// last accepted batchSeq for this batch's (observer, key) and may supply sNonces it has already accepted.
fn verify(sh: &Shared, p: &Value) -> Result<Value, (i64, String)> {
    if let Value::Object(m) = p {
        if m.keys().any(|k| !["batch", "lastBatchSeq", "acceptedSNonces"].contains(&k.as_str())) {
            return Err((-32602, "unknown parameter".into()));
        }
    }
    let raw = p["batch"].as_str().and_then(unhex).ok_or((-32602, "batch: 0x-prefixed lower-case hex".to_string()))?;
    let last = u64_param(p, "lastBatchSeq")?;
    let mut accepted: HashSet<[u8; 32]> = HashSet::new();
    if let Some(list) = p.get("acceptedSNonces").filter(|v| !v.is_null()) {
        let list = list.as_array().ok_or((-32602, "acceptedSNonces: an array".to_string()))?;
        if list.len() > ACCEPTED_SNONCES_MAX {
            return Err((-32602, format!("acceptedSNonces: at most {ACCEPTED_SNONCES_MAX}")));
        }
        for x in list {
            let n: [u8; 32] = x.as_str().and_then(unhex).and_then(|v| v.try_into().ok()).ok_or((-32602, "acceptedSNonces: 32-byte hex".to_string()))?;
            accepted.insert(n);
        }
    }
    let view = sh.view.view().ok_or((-32001, "the presence state is not loaded".to_string()))?;
    let c = view.adopted.as_ref().ok_or((-32001, "no adopted configuration".to_string()))?;
    // The anchors the batch names, copied under one short lock.
    let anchors: HashMap<[u8; 32], u64> = match wire::decode_batch(&raw) {
        Ok(b) => {
            let ring = lock(&sh.ring);
            b.attestations.iter().filter_map(|a| ring.time_of(&a.anchor_hash).map(|t| (a.anchor_hash, t))).collect()
        }
        Err(_) => HashMap::new(),
    };
    let ctx = wire::BatchContext {
        chain_id: sh.s.chain_id,
        genesis_hash: sh.s.genesis_hash,
        observers: &c.observers,
        revoked: &|k| view.revoked.contains_key(k),
        min_release: &c.geoip_min_release,
        now: now_s(),
        fresh_sec: c.policy.fresh_sec,
        anchor: &|h| anchors.get(h).copied(),
        last_batch_seq: last,
        accepted: &|s| accepted.contains(s),
    };
    let snap = lock(&sh.snap).clone();
    let now = now_s();
    Ok(match wire::verify_batch(&raw, &ctx) {
        Err(code) => json!({"ok":false,"code":code}),
        Ok((b, verdicts)) => json!({
            "ok": true,
            "observerId": b.observer_id,
            "key": hex(&b.key),
            "batchSeq": b.batch_seq,
            "createdAt": b.created_at,
            "configSequence": view.sequence,
            // Informational (owner review of D3; not a §8.12 verdict): whether the configuration is unexpired and the
            // batch's entry inside its window now, and each record's eligibility at the node's head.
            "entryActive": c.observers.iter().find(|o| o.id == b.observer_id).is_some_and(|e| may_attest(c, e, now)),
            "headHeight": snap.height,
            "eligibleTruncated": snap.truncated,
            "attestations": b.attestations.iter().zip(verdicts).map(|(a, v)| json!({
                "verdict": v,
                "accepted": v == "located" || v == "not-locatable",
                "recordEligibleAtHead": snap.eligible.contains(&a.record),
                "record": hex(&a.record),
                "country": String::from_utf8_lossy(&a.country),
                "dbRelease": String::from_utf8_lossy(&a.db_release),
                "observedAt": a.observed_at,
                "notAfter": a.not_after,
                "sNonce": hex(&a.s_nonce),
            })).collect::<Vec<_>>(),
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s_holds_each_address_and_the_nat64_form_of_each_ipv4_one() {
        let s = s_set(&["203.0.114.7:9333".parse().unwrap(), "[2001:4860::8]:9333".parse().unwrap()]);
        assert_eq!(s.len(), 3);
        assert!(s.contains(&wire::x_bytes(&"[64:ff9b::cb00:7207]:9333".parse().unwrap())));
        assert!(s.contains(&wire::x_bytes(&"203.0.114.7:9333".parse().unwrap())));
        assert!(public_ok(&"[64:ff9b::cb00:7207]:9333".parse().unwrap(), false).is_err());
        assert!(public_ok(&"10.0.0.1:9333".parse().unwrap(), false).is_err());
        assert!(public_ok(&"192.0.2.1:9333".parse().unwrap(), false).is_err(), "documentation range");
        assert!(public_ok(&"8.8.8.8:0".parse().unwrap(), false).is_err());
        assert!(public_ok(&"8.8.8.8:9333".parse().unwrap(), false).is_ok());
        assert!(public_ok(&"127.0.0.1:9333".parse().unwrap(), true).is_ok());
    }

    #[test]
    fn the_ring_answers_canonical_anchors_and_forgets_abandoned_ones() {
        let mut r = Ring::default();
        for h in 1..=10u64 {
            r.put(h, [h as u8; 32], 1000 + h);
        }
        assert_eq!(r.time_of(&[7; 32]), Some(1007));
        r.drop_above(5);
        assert_eq!(r.time_of(&[7; 32]), None);
        assert_eq!(r.time_of(&[5; 32]), Some(1005));
        r.put(6, [66; 32], 2000);
        assert_eq!(r.time_of(&[66; 32]), Some(2000));
        for h in 7..=(RING as u64 + 20) {
            let mut x = [0u8; 32];
            x[..8].copy_from_slice(&h.to_be_bytes());
            x[31] = 1;
            r.put(h, x, h);
        }
        assert_eq!(r.by_height.len(), RING);
        assert_eq!(r.by_hash.len(), RING);
        assert_eq!(r.time_of(&[5; 32]), None, "fell out of the ring");
    }

    #[test]
    fn hex_round_trips_and_refuses_upper_case() {
        assert_eq!(hex(&[0, 0xab, 0xff]), "0xabff".replace("0xab", "0x00ab"));
        assert_eq!(unhex("0x00abff"), Some(vec![0, 0xab, 0xff]));
        assert_eq!(unhex("0x00ABff"), None);
        assert_eq!(unhex("00ab"), None);
        assert_eq!(unhex("0x0ab"), None);
    }
}

// ---------------------------------------------------------------------------------------------------------------
// `pocold run`'s observer options (D1, D4, D5).
// ---------------------------------------------------------------------------------------------------------------

/// The run options of observer mode.
pub const CLI_FLAGS: [&str; 5] = ["--observer-key-credential", "--checkin-listen", "--checkin-public", "--geoip", "--observer-id"];

/// D1: observer mode stays off on Mainnet until gate G5 and the owner's approval lift this guard in a later release.
pub fn mainnet_guard(chain_id: u64, genesis_hash: &[u8; 32]) -> Result<(), String> {
    if chain_id == crate::network_display::MAINNET_CHAIN_ID && hex(genesis_hash)[2..].eq_ignore_ascii_case(crate::network_display::MAINNET_GENESIS) {
        return Err("observer mode is not enabled on PoCol Mainnet (owner decision 2026-12-04, D1: not before gate G5 and the owner's approval)".into());
    }
    Ok(())
}

/// Checks `pocold run`'s observer options for the network (`chain_id`, `genesis_hash`): Ok(()) when none is given.
/// Otherwise every option is validated (each once, `--checkin-public` 1 to 4 times, public addresses under the
/// endpoint filter, a credential name, an observer id), then the guards apply in order: Unix only, no miner options,
/// not on Mainnet, and compiled presence anchors (gate G3). This build has none, so any observer option is refused
/// before a key is read or a socket opened.
pub fn cli_check(args: &[String], chain_id: u64, genesis_hash: &[u8; 32]) -> Result<(), String> {
    let count = |k: &str| args.iter().filter(|a| *a == k).count();
    if CLI_FLAGS.iter().all(|k| count(k) == 0) {
        return Ok(());
    }
    let values = |k: &str| -> Vec<String> { args.windows(2).filter(|w| w[0] == k).map(|w| w[1].clone()).collect() };
    let one = |k: &str| -> Result<String, String> {
        match (count(k), values(k).as_slice()) {
            (1, [v]) if !v.starts_with("--") => Ok(v.clone()),
            _ => Err(format!("observer mode needs {k} exactly once with a value")),
        }
    };
    let cred = one("--observer-key-credential")?;
    crate::keyfile::credential_name(&cred).map_err(|e| format!("--observer-key-credential: {e}"))?;
    let listen: SocketAddr = one("--checkin-listen")?.parse().map_err(|e| format!("--checkin-listen: {e}"))?;
    if listen.port() == 0 {
        return Err("--checkin-listen: port 0".into());
    }
    let public = values("--checkin-public");
    if public.is_empty() || public.len() > PUBLIC_MAX || public.len() != count("--checkin-public") {
        return Err(format!("--checkin-public: give 1 to {PUBLIC_MAX} public IP:PORT addresses"));
    }
    for p in &public {
        let a: SocketAddr = p.parse().map_err(|e| format!("--checkin-public {p}: {e}"))?;
        public_ok(&a, false).map_err(|e| format!("--checkin-public {e}"))?;
    }
    let _geoip = one("--geoip")?;
    let id = one("--observer-id")?;
    if !config::id_ok(&id) {
        return Err(format!("--observer-id {id:?}: not an observer id (1 to 32 of a-z 0-9 -)"));
    }
    if cfg!(not(unix)) {
        return Err("observer mode runs on Unix only in this release (owner decision 2026-12-04)".into());
    }
    if ["--miner", "--miner-key-file", "--mine-threads"].iter().any(|k| count(k) > 0) {
        return Err("observer mode cannot run with --miner, --miner-key-file or --mine-threads: an observer does not mine".into());
    }
    mainnet_guard(chain_id, genesis_hash)?;
    if !RELEASE_HAS_ANCHORS {
        return Err("this build has no compiled presence anchors (gate G3): observer mode cannot run".into());
    }
    Err("observer mode is not available in this build".into())
}

#[cfg(test)]
mod cli_tests {
    use super::*;
    fn a(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }
    const OK: &str = "--observer-key-credential obs.key --checkin-listen 0.0.0.0:9444 --checkin-public 8.8.8.8:9444 --geoip /var/lib/pocol/geo.bin --observer-id obs-1";

    /// The refusal a valid observer command line gets after validation: on Windows the platform (P) comes first, so
    /// every later guard (miner options, the Mainnet guard, the anchors) is never reached there; on Unix, `unix`.
    fn after_validation(unix: &str) -> &str {
        if cfg!(unix) {
            unix
        } else {
            "runs on Unix only"
        }
    }

    #[test]
    fn observer_options_are_validated_then_refused_in_this_build() {
        assert_eq!(cli_check(&a("--rpc 127.0.0.1:1"), 1, &[0; 32]), Ok(()));
        let e = cli_check(&a(OK), 1, &[0; 32]).unwrap_err();
        assert!(e.contains(after_validation("no compiled presence anchors")), "{e}");
        for (extra, want) in [
            ("--miner a", after_validation("does not mine")),
            ("--miner-key-file k", after_validation("does not mine")),
            ("--mine-threads 2", after_validation("does not mine")),
            ("--checkin-public 10.0.0.1:1", "not a public address"),
            ("--checkin-public 8.8.4.4:1 --checkin-public 8.8.4.5:1 --checkin-public 8.8.4.6:1 --checkin-public 8.8.4.7:1", "1 to 4"),
            ("--observer-id x", "exactly once"),
        ] {
            let e = cli_check(&a(&format!("{OK} {extra}")), 1, &[0; 32]).unwrap_err();
            assert!(e.contains(want), "{extra}: {e}");
        }
        let e = cli_check(&a(&OK.replace("obs-1", "Obs_1")), 1, &[0; 32]).unwrap_err();
        assert!(e.contains("not an observer id"), "{e}");
        let e = cli_check(&a(&OK.replace("8.8.8.8:9444", "[64:ff9b::808:808]:9444")), 1, &[0; 32]).unwrap_err();
        assert!(e.contains("NAT64"), "{e}");
        let e = cli_check(&a("--geoip /x"), 1, &[0; 32]).unwrap_err();
        assert!(e.contains("--observer-key-credential exactly once"), "{e}");
        let mut g = [0u8; 32];
        for (i, b) in g.iter_mut().enumerate() {
            *b = u8::from_str_radix(&crate::network_display::MAINNET_GENESIS[2 * i..2 * i + 2], 16).unwrap();
        }
        let e = cli_check(&a(OK), crate::network_display::MAINNET_CHAIN_ID, &g).unwrap_err();
        assert!(e.contains(after_validation("not enabled on PoCol Mainnet")), "{e}");
        // The guards themselves, on every platform (whatever refuses first on this one).
        assert!(mainnet_guard(crate::network_display::MAINNET_CHAIN_ID, &g).unwrap_err().contains("not enabled on PoCol Mainnet"));
        assert!(mainnet_guard(crate::network_display::MAINNET_CHAIN_ID, &[0; 32]).is_ok(), "both identifiers must match");
        assert!(!RELEASE_HAS_ANCHORS, "no build has compiled presence anchors (G3)");
        // Never accepted, on any platform: every complete command line is refused.
        for (chain, genesis) in [(1, [0u8; 32]), (crate::network_display::MAINNET_CHAIN_ID, g)] {
            assert!(cli_check(&a(OK), chain, &genesis).is_err());
        }
    }
}
