//! The presence check-in client's runtime (Stage 4 PR B6; VA-SPEC §8.10, §8.11, §8.22): one thread (`presence`) that
//! schedules check-ins and configuration fetches, one resolver helper (`presence-dns`, at most one lookup at a time),
//! and the consensus thread's small head hook. Off unless the gate of §8.13 holds; with mining off it does nothing.
//!
//! - Check-ins: Hello → Challenge (checked as §8.11 says) → Presence → Result, signed with the armed mining key, to the
//!   record's sticky observers (§8.8), failing over after 30–90 s; tickets kept per observer in memory only.
//! - Configuration retrieval: GetConfig when an observer's signed Challenge advertises a newer sequence (once per
//!   observer and sequence), the equal-sequence notice fetch once per observer per `configFetchSec`, the expired
//!   path, and the bootstrap source (the compiled default, owner decision 2026-12-05 B6 A1); documents go to the beacon
//!   worker, which alone verifies and adopts them. The hold ends only when the worker adopted a configuration fetched
//!   over a check-in or picked up from an HTTPS download (A2), after the fetch's notices were applied.
//! - HTTPS: the platform downloads (C1–C3); the engine writes the fetch-wanted marker while the gate holds and a
//!   refresh is due, and picks up `incoming/observers.<n>.json` (A6, A7).
//!
//! No IP address, ticket or key is logged, stored or shown in status (§8.14): an address lives in the open socket and
//! the per-observer address cache (memory only).
use super::client::{self, GateInput, GateOutput, Reaction, Source, SourceInput};
use super::config::{Channel, Config, Observer};
use crate::node::beacon::{SubmitKind, Submitted, Submitter, View};
use crate::node::presence::store::RevokedKey;
use crate::node::observer::wire::{self, Msg, MinerContext};
use crate::node::{now_s, Node};
use pocol_lp4_execution::txsign::Key;
use revm::primitives::B256;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The fetch-wanted marker in the engine home (platform-neutral, A6): present while the gate holds and an HTTPS
/// refresh is wanted; it carries the configuration URLs. C1–C3 recheck the gate before downloading.
pub const MARKER_FILE: &str = "presence-fetch-wanted";
/// The HTTPS refresh metadata (A8: the only client metadata kept across restarts; no location data).
pub const REFRESH_FILE: &str = "presence-refresh.json";
/// The downloader's directory (VA-SPEC §8.10, A7).
pub const INCOMING_DIR: &str = "incoming";
/// Incoming files examined and processed per pass, and directory entries scanned per pass (A7: bounded).
pub const INCOMING_PER_PASS: usize = 8;
pub const INCOMING_SCAN_MAX: usize = 256;
/// Endpoints per observer entry (§8.4: 1 to 4).
pub const ENDPOINTS_MAX: usize = 4;
/// Addresses tried for one observer in one attempt: the cached one and up to DIAL_MAX per endpoint.
pub const ADDRESSES_MAX: usize = 1 + ENDPOINTS_MAX * client::DIAL_MAX;
/// Notices served with one fetch (B5 serves at most 16) plus the configuration.
pub const FETCH_FRAMES_MAX: usize = 17;
/// The client thread's and the resolver helper's stacks.
pub const STACK: usize = 1 << 20;
/// A13 (VA-SPEC §8.22): a parsed configuration held in memory, at most this (a document is at most 65,536 bytes; its
/// strings, vectors and maps at most four times that).
pub const CONFIG_COPY_BYTES: usize = 4 * super::json::MAX_DOCUMENT;
/// A13: one beacon view (`beacon::View`): a parsed configuration, its signed document, and the revoked set at its
/// bound (listed, unlisted and earlier-epoch keys, about 128 bytes each in the map).
pub const VIEW_BYTES: usize = CONFIG_COPY_BYTES
    + super::json::MAX_DOCUMENT
    + (super::store::MAX_LISTED_KEYS + super::config::REVOKED_UNLISTED_MAX + super::store::EPOCH_REVOKED_MAX) * 128;
/// A13: one observer's memory-only state (ticket, address, marks, codes) and its task and status entries.
pub const OBSERVER_STATE_BYTES: usize = 1_024;
/// A13: the status object (at most MAX_OBSERVERS observers listed) and one copy of it handed to RPC.
pub const STATUS_BYTES: usize = 64 << 10;

/// The client's memory besides its two stacks (A13), with `Limits::presence` and `Limits::beacon` only:
/// - the inbound frame, the decoded document and the copy handed to the beacon worker (each at most one Config frame)
///   and the worker's parse of it;
/// - an incoming file, the consent file, the marker (read and written), the refresh metadata and the fetch limits
///   (read and written);
/// - the configurations it holds at once: a source in its pass, one built by a concurrent status reader, the
///   compiled default and one spare;
/// - the beacon views it keeps alive (its pass, a reconnect, a status reader), each possibly superseded by a newer
///   one the worker published meanwhile (VIEW_BYTES);
/// - the per-observer table, tasks and assignments (the configuration's MAX_OBSERVERS and LIMITS_ROWS others);
/// - the head facts three times (published, being built, the client's), each with its window of anchors;
/// - one resolver answer (at most 64 addresses) and its filtered copy; the status and one copy of it.
pub fn memory_bound() -> u128 {
    use super::config::MAX_OBSERVERS;
    let frames = 3 * wire::MAX_FRAME_CONFIG + CONFIG_COPY_BYTES;
    let files = super::json::MAX_DOCUMENT + 1 + client::CONSENT_MAX + 2 * 4_096 + 256 + 2 * LIMITS_MAX;
    let configs = 4 * CONFIG_COPY_BYTES + 3 * VIEW_BYTES;
    let table = (MAX_OBSERVERS + LIMITS_ROWS) * OBSERVER_STATE_BYTES;
    let facts = 3 * (client::SYNC_WINDOW_BLOCKS as usize * 40 + 256);
    let dns = 2 * 64 * std::mem::size_of::<SocketAddr>();
    (frames + files + configs + table + facts + dns + 2 * STATUS_BYTES) as u128
}

/// A test's network: names and dialled addresses (never set in production; there is no CLI path to it).
pub trait TestNet: Send + Sync {
    fn resolve(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>>;
    /// The address actually dialled for `a` (None: the dial fails).
    fn dial(&self, a: SocketAddr) -> Option<SocketAddr>;
}

/// Timing and test knobs (the defaults are the approved values; tests shorten them).
#[derive(Clone)]
pub struct Tune {
    /// Tests only: accept loopback and private answers and literals.
    pub allow_local: bool,
    /// Tests only: a resolver and dial map instead of the system's.
    pub net: Option<Arc<dyn TestNet>>,
    /// The first check-in comes 0..first_delay after the gate opens (§8.10: 0–2 minutes).
    pub first_delay: Duration,
    /// Overrides the configuration's intervalSec ± jitterSec (tests only).
    pub interval: Option<Duration>,
    /// Failover to the next observer after this range (§8.10: 30–90 s).
    pub failover_min: Duration,
    pub failover_max: Duration,
    /// Backoff of the fetch-only paths: from this, doubling, up to the configuration's retryCapSec.
    pub backoff_base: Duration,
    /// One resolver deadline per lookup round (B5 of the approved choices: 10 s).
    pub dns_deadline: Duration,
    pub connect_timeout: Duration,
    /// Waiting for the Challenge, and for the Result after a Presence.
    pub read_timeout: Duration,
    /// A whole configuration fetch.
    pub fetch_timeout: Duration,
    /// The consent file is read again at least this often while the other gate conditions hold.
    pub consent_reread: Duration,
    /// How long a check that the engine home can record a withdrawal stays valid (fail closed when it cannot).
    pub consent_storage_probe: Duration,
}

impl Default for Tune {
    fn default() -> Self {
        Tune {
            allow_local: false,
            net: None,
            first_delay: Duration::from_secs(120),
            interval: None,
            failover_min: Duration::from_secs(30),
            failover_max: Duration::from_secs(90),
            backoff_base: Duration::from_secs(30),
            dns_deadline: Duration::from_secs(10),
            connect_timeout: Duration::from_secs(5),
            read_timeout: Duration::from_secs(3),
            fetch_timeout: Duration::from_secs(15),
            consent_reread: Duration::from_secs(60),
            consent_storage_probe: Duration::from_secs(60),
        }
    }
}

impl std::fmt::Debug for Tune {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("presence::Tune").field("allow_local", &self.allow_local).field("test_net", &self.net.is_some()).finish_non_exhaustive()
    }
}

/// What the client runs with (`node::Limits::presence`). Set by the launcher's miner paths (`pocol start`, the apps),
/// never by raw `pocold run`; inert without the beacon reader (`Limits::beacon`, which needs compiled anchors).
#[derive(Clone, Debug)]
pub struct Settings {
    /// The engine home (the presence state's directory).
    pub home: PathBuf,
    /// The device starts in the miner role (`pocol start`); the apps set it with their role switch.
    pub miner_role: bool,
    pub tune: Tune,
}

/// What the consensus thread publishes per head (A4): coherent with that head, recomputed from the canonical chain at
/// every head (a reorganization included).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeadFacts {
    pub height: u64,
    pub hash: [u8; 32],
    pub ts: u64,
    pub signed_in_window: bool,
    /// The canonical (hash, time) pairs of the window (newest first; at most SYNC_WINDOW_BLOCKS), for B7.
    pub recent: Vec<([u8; 32], u64)>,
    /// The armed key's record (its address) and whether it is eligible at this head.
    pub record: Option<[u8; 20]>,
    pub eligible: bool,
}

#[derive(Default)]
struct Counters {
    rounds: AtomicU64,
    attempts: AtomicU64,
    /// Scheduler passes (each reads the consent file and scans `incoming/` once): the client's wake-ups.
    passes: AtomicU64,
    fetch_retries: AtomicU64,
    checkins_ok: AtomicU64,
    checkins_refused: AtomicU64,
    fetches: AtomicU64,
    config_refused: AtomicU64,
    adopted: AtomicU64,
    notices: AtomicU64,
    failovers: AtomicU64,
    challenge_refused: AtomicU64,
    anchor_canonical: AtomicU64,
    anchor_unknown: AtomicU64,
    anchor_not_canonical: AtomicU64,
    connect_failed: AtomicU64,
    dns_failed: AtomicU64,
    dns_late_discarded: AtomicU64,
    cancelled: AtomicU64,
    incoming_processed: AtomicU64,
    incoming_adopted: AtomicU64,
    /// Manual imports (`import.<n>.json`, owner decision C1 D1) read and adopted.
    imports_processed: AtomicU64,
    imports_adopted: AtomicU64,
    hook_calls: AtomicU64,
    hook_micros_total: AtomicU64,
    hook_micros_max: AtomicU64,
    hook_panics: AtomicU64,
    bytes_out: AtomicU64,
    bytes_in: AtomicU64,
}

struct Shared {
    s: Settings,
    chain_id: u64,
    genesis_hash: [u8; 32],
    compiled_epoch: u64,
    default: Option<Config>,
    beacon: Submitter,
    /// The armed mining key (one copy, cleared on disarm; never logged or persisted; zeroized on drop by k256).
    key: Mutex<Option<Arc<Key>>>,
    /// The armed key's record, for the head hook (no key material).
    record: Mutex<Option<[u8; 20]>>,
    role: AtomicBool,
    /// The consent file changed (set_presence): the client reads it again at its next pass.
    consent_dirty: AtomicBool,
    /// The client thread ended abnormally: no key copy is kept any more.
    dead: AtomicBool,
    /// The last check that the engine home can record a withdrawal: when, and its result.
    storage: Mutex<Option<(Instant, bool)>>,
    /// Consent was withdrawn in this run (set_presence off, even when the file could not be rewritten): off until a
    /// consent is given and saved again.
    withdrawn: AtomicBool,
    facts: Mutex<Arc<HeadFacts>>,
    /// Bumped on every gate-relevant change (key, role, consent signal, eligibility): work in flight is cancelled and
    /// late answers are discarded.
    generation: AtomicU64,
    wake: Condvar,
    woken: Mutex<bool>,
    stop: AtomicBool,
    /// The connection in flight, shut down at once when the gate closes.
    sock: Mutex<Option<TcpStream>>,
    status: Mutex<Value>,
    /// The last manual import's verdict (owner decision C1 D1): the SHA-256 of the exact bytes submitted, the result
    /// (`adopted`, a refusal code, `unreadable`) and when (memory only; no address, key or ticket).
    last_import: Mutex<Option<(String, String, u64)>>,
    /// The last attempt's outcome (a reaction name; no address).
    last_outcome: Mutex<String>,
    counters: Counters,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    fn signal(&self, cancel: bool) {
        if cancel {
            self.generation.fetch_add(1, Ordering::SeqCst);
            if let Some(s) = lock(&self.sock).as_ref() {
                let _ = s.shutdown(Shutdown::Both);
            }
            self.counters.cancelled.fetch_add(1, Ordering::Relaxed);
        }
        *lock(&self.woken) = true;
        self.wake.notify_all();
    }
}

/// The node's side. Dropping it stops the client (the resolver helper ends after its lookup, never joined).
pub struct Link {
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.signal(true);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

impl Link {
    /// Starts the client thread. `beacon` is the B3 worker's handle (the view, the submit path, the hold).
    pub fn start(s: Settings, beacon: Submitter, chain_id: u64, genesis_hash: [u8; 32], compiled_epoch: u64, default: Option<Config>) -> Link {
        let role = s.miner_role;
        let shared = Arc::new(Shared {
            s,
            chain_id,
            genesis_hash,
            compiled_epoch,
            default,
            beacon,
            key: Mutex::new(None),
            record: Mutex::new(None),
            role: AtomicBool::new(role),
            consent_dirty: AtomicBool::new(true),
            withdrawn: AtomicBool::new(false),
            dead: AtomicBool::new(false),
            storage: Mutex::new(None),
            facts: Mutex::new(Arc::new(HeadFacts::default())),
            generation: AtomicU64::new(0),
            wake: Condvar::new(),
            woken: Mutex::new(false),
            stop: AtomicBool::new(false),
            sock: Mutex::new(None),
            status: Mutex::new(json!({"state":"starting"})),
            last_import: Mutex::new(None),
            last_outcome: Mutex::new(String::new()),
            counters: Counters::default(),
        });
        let sh = shared.clone();
        let thread = match crate::threads::spawn("presence", STACK, move || {
            let sh2 = sh.clone();
            if catch_unwind(AssertUnwindSafe(move || Client::new(sh2).run())).is_err() {
                // Nothing of the client may outlive it: the open connection, the key copy, the marker.
                if let Some(c) = lock(&sh.sock).take() {
                    let _ = c.shutdown(Shutdown::Both);
                }
                sh.dead.store(true, Ordering::SeqCst);
                *lock(&sh.key) = None;
                remove_marker_in(&sh.s.home);
                *lock(&sh.status) = json!({"state":"failed","code":"panic"});
            }
        }) {
            Ok(h) => Some(h),
            Err(e) => {
                shared.dead.store(true, Ordering::SeqCst);
                *lock(&shared.status) = json!({"state":"failed","code":"thread","detail":e.to_string()});
                None
            }
        };
        Link { shared, thread }
    }

    /// The armed mining key changed (Node::set_mining_key): one copy kept while armed, dropped (zeroized) on disarm.
    pub fn set_key(&self, key: Option<&Key>) {
        // A client that is no longer running keeps no copy.
        let key = key.filter(|_| !self.shared.dead.load(Ordering::SeqCst));
        let copy = key.and_then(|k| {
            let secret = zeroize::Zeroizing::new(k.secret());
            Key::from_secret(&secret).ok().map(Arc::new)
        });
        let record = copy.as_ref().map(|k| k.address().0 .0);
        let changed = *lock(&self.shared.record) != record;
        *lock(&self.shared.key) = copy;
        *lock(&self.shared.record) = record;
        self.shared.signal(changed || record.is_none());
    }

    /// The device role changed (the apps' role switch).
    pub fn set_role(&self, miner: bool) {
        let was = self.shared.role.swap(miner, Ordering::SeqCst);
        if was != miner {
            self.shared.signal(!miner);
        }
    }

    /// `presence.json` was written (set_presence): read again now; a withdrawal cancels at once. A consent saved
    /// as on clears an earlier in-memory withdrawal.
    pub fn consent_changed(&self) {
        self.shared.consent_dirty.store(true, Ordering::SeqCst);
        *lock(&self.shared.storage) = None;
        let on = client::read_consent(&self.shared.s.home);
        if on {
            self.shared.withdrawn.store(false, Ordering::SeqCst);
        }
        self.shared.signal(!on);
    }

    /// The withdrawal was recorded on disk (the record or presence.json says off): the in-memory stop is no longer
    /// needed, so a later consent given by any means (the app or `pocol presence on`) counts again.
    pub fn withdrawal_saved(&self) {
        self.shared.withdrawn.store(false, Ordering::SeqCst);
        self.shared.consent_dirty.store(true, Ordering::SeqCst);
        *lock(&self.shared.storage) = None;
        self.shared.signal(true);
    }

    /// Consent withdrawn (set_presence off): off at once and for the rest of this run, whether or not the file could
    /// be rewritten.
    pub fn withdraw(&self) {
        self.shared.withdrawn.store(true, Ordering::SeqCst);
        self.shared.consent_dirty.store(true, Ordering::SeqCst);
        self.shared.signal(true);
    }

    /// The consensus thread's hook (A4): the head, the signed-block window and the armed record's eligibility, from
    /// the canonical chain at this head. Panic-guarded; no networking, signing, waiting or disk writes.
    pub fn on_head(&self, n: &Node) {
        let t = Instant::now();
        let record = *lock(&self.shared.record);
        let r = catch_unwind(AssertUnwindSafe(|| head_facts(n, record)));
        let c = &self.shared.counters;
        let us = t.elapsed().as_micros() as u64;
        c.hook_calls.fetch_add(1, Ordering::Relaxed);
        c.hook_micros_total.fetch_add(us, Ordering::Relaxed);
        c.hook_micros_max.fetch_max(us, Ordering::Relaxed);
        match r {
            Ok(f) => {
                let (flip, resynced) = {
                    let mut cur = lock(&self.shared.facts);
                    let flip = cur.eligible != f.eligible || cur.record != f.record;
                    // A head that brings the synced inputs back (a signed block in the window again, or a fresh head
                    // after a stale one) wakes a client waiting as not-synced; other heads wake nothing.
                    let now = now_s();
                    let stale = |ts: u64| now.saturating_sub(ts) >= client::HEAD_MAX_AGE;
                    let resynced = (f.signed_in_window && !cur.signed_in_window) || (stale(cur.ts) && !stale(f.ts));
                    *cur = Arc::new(f);
                    (flip, resynced)
                };
                if flip {
                    // Eligibility lost cancels at once; gained wakes the client.
                    let lost = !lock(&self.shared.facts).eligible;
                    self.shared.signal(lost);
                } else if resynced {
                    self.shared.signal(false);
                }
            }
            Err(_) => {
                c.hook_panics.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    pub fn facts(&self) -> Arc<HeadFacts> {
        lock(&self.shared.facts).clone()
    }

    /// Status for `pocol_status` and the wallet (`presence`): no address, ticket or key.
    pub fn status(&self) -> Value {
        let mut v = lock(&self.shared.status).clone();
        // The gate and the configuration as they are now (the client may be waiting with its gate closed); the
        // consent file is read only when the key and role would let it matter.
        let sh = &self.shared;
        let consent = lock(&sh.key).is_some() && sh.role.load(Ordering::SeqCst) && consent_now(sh);
        let (gi, view) = gate_now(sh, consent);
        let source = source_now(sh, &view);
        let live = live_json(sh, &gi, &source, &view);
        let active = client::gate(&gi).activity;
        if let (Value::Object(m), Value::Object(l)) = (&mut v, live) {
            for (k, x) in l {
                m.insert(k, x);
            }
            if !active {
                let reason = match (gi.mining_key_armed && gi.miner_role && !gi.consent, consent_block(sh)) {
                    (true, Some(why)) => why,
                    _ => idle_reason(&gi),
                };
                m.insert("reason".into(), json!(reason));
            }
            m.insert("withdrawalRecorded".into(), json!(client::withdrawal_recorded(&sh.s.home)));
            let import = lock(&sh.last_import).clone();
            m.insert("manualImport".into(), import.map_or(Value::Null, |(sha256, result, at)| json!({"sha256":sha256,"result":result,"at":at})));
            m.entry("observers").or_insert(json!({}));
            m.insert("lastOutcome".into(), json!(*lock(&sh.last_outcome)));
        }
        // A client that failed stays reported as failed (the live gate says nothing about a dead thread).
        let failed = lock(&self.shared.status).get("state").and_then(|x| x.as_str()) == Some("failed");
        if failed {
            v["state"] = json!("failed");
        }
        let c = &self.shared.counters;
        let l = |a: &AtomicU64| a.load(Ordering::Relaxed);
        if let Value::Object(m) = &mut v {
            m.insert(
                "counters".into(),
                json!({"rounds":l(&c.rounds),"attempts":l(&c.attempts),"passes":l(&c.passes),"fetchRetries":l(&c.fetch_retries),"checkinsOk":l(&c.checkins_ok),"checkinsRefused":l(&c.checkins_refused),"fetches":l(&c.fetches),"configRefused":l(&c.config_refused),
                    "adopted":l(&c.adopted),"notices":l(&c.notices),"failovers":l(&c.failovers),"challengeRefused":l(&c.challenge_refused),"anchorCanonical":l(&c.anchor_canonical),"anchorUnknown":l(&c.anchor_unknown),"anchorNotCanonical":l(&c.anchor_not_canonical),
                    "connectFailed":l(&c.connect_failed),"dnsFailed":l(&c.dns_failed),"dnsLateDiscarded":l(&c.dns_late_discarded),"cancelled":l(&c.cancelled),
                    "incomingProcessed":l(&c.incoming_processed),"incomingAdopted":l(&c.incoming_adopted),"importsProcessed":l(&c.imports_processed),"importsAdopted":l(&c.imports_adopted),"bytesOut":l(&c.bytes_out),"bytesIn":l(&c.bytes_in)}),
            );
            let calls = l(&c.hook_calls).max(1);
            m.insert("hook".into(), json!({"calls":l(&c.hook_calls),"panics":l(&c.hook_panics),"microsMax":l(&c.hook_micros_max),"microsMean":l(&c.hook_micros_total)/calls}));
        }
        v
    }
}

/// The head facts (A4), on the consensus thread.
fn head_facts(n: &Node, record: Option<[u8; 20]>) -> HeadFacts {
    let head = n.chain.head();
    let (height, hash, ts) = (head.height, head.hash, head.ts);
    let low = height.saturating_sub(client::SYNC_WINDOW_BLOCKS - 1).max(1);
    let mut recent = Vec::with_capacity(client::SYNC_WINDOW_BLOCKS as usize);
    let mut signed_in_window = false;
    for h in (low..=height).rev() {
        if let Some(e) = n.chain.canonical_at(h) {
            signed_in_window |= e.signed;
            recent.push((e.hash, e.ts));
        }
    }
    let eligible = record.is_some_and(|r| {
        use pocol_lp4_execution::apply;
        n.chain.view_of(&hash).is_some_and(|v| {
            let w0 = v.v().slot(&apply::registry(), &apply::record_slot(revm::primitives::Address::from(r))).to_le_bytes::<32>();
            // status (bits 0..8) = 1, tomb (8..16) = 0, bond state (16..24) HELD (1) or ACCRUING (4): as the wallet and
            // the observer's snapshot read it.
            w0[0] == 1 && w0[1] == 0 && (w0[2] == 1 || w0[2] == 4)
        })
    });
    HeadFacts { height, hash, ts, signed_in_window, recent, record, eligible }
}

// ---------------------------------------------------------------------------------------------------------------
// The resolver helper (A5).
// ---------------------------------------------------------------------------------------------------------------

struct Dns {
    tx: SyncSender<(u64, String, u16)>,
    rx: Receiver<(u64, Result<Vec<SocketAddr>, String>)>,
    busy: Arc<AtomicBool>,
    next: u64,
}

impl Dns {
    fn start(net: Option<Arc<dyn TestNet>>) -> Option<Dns> {
        let (tx, rx_req) = mpsc::sync_channel::<(u64, String, u16)>(1);
        let (tx_resp, rx) = mpsc::sync_channel(1);
        let busy = Arc::new(AtomicBool::new(false));
        let b = busy.clone();
        crate::threads::spawn("presence-dns", STACK, move || {
            while let Ok((id, host, port)) = rx_req.recv() {
                let r = match &net {
                    Some(n) => n.resolve(&host, port).map_err(|e| e.to_string()),
                    None => {
                        use std::net::ToSocketAddrs;
                        (host.as_str(), port).to_socket_addrs().map(|i| i.take(64).collect()).map_err(|e| e.to_string())
                    }
                };
                // The answer first, then not busy: a new lookup never finds the channel holding a stale answer it
                // could be confused with (its id is checked anyway).
                let _ = tx_resp.try_send((id, r));
                b.store(false, Ordering::SeqCst);
            }
        })
        .ok()?;
        Some(Dns { tx, rx, busy, next: 0 })
    }

    /// One lookup under `deadline`; a late answer of an abandoned lookup is discarded by its id. While a hung lookup
    /// is outstanding no new one starts (`dns-busy`): exactly one helper, never a replacement thread.
    fn lookup(&mut self, host: &str, port: u16, deadline: Instant, late: &AtomicU64, cancel: &dyn Fn() -> bool) -> Result<Vec<SocketAddr>, &'static str> {
        while let Ok(_stale) = self.rx.try_recv() {
            late.fetch_add(1, Ordering::Relaxed);
        }
        if self.busy.swap(true, Ordering::SeqCst) {
            return Err("dns-busy");
        }
        self.next += 1;
        let id = self.next;
        if self.tx.try_send((id, host.to_string(), port)).is_err() {
            self.busy.store(false, Ordering::SeqCst);
            return Err("dns-busy");
        }
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("dns-timeout");
            }
            if cancel() {
                return Err("cancelled");
            }
            match self.rx.recv_timeout(left.min(Duration::from_millis(50))) {
                Ok((got, r)) if got == id => return r.map_err(|_| "dns-failed"),
                Ok(_) => {
                    late.fetch_add(1, Ordering::Relaxed);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err("dns-failed"),
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The client.
// ---------------------------------------------------------------------------------------------------------------

/// Per observer, memory only (A8).
#[derive(Default)]
struct ObsState {
    /// The last ticket, when it arrived (dropped TICKET_KEEP_SECS after) and the record it was issued for (presented
    /// only while that record is armed).
    ticket: Option<(Vec<u8>, Instant, [u8; 20])>,
    /// The address that last produced a verified Challenge, and when.
    addr: Option<(SocketAddr, Instant)>,
    /// The advertised sequence whose fetch opportunity was consumed.
    fetched: Option<u64>,
    /// No fetch from this observer until then (wall seconds; a fetched configuration failed verification).
    ban_until: Option<u64>,
    /// The last equal-sequence (notice) fetch (wall seconds).
    last_equal_fetch: Option<u64>,
    /// Result 5: unusable while the configuration is this sequence.
    unusable_at: Option<u64>,
    last_ok: Option<u64>,
    last_fail: Option<u64>,
    last_code: &'static str,
}

/// What one attempt is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// A check-in (and a fetch first when a newer configuration is advertised).
    CheckIn,
    /// A configuration fetch only: the bootstrap source.
    Bootstrap,
    /// A configuration fetch only: the expired path (windows ignored).
    Expired,
    /// A configuration or notice fetch only, under the adopted configuration: the retry of a fetch the observer
    /// answered busy (Result 1) during a check-in round, scheduled on its own so the check-in that followed does not
    /// lose it.
    FetchRetry,
}

struct Task {
    id: String,
    at: Instant,
    mode: Mode,
    /// Retries of this observer within the round (Result 1 after a verified Challenge).
    retries: u8,
}

/// The outcome of one attempt.
#[derive(Debug)]
enum Outcome {
    Reacted(Reaction),
    /// A configuration was adopted (then the attempt for a check-in reconnects once).
    Adopted,
    /// The expired path ends (a Challenge failed its checks, or a fetched configuration failed verification).
    PathEnded,
    /// Cancelled (the gate closed or changed).
    Cancelled,
}

struct Client {
    sh: Arc<Shared>,
    obs: HashMap<String, ObsState>,
    tasks: VecDeque<Task>,
    next_round: Option<Instant>,
    round_failover: Vec<String>,
    last_success: Option<Instant>,
    consent: bool,
    consent_read: Option<Instant>,
    /// Backoff of the fetch-only paths.
    backoff: Duration,
    /// The expired path ended for this configuration sequence (then the HTTPS refresh is wanted).
    expired_ended: Option<u64>,
    /// The configuration the per-observer state belongs to (a new one resets unusable marks).
    seen_sequence: u64,
    dns: Option<Dns>,
    gate: GateOutput,
    reason: &'static str,
    /// The source kind the queued tasks were planned under (a change drops them).
    seen_kind: &'static str,
    /// Why `incoming/` is not read (None: read normally), shown in status.
    incoming_state: Option<&'static str>,
    /// A fetch in the current attempt was answered busy: (observer, retryAfter seconds).
    fetch_busy: Option<(String, u64)>,
    /// The last round found the node not synced.
    was_unsynced: bool,
}

static NO_REVOKED: BTreeMap<[u8; 20], RevokedKey> = BTreeMap::new();

/// The view's revoked set, borrowed (never copied: it can hold thousands of keys).
fn revoked_of(view: &Option<Arc<View>>) -> &BTreeMap<[u8; 20], RevokedKey> {
    view.as_ref().map_or(&NO_REVOKED, |v| &v.revoked)
}

fn rand_u64() -> u64 {
    let mut b = [0u8; 8];
    if getrandom::getrandom(&mut b).is_err() {
        return 0;
    }
    u64::from_be_bytes(b)
}

fn between(a: Duration, b: Duration) -> Duration {
    if b <= a {
        return a;
    }
    a + Duration::from_millis(rand_u64() % (b - a).as_millis().max(1) as u64)
}

impl Client {
    fn new(sh: Arc<Shared>) -> Client {
        let mut obs: HashMap<String, ObsState> = HashMap::new();
        for (id, l) in read_limits(&sh.s.home, now_s()) {
            let o = obs.entry(id).or_default();
            (o.fetched, o.ban_until, o.last_equal_fetch) = (l.fetched, l.ban_until, l.equal_at);
        }
        Client {
            sh,
            obs,
            tasks: VecDeque::new(),
            next_round: None,
            round_failover: Vec::new(),
            last_success: None,
            consent: false,
            consent_read: None,
            backoff: Duration::ZERO,
            expired_ended: None,
            seen_sequence: 0,
            dns: None,
            gate: GateOutput::default(),
            reason: "starting",
            seen_kind: "none",
            incoming_state: None,
            fetch_busy: None,
            was_unsynced: false,
        }
    }

    fn run(mut self) {
        while !self.sh.stop.load(Ordering::SeqCst) {
            let wait = self.tick();
            let mut w = lock(&self.sh.woken);
            if !*w && !self.sh.stop.load(Ordering::SeqCst) {
                w = match wait {
                    Some(d) => self.sh.wake.wait_timeout(w, d).map(|(g, _)| g).unwrap_or_else(|e| e.into_inner().0),
                    // Gate closed by key or role: nothing until the node says something changed (zero wake-ups).
                    None => self.sh.wake.wait(w).unwrap_or_else(|e| e.into_inner()),
                };
            }
            *w = false;
        }
        self.remove_marker();
    }

    /// The attempt may go on: nothing gate-relevant changed (generation), consent still on in the file (read now: a
    /// `pocol presence off` written by another process counts at once), and the configuration is still `seq`.
    fn still(&self, gen: u64, seq: u64) -> bool {
        self.sh.generation.load(Ordering::SeqCst) == gen && consent_now(&self.sh) && self.view().as_ref().map_or(0, |v| v.sequence) == seq
    }

    fn view(&self) -> Option<Arc<View>> {
        self.sh.beacon.view()
    }

    fn gate_input(&mut self, force_consent: bool) -> (GateInput, Option<Arc<View>>) {
        let armed = lock(&self.sh.key).is_some();
        let role = self.sh.role.load(Ordering::SeqCst);
        // The file is read at every pass while it can matter (at most 4,096 bytes), so a withdrawal written by any
        // process counts at the next pass; the client wakes at least every `consent_reread`.
        let _ = (force_consent, self.sh.consent_dirty.swap(false, Ordering::SeqCst));
        if armed && role {
            self.consent = consent_now(&self.sh);
            self.consent_read = Some(Instant::now());
        }
        if !(armed && role) {
            self.consent_read = None;
        }
        gate_now(&self.sh, self.consent)
    }

    fn source_of(&self, view: &Option<Arc<View>>) -> Source {
        source_now(&self.sh, view)
    }

    /// One pass: the gate, the incoming files, the marker, then the next due task or round. Returns how long to wait
    /// (None: until signalled).
    fn tick(&mut self) -> Option<Duration> {
        self.sh.counters.passes.fetch_add(1, Ordering::Relaxed);
        let gen = self.sh.generation.load(Ordering::SeqCst);
        let (gi, view) = self.gate_input(false);
        let g = client::gate(&gi);
        if g.activity && !self.gate.activity {
            // The gate opened: the first check-in 0..first_delay later, or sooner if the last success is older than
            // one interval (after a reconnect only then, §8.10).
            let first = between(Duration::ZERO, self.sh.s.tune.first_delay);
            self.next_round = Some(Instant::now() + first);
            self.tasks.clear();
        }
        self.gate = g;
        let source = self.source_of(&view);
        if !g.activity {
            self.reason = idle_reason(&gi);
            self.tasks.clear();
            self.remove_marker();
            self.publish(&gi, &source, &view);
            // Zero wake-ups while the key or role keeps the gate closed; otherwise consent is read again now and then.
            return (gi.mining_key_armed && gi.miner_role).then_some(self.sh.s.tune.consent_reread);
        }
        let seq = view.as_ref().map_or(0, |v| v.sequence);
        let kind = source_kind(&source);
        if seq != self.seen_sequence || kind != self.seen_kind {
            // Work planned under another configuration or source is dropped (its ids, windows and addresses belong
            // to that one; mandatory item 1: windows are skipped only on the expired path).
            self.tasks.clear();
            self.round_failover.clear();
            // A new round within the start delay (0..first_delay, spreading nodes out), never later than one already
            // due: the gate opening in this same pass keeps its own random delay.
            let soon = Instant::now() + between(Duration::ZERO, self.sh.s.tune.first_delay);
            self.next_round = Some(self.next_round.map_or(soon, |t| t.min(soon)));
            if seq != self.seen_sequence {
                for o in self.obs.values_mut() {
                    o.unusable_at = None;
                    o.addr = None;
                }
                self.expired_ended = None;
                self.backoff = Duration::ZERO;
                // Per-observer state is kept for the configuration's observers, plus at most LIMITS_ROWS others that
                // still carry fetch limits (the most recent first).
                if let Some(cfg) = Self::cfg_of(&source) {
                    let current = |id: &str| cfg.observers.iter().any(|e| e.id == id);
                    let mut others: Vec<(String, u64)> = self
                        .obs
                        .iter()
                        .filter(|(id, o)| !current(id) && (o.fetched.is_some() || o.ban_until.is_some() || o.last_equal_fetch.is_some()))
                        .map(|(id, o)| (id.clone(), o.ban_until.max(o.last_equal_fetch).unwrap_or(0)))
                        .collect();
                    others.sort_by_key(|(_, t)| std::cmp::Reverse(*t));
                    let keep: std::collections::HashSet<String> = others.into_iter().take(LIMITS_ROWS).map(|(id, _)| id).collect();
                    self.obs.retain(|id, _| current(id) || keep.contains(id));
                }
            }
            self.seen_sequence = seq;
            self.seen_kind = kind;
        }
        self.drop_old_tickets();
        self.incoming(gen);
        self.marker(&source, &view);
        let now = Instant::now();
        // A round is planned when nothing but fetch retries is queued: a pending fetch retry never postpones the next
        // check-in (the round takes it over for the observers it contacts).
        if self.tasks.iter().all(|q| q.mode == Mode::FetchRetry) && self.next_round.is_none_or(|t| now >= t) {
            self.plan(&gi, &source, &view);
        }
        // The task due first (tasks are queued with different times: a retry later than a failover queued after it).
        let due = self.tasks.iter().enumerate().min_by_key(|(_, t)| t.at).filter(|(_, t)| t.at <= Instant::now()).map(|(i, _)| i);
        if let Some(i) = due {
            let t = self.tasks.remove(i).unwrap();
            self.attempt(t, gen, &source, &view);
        }
        drop((source, view));
        let (gi, view) = self.gate_input(false);
        let source = self.source_of(&view);
        self.publish(&gi, &source, &view);
        // The next wake-up: the first queued task; `next_round` only when no task is queued (a round is planned only
        // then, so a past `next_round` behind a later retry or failover must not wake the client again and again).
        let first = self.tasks.iter().map(|t| t.at).min();
        let next = if self.tasks.iter().all(|q| q.mode == Mode::FetchRetry) {
            first.into_iter().chain(self.next_round).min()
        } else {
            first
        };
        let wait = next.map_or(self.sh.s.tune.consent_reread, |t| t.saturating_duration_since(Instant::now()));
        Some(wait.min(self.sh.s.tune.consent_reread))
    }

    fn interval(&self, cfg: &Config) -> Duration {
        if let Some(d) = self.sh.s.tune.interval {
            return d;
        }
        let (i, j) = (cfg.policy.interval_sec, cfg.policy.jitter_sec.min(cfg.policy.interval_sec));
        Duration::from_secs(i - j) + Duration::from_millis(rand_u64() % (2 * j * 1000 + 1))
    }

    fn retry_cap(&self, cfg: &Config) -> Duration {
        Duration::from_secs(cfg.policy.retry_cap_sec.max(30))
    }

    /// A new round: the sticky set for a check-in, or the fetch-only path the source calls for.
    fn plan(&mut self, gi: &GateInput, source: &Source, view: &Option<Arc<View>>) {
        let now = Instant::now();
        let record = lock(&self.sh.facts).record;
        let Some(record) = record else { return };
        let revoked = revoked_of(view);
        self.sh.counters.rounds.fetch_add(1, Ordering::Relaxed);
        match source {
            Source::Adopted(cfg) => {
                if !client::gate(gi).check_in {
                    // Not synced: no check-in now. The head hook wakes the client when a head brings the synced inputs
                    // back; otherwise it looks again at its regular re-read (a minute), never in a tight poll.
                    self.reason = "not-synced";
                    self.was_unsynced = true;
                    // Only the beacon walk behind a fresh, signed head (it catches up within seconds, and nothing wakes
                    // the client when it does): looked at again in 5 s. Otherwise no round booked: the next pass (a
                    // head's wake-up, a signal or the regular re-read) plans again.
                    let walk_only = !gi.beacon_at_head && gi.signed_in_window && gi.head_age_sec.is_some_and(|a| a < client::HEAD_MAX_AGE);
                    self.next_round = walk_only.then(|| now + Duration::from_secs(5).min(self.sh.s.tune.consent_reread));
                    return;
                }
                if std::mem::take(&mut self.was_unsynced) {
                    // Synced again: the round comes within the start delay, so nodes that waited out a network-wide
                    // stall do not all check in at the same instant.
                    self.next_round = Some(now + between(Duration::ZERO, self.sh.s.tune.first_delay));
                    return;
                }
                let a = client::assign(cfg, &record, now_s(), revoked);
                self.reason = "checking-in";
                // The round's check-ins fetch again first: their observers' pending fetch retries are taken over.
                self.tasks.retain(|q| !(q.mode == Mode::FetchRetry && a.sticky.contains(&q.id)));
                self.round_failover = a.failover.clone();
                for id in a.sticky {
                    self.tasks.push_back(Task { id, at: now, mode: Mode::CheckIn, retries: 0 });
                }
                self.next_round = Some(now + self.interval(cfg));
            }
            Source::Bootstrap(cfg) => {
                let a = client::assign(cfg, &record, now_s(), revoked);
                self.reason = "bootstrap";
                self.round_failover = a.failover.clone();
                if let Some(id) = a.sticky.first().cloned().or_else(|| a.failover.first().cloned()) {
                    self.tasks.push_back(Task { id, at: now, mode: Mode::Bootstrap, retries: 0 });
                }
                self.backoff = (self.backoff * 2).max(self.sh.s.tune.backoff_base).min(self.retry_cap(cfg));
                self.next_round = Some(now + self.backoff);
            }
            Source::Expired(cfg) => {
                if self.expired_ended == Some(cfg.sequence) {
                    self.reason = "expired-path-ended";
                    self.next_round = Some(now + self.sh.s.tune.consent_reread);
                    return;
                }
                self.reason = "expired";
                let order = client::expired_order(cfg, &record, revoked);
                self.round_failover = order.iter().skip(1).cloned().collect();
                if let Some(id) = order.first().cloned() {
                    self.tasks.push_back(Task { id, at: now, mode: Mode::Expired, retries: 0 });
                }
                self.backoff = (self.backoff * 2).max(self.sh.s.tune.backoff_base).min(self.retry_cap(cfg));
                self.next_round = Some(now + self.backoff);
            }
            Source::None(why) => {
                self.reason = why;
                self.next_round = Some(now + self.sh.s.tune.consent_reread);
            }
        }
    }

    fn cfg_of(source: &Source) -> Option<&Config> {
        match source {
            Source::Adopted(c) | Source::Expired(c) | Source::Bootstrap(c) => Some(c),
            Source::None(_) => None,
        }
    }

    /// One attempt at one observer, then what follows from its outcome (failover, retry, nothing).
    fn attempt(&mut self, t: Task, gen: u64, source: &Source, view: &Option<Arc<View>>) {
        let Some(cfg) = Self::cfg_of(source) else { return };
        let expected = match source {
            Source::Adopted(_) => Mode::CheckIn,
            Source::Bootstrap(_) => Mode::Bootstrap,
            Source::Expired(_) => Mode::Expired,
            Source::None(_) => return,
        };
        if t.mode != expected && !(t.mode == Mode::FetchRetry && expected == Mode::CheckIn) {
            return;
        }
        let Some(entry) = client::entry(cfg, &t.id).cloned() else { return };
        let seq = view.as_ref().map_or(0, |v| v.sequence);
        if self.obs.get(&t.id).is_some_and(|o| o.unusable_at == Some(seq)) {
            if t.mode == Mode::FetchRetry {
                return;
            }
            return self.failover(&t, cfg);
        }
        self.sh.counters.attempts.fetch_add(1, Ordering::Relaxed);
        self.fetch_busy = None;
        let out = self.connect_and_run(&entry, t.mode, gen, cfg, view);
        // A busy fetch inside a check-in round (newer or equal sequence) keeps its own retry, whatever the check-in
        // that followed did: at most two per observer and round, after retryAfter (capped) plus up to 10% jitter.
        // It runs under the same gate, generation and configuration checks, and is dropped with the round.
        let busy = self.fetch_busy.take();
        if let (Some((id, after)), Mode::CheckIn | Mode::FetchRetry) = (busy, t.mode) {
            // The check-in's own retries (each fetched again) count against the same two.
            let retries = t.retries;
            let already = self.tasks.iter().any(|q| q.id == id && q.mode == Mode::FetchRetry);
            // A check-in that is itself retried (it fetches again first) needs no separate fetch retry.
            let covered = t.mode == Mode::CheckIn && matches!(out, Outcome::Reacted(Reaction::RetrySame(_))) && t.retries < 2;
            if retries < 2 && !already && !covered && !matches!(out, Outcome::Cancelled | Outcome::Adopted) {
                let d = Duration::from_secs(after.min(cfg.policy.retry_cap_sec).min(wire::RETRY_CAP));
                let at = Instant::now() + d + between(Duration::ZERO, d / 10);
                self.sh.counters.fetch_retries.fetch_add(1, Ordering::Relaxed);
                self.tasks.push_back(Task { id, at, mode: Mode::FetchRetry, retries: retries + 1 });
            }
        }
        *lock(&self.sh.last_outcome) = match &out {
            Outcome::Reacted(r) => format!("{r:?}"),
            o => format!("{o:?}"),
        };
        let wall = now_s();
        match out {
            Outcome::Cancelled => {}
            Outcome::Adopted => {
                self.backoff = Duration::ZERO;
                // After a check-in round's fetch: a fresh round now. After a fetch retry (the record already checked
                // in this interval): the next round within the start delay, set by the configuration change.
                if t.mode != Mode::FetchRetry {
                    self.next_round = Some(Instant::now());
                } else {
                    // The next pass at once: it sees the new configuration and books the round within the start delay.
                    *lock(&self.sh.woken) = true;
                }
                if t.mode == Mode::CheckIn {
                    // The new configuration may change the sticky set: a fresh round at once.
                    self.tasks.clear();
                }
            }
            Outcome::PathEnded => {
                self.expired_ended = Some(cfg.sequence);
                self.tasks.clear();
            }
            // A fetch retry's own result changes nothing else (its next retry, if any, is queued above).
            Outcome::Reacted(_) if t.mode == Mode::FetchRetry => {}
            Outcome::Reacted(r) => {
                let o = self.obs.entry(t.id.clone()).or_default();
                match r {
                    Reaction::Done => {
                        o.last_ok = Some(wall);
                        self.last_success = Some(Instant::now());
                        if t.mode != Mode::CheckIn {
                            self.backoff = Duration::ZERO;
                        }
                    }
                    Reaction::RetrySame(d) if t.retries < 2 => {
                        o.last_fail = Some(wall);
                        self.tasks.push_back(Task { id: t.id, at: Instant::now() + Duration::from_secs(d), mode: t.mode, retries: t.retries + 1 });
                    }
                    Reaction::NextInterval => {
                        o.last_fail = Some(wall);
                    }
                    Reaction::Unusable => {
                        o.last_fail = Some(wall);
                        o.unusable_at = Some(seq);
                        self.failover(&t, cfg);
                    }
                    Reaction::Reresolve => {
                        o.last_fail = Some(wall);
                        o.addr = None;
                        self.failover(&t, cfg);
                    }
                    Reaction::RetrySame(_) | Reaction::Failover => {
                        o.last_fail = Some(wall);
                        self.failover(&t, cfg);
                    }
                }
            }
        }
    }

    /// The next observer in failover order not tried in this round, after 30–90 s.
    fn failover(&mut self, t: &Task, _cfg: &Config) {
        // A fetch retry belongs to its observer: it never moves to another one.
        if self.round_failover.is_empty() || t.mode == Mode::FetchRetry {
            return;
        }
        let id = self.round_failover.remove(0);
        self.sh.counters.failovers.fetch_add(1, Ordering::Relaxed);
        let at = Instant::now() + between(self.sh.s.tune.failover_min, self.sh.s.tune.failover_max);
        self.tasks.push_back(Task { id, at, mode: t.mode, retries: 0 });
    }

    fn drop_old_tickets(&mut self) {
        let keep = Duration::from_secs(client::TICKET_KEEP_SECS);
        for o in self.obs.values_mut() {
            if o.ticket.as_ref().is_some_and(|(_, at, _)| at.elapsed() >= keep) {
                o.ticket = None;
            }
        }
    }

    /// The addresses to dial for `entry`: the cached one first (24 hours), then each endpoint resolved under one
    /// deadline per round and filtered; IP literals are filtered too.
    fn addresses(&mut self, entry: &Observer, gen: u64) -> Result<Vec<SocketAddr>, &'static str> {
        let deadline = Instant::now() + self.sh.s.tune.dns_deadline;
        let allow = self.sh.s.tune.allow_local;
        let mut out: Vec<SocketAddr> = Vec::new();
        if let Some((a, at)) = self.obs.get(&entry.id).and_then(|o| o.addr) {
            if at.elapsed() < Duration::from_secs(86_400) && client::answer_ok(a.ip(), allow) {
                out.push(a);
            }
        }
        let mut last_err = "no-endpoint";
        for e in &entry.endpoints {
            if self.sh.generation.load(Ordering::SeqCst) != gen {
                return Err("cancelled");
            }
            let (ips, port): (Vec<IpAddr>, u16) = match super::config::parse_endpoint(e) {
                Ok(super::config::Endpoint::Ip(ip, p)) => (vec![ip], p),
                Ok(super::config::Endpoint::Host(h, p)) => {
                    if self.dns.is_none() {
                        self.dns = Dns::start(self.sh.s.tune.net.clone());
                    }
                    let Some(dns) = self.dns.as_mut() else { return Err("dns-thread") };
                    let sh = self.sh.clone();
                    let cancel = move || sh.stop.load(Ordering::SeqCst) || sh.generation.load(Ordering::SeqCst) != gen;
                    match dns.lookup(&h, p, deadline, &self.sh.counters.dns_late_discarded, &cancel) {
                        Err("cancelled") => return Err("cancelled"),
                        Ok(v) => (v.into_iter().map(|a| a.ip()).collect(), p),
                        Err(code) => {
                            self.sh.counters.dns_failed.fetch_add(1, Ordering::Relaxed);
                            last_err = code;
                            continue;
                        }
                    }
                }
                Err(_) => continue,
            };
            // A late answer after a gate or key change is discarded.
            if self.sh.generation.load(Ordering::SeqCst) != gen {
                return Err("cancelled");
            }
            // Up to DIAL_MAX accepted addresses of each endpoint (the answer filter's own bound), deduplicated, so a
            // later endpoint is never crowded out by earlier ones; at most ADDRESSES_MAX in all.
            for ip in client::dial_list(&ips, allow).into_iter().take(client::DIAL_MAX) {
                let a = SocketAddr::new(ip, port);
                if !out.contains(&a) && out.len() < ADDRESSES_MAX {
                    out.push(a);
                }
            }
        }
        if out.is_empty() {
            Err(last_err)
        } else {
            Ok(out)
        }
    }

    fn dial(&self, a: SocketAddr) -> Option<TcpStream> {
        // Every new connection passes the answer filter (A5), whatever produced its address.
        if !client::answer_ok(a.ip(), self.sh.s.tune.allow_local) {
            return None;
        }
        // Tests only: the filtered address is mapped to a local listener.
        let target = match &self.sh.s.tune.net {
            Some(n) => n.dial(a)?,
            None => a,
        };
        let s = TcpStream::connect_timeout(&target, self.sh.s.tune.connect_timeout).ok()?;
        let _ = s.set_nodelay(true);
        let _ = s.set_read_timeout(Some(self.sh.s.tune.read_timeout));
        let _ = s.set_write_timeout(Some(self.sh.s.tune.read_timeout));
        Some(s)
    }

    /// Resolves, dials each address until one answers, and runs the exchange.
    fn connect_and_run(&mut self, entry: &Observer, mode: Mode, gen: u64, cfg: &Config, view: &Option<Arc<View>>) -> Outcome {
        let addrs = match self.addresses(entry, gen) {
            Ok(a) => a,
            Err("cancelled") => return Outcome::Cancelled,
            Err(code) => {
                self.note(&entry.id, code);
                return Outcome::Reacted(Reaction::Failover);
            }
        };
        let mut last = Outcome::Reacted(Reaction::Failover);
        let seq = view.as_ref().map_or(0, |v| v.sequence);
        for a in addrs {
            if !self.still(gen, seq) {
                return Outcome::Cancelled;
            }
            let Some(s) = self.dial(a) else {
                self.sh.counters.connect_failed.fetch_add(1, Ordering::Relaxed);
                self.note(&entry.id, "connect");
                continue;
            };
            *lock(&self.sh.sock) = s.try_clone().ok();
            // A cancellation during the connect found no socket to shut: checked again before anything is sent.
            if !self.still(gen, seq) {
                *lock(&self.sh.sock) = None;
                return Outcome::Cancelled;
            }
            let r = self.exchange(s, a, entry, mode, gen, cfg, view);
            *lock(&self.sh.sock) = None;
            match r {
                // Another address only for a connection that never produced a verified Challenge.
                Some(out) => return out,
                None => last = Outcome::Reacted(Reaction::Failover),
            }
        }
        last
    }

    fn note(&mut self, id: &str, code: &'static str) {
        let o = self.obs.entry(id.to_string()).or_default();
        o.last_code = code;
        o.last_fail = Some(now_s());
    }

    fn send(&self, s: &mut TcpStream, m: &Msg) -> bool {
        let f = wire::encode(m);
        self.sh.counters.bytes_out.fetch_add(f.len() as u64, Ordering::Relaxed);
        s.write_all(&f).is_ok()
    }

    /// One frame by `deadline` (the whole message, however slowly it arrives): a Config (at most 65,552 bytes) only
    /// where `expect` allows one, otherwise at most 512 bytes, refused by its length before its body is read.
    /// Err("closed") only at an end of stream before any byte of the frame; a frame cut short is Err("io").
    fn recv(&self, s: &mut TcpStream, expect: &[u64], deadline: Instant) -> Result<Msg, &'static str> {
        let mut len = [0u8; 4];
        match read_by(s, &mut len, deadline) {
            Ok(()) => {}
            Err(0) => return Err("closed"),
            Err(_) => return Err("io"),
        }
        let n = u32::from_be_bytes(len) as usize;
        let cap = if expect.contains(&wire::MSG_CONFIG) { wire::MAX_FRAME_CONFIG } else { wire::MAX_FRAME_MESSAGE };
        if n.saturating_add(4) > cap {
            return Err("frame");
        }
        let mut f = len.to_vec();
        f.resize(4 + n, 0);
        read_by(s, &mut f[4..], deadline).map_err(|_| "io")?;
        self.sh.counters.bytes_in.fetch_add(f.len() as u64, Ordering::Relaxed);
        let expect: &[u64] = if n + 4 > wire::MAX_FRAME_MESSAGE { &[wire::MSG_CONFIG] } else { expect };
        wire::decode(&f, expect)
    }

    fn msg_deadline(&self) -> Instant {
        Instant::now() + self.sh.s.tune.read_timeout
    }

    /// B7 (owner decision 2026-12-05 B6): an anchor this node knows to be non-canonical is refused; one it cannot
    /// place is counted apart, never as verified. Applied to every Challenge the miner answers.
    fn anchor_ok(&mut self, id: &str, c: &wire::Challenge) -> bool {
        let facts = lock(&self.sh.facts).clone();
        match client::anchor_check(&facts.recent, &c.anchor_hash, c.anchor_time) {
            client::Anchor::NotCanonical => {
                self.sh.counters.challenge_refused.fetch_add(1, Ordering::Relaxed);
                self.sh.counters.anchor_not_canonical.fetch_add(1, Ordering::Relaxed);
                self.note(id, "anchor-not-canonical");
                false
            }
            client::Anchor::Canonical => {
                self.sh.counters.anchor_canonical.fetch_add(1, Ordering::Relaxed);
                true
            }
            client::Anchor::Unknown => {
                self.sh.counters.anchor_unknown.fetch_add(1, Ordering::Relaxed);
                true
            }
        }
    }

    /// The ticket to present to `id`: only one issued for the record armed now.
    fn ticket_for(&self, id: &str) -> Vec<u8> {
        let record = *lock(&self.sh.record);
        self.obs.get(id).and_then(|o| o.ticket.as_ref()).filter(|t| Some(t.2) == record).map(|t| t.0.clone()).unwrap_or_default()
    }

    /// The exchange on one connection. None: the connection failed before a verified Challenge (try the next
    /// address); Some: the outcome for this observer.
    #[allow(clippy::too_many_arguments)]
    fn exchange(&mut self, mut s: TcpStream, a: SocketAddr, entry: &Observer, mode: Mode, gen: u64, cfg: &Config, view: &Option<Arc<View>>) -> Option<Outcome> {
        let dialled = match &self.sh.s.tune.net {
            Some(n) => n.dial(a).unwrap_or(a),
            None => a,
        };
        let x = wire::x_bytes(&dialled);
        let mut c_nonce = [0u8; 32];
        if getrandom::getrandom(&mut c_nonce).is_err() {
            return Some(Outcome::Reacted(Reaction::Failover));
        }
        let ticket = match mode {
            Mode::CheckIn => self.ticket_for(&entry.id),
            _ => Vec::new(),
        };
        if !self.send(&mut s, &Msg::Hello { c_nonce, x, ticket }) {
            return None;
        }
        let deadline = self.msg_deadline();
        let c = match self.recv(&mut s, &[wire::MSG_CHALLENGE, wire::MSG_RESULT], deadline) {
            Ok(Msg::Challenge(c)) => *c,
            // Unauthenticated: it changes nothing for the observer; the next address is tried (VA-SPEC §8.22 item 7).
            Ok(Msg::Result { .. }) => {
                self.note(&entry.id, "result-before-challenge");
                return None;
            }
            // Silent close (a revoked observer closes without an answer), timeout or garbage.
            _ => {
                self.note(&entry.id, "no-challenge");
                return None;
            }
        };
        if self.sh.generation.load(Ordering::SeqCst) != gen {
            return Some(Outcome::Cancelled);
        }
        let revoked_keys = revoked_of(view);
        let is_revoked = |k: &[u8; 20]| revoked_keys.contains_key(k);
        let ctx = MinerContext {
            chain_id: self.sh.chain_id,
            genesis_hash: self.sh.genesis_hash,
            entry,
            revoked: &is_revoked,
            now: now_s(),
            c_nonce,
            x,
            accept_standby: true,
            skip_window: mode == Mode::Expired,
        };
        let digest = match wire::miner_check_challenge(&c, &ctx) {
            Ok(d) => d,
            Err(code) => {
                self.sh.counters.challenge_refused.fetch_add(1, Ordering::Relaxed);
                self.note(&entry.id, code);
                // Closing without sending anything (§8.11). On the expired path one failed Challenge ends it.
                return Some(if mode == Mode::Expired { Outcome::PathEnded } else { Outcome::Reacted(Reaction::Failover) });
            }
        };
        if !self.anchor_ok(&entry.id, &c) {
            return Some(if mode == Mode::Expired { Outcome::PathEnded } else { Outcome::Reacted(Reaction::Failover) });
        }
        {
            let o = self.obs.entry(entry.id.clone()).or_default();
            o.addr = Some((a, Instant::now()));
        }
        let stored = view.as_ref().map_or(0, |v| v.sequence);
        let standby = entry.keys.first() != Some(&c.key);
        let o = self.obs.entry(entry.id.clone()).or_default();
        let wall = now_s();
        let banned = client::banned(o.ban_until, wall);
        let newer = c.config_sequence > stored && o.fetched != Some(c.config_sequence) && !banned;
        let equal_due = c.config_sequence == stored
            && matches!(mode, Mode::CheckIn | Mode::FetchRetry)
            && !banned
            && client::equal_due(o.last_equal_fetch, wall, cfg.policy.config_fetch_sec);
        match mode {
            Mode::FetchRetry => {
                if !(newer || equal_due) {
                    // Nothing left to fetch here (done meanwhile, consumed, or banned): close.
                    self.obs.entry(entry.id.clone()).or_default().last_code = "nothing-to-fetch";
                    return Some(Outcome::Reacted(Reaction::Done));
                }
                Some(self.fetch(s, entry, c.config_sequence, stored, view, mode, gen))
            }
            Mode::Bootstrap | Mode::Expired => {
                if !newer {
                    // Nothing newer here (signed by the observer); the source path tries another observer later.
                    self.note(&entry.id, "nothing-newer");
                    return Some(Outcome::Reacted(Reaction::Failover));
                }
                Some(self.fetch(s, entry, c.config_sequence, stored, view, mode, gen))
            }
            Mode::CheckIn if newer || (standby && equal_due) => {
                let out = self.fetch(s, entry, c.config_sequence, stored, view, mode, gen);
                if matches!(out, Outcome::Adopted) {
                    return Some(Outcome::Adopted);
                }
                // A fetch that adopted nothing: the check-in follows on a new connection, once.
                if standby {
                    return Some(out);
                }
                self.reconnect_checkin(entry, gen, cfg)
            }
            Mode::CheckIn if standby => {
                // The standby key signs no check-in Challenge a miner answers (Result 3 otherwise): close, fail over.
                self.note(&entry.id, "standby-key");
                Some(Outcome::Reacted(Reaction::Failover))
            }
            Mode::CheckIn if equal_due => {
                let out = self.fetch(s, entry, c.config_sequence, stored, view, mode, gen);
                if matches!(out, Outcome::Adopted) {
                    return Some(out);
                }
                self.reconnect_checkin(entry, gen, cfg)
            }
            Mode::CheckIn => Some(self.presence(s, entry, digest, gen, cfg)),
        }
    }

    /// After a fetch on a check-in round: one new connection for the Presence.
    fn reconnect_checkin(&mut self, entry: &Observer, gen: u64, cfg: &Config) -> Option<Outcome> {
        let addrs = match self.addresses(entry, gen) {
            Ok(a) => a,
            Err("cancelled") => return Some(Outcome::Cancelled),
            Err(_) => return Some(Outcome::Reacted(Reaction::Failover)),
        };
        let seq = cfg.sequence;
        for a in addrs {
            if !self.still(gen, seq) {
                return Some(Outcome::Cancelled);
            }
            let Some(mut s) = self.dial(a) else { continue };
            *lock(&self.sh.sock) = s.try_clone().ok();
            if !self.still(gen, seq) {
                *lock(&self.sh.sock) = None;
                return Some(Outcome::Cancelled);
            }
            let r = (|| {
                let dialled = match &self.sh.s.tune.net {
                    Some(n) => n.dial(a).unwrap_or(a),
                    None => a,
                };
                let x = wire::x_bytes(&dialled);
                let mut c_nonce = [0u8; 32];
                getrandom::getrandom(&mut c_nonce).ok()?;
                let ticket = self.ticket_for(&entry.id);
                if !self.send(&mut s, &Msg::Hello { c_nonce, x, ticket }) {
                    return None;
                }
                let deadline = self.msg_deadline();
                let c = match self.recv(&mut s, &[wire::MSG_CHALLENGE, wire::MSG_RESULT], deadline) {
                    Ok(Msg::Challenge(c)) => *c,
                    // Unauthenticated: the next address.
                    _ => return None,
                };
                let view = self.view();
                let revoked_keys = revoked_of(&view);
                let is_revoked = |k: &[u8; 20]| revoked_keys.contains_key(k);
                let ctx = MinerContext {
                    chain_id: self.sh.chain_id,
                    genesis_hash: self.sh.genesis_hash,
                    entry,
                    revoked: &is_revoked,
                    now: now_s(),
                    c_nonce,
                    x,
                    accept_standby: false,
                    skip_window: false,
                };
                match wire::miner_check_challenge(&c, &ctx) {
                    Ok(_) if !self.anchor_ok(&entry.id, &c) => Some(Outcome::Reacted(Reaction::Failover)),
                    Ok(d) => Some(self.presence(s.try_clone().ok()?, entry, d, gen, cfg)),
                    Err(code) => {
                        self.sh.counters.challenge_refused.fetch_add(1, Ordering::Relaxed);
                        self.note(&entry.id, code);
                        Some(Outcome::Reacted(Reaction::Failover))
                    }
                }
            })();
            *lock(&self.sh.sock) = None;
            if r.is_some() {
                return r;
            }
        }
        Some(Outcome::Reacted(Reaction::Failover))
    }

    /// The Presence: the gate is checked again immediately before signing (B11); then sign, send, read the Result.
    fn presence(&mut self, mut s: TcpStream, entry: &Observer, digest: [u8; 32], gen: u64, cfg: &Config) -> Outcome {
        let (gi, view) = self.gate_input(true);
        let unchanged = self.sh.generation.load(Ordering::SeqCst) == gen;
        // The configuration this round was planned under is still the adopted one (the observer's own sequence may
        // differ: a newer one it advertises but this miner could not fetch never blocks a check-in).
        let same_cfg = view.as_ref().and_then(|v| v.adopted.as_ref()).is_some_and(|a| a.sequence == cfg.sequence);
        if !client::gate(&gi).check_in || !unchanged || !same_cfg {
            return Outcome::Cancelled;
        }
        let key = lock(&self.sh.key).clone();
        let Some(key) = key else { return Outcome::Cancelled };
        let record = key.address().0 .0;
        if lock(&self.sh.facts).record != Some(record) {
            return Outcome::Cancelled;
        }
        let pd = wire::presence_digest(self.sh.chain_id, &self.sh.genesis_hash, &digest, &record);
        let sig = key.sign_hash(&B256::from(pd));
        drop(key);
        if !self.send(&mut s, &Msg::Presence { record, sig }) {
            return Outcome::Reacted(Reaction::Failover);
        }
        let deadline = self.msg_deadline();
        match self.recv(&mut s, &[wire::MSG_RESULT], deadline) {
            Ok(Msg::Result { status, retry_after, ticket }) => {
                if self.sh.generation.load(Ordering::SeqCst) != gen {
                    return Outcome::Cancelled;
                }
                let o = self.obs.entry(entry.id.clone()).or_default();
                // A Result without a ticket keeps the stored one (owner decision 2026-12-05 B6, mandatory item 3).
                if !ticket.is_empty() && ticket.len() <= wire::TICKET_MAX {
                    o.ticket = Some((ticket, Instant::now(), record));
                }
                o.last_code = match status {
                    0 => "accepted",
                    1 => "retry",
                    2 => "not-eligible",
                    3 => "refused",
                    4 => "wrong-address",
                    _ => "unsupported",
                };
                if status == 0 {
                    self.sh.counters.checkins_ok.fetch_add(1, Ordering::Relaxed);
                } else {
                    self.sh.counters.checkins_refused.fetch_add(1, Ordering::Relaxed);
                }
                Outcome::Reacted(client::reaction(status, retry_after, true, cfg.policy.retry_cap_sec))
            }
            _ => {
                self.note(&entry.id, "no-result");
                Outcome::Reacted(Reaction::Failover)
            }
        }
    }

    /// GetConfig and the Config frames (§8.10): the configuration first, then the notices, each verified and applied
    /// by the beacon worker. The opportunity for (observer, advertised sequence) is consumed only when a complete
    /// configuration was judged, or the observer closed cleanly with nothing newer (B3); Result 1 and transport
    /// failures consume nothing (mandatory item 2). Only an adoption counts as a successful round (A2), reported after
    /// the notices were applied.
    #[allow(clippy::too_many_arguments)]
    fn fetch(&mut self, mut s: TcpStream, entry: &Observer, advertised: u64, stored: u64, view: &Option<Arc<View>>, mode: Mode, gen: u64) -> Outcome {
        self.sh.counters.fetches.fetch_add(1, Ordering::Relaxed);
        let from = view.as_ref().map(|v| v.roots.hash()).unwrap_or([0; 32]);
        if !self.send(&mut s, &Msg::GetConfig { from_root_set_hash: from, have_sequence: stored }) {
            return Outcome::Reacted(Reaction::Failover);
        }
        let by = Instant::now() + self.sh.s.tune.fetch_timeout;
        let (mut adopted, mut refused_doc, mut judged, mut frames, mut notices_ok) = (false, false, false, 0usize, true);
        let sh = self.sh.clone();
        let cancel = move || sh.stop.load(Ordering::SeqCst) || sh.generation.load(Ordering::SeqCst) != gen;
        let clean = loop {
            if Instant::now() >= by || cancel() {
                break false;
            }
            match self.recv(&mut s, &[wire::MSG_CONFIG, wire::MSG_RESULT], by) {
                Ok(Msg::Config { kind, document }) => {
                    frames += 1;
                    // At most the configuration and 16 notices; the observer's close is still read after the last.
                    if frames > FETCH_FRAMES_MAX {
                        break false;
                    }
                    if kind == 1 && frames == 1 {
                        judged = true;
                        match self.sh.beacon.submit(document, SubmitKind::Config(Channel::CheckIn), &cancel) {
                            Submitted::Adopted(_) => {
                                adopted = true;
                                self.sh.counters.adopted.fetch_add(1, Ordering::Relaxed);
                            }
                            // Not newer than the stored one: nothing newer here, not a bad document.
                            Submitted::Refused("sequence-old") => {}
                            Submitted::Refused(code) if !client::local_refusal(code) => refused_doc = true,
                            // A local failure or no answer: judged by nobody, the opportunity stays.
                            _ => judged = false,
                        }
                    } else if kind == 2 {
                        match self.sh.beacon.submit(document, SubmitKind::Notice, &cancel) {
                            Submitted::Revoked { fresh: true } => {
                                self.sh.counters.notices.fetch_add(1, Ordering::Relaxed);
                            }
                            // Not applied (no answer, a local failure): the hold must not end on this round.
                            Submitted::Unanswered => notices_ok = false,
                            Submitted::Refused(code) if client::local_refusal(code) => notices_ok = false,
                            _ => {}
                        }
                    } else {
                        break false;
                    }
                }
                // Busy (fetch slots full) instead of any frame: not consumed, retried after its wait. After frames, a
                // Result ends the fetch like any other stray message (the frames' verdicts stand).
                Ok(Msg::Result { status: 1, retry_after, .. }) if frames == 0 => {
                    self.note(&entry.id, "fetch-busy");
                    if matches!(mode, Mode::CheckIn | Mode::FetchRetry) {
                        self.fetch_busy = Some((entry.id.clone(), retry_after.clamp(5, wire::RETRY_CAP)));
                    }
                    return Outcome::Reacted(Reaction::RetrySame(retry_after.clamp(5, wire::RETRY_CAP)));
                }
                Err("closed") => break true,
                _ => break false,
            }
        };
        // A cancellation (the socket shut by a gate change looks like a close) consumes nothing and is no failure.
        if cancel() && !adopted && !refused_doc {
            return Outcome::Cancelled;
        }
        let wall = now_s();
        let o = self.obs.entry(entry.id.clone()).or_default();
        // The opportunity is consumed only by a judged configuration or a clean close (B3); a transport failure keeps
        // it. Kept across restarts (A8 note): a restart is no way around these limits.
        let before = (o.fetched, o.ban_until, o.last_equal_fetch);
        if matches!(mode, Mode::CheckIn | Mode::FetchRetry) && advertised == stored && (clean || judged) {
            o.last_equal_fetch = Some(wall);
        }
        if judged || (clean && !adopted && frames == 0 && advertised > stored) {
            o.fetched = Some(advertised);
        }
        if refused_doc {
            o.ban_until = Some(wall + client::FETCH_BAN_SECS);
            self.sh.counters.config_refused.fetch_add(1, Ordering::Relaxed);
        }
        if before != (o.fetched, o.ban_until, o.last_equal_fetch) {
            self.save_limits();
        }
        let o = self.obs.entry(entry.id.clone()).or_default();
        if refused_doc {
            o.last_code = "config-refused";
            return if mode == Mode::Expired { Outcome::PathEnded } else { Outcome::Reacted(Reaction::Failover) };
        }
        if adopted {
            o.last_code = "config-adopted";
            o.last_ok = Some(now_s());
            // A2: the round succeeded only when the fetch ended cleanly, every notice served with it was applied, and
            // nothing changed meanwhile; only then may the hold end. The adoption itself stands either way.
            if clean && notices_ok && !cancel() {
                self.sh.beacon.round_succeeded();
            }
            return Outcome::Adopted;
        }
        o.last_code = if clean { "nothing-newer" } else { "fetch-incomplete" };
        Outcome::Reacted(if clean { Reaction::Done } else { Reaction::Failover })
    }

    fn save_limits(&self) {
        let view = self.view();
        let current = |id: &str| view.as_ref().and_then(|v| v.adopted.as_ref()).is_some_and(|c| c.observers.iter().any(|e| e.id == id));
        let mut rows: Vec<(String, Limits)> = self
            .obs
            .iter()
            .filter(|(_, o)| o.fetched.is_some() || o.ban_until.is_some() || o.last_equal_fetch.is_some())
            .map(|(id, o)| (id.clone(), Limits { fetched: o.fetched, ban_until: o.ban_until, equal_at: o.last_equal_fetch }))
            .collect();
        // The current configuration's observers first, then the most recent rows (bounded at LIMITS_ROWS).
        rows.sort_by_key(|(id, l)| (!current(id), std::cmp::Reverse(l.ban_until.max(l.equal_at))));
        let _ = write_limits(&self.sh.s.home, &rows);
    }

    // -----------------------------------------------------------------------------------------------------------
    // HTTPS: the incoming files (A7) and the fetch-wanted marker (A6, A8).
    // -----------------------------------------------------------------------------------------------------------

    fn incoming(&mut self, gen: u64) {
        let home = self.sh.s.home.clone();
        let dir = home.join(INCOMING_DIR);
        if std::fs::symlink_metadata(&dir).is_err() && private_dir(&dir).is_err() {
            self.incoming_state = Some("cannot-create");
            return;
        }
        if check_private_dir(&dir).is_err() {
            self.incoming_state = Some("not-private");
            return;
        }
        self.incoming_state = None;
        let Ok(rd) = std::fs::read_dir(&dir) else { return };
        // HTTPS downloads first (kind 0), then manual imports (kind 1), each in index order.
        let mut names: Vec<(u8, u64, PathBuf)> = Vec::new();
        for e in rd.take(INCOMING_SCAN_MAX).flatten() {
            let Some(name) = e.file_name().to_str().map(str::to_string) else { continue };
            if let Some(n) = incoming_index(&name) {
                names.push((0, n, e.path()));
            } else if let Some(n) = import_index(&name) {
                names.push((1, n, e.path()));
            }
        }
        names.sort();
        let mut verified = false;
        let sh = self.sh.clone();
        let cancel = move || sh.stop.load(Ordering::SeqCst) || sh.generation.load(Ordering::SeqCst) != gen;
        for (kind, _, p) in names.into_iter().take(INCOMING_PER_PASS) {
            if cancel() {
                return;
            }
            let manual = kind == 1;
            // A manual import (owner decision C1 D1) goes to the worker as `Channel::Import`: the same verification as
            // HTTPS (signatures, roots and rotation, sequence, expiry, revocations), refused by the worker while
            // configurations are held, and never a successful round: it neither ends the hold nor records a refresh.
            let channel = if manual { Channel::Import } else { Channel::Https };
            let raw = client::read_small(&p, super::json::MAX_DOCUMENT);
            // As `sha256sum` prints it (64 lowercase hex digits), which the app shows before the user applies the file.
            let sha = raw.as_deref().map(|r| crate::types::hex(&super::admin::document_sha256(r)).trim_start_matches("0x").to_string());
            let verdict = raw.map(|raw| {
                let c = if manual { &self.sh.counters.imports_processed } else { &self.sh.counters.incoming_processed };
                c.fetch_add(1, Ordering::Relaxed);
                self.sh.beacon.submit(raw, SubmitKind::Config(channel), &cancel)
            });
            match verdict {
                // No verdict (no answer, a local failure): the file stays for a later pass.
                Some(Submitted::Unanswered) => continue,
                Some(Submitted::Refused(code)) if client::local_refusal(code) => continue,
                Some(Submitted::Adopted(_)) if manual => {
                    self.sh.counters.imports_adopted.fetch_add(1, Ordering::Relaxed);
                    self.sh.counters.adopted.fetch_add(1, Ordering::Relaxed);
                }
                Some(Submitted::Adopted(_)) => {
                    self.sh.counters.incoming_adopted.fetch_add(1, Ordering::Relaxed);
                    self.sh.counters.adopted.fetch_add(1, Ordering::Relaxed);
                    self.sh.beacon.round_succeeded();
                    verified = true;
                }
                // Anything else (sequence-old included: it is decided before the signatures are checked) records
                // no refresh.
                _ => {}
            }
            if manual {
                let result = match &verdict {
                    Some(Submitted::Adopted(_)) => "adopted".to_string(),
                    Some(Submitted::Refused(code)) => code.to_string(),
                    Some(_) => "refused".to_string(),
                    None => "unreadable".to_string(),
                };
                *lock(&self.sh.last_import) = Some((sha.unwrap_or_default(), result, now_s()));
            }
            // Only the matching name is removed (a symlink is unlinked, never followed); a directory stays.
            if std::fs::symlink_metadata(&p).is_ok_and(|m| !m.is_dir()) {
                let _ = std::fs::remove_file(&p);
            }
        }
        // The refresh is recorded only after an adoption (A7): garbage, a captive portal's page or a tampered
        // file never postpones the next download.
        if verified {
            let _ = write_refresh(&home, now_s());
        }
    }

    /// The marker is wanted while the gate holds, URLs are known, and an HTTPS refresh is due: the last pickup is
    /// missing, invalid, future-dated or older than `configFetchSec` (plus the jitter drawn at that pickup), or the
    /// configuration expired and its expired path ended.
    fn marker(&mut self, source: &Source, _view: &Option<Arc<View>>) {
        let Some(cfg) = Self::cfg_of(source) else { return self.remove_marker() };
        if cfg.config_urls.is_empty() {
            return self.remove_marker();
        }
        let now = now_s();
        let due = match read_refresh(&self.sh.s.home, now) {
            None => true,
            Some(next) => now >= next,
        };
        let expired_wants = matches!(source, Source::Expired(c) if self.expired_ended == Some(c.sequence));
        if due || expired_wants || matches!(source, Source::Bootstrap(_)) {
            let body = serde_json::to_vec(&json!({"version":1,"configUrls":cfg.config_urls})).unwrap_or_default();
            let path = self.sh.s.home.join(MARKER_FILE);
            if client::read_small(&path, 4096).as_deref() != Some(&body[..]) {
                let _ = super::store::write_atomic(&path, &self.sh.s.home.join(format!("{MARKER_FILE}.tmp")), &body);
            }
        } else {
            self.remove_marker();
        }
    }

    fn remove_marker(&self) {
        remove_marker_in(&self.sh.s.home);
    }

    fn publish(&self, gi: &GateInput, source: &Source, view: &Option<Arc<View>>) {
        let observers: serde_json::Map<String, Value> = self
            .obs
            .iter()
            .map(|(id, o)| (id.clone(), json!({"lastOk":o.last_ok,"lastFail":o.last_fail,"lastCode":o.last_code,"ticket":o.ticket.is_some()})))
            .collect();
        let mut st = live_json(&self.sh, gi, source, view);
        st["reason"] = json!(if client::gate(gi).activity { self.reason } else { idle_reason(gi) });
        st["observers"] = Value::Object(observers);
        if let Some(why) = self.incoming_state {
            st["incoming"] = json!(why);
        }
        *lock(&self.sh.status) = st;
    }
}

/// Reads `data` fully by `deadline`; Err(bytes read) on an end of stream, a timeout or an error.
fn read_by(s: &mut TcpStream, data: &mut [u8], deadline: Instant) -> Result<(), usize> {
    let mut got = 0;
    while got < data.len() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(got.max(1));
        }
        let _ = s.set_read_timeout(Some(left.max(Duration::from_millis(1))));
        match s.read(&mut data[got..]) {
            Ok(0) => return Err(got),
            Ok(n) => got += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return Err(got.max(1)),
        }
    }
    Ok(())
}

/// Consent as it stands: the file says on for the current disclosure, no withdrawal record exists, it was not
/// withdrawn in this run, and the engine home can record a withdrawal (fail closed; checked at most every
/// `consent_storage_probe`).
fn consent_now(sh: &Shared) -> bool {
    !sh.withdrawn.load(Ordering::SeqCst) && client::read_consent(&sh.s.home) && storage_ok(sh)
}

fn storage_ok(sh: &Shared) -> bool {
    let mut g = lock(&sh.storage);
    if let Some((at, ok)) = *g {
        if at.elapsed() < sh.s.tune.consent_storage_probe {
            return ok;
        }
    }
    let ok = client::consent_storage_ok(&sh.s.home);
    *g = Some((Instant::now(), ok));
    ok
}

/// Why consent counts as off although the file says on (status): withdrawn in this run, or the home cannot keep it.
fn consent_block(sh: &Shared) -> Option<&'static str> {
    if sh.withdrawn.load(Ordering::SeqCst) {
        Some("withdrawn")
    } else if client::read_consent(&sh.s.home) && lock(&sh.storage).is_some_and(|(_, ok)| !ok) {
        Some("consent-storage-not-writable")
    } else {
        None
    }
}

fn source_kind(s: &Source) -> &'static str {
    match s {
        Source::Adopted(_) => "adopted",
        Source::Expired(_) => "expired",
        Source::Bootstrap(_) => "bootstrap",
        Source::None(_) => "none",
    }
}

fn remove_marker_in(home: &Path) {
    let p = home.join(MARKER_FILE);
    if std::fs::symlink_metadata(&p).is_ok() {
        let _ = std::fs::remove_file(&p);
    }
}

/// The gate's inputs now, from the shared state (`consent` as last read).
fn gate_now(sh: &Shared, consent: bool) -> (GateInput, Option<Arc<View>>) {
    let facts = lock(&sh.facts).clone();
    let armed = lock(&sh.key).is_some();
    let role = sh.role.load(Ordering::SeqCst);
    let view = sh.beacon.view();
    let now = now_s();
    let unexpired = view.as_ref().and_then(|v| v.adopted.as_ref()).is_some_and(|c| now < c.not_after);
    let i = GateInput {
        eligible: facts.eligible && facts.record.is_some(),
        miner_role: role,
        consent: consent && armed && role,
        mining_key_armed: armed,
        head_age_sec: (facts.height > 0).then(|| now.saturating_sub(facts.ts)),
        beacon_at_head: sh.beacon.at_head(),
        signed_in_window: facts.signed_in_window,
        config_unexpired: unexpired,
    };
    (i, view)
}

fn source_now(sh: &Shared, view: &Option<Arc<View>>) -> Source {
    match view {
        None => Source::None("state-not-loaded"),
        Some(v) => client::source(&SourceInput {
            view_loaded: true,
            adopted: v.adopted.as_ref(),
            root_epoch: v.root_epoch,
            roots_hash: v.roots.hash(),
            sequence: v.sequence,
            compiled_epoch: sh.compiled_epoch,
            default: sh.default.as_ref(),
            now: now_s(),
        }),
    }
}

/// Why the gate is closed (the first failing condition the user can act on).
fn idle_reason(gi: &GateInput) -> &'static str {
    if !gi.mining_key_armed {
        "mining-key-not-armed"
    } else if !gi.miner_role {
        "not-miner-role"
    } else if !gi.consent {
        "no-consent"
    } else {
        "record-not-eligible"
    }
}

/// The status parts computed from the shared state (no address, ticket or key).
fn live_json(sh: &Shared, gi: &GateInput, source: &Source, view: &Option<Arc<View>>) -> Value {
    let now = now_s();
    let record = lock(&sh.facts).record;
    let (kind, seq, expires, urls) = match source {
        Source::Adopted(c) => ("adopted", c.sequence, c.not_after, c.config_urls.clone()),
        Source::Expired(c) => ("expired", c.sequence, c.not_after, c.config_urls.clone()),
        Source::Bootstrap(c) => ("bootstrap", c.sequence, c.not_after, c.config_urls.clone()),
        Source::None(_) => ("none", 0, 0, Vec::new()),
    };
    let (sticky, failover) = match (source, record) {
        (Source::Adopted(c) | Source::Bootstrap(c), Some(r)) => {
            let a = client::assign(c, &r, now, revoked_of(view));
            (a.sticky, a.failover)
        }
        _ => (Vec::new(), Vec::new()),
    };
    let g = client::gate(gi);
    json!({
        "state": if g.activity { "active" } else { "idle" },
        "consent": gi.consent,
        "disclosureVersion": client::DISCLOSURE_VERSION,
        "gate": {"eligible":gi.eligible,"minerRole":gi.miner_role,"consent":gi.consent,"miningKeyArmed":gi.mining_key_armed,
            "synced":gi.synced(),"headAgeSec":gi.head_age_sec,"beaconAtHead":gi.beacon_at_head,"signedInWindow":gi.signed_in_window,
            "configUnexpired":gi.config_unexpired,"activity":g.activity,"checkIn":g.check_in,"configFetch":g.config_fetch},
        "config": {"source":kind,"sequence":seq,"notAfter":expires,"held":sh.beacon.held()},
        "sticky": sticky,
        "failover": failover,
        "fetchWanted": sh.s.home.join(MARKER_FILE).exists(),
        "configUrls": urls,
    })
}

/// The per-observer fetch limits kept across restarts (owner decision 2026-12-05 B6 A8: "a restart must not become a
/// way to bypass the approved fetch limits"): observer ids and times only, no address, ticket or key.
pub const LIMITS_FILE: &str = "presence-limits.json";
/// At most this many observers are kept (twice a configuration's), and the file is at most LIMITS_MAX bytes.
pub const LIMITS_ROWS: usize = 2 * super::config::MAX_OBSERVERS;
pub const LIMITS_MAX: usize = 16 << 10;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    /// The advertised sequence whose fetch opportunity was consumed.
    pub fetched: Option<u64>,
    /// No fetch from the observer before this (wall seconds).
    pub ban_until: Option<u64>,
    /// The last equal-sequence fetch (wall seconds).
    pub equal_at: Option<u64>,
}

/// Reads the limits; a missing or corrupt file is empty (one fetch per observer, as at a first start). A ban further
/// ahead than FETCH_BAN_SECS, or a fetch time ahead of `now` (a clock that was ahead), is clamped to `now`'s view.
pub fn read_limits(home: &Path, now: u64) -> Vec<(String, Limits)> {
    let Some(raw) = client::read_small(&home.join(LIMITS_FILE), LIMITS_MAX) else { return Vec::new() };
    let Ok(v) = super::json::parse(&raw) else { return Vec::new() };
    if v.get("version").and_then(|x| x.int()) != Some(1) {
        return Vec::new();
    }
    let Some(super::json::Json::Obj(rows)) = v.get("observers") else { return Vec::new() };
    rows.iter()
        .filter(|(id, _)| super::config::id_ok(id))
        .take(LIMITS_ROWS)
        .map(|(id, r)| {
            let f = |k: &str| r.get(k).and_then(|x| x.int());
            let ban_until = f("banUntil").map(|b| b.min(now + client::FETCH_BAN_SECS));
            let equal_at = f("equalAt").map(|t| t.min(now));
            (id.clone(), Limits { fetched: f("fetched"), ban_until, equal_at })
        })
        .collect()
}

pub fn write_limits(home: &Path, rows: &[(String, Limits)]) -> std::io::Result<()> {
    let mut m = serde_json::Map::new();
    for (id, l) in rows.iter().take(LIMITS_ROWS) {
        let mut r = serde_json::Map::new();
        for (k, x) in [("fetched", l.fetched), ("banUntil", l.ban_until), ("equalAt", l.equal_at)] {
            if let Some(x) = x {
                r.insert(k.into(), json!(x));
            }
        }
        m.insert(id.clone(), Value::Object(r));
    }
    let body = serde_json::to_vec(&json!({"version":1,"observers":m})).unwrap_or_default();
    if body.len() > LIMITS_MAX {
        return Err(std::io::Error::other("limits too large"));
    }
    super::store::write_atomic(&home.join(LIMITS_FILE), &home.join(format!("{LIMITS_FILE}.tmp")), &body).map(|_| ())
}

/// `observers.<n>.json` with n decimal, 1–8 digits, no leading zero (A7).
pub fn incoming_index(name: &str) -> Option<u64> {
    index_of(name, "observers.")
}

/// A manual import (owner decision C1 D1): `import.<n>.json`, n as for `observers.<n>.json`.
pub fn import_index(name: &str) -> Option<u64> {
    index_of(name, "import.")
}

fn index_of(name: &str, prefix: &str) -> Option<u64> {
    let n = name.strip_prefix(prefix)?.strip_suffix(".json")?;
    let ok = (1..=8).contains(&n.len()) && n.bytes().all(|c| c.is_ascii_digit()) && !(n.len() > 1 && n.starts_with('0'));
    ok.then(|| n.parse().ok()).flatten()
}

/// The refresh metadata: `{"version":1,"last":t,"next":t'}`. None (a refresh is due) when missing, corrupt, or dated
/// more than ten minutes ahead of `now` (a clock that was ahead); else the next due time.
pub fn read_refresh(home: &Path, now: u64) -> Option<u64> {
    let raw = client::read_small(&home.join(REFRESH_FILE), 256)?;
    let v = super::json::parse(&raw).ok()?;
    let (last, next) = (v.get("last")?.int()?, v.get("next")?.int()?);
    // `next` is never more than one day plus its 10% jitter after `last` (what write_refresh writes).
    if v.get("version")?.int()? != 1 || last > now + 600 || next < last || next > last + 86_400 + 8_640 {
        return None;
    }
    Some(next)
}

/// Records a pickup at `now`: the next refresh after `configFetchSec` (86,400 s here: the configuration's own value
/// governs the downloader) plus up to 10% jitter.
pub fn write_refresh(home: &Path, now: u64) -> std::io::Result<()> {
    let span = 86_400u64;
    let next = now + span + rand_u64() % (span / 10 + 1);
    let body = format!("{{\"version\":1,\"last\":{now},\"next\":{next}}}\n");
    super::store::write_atomic(&home.join(REFRESH_FILE), &home.join(format!("{REFRESH_FILE}.tmp")), body.as_bytes()).map(|_| ())
}

/// Creates the incoming directory private to the node's user (mode 0700; on Windows a protected DACL granting only the
/// current user, inherited by its files).
#[cfg(unix)]
pub fn private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(dir)
}

#[cfg(windows)]
pub fn private_dir(dir: &Path) -> std::io::Result<()> {
    super::winacl::create_private_dir(dir)
}

#[cfg(not(any(unix, windows)))]
pub fn private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir(dir)
}

/// The incoming directory must be private: not a symlink, owned by the node's user with no group or other access
/// (Unix); a protected DACL granting only the current user (Windows).
#[cfg(unix)]
pub fn check_private_dir(dir: &Path) -> Result<(), String> {
    super::admin::check_private(dir, true)
}

#[cfg(windows)]
pub fn check_private_dir(dir: &Path) -> Result<(), String> {
    let m = std::fs::symlink_metadata(dir).map_err(|e| e.to_string())?;
    if !m.is_dir() || m.file_type().is_symlink() {
        return Err("not a plain directory".into());
    }
    super::winacl::check_private(dir)
}

#[cfg(not(any(unix, windows)))]
pub fn check_private_dir(_dir: &Path) -> Result<(), String> {
    Err("unsupported platform".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incoming_names() {
        assert_eq!(import_index("import.7.json"), Some(7));
        assert_eq!((import_index("observers.7.json"), incoming_index("import.7.json")), (None, None), "the two kinds never mix");
        for bad in ["import.07.json", "import..json", "import.123456789.json", "import.1.json.tmp", "Import.1.json"] {
            assert_eq!(import_index(bad), None, "{bad}");
        }
        assert_eq!(incoming_index("observers.1.json"), Some(1));
        assert_eq!(incoming_index("observers.12345678.json"), Some(12_345_678));
        assert_eq!(incoming_index("observers.0.json"), Some(0));
        for bad in ["observers.01.json", "observers.123456789.json", "observers..json", "observers.1.json.tmp", "x.json", "observers.-1.json"] {
            assert_eq!(incoming_index(bad), None, "{bad}");
        }
    }

    #[test]
    fn refresh_metadata_is_safe() {
        let d = std::env::temp_dir().join(format!("pocol-refresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        assert_eq!(read_refresh(&d, 1000), None, "missing: due");
        std::fs::write(d.join(REFRESH_FILE), b"{garbage").unwrap();
        assert_eq!(read_refresh(&d, 1000), None, "corrupt: due");
        std::fs::write(d.join(REFRESH_FILE), b"{\"version\":1,\"last\":5000,\"next\":9000}").unwrap();
        assert_eq!(read_refresh(&d, 1000), None, "future-dated: due");
        write_refresh(&d, 1000).unwrap();
        let next = read_refresh(&d, 1000).unwrap();
        assert!((1000 + 86_400..=1000 + 86_400 + 8_640).contains(&next));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn fetch_limits_round_trip_and_clamp() {
        let d = std::env::temp_dir().join(format!("pocol-limits-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        assert!(read_limits(&d, 1000).is_empty());
        let rows = vec![("obs-1".to_string(), Limits { fetched: Some(12), ban_until: Some(1000 + 99_999_999), equal_at: Some(5000) })];
        write_limits(&d, &rows).unwrap();
        let back = read_limits(&d, 1000);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].1, Limits { fetched: Some(12), ban_until: Some(1000 + client::FETCH_BAN_SECS), equal_at: Some(1000) });
        std::fs::write(d.join(LIMITS_FILE), b"{\"version\":1,\"observers\":{\"BAD ID\":{\"fetched\":1}}}").unwrap();
        assert!(read_limits(&d, 1000).is_empty());
        std::fs::write(d.join(LIMITS_FILE), b"not json").unwrap();
        assert!(read_limits(&d, 1000).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }
}
