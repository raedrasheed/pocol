//! The chain beacon reader (Stage 4 PR B3; VA-SPEC §8.7 and §8.19, revision 5 §2.3). Node-local, never consensus.
//!
//! Signed observer documents (configurations and revocation notices) are carried in the calldata of ordinary
//! transactions to the code-less beacon address. This module walks the canonical chain and hands every candidate, in
//! chain order, to the presence state ([`State::accept_beacon_gated`]), which verifies it under the rules of B2
//! (VA-SPEC §8.5–§8.7: signatures, monotone sequence, rotation position and known chain, the beacon's ten
//! non-expansion rules, no root rotation through the beacon, the revoked set and its bounds).
//!
//! - **Isolation.** All parsing, canonical-JSON checks and signature recovery run on the `beacon` worker thread, which
//!   alone owns the state file. The consensus thread does two things only, both bounded, panic-guarded and
//!   non-blocking: on each new head it copies the calldata of transactions to the beacon address with the beacon
//!   prefix and a document of at most 64 KiB, for the newly canonical blocks, into a bounded queue (dropped and flagged
//!   when the queue is full); and it serves the worker's read requests (a slice of canonical blocks reduced to those
//!   calldata copies, or canonical hashes), which arrive as ordinary events like RPC reads. Every presence failure
//!   (a refused document, an unwritable or refused state file, a panic) changes only this module's status: block
//!   import, sync, mining, templates, transactions, wallets and RPC continue unchanged.
//! - **A walk, not a peek.** The cursor (the last processed canonical block, with older processed points) is stored in
//!   the presence state file and is authoritative; the hook's queue is only a fast path. Each read names the hash it
//!   must follow; when the stored hash is no longer canonical (a reorg, or a crash that shortened the chain) the
//!   reader rewinds to the highest processed point that still is, else to the release's start height. A block is
//!   passed only after every candidate in it has its verdict; adoption is monotone, so a reorg needs no undo.
//! - **Nothing skipped is lost.** A candidate that may verify after a change of the state puts its block on a bounded
//!   re-check list in the state file, with a floor height beyond it, each with the reasons it waits for: other roots
//!   (signed by them, or under another root set), a newer root epoch, or room (a notice refused at the unlisted bound
//!   or the epoch's bound). Each reason has a generation of its condition (the root set, its position and the epoch;
//!   the epoch; the listed keys and the epoch) and a mark of the generation its entries were last re-checked under.
//!   When a condition changes, the blocks waiting for it (the list's entries, then the floor's range up to the cursor
//!   if the floor holds that reason) are verified again in full, every candidate of each block, and the reasons are
//!   recorded afresh; the others are not read. The pass and the walk take turns, and every read of the pass is
//!   anchored on the walk's cursor being canonical, so nothing is passed on a transient view of the chain.
//! - **Recent notices first.** While the walk is behind (a catch-up), the revocation notices of the newly canonical
//!   blocks the hook copies are verified at once in full under the current roots, epoch and revoked set, and applied
//!   when their key is listed now ([`State::accept_notice_early`]). The cursor does not move: the walk still reaches
//!   those blocks in order and verifies every candidate again (a notice already applied is skipped). Configurations
//!   and everything else wait for the walk.
//! - **Held configurations** (VA-SPEC §8.18 item 6): after an offline period longer than the baseline's
//!   `configFetchSec` (or with no sync on record), beacon configurations wait until a successful HTTPS or check-in
//!   round ([`Link::round_succeeded`], called by B6); notices always apply at once. A held configuration is verified
//!   in full first (junk is refused at once), and only the highest-sequence one that verifies is kept, in the state
//!   file; it is verified again and adopted, or refused, when the hold ends. An administrator of the machine may also
//!   end the hold with a signed configuration ([`super::presence::admin`], `pocold presence-import --end-hold`), which
//!   the worker verifies in full ([`State::end_hold`]); there is no remote endpoint for it.
use super::presence::admin;
use super::presence::config::{self, BeaconVerdict, Config, Roots};
use super::presence::store::{Compiled, RevokedKey, State, BEACON_ANCHORS_MAX, REASON_EPOCH, REASON_ROOM, REASON_ROOTS};
use super::{now_s, Event, Node, Want};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Blocks in one read reply.
pub const READ_BLOCKS: u64 = 16;
/// Calldata bytes in one read reply (at least one block is always served; one block holds at most BODY_MAX).
pub const READ_BYTES: usize = 1 << 20;
/// Head messages the hook queues for the worker.
pub const HOOK_QUEUE: usize = 4;
/// Newly canonical blocks one head message carries; a deeper reorg goes through the reader.
pub const HOOK_SPAN: u64 = 16;
/// Calldata bytes one head message carries; more goes through the reader.
pub const HOOK_BYTES: usize = 256 << 10;
/// The worker's stack: a 1,000-level document needs about 0.4 MB in a release build, 1.5 MB in a debug build.
pub const STACK: usize = 4 << 20;
/// Blocks between writes of the cursor alone (it is also written with every adoption and revocation).
pub const SAVE_BLOCKS: u64 = 1000;
/// Seconds between writes of the cursor alone while the walk is at the head (so the sync time on record stays recent).
pub const SAVE_SECS: u64 = 3600;
/// A head younger than this counts as synced (the wallet's fee rule).
pub const FRESH_HEAD_SECS: u64 = 180;
/// The wait after a local failure (a state write or a chain read) before the walk tries again.
pub const RETRY: Duration = Duration::from_secs(5);
/// How long the worker waits for the consensus thread to answer one read.
pub const REPLY_WAIT: Duration = Duration::from_secs(60);
/// `configFetchSec` when there is no baseline (the compiled default of §8.4).
pub const DEFAULT_FETCH_SEC: u64 = 86_400;
/// A13: one block record in a head message or read reply, besides its calldata copies.
pub const BLOCK_RECORD: usize = 128;
/// A13: calldata copies are counted at this many times their bytes (each is a Vec: its header and the allocator's
/// rounding; a candidate is at least 18 bytes).
pub const CALL_OVERHEAD: usize = 4;
/// A13: the presence state's peak (`node::presence::store` at its file bound, streaming codec): measured by
/// `tests/presence_beacon.rs` (`the_presence_state_stays_within_its_a13_term`), which fails if the worst path (a
/// recovery that merges a main file and an unfinished write, both at the bound, then writes) exceeds it.
pub const STATE_PEAK: usize = 64 << 20;
/// Notices verified ahead of the walk per head message (the hook's bytes bound them too).
pub const EARLY_MAX: usize = 256;
/// How often an idle worker looks for an administrative request (one directory lookup).
pub const ADMIN_POLL: Duration = Duration::from_secs(2);

/// What a release compiles in for the beacon: the presence anchors, the first height to scan (its default
/// configuration covers everything before it, KEYS.md), and the engine home that holds the state file.
#[derive(Clone, Debug)]
pub struct Settings {
    pub home: PathBuf,
    pub compiled: Compiled,
    pub start_height: u64,
}

/// The canonical head as the consensus thread saw it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Head {
    pub height: u64,
    pub hash: [u8; 32],
    pub ts: u64,
}

/// One canonical block reduced to its beacon candidates (the calldata copies).
#[derive(Clone, Debug)]
pub struct Block {
    pub height: u64,
    pub hash: [u8; 32],
    pub parent: [u8; 32],
    pub signed: bool,
    pub calls: Vec<Vec<u8>>,
}

/// A read the worker asks the consensus thread for.
pub enum Ask {
    /// Canonical blocks from `from` (at most `max`, READ_BLOCKS and READ_BYTES); with `parent`, only if the canonical
    /// block at `from - 1` has that hash; with `confirm`, only if the canonical block at that height has that hash
    /// (the re-check pass's anchor: the walk's cursor).
    Read { from: u64, parent: Option<[u8; 32]>, max: u64, confirm: Option<(u64, [u8; 32])> },
    /// The canonical hashes at these heights (at most BEACON_ANCHORS_MAX + 1).
    Hashes(Vec<u64>),
}

/// A read request: the event the consensus thread serves ([`serve`]).
pub struct Request {
    ask: Ask,
    reply: SyncSender<Reply>,
}

/// The consensus thread's answer.
pub enum Reply {
    Blocks(Head, Vec<Block>),
    /// The named parent is not the canonical block below `from` (or `from - 1` is above the head).
    NotLinked(Head),
    Hashes(Head, Vec<Option<[u8; 32]>>),
    Failed(String),
}

enum Msg {
    /// A new head; with the newly canonical blocks above the fork point when they fit (fork height, canonical hash
    /// at it, blocks).
    Head { head: Head, span: Option<(u64, [u8; 32], Vec<Block>)> },
    Wake,
    /// B6: a document fetched over a check-in or picked up from an HTTPS download, verified and applied by this worker
    /// (the sole owner of the state, VA-SPEC §8.19 item 7); the verdict goes back on `reply` after the view is
    /// published.
    Submit { doc: Vec<u8>, kind: SubmitKind, reply: SyncSender<Submitted> },
}

/// B6: what a submitted document is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmitKind {
    /// A configuration from this channel (check-in or HTTPS).
    Config(config::Channel),
    /// A revocation notice (served with a configuration fetch).
    Notice,
}

/// B6: the worker's verdict on a submitted document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Submitted {
    /// The configuration was verified and adopted durably (its sequence).
    Adopted(u64),
    /// The notice was verified; `fresh` when it revoked a key not revoked before.
    Revoked { fresh: bool },
    /// Refused by verification or by the store's rules, with the code (nothing changed).
    Refused(&'static str),
    /// Not answered: the worker is busy or gone (nothing is known to have changed).
    Unanswered,
}

/// The longest a submitter waits for the queue and for the worker's verdict.
pub const SUBMIT_WAIT: Duration = Duration::from_secs(20);

/// B6: the check-in client's handle on the worker: it submits documents, reports a successful round, and reads the
/// published view and the synced condition.
#[derive(Clone)]
pub struct Submitter {
    tx: SyncSender<Msg>,
    shared: Arc<Shared>,
}

impl Submitter {
    /// Hands `doc` to the worker and waits for its verdict, at most SUBMIT_WAIT in all, and no longer than `cancel`
    /// stays false (polled every 50 ms: the caller's shutdown or gate change). `Unanswered` when the queue stayed
    /// full, the wait ran out or the caller cancelled; the worker may still apply a document it already took.
    pub fn submit(&self, doc: Vec<u8>, kind: SubmitKind, cancel: &dyn Fn() -> bool) -> Submitted {
        let (rtx, rrx) = mpsc::sync_channel(1);
        let mut msg = Msg::Submit { doc, kind, reply: rtx };
        let by = Instant::now() + SUBMIT_WAIT;
        let stopped = || self.shared.stop.load(Ordering::SeqCst) || cancel();
        loop {
            match self.tx.try_send(msg) {
                Ok(()) => break,
                Err(TrySendError::Full(m)) if Instant::now() < by && !stopped() => {
                    msg = m;
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(_) => return Submitted::Unanswered,
            }
        }
        loop {
            let left = by.saturating_duration_since(Instant::now());
            if left.is_zero() || stopped() {
                return Submitted::Unanswered;
            }
            match rrx.recv_timeout(left.min(Duration::from_millis(50))) {
                Ok(v) => return v,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return Submitted::Unanswered,
            }
        }
    }
    /// A successful HTTPS or check-in round (the caller decides what counts, VA-SPEC §8.22): ends the hold.
    pub fn round_succeeded(&self) {
        self.shared.round_ok.store(true, Ordering::SeqCst);
        let _ = self.tx.try_send(Msg::Wake);
    }
    /// The walk is at the head the worker knows of.
    pub fn at_head(&self) -> bool {
        self.shared.at_head.load(Ordering::SeqCst)
    }
    /// The published view (None until the state loaded, and after a lost or refused state).
    pub fn view(&self) -> Option<Arc<View>> {
        self.shared.view.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    /// Whether beacon configurations are held (waiting for a successful round).
    pub fn held(&self) -> bool {
        self.shared.held.load(Ordering::SeqCst)
    }
}

/// What B5 (`pocol_presenceVerify`) and B6 read: the adopted state, published after every change.
#[derive(Clone, Debug)]
pub struct View {
    pub root_epoch: u64,
    pub roots: Roots,
    pub sequence: u64,
    pub adopted: Option<Config>,
    /// B5: the adopted configuration's signed document, as served in a check-in configuration fetch.
    pub document: Option<Arc<Vec<u8>>>,
    pub revoked: BTreeMap<[u8; 20], RevokedKey>,
}

/// B5: a verified revocation notice's document is handed to this sink (the observer's notice archive, D7), on the
/// worker thread, after the notice took effect in the state. The archive never grants trust: it only serves.
pub type NoticeSink = Arc<dyn Fn(&[u8]) + Send + Sync>;

/// B5: a handle on the published view that other threads keep (the observer's verifier and listener).
#[derive(Clone)]
pub struct ViewSource(Arc<Shared>);

impl ViewSource {
    /// The adopted state as last published (None until the state file loaded).
    pub fn view(&self) -> Option<Arc<View>> {
        self.0.view.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[derive(Default)]
struct Shared {
    status: Mutex<Value>,
    view: Mutex<Option<Arc<View>>>,
    /// A head message was dropped (the queue was full): the worker reads from its cursor.
    missed: AtomicBool,
    dropped: AtomicU64,
    /// B6 reports a successful HTTPS or check-in round.
    round_ok: AtomicBool,
    at_head: AtomicBool,
    /// Beacon configurations are held (published with the view, for B6's status).
    held: AtomicBool,
    /// The link was dropped: the worker stops waiting for a read and exits (after writing its cursor).
    stop: AtomicBool,
    /// B5: where verified notices go (observer mode only).
    sink: Mutex<Option<NoticeSink>>,
}

/// The node's side: the hook's queue and the published status and view. Dropping it stops the worker (it writes its
/// cursor first).
pub struct Link {
    tx: Option<SyncSender<Msg>>,
    shared: Arc<Shared>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Link {
    /// Stops the worker and waits for it, so its last cursor write is done before anything else opens the home.
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        drop(self.tx.take());
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

/// The beacon address, computed once.
pub fn address() -> &'static [u8; 20] {
    static A: OnceLock<[u8; 20]> = OnceLock::new();
    A.get_or_init(config::beacon_address)
}

/// The calldata of a raw transaction (as wire.rs lays them out: legacy, EIP-2930, EIP-1559) sent to the beacon
/// address with the beacon prefix, a kind byte and a document of 1 to 65,536 bytes; None for any other. Only the
/// leading fields are walked: no allocation and no signature recovery.
pub fn beacon_call(raw: &[u8]) -> Option<&[u8]> {
    let (kind, enc) = match *raw.first()? {
        k @ (0x01 | 0x02) => (k, &raw[1..]),
        0xc0..=0xff => (0, raw),
        _ => return None,
    };
    let (list, mut p, _) = super::rlp_item(enc)?;
    if !list {
        return None;
    }
    let to_at = match kind {
        0 => 3,
        1 => 4,
        _ => 5,
    };
    let (mut to, mut data) = (None, None);
    for i in 0..=to_at + 2 {
        let (l, v, r) = super::rlp_item(p)?;
        if l {
            return None;
        }
        if i == to_at {
            to = Some(v);
        } else if i == to_at + 2 {
            data = Some(v);
        }
        p = r;
    }
    let (to, data) = (to?, data?);
    let n = config::BEACON_PREFIX.len();
    (to == address() && data.starts_with(config::BEACON_PREFIX) && data.len() >= n + 2 && data.len() <= n + 1 + super::presence::json::MAX_DOCUMENT)
        .then_some(data)
}

fn calls_of(txs: &[Vec<u8>]) -> Vec<Vec<u8>> {
    txs.iter().filter_map(|t| beacon_call(t)).map(<[u8]>::to_vec).collect()
}

fn head_of(n: &Node) -> Head {
    let h = n.chain.head();
    Head { height: h.height, hash: h.hash, ts: h.ts }
}

/// Serves one read on the consensus thread (an `Event::Beacon`): bounded, never blocking (the reply channel holds
/// one answer and the worker waits for it), and a panic becomes a `Failed` answer.
pub fn serve(n: &Node, q: Request) {
    let r = catch_unwind(AssertUnwindSafe(|| answer(n, &q.ask))).unwrap_or_else(|_| Reply::Failed("panic while reading the chain".into()));
    let _ = q.reply.try_send(r);
}

fn answer(n: &Node, ask: &Ask) -> Reply {
    let head = head_of(n);
    match ask {
        Ask::Hashes(hs) => {
            // A read error is a failure (retried), never "not canonical": that would rewind the walk for nothing.
            let mut out = Vec::new();
            for h in hs.iter().take(BEACON_ANCHORS_MAX + 1) {
                match n.canon_hash(*h) {
                    Ok(x) => out.push(x),
                    Err(e) => return Reply::Failed(e),
                }
            }
            Reply::Hashes(head, out)
        }
        Ask::Read { from, parent, max, confirm } => {
            let from = *from;
            if let Some((h, x)) = confirm {
                match n.canon_hash(*h) {
                    Ok(Some(c)) if c == *x => {}
                    Ok(_) => return Reply::NotLinked(head),
                    Err(e) => return Reply::Failed(e),
                }
            }
            if let Some(p) = parent {
                if from == 0 || from - 1 > head.height {
                    return Reply::NotLinked(head);
                }
                match n.canon_hash(from - 1) {
                    Ok(Some(x)) if x == *p => {}
                    Ok(_) => return Reply::NotLinked(head),
                    Err(e) => return Reply::Failed(e),
                }
            }
            let mut out = Vec::new();
            let mut bytes = 0usize;
            let count = (*max).clamp(1, READ_BLOCKS);
            let mut h = from.max(1);
            while h <= head.height && (out.len() as u64) < count && bytes < READ_BYTES {
                let e = match n.canonical_view(h, Want { receipts: false }) {
                    Ok(Some(e)) => e,
                    Ok(None) => break,
                    Err(e) => return Reply::Failed(e),
                };
                let calls = calls_of(&e.body.txs);
                bytes += calls.iter().map(Vec::len).sum::<usize>();
                out.push(Block { height: h, hash: e.hash, parent: e.parent.unwrap_or_default(), signed: e.signed, calls });
                h += 1;
            }
            Reply::Blocks(head, out)
        }
    }
}

impl Link {
    /// Starts the worker (thread `beacon`). `events` is the node's event queue, through which it asks for reads.
    pub fn start(s: Settings, events: SyncSender<Event>) -> Link {
        let (tx, rx) = mpsc::sync_channel(HOOK_QUEUE);
        let shared = Arc::new(Shared::default());
        *shared.status.lock().unwrap_or_else(|e| e.into_inner()) = json!({"state":"starting","startHeight":s.start_height});
        let sh = shared.clone();
        let spawned = crate::threads::spawn("beacon", STACK, move || {
            let sh2 = sh.clone();
            if catch_unwind(AssertUnwindSafe(move || Worker::run(s, sh2, rx, events))).is_err() {
                let mut st = sh.status.lock().unwrap_or_else(|e| e.into_inner());
                st["state"] = json!("failed");
                st["code"] = json!("panic");
                sh.at_head.store(false, Ordering::SeqCst);
            }
        });
        let worker = match spawned {
            Ok(h) => Some(h),
            Err(e) => {
                *shared.status.lock().unwrap_or_else(|e| e.into_inner()) = json!({"state":"failed","code":"thread","detail":e.to_string()});
                None
            }
        };
        Link { tx: Some(tx), shared, worker }
    }

    /// The consensus thread's hook, after a new head was adopted (`fork_h`: the height of the last block the old
    /// and new head share). Copies the newly canonical blocks' beacon calldata when they are few and resident, and
    /// never blocks: a full queue drops the message and flags the worker, which then reads from its cursor.
    pub fn on_head(&self, n: &Node, fork_h: u64) {
        let msg = catch_unwind(AssertUnwindSafe(|| {
            let head = head_of(n);
            let span = (|| {
                if fork_h >= head.height || head.height - fork_h > HOOK_SPAN {
                    return None;
                }
                let base = n.chain.canonical_at(fork_h)?.hash;
                let (mut blocks, mut bytes) = (Vec::new(), 0usize);
                for h in fork_h + 1..=head.height {
                    let e = n.chain.canonical_at(h)?;
                    if e.offloaded || e.slim {
                        return None;
                    }
                    let calls = calls_of(&e.body.txs);
                    bytes += calls.iter().map(Vec::len).sum::<usize>();
                    if bytes > HOOK_BYTES {
                        return None;
                    }
                    blocks.push(Block { height: h, hash: e.hash, parent: e.parent.unwrap_or_default(), signed: e.signed, calls });
                }
                Some((fork_h, base, blocks))
            })();
            Msg::Head { head, span }
        }));
        let Some(tx) = &self.tx else { return };
        let sent = match msg {
            Ok(m) => tx.try_send(m).is_ok(),
            Err(_) => false,
        };
        if !sent {
            self.shared.missed.store(true, Ordering::SeqCst);
            self.shared.dropped.fetch_add(1, Ordering::SeqCst);
            let _ = tx.try_send(Msg::Wake);
        }
    }

    /// The reader's status for `pocol_status` (`beacon`).
    pub fn status(&self) -> Value {
        let mut v = self.shared.status.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Value::Object(m) = &mut v {
            m.insert("hookDropped".into(), json!(self.shared.dropped.load(Ordering::SeqCst)));
        }
        v
    }

    /// The adopted state as last published (None until the state file loaded).
    pub fn view(&self) -> Option<Arc<View>> {
        self.shared.view.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// B5: a handle on the published view for another thread.
    pub fn view_source(&self) -> ViewSource {
        ViewSource(self.shared.clone())
    }

    /// B5: hands every revocation notice verified from now on to `sink` (observer mode's notice archive).
    pub fn set_notice_sink(&self, sink: NoticeSink) {
        *self.shared.sink.lock().unwrap_or_else(|e| e.into_inner()) = Some(sink);
    }

    /// Whether the walk has reached the head the worker knows of (one of the synced-before-check-in conditions).
    pub fn at_head(&self) -> bool {
        self.shared.at_head.load(Ordering::SeqCst)
    }

    /// B6: the check-in client's handle (None once the link is stopping).
    pub fn submitter(&self) -> Option<Submitter> {
        self.tx.as_ref().map(|tx| Submitter { tx: tx.clone(), shared: self.shared.clone() })
    }

    /// B6: an HTTPS or check-in round completed successfully, so held beacon configurations may be adopted.
    pub fn round_succeeded(&self) {
        self.shared.round_ok.store(true, Ordering::SeqCst);
        if let Some(tx) = &self.tx {
            let _ = tx.try_send(Msg::Wake);
        }
    }
}

/// A candidate's effect on the walk.
enum Outcome {
    Done,
    /// It may verify after a change of the conditions in the mask (`REASON_*`): its block is re-checked then.
    Later(u8),
    /// A local failure (the state could not be written): the block is not passed.
    Pause(String),
}

#[derive(Default)]
struct Counters {
    blocks: u64,
    candidates: u64,
    adopted: u64,
    revoked: u64,
    later: u64,
    early: u64,
    early_deferred: u64,
    passes: u64,
    reads: u64,
    rewinds: u64,
    rewound_to_start: u64,
    skipped: BTreeMap<&'static str, u64>,
    refused: BTreeMap<&'static str, u64>,
    /// B6: documents submitted by the check-in client (check-in fetches and HTTPS pickups).
    submitted_adopted: u64,
    submitted_refused: BTreeMap<&'static str, u64>,
}

enum Waited {
    Reply,
    Dropped,
    TimedOut,
    Stopped,
}

/// An in-progress re-check of the entries waiting for the reasons in `due`, under these generations.
struct Pass {
    generations: [[u8; 32]; 3],
    due: u8,
    next: u64,
    floor_at: Option<u64>,
    overflow: u64,
    overflow_reasons: u8,
}

struct Worker {
    st: State,
    home: PathBuf,
    /// The outcome of the last administrative request in this run (the status's audit record).
    admin_last: Option<Value>,
    start: u64,
    shared: Arc<Shared>,
    events: SyncSender<Event>,
    head: Option<Head>,
    at_head: bool,
    since_save: u64,
    last_save: u64,
    retry_at: Option<Instant>,
    last_error: Option<String>,
    gone: bool,
    pass: Option<Pass>,
    counters: Counters,
    published: Option<([u8; 32], usize)>,
    /// The reply channel of a read that timed out: no new read is sent until it is answered or dropped (one read
    /// outstanding at a time).
    outstanding: Option<Receiver<Reply>>,
    /// A re-check pass and the walk take turns while both have work.
    turn: bool,
    /// A successful round asked to end the hold; kept until the held configuration's verdict is final.
    release_due: bool,
}

impl Worker {
    fn run(s: Settings, shared: Arc<Shared>, rx: Receiver<Msg>, events: SyncSender<Event>) {
        let st = match State::load(&s.home, &s.compiled) {
            Ok(st) => st,
            Err(e) => {
                // Presence stays off; nothing else is affected. The hook's messages are no longer read (its
                // try_send then fails and costs nothing).
                *shared.status.lock().unwrap_or_else(|e| e.into_inner()) =
                    json!({"state":"off","code":e.code,"detail":e.detail,"startHeight":s.start_height});
                return;
            }
        };
        let now = now_s();
        let mut w = Worker {
            st,
            home: s.home.clone(),
            admin_last: None,
            start: s.start_height.max(1),
            shared,
            events,
            head: None,
            at_head: false,
            since_save: 0,
            last_save: now,
            retry_at: None,
            last_error: None,
            gone: false,
            pass: None,
            counters: Counters::default(),
            published: None,
            outstanding: None,
            turn: false,
            release_due: false,
        };
        w.check_offline(now);
        w.publish();
        while !w.gone {
            let busy = !w.at_head || w.rescan_due() != 0;
            let first = match w.retry_at {
                Some(t) => match rx.recv_timeout(t.saturating_duration_since(Instant::now())) {
                    Ok(m) => Some(m),
                    Err(RecvTimeoutError::Timeout) => {
                        w.retry_at = None;
                        None
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                },
                None if busy => match rx.try_recv() {
                    Ok(m) => Some(m),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => break,
                },
                None => match rx.recv_timeout(ADMIN_POLL) {
                    Ok(m) => Some(m),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                },
            };
            if let Some(m) = first {
                w.on_msg(m);
                while let Ok(m) = rx.try_recv() {
                    w.on_msg(m);
                }
            }
            if w.shared.missed.swap(false, Ordering::SeqCst) {
                w.at_head = false;
            }
            if w.shared.round_ok.swap(false, Ordering::SeqCst) {
                // A successful round counts as online: the hold re-arms only after another `configFetchSec` without
                // a synced head. The held configuration is verified again and adopted, or refused.
                w.st.beacon_mut().reset_last_sync(now_s());
                w.release_due = true;
            }
            w.admin_poll();
            if w.release_due && w.retry_at.is_none() {
                w.release();
            }
            if w.retry_at.is_none() {
                w.step();
            }
            w.publish();
        }
        w.save(true);
        w.publish();
    }

    /// Ends the hold: the held configuration is verified again and adopted or refused; a local failure (the state
    /// could not be written) keeps it held and is retried.
    fn release(&mut self) {
        let (now, head) = (now_s(), self.head.map_or(0, |h| h.ts));
        match self.st.release_held(now, head) {
            Some(Err(r)) if matches!(r.code, "store" | "compiled") => return self.retry(r.to_string()),
            Some(Ok(BeaconVerdict::Config(_))) => self.counters.adopted += 1,
            Some(Ok(BeaconVerdict::Skip(code))) => *self.counters.skipped.entry(code).or_default() += 1,
            Some(Ok(BeaconVerdict::Revocation(_))) => {}
            Some(Err(r)) => *self.counters.refused.entry(r.code).or_default() += 1,
            None => {}
        }
        self.st.beacon_mut().set_held(false);
        self.release_due = false;
        self.save(true);
    }

    /// Answers a pending administrative request, if any (see [`admin`]): verified in full and applied in one write
    /// by [`State::end_hold`], or refused with nothing changed; then the result file is written and the request
    /// removed. A request already recorded in the state (the node stopped before removing it) is answered again
    /// without effect.
    fn admin_poll(&mut self) {
        let Some(taken) = admin::take(&self.home) else { return };
        let now = now_s();
        let head = self.head.map_or(0, |h| h.ts);
        let mut record = json!({"at": now, "schema": admin::SCHEMA_RESULT});
        let mut ended = true;
        let outcome: Result<(u64, bool), (String, String)> = match taken {
            Err(e) => Err(("request".into(), e)),
            Ok(r) => {
                record["requestId"] = json!(hex32(&r.id));
                record["documentSha256"] = json!(hex32(&admin::document_sha256(&r.document)));
                if self.st.beacon().admin_seen(&r.id) && self.st.beacon().held() {
                    // Processed, but a recovery that merged an unfinished write held configurations again (second
                    // review): said as it is; a new request ends the hold.
                    ended = false;
                    Err(("processed-but-held".into(), "this request was applied, but configurations are held again after a recovery: submit a new request".into()))
                } else if r.id == self.st.beacon().admin_prev() {
                    // Processed before the last request: its outcome is not kept, and it changes nothing now.
                    ended = false;
                    Err(("already-processed".into(), "this request was processed before the last one".into()))
                } else if r.id == self.st.beacon().admin().1 {
                    // Processed before a stop that left the request behind: answered again from the state's record.
                    let (sequence, sha) = self.st.beacon().admin_outcome();
                    record["documentSha256"] = json!(hex32(&sha));
                    record["note"] = json!("already processed: answered again after a restart");
                    ended = false;
                    Ok((sequence, false))
                } else if r.created_at.saturating_add(admin::REQUEST_WINDOW) < now || r.created_at > now.saturating_add(admin::REQUEST_AHEAD) {
                    Err(("request-expired".into(), format!("created at {}, read at {now}", r.created_at)))
                } else {
                    self.st.end_hold(&r.document, now, head, (r.created_at, r.id)).map_err(|e| (e.code.to_string(), e.detail.clone()))
                }
            }
        };
        match outcome {
            Ok((sequence, adopted)) => {
                record["result"] = json!("ok");
                record["sequence"] = json!(sequence);
                record["adopted"] = json!(adopted);
                if ended {
                    self.release_due = false;
                }
                self.counters.adopted += u64::from(adopted);
            }
            Err((code, detail)) => {
                record["result"] = json!(code);
                record["detail"] = json!(detail);
            }
        }
        if let Err(e) = admin::finish(&self.home, record.to_string().as_bytes()) {
            self.last_error = Some(format!("administrative result: {e}"));
        }
        self.admin_last = Some(record);
    }

    fn fetch_sec(&self) -> u64 {
        self.st.baseline().map_or(DEFAULT_FETCH_SEC, |c| c.policy.config_fetch_sec)
    }

    /// After an offline period longer than `configFetchSec` (or with no sync on record), beacon configurations are
    /// held until a successful HTTPS or check-in round.
    /// A sync time in the future (a clock that was ahead and was corrected) is not trusted: it re-arms the hold too.
    fn check_offline(&mut self, now: u64) {
        let last = self.st.beacon().last_sync();
        let future = last > now.saturating_add(FRESH_HEAD_SECS);
        if future {
            self.st.beacon_mut().reset_last_sync(now);
        }
        if !self.st.beacon().held() && (last == 0 || future || now.saturating_sub(last) > self.fetch_sec()) {
            self.st.beacon_mut().set_held(true);
            self.save(true);
        }
    }

    /// B6: verifies and applies a submitted document, publishes the view, then answers.
    fn on_submit(&mut self, doc: &[u8], kind: SubmitKind) -> Submitted {
        let (now, head) = (now_s(), self.head.map_or(0, |h| h.ts));
        // C1 D1: a manual import is judged against the hold as it stands now (an offline period that has just passed
        // `configFetchSec`, or a clock that jumped, arms it here), not against the flag the last step left.
        if matches!(kind, SubmitKind::Config(config::Channel::Import)) {
            self.check_offline(now);
        }
        let verdict = match kind {
            // Stage 4 PR C1 (owner decision D1): a manual import (`Channel::Import`, picked up from `incoming/import.<n>.json`)
            // is refused while beacon configurations are held. The check is made here, by the state's sole owner, in the
            // same step that would adopt: there is no window between it and the adoption. A manual import never ends
            // the hold either (its submitter never calls `round_succeeded`); only the administrator's `--end-hold`
            // and a verified check-in or HTTPS round do.
            SubmitKind::Config(config::Channel::Import) if self.st.beacon().held() => {
                *self.counters.submitted_refused.entry("import-held").or_default() += 1;
                Submitted::Refused("import-held")
            }
            SubmitKind::Config(channel) => match self.st.accept_config(doc, channel, now, head) {
                Ok(a) => {
                    self.counters.submitted_adopted += 1;
                    Submitted::Adopted(a.config.sequence)
                }
                Err(r) => {
                    *self.counters.submitted_refused.entry(r.code).or_default() += 1;
                    Submitted::Refused(r.code)
                }
            },
            SubmitKind::Notice => match self.st.accept_revocation(doc, now, head) {
                Ok(r) => {
                    if !r.already_revoked {
                        self.counters.revoked += 1;
                        let sink = self.shared.sink.lock().unwrap_or_else(|e| e.into_inner()).clone();
                        if let Some(sink) = sink {
                            let _ = catch_unwind(AssertUnwindSafe(|| sink(doc)));
                        }
                    }
                    Submitted::Revoked { fresh: !r.already_revoked }
                }
                Err(r) => {
                    *self.counters.submitted_refused.entry(r.code).or_default() += 1;
                    Submitted::Refused(r.code)
                }
            },
        };
        self.publish();
        verdict
    }

    fn on_msg(&mut self, m: Msg) {
        let (head, span) = match m {
            Msg::Head { head, span } => (head, span),
            Msg::Wake => return,
            Msg::Submit { doc, kind, reply } => {
                let v = catch_unwind(AssertUnwindSafe(|| self.on_submit(&doc, kind))).unwrap_or(Submitted::Unanswered);
                let _ = reply.try_send(v);
                return;
            }
        };
        // Before any block of this head gets a verdict: an offline period since the last sync holds configurations.
        self.check_offline(now_s());
        self.head = Some(head);
        self.at_head = self.st.beacon().cursor() == Some((head.height, head.hash));
        if self.at_head {
            return;
        }
        let Some((fork, base, blocks)) = span else { return };
        if self.retry_at.is_none() {
            // A reorg whose fork point the walk has processed: back to it, then the newly canonical blocks follow.
            if self.st.beacon().cursor().is_some_and(|(h, _)| h > fork) && self.st.beacon().anchors().contains(&(fork, base)) {
                self.counters.rewinds += 1;
                self.rewind_state(Some((fork, base)));
                self.since_save += 1;
            }
            if self.st.beacon().cursor() == Some((fork, base)) {
                if self.process(&blocks) {
                    self.reached(head);
                }
                return;
            }
        }
        self.early(&blocks);
    }

    /// The walk is behind these newly canonical blocks: their revocation notices for listed keys apply now, verified in
    /// full; the cursor does not move, and the walk verifies every candidate again when it reaches them.
    fn early(&mut self, blocks: &[Block]) {
        // Not while a local failure waits for its retry: the walk then retries once per RETRY (review finding).
        if self.retry_at.is_some() {
            return;
        }
        let above = self.st.beacon().cursor().map_or(0, |(h, _)| h + 1).max(self.start);
        let (wall, head) = (now_s(), self.head.map_or(0, |h| h.ts));
        let mut seen = 0;
        for call in blocks.iter().filter(|b| b.height >= above).flat_map(|b| &b.calls) {
            if !matches!(config::decode_beacon(address(), call), Ok((config::KIND_REVOCATION, _))) {
                continue;
            }
            if seen == EARLY_MAX {
                self.counters.early_deferred += 1;
                continue;
            }
            seen += 1;
            match self.st.accept_notice_early(address(), call, wall, head) {
                Ok(Some(r)) => {
                    if !r.already_revoked {
                        self.counters.early += 1;
                    }
                    self.archive(call);
                }
                Ok(None) => self.counters.early_deferred += 1,
                // A local failure: the walk applies these in order; nothing more is tried now.
                Err(e) => {
                    self.counters.early_deferred += 1;
                    self.last_error = Some(e.to_string());
                    break;
                }
            }
        }
    }

    /// Whether the walk has passed `head`; records the sync time when that head is fresh.
    fn reached(&mut self, head: Head) {
        let top = self.st.beacon().cursor();
        self.at_head = top == Some((head.height, head.hash)) || (top.is_none() && self.start > head.height);
        if self.at_head {
            let now = now_s();
            self.check_offline(now);
            if head.ts + FRESH_HEAD_SECS >= now {
                self.st.beacon_mut().set_last_sync(now.max(head.ts));
            }
            self.save(false);
        }
    }

    fn step(&mut self) {
        let now = now_s();
        self.check_offline(now);
        // A re-check pass never holds up the walk (new notices apply while it runs; adoption is monotone, so the order
        // of verdicts does not matter): the two take turns while both have work.
        if self.rescan_due() != 0 && (self.at_head || self.turn) {
            self.turn = false;
            self.rescan_step();
            self.save(false);
            return;
        }
        self.turn = true;
        if self.at_head {
            return;
        }
        let cursor = self.st.beacon().cursor();
        let (from, parent) = cursor.map_or((self.start, None), |(h, x)| (h + 1, Some(x)));
        match self.ask(Ask::Read { from, parent, max: READ_BLOCKS, confirm: None }) {
            Some(Reply::Blocks(head, bs)) => {
                self.head = Some(head);
                if bs.is_empty() && from <= head.height {
                    // Never a busy loop: a reader that returns nothing below the head is retried later.
                    return self.retry("the chain reader returned no block below the head".into());
                }
                if self.process(&bs) {
                    self.reached(head);
                }
            }
            Some(Reply::NotLinked(head)) => {
                self.head = Some(head);
                self.rewind();
            }
            Some(Reply::Failed(e)) => self.retry(e),
            Some(Reply::Hashes(..)) => self.retry("unexpected answer".into()),
            None => {}
        }
        self.save(false);
    }

    /// Processes canonical blocks that follow the cursor: every candidate gets its verdict before its block becomes
    /// the cursor. False when it stopped (a local failure, or a block that does not follow).
    fn process(&mut self, bs: &[Block]) -> bool {
        for b in bs {
            let follows = match self.st.beacon().cursor() {
                Some((h, x)) => b.height == h + 1 && b.parent == x,
                None => b.height == self.start,
            };
            if !follows {
                self.at_head = false;
                return false;
            }
            match self.verdicts(b) {
                Err(e) => {
                    self.retry(e);
                    return false;
                }
                Ok(reasons) => {
                    self.st.beacon_mut().advance(b.height, b.hash);
                    if reasons != 0 {
                        self.st.beacon_mut().note_rescan(reasons);
                    }
                    self.counters.blocks += 1;
                    self.since_save += 1;
                }
            }
        }
        true
    }

    /// Every candidate of `b`, in order: Ok(the reasons of those that may verify later, 0 for none), Err on a local
    /// failure.
    fn verdicts(&mut self, b: &Block) -> Result<u8, String> {
        let mut reasons = 0;
        for call in &b.calls {
            match self.one(call) {
                Outcome::Done => {}
                Outcome::Later(r) => reasons |= r,
                Outcome::Pause(e) => return Err(e),
            }
        }
        Ok(reasons)
    }

    /// B5: a verified notice (already in effect in the state) goes to the observer's archive, if any. A failure or a
    /// panic there changes nothing here.
    fn archive(&self, call: &[u8]) {
        let sink = self.shared.sink.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let (Some(sink), Ok((config::KIND_REVOCATION, doc))) = (sink, config::decode_beacon(address(), call)) {
            let _ = catch_unwind(AssertUnwindSafe(|| sink(doc)));
        }
    }

    fn one(&mut self, call: &[u8]) -> Outcome {
        let (wall, head) = (now_s(), self.head.map_or(0, |h| h.ts));
        let to = address();
        self.counters.candidates += 1;
        let out = match self.st.accept_beacon_gated(to, call, wall, head) {
            Ok(BeaconVerdict::Skip(code)) => {
                *self.counters.skipped.entry(code).or_default() += 1;
                match code {
                    "roots" => Outcome::Later(REASON_ROOTS),
                    "epoch" if self.st.newer_epoch(to, call) => Outcome::Later(REASON_EPOCH),
                    _ => Outcome::Done,
                }
            }
            Ok(BeaconVerdict::Config(_)) => {
                self.counters.adopted += 1;
                Outcome::Done
            }
            Ok(BeaconVerdict::Revocation(r)) => {
                if !r.already_revoked {
                    self.counters.revoked += 1;
                }
                self.archive(call);
                Outcome::Done
            }
            Err(r) => {
                *self.counters.refused.entry(r.code).or_default() += 1;
                match r.code {
                    "store" | "compiled" => Outcome::Pause(r.to_string()),
                    "root-set" => Outcome::Later(REASON_ROOTS),
                    "revoked-full" | "revoked-store-full" => Outcome::Later(REASON_ROOM),
                    "epoch" if self.st.newer_epoch(to, call) => Outcome::Later(REASON_EPOCH),
                    _ => Outcome::Done,
                }
            }
        };
        if matches!(out, Outcome::Later(_)) {
            self.counters.later += 1;
        }
        out
    }

    /// The cursor is not on the canonical chain: back to the highest processed point that is, else to the start.
    fn rewind(&mut self) {
        let anchors = self.st.beacon().anchors().to_vec();
        match self.ask(Ask::Hashes(anchors.iter().map(|a| a.0).collect())) {
            Some(Reply::Hashes(head, hs)) => {
                self.head = Some(head);
                let to = anchors.iter().zip(hs).rev().find(|(a, h)| *h == Some(a.1)).map(|(a, _)| *a);
                self.counters.rewinds += 1;
                if to.is_none() {
                    self.counters.rewound_to_start += 1;
                }
                self.rewind_state(to);
                self.at_head = false;
                self.since_save += 1;
                self.save(true);
            }
            Some(Reply::Failed(e)) => self.retry(e),
            Some(_) => self.retry("unexpected answer".into()),
            None => {}
        }
    }

    /// Rewinds the beacon section and keeps a running re-check pass covering the heights the walk will process again.
    fn rewind_state(&mut self, to: Option<(u64, [u8; 32])>) {
        self.st.beacon_mut().rewind_to(to);
        match (to, &mut self.pass) {
            (None, p) => *p = None,
            (Some((h, _)), Some(p)) => {
                p.next = p.next.min(h + 1);
                p.floor_at = p.floor_at.map(|a| a.min(h + 1));
                // Every block above h is read again by the pass: what does not fit the list is recorded afresh.
                if p.overflow > h {
                    (p.overflow, p.overflow_reasons) = (0, 0);
                }
            }
            _ => {}
        }
    }

    /// The reasons whose condition changed since their entries were last re-checked.
    fn rescan_due(&self) -> u8 {
        self.st.rescan_due()
    }

    /// One unit of a re-check pass over the entries waiting for a changed condition: one listed block, or one slice
    /// of the floor's range up to the current cursor (when the floor holds a due reason); then the marks of the due
    /// reasons. Every candidate of a block read is verified again and its reasons recorded afresh. Every read confirms
    /// that the walk's cursor is canonical at that moment, so an entry or a floor range is passed only when its blocks
    /// are those of the cursor's chain: when the cursor is not canonical (a reorg), the pass changes nothing and the
    /// walk rewinds first. Nothing is dropped on a transient view of the chain.
    fn rescan_step(&mut self) {
        let generations = self.st.generations();
        if self.pass.as_ref().is_none_or(|p| p.generations != generations) {
            let due = self.rescan_due();
            self.pass = Some(Pass { generations, due, next: 0, floor_at: None, overflow: 0, overflow_reasons: 0 });
        }
        let due = self.pass.as_ref().map_or(0, |p| p.due);
        let Some(cursor) = self.st.beacon().cursor() else {
            // Nothing processed: nothing listed and no floor (both are at or below the cursor).
            return self.pass_done(due, generations);
        };
        let next = self.pass.as_ref().map_or(0, |p| p.next);
        if let Some(&(h, hash, _)) = self.st.beacon().rescan().iter().find(|(x, _, r)| *x >= next && r & due != 0) {
            match self.ask(Ask::Read { from: h, parent: None, max: 1, confirm: Some(cursor) }) {
                Some(Reply::Blocks(head, bs)) => {
                    self.head = Some(head);
                    match bs.first() {
                        Some(b) if b.height == h && b.hash == hash => match self.verdicts(b) {
                            Err(e) => return self.retry(e),
                            // An entry always fits (it is on the list).
                            Ok(reasons) => _ = self.st.beacon_mut().set_rescan(h, hash, reasons),
                        },
                        // With the cursor canonical, every block below it on its chain is canonical and was walked:
                        // an entry that is not one of them (a state file from elsewhere) holds nothing to re-check.
                        Some(_) => self.st.beacon_mut().rescan_done(h),
                        None => return self.retry("the chain reader returned no block below the cursor".into()),
                    }
                    if let Some(p) = &mut self.pass {
                        p.next = h + 1;
                    }
                }
                Some(Reply::NotLinked(head)) => {
                    self.head = Some(head);
                    self.at_head = false;
                }
                Some(Reply::Failed(e)) => self.retry(e),
                Some(_) => self.retry("the chain reader gave an unexpected answer".into()),
                None => {}
            }
            return;
        }
        let floor = self.st.beacon().rescan_floor();
        if floor != 0 && self.st.beacon().floor_reasons() & due != 0 {
            let top = cursor.0;
            let at = self.pass.as_ref().and_then(|p| p.floor_at).unwrap_or(floor);
            if at <= top {
                match self.ask(Ask::Read { from: at, parent: None, max: (top - at + 1).min(READ_BLOCKS), confirm: Some(cursor) }) {
                    Some(Reply::Blocks(head, bs)) => {
                        self.head = Some(head);
                        if bs.first().is_none_or(|b| b.height != at) {
                            return self.retry("the chain reader returned no block below the cursor".into());
                        }
                        let mut end = at;
                        for b in bs.iter().filter(|b| b.height <= top) {
                            match self.verdicts(b) {
                                Err(e) => return self.retry(e),
                                Ok(reasons) => {
                                    if !self.st.beacon_mut().set_rescan(b.height, b.hash, reasons) {
                                        if let Some(p) = &mut self.pass {
                                            if p.overflow == 0 || b.height < p.overflow {
                                                p.overflow = b.height;
                                            }
                                            p.overflow_reasons |= reasons;
                                        }
                                    }
                                }
                            }
                            end = b.height + 1;
                            if self.st.generations() != generations {
                                return;
                            }
                        }
                        if let Some(p) = &mut self.pass {
                            p.floor_at = Some(end);
                        }
                    }
                    Some(Reply::NotLinked(head)) => {
                        self.head = Some(head);
                        self.at_head = false;
                    }
                    Some(Reply::Failed(e)) => self.retry(e),
                    Some(_) => self.retry("the chain reader gave an unexpected answer".into()),
                    None => {}
                }
                return;
            }
            // The floor's range is covered up to the current cursor (blocks the walk passed meanwhile included).
            let (overflow, reasons) = self.pass.as_ref().map_or((0, 0), |p| (p.overflow, p.overflow_reasons));
            self.st.beacon_mut().floor_done(overflow, reasons);
        }
        self.pass_done(due, generations);
    }

    fn pass_done(&mut self, due: u8, generations: [[u8; 32]; 3]) {
        self.st.beacon_mut().set_marks(due, generations);
        self.pass = None;
        self.counters.passes += 1;
        self.save(true);
    }

    /// Asks the consensus thread; None (and a retry later) when it cannot be asked or does not answer in time.
    fn ask(&mut self, ask: Ask) -> Option<Reply> {
        if let Some(old) = self.outstanding.take() {
            // The answer to a read that timed out is waited for (and discarded) before a new read is sent.
            match self.wait(&old) {
                Waited::Reply | Waited::Dropped => {}
                Waited::TimedOut => {
                    self.outstanding = Some(old);
                    self.retry("the chain reader did not answer".into());
                    return None;
                }
                Waited::Stopped => {
                    self.gone = true;
                    return None;
                }
            }
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let mut ev = Event::Beacon(Request { ask, reply: tx });
        let mut tries = 0;
        loop {
            match self.events.try_send(ev) {
                Ok(()) => break,
                Err(TrySendError::Full(e)) if tries < 100 => {
                    ev = e;
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(TrySendError::Full(_)) => {
                    self.retry("the node's event queue stayed full".into());
                    return None;
                }
                Err(TrySendError::Disconnected(_)) => {
                    self.gone = true;
                    return None;
                }
            }
        }
        self.counters.reads += 1;
        let by = Instant::now() + REPLY_WAIT;
        loop {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(r) => return Some(r),
                Err(RecvTimeoutError::Timeout) if self.shared.stop.load(Ordering::SeqCst) => {
                    self.gone = true;
                    return None;
                }
                Err(RecvTimeoutError::Timeout) if Instant::now() < by => {}
                Err(RecvTimeoutError::Timeout) => {
                    self.outstanding = Some(rx);
                    self.retry("the chain reader did not answer".into());
                    return None;
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.retry("the chain reader dropped the read".into());
                    return None;
                }
            }
        }
    }

    /// Waits up to REPLY_WAIT for the answer to an earlier read.
    fn wait(&self, rx: &Receiver<Reply>) -> Waited {
        let by = Instant::now() + REPLY_WAIT;
        loop {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(_) => return Waited::Reply,
                Err(RecvTimeoutError::Disconnected) => return Waited::Dropped,
                Err(RecvTimeoutError::Timeout) if self.shared.stop.load(Ordering::SeqCst) => return Waited::Stopped,
                Err(RecvTimeoutError::Timeout) if Instant::now() < by => {}
                Err(RecvTimeoutError::Timeout) => return Waited::TimedOut,
            }
        }
    }

    fn retry(&mut self, e: String) {
        self.last_error = Some(e);
        self.retry_at = Some(Instant::now() + RETRY);
        self.at_head = false;
    }

    /// Writes the cursor (and the rest of the beacon section) when due, or now with `force`. A failed write is only
    /// reported: the file then holds an older cursor, which re-processes blocks after a restart and loses nothing.
    fn save(&mut self, force: bool) {
        let now = now_s();
        let due = self.since_save >= SAVE_BLOCKS || (self.since_save > 0 && self.at_head && now >= self.last_save + SAVE_SECS);
        if !(force || due) {
            return;
        }
        match self.st.save_beacon() {
            Ok(()) => self.since_save = 0,
            Err(e) => self.last_error = Some(e.to_string()),
        }
        self.last_save = now;
    }

    /// Bounded progress figures for the status (owner decision 2026-12-03): how far the walk is behind the head, and
    /// what the running or due re-check pass has left.
    fn progress(&self, due: u8) -> Value {
        let b = self.st.beacon();
        let cursor = b.cursor().map(|(h, _)| h);
        let behind = self.head.map(|h| match cursor {
            Some(c) => h.height.saturating_sub(c),
            None => (h.height + 1).saturating_sub(self.start),
        });
        let (next, floor_at) = self.pass.as_ref().filter(|p| p.due == due).map_or((0, None), |p| (p.next, p.floor_at));
        let waiting = b.rescan().iter().filter(|(x, _, r)| *x >= next && r & due != 0).count();
        let floor_due = b.rescan_floor() != 0 && b.floor_reasons() & due != 0;
        let floor_left = match (floor_due, cursor) {
            (true, Some(c)) => (c + 1).saturating_sub(floor_at.unwrap_or(b.rescan_floor())),
            _ => 0,
        };
        json!({
            "blocksBehind": behind,
            "recheck": {
                "due": reason_names(due),
                "entriesLeft": waiting,
                "floorReasons": reason_names(b.floor_reasons()),
                "floorBlocksLeft": floor_left,
            },
            "early": {"applied": self.counters.early, "deferred": self.counters.early_deferred},
            "passesCompleted": self.counters.passes,
        })
    }

    fn publish(&mut self) {
        // The synced gate's "walk reached the head": no re-check (which may hold revocations) still due.
        let due = self.rescan_due();
        let synced = self.at_head && due == 0;
        self.shared.at_head.store(synced, Ordering::SeqCst);
        self.shared.held.store(self.st.beacon().held(), Ordering::SeqCst);
        let key = (self.st.generation(), self.st.revoked().len());
        if self.published != Some(key) {
            self.published = Some(key);
            let v = View {
                root_epoch: self.st.root_epoch(),
                roots: self.st.roots().clone(),
                sequence: self.st.sequence(),
                adopted: self.st.adopted().map(|(_, c)| c.clone()),
                document: self.st.adopted().map(|(d, _)| Arc::new(d.to_vec())),
                revoked: self.st.revoked().clone(),
            };
            *self.shared.view.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(v));
        }
        let b = self.st.beacon();
        let c = &self.counters;
        let hex = |x: &[u8]| super::presence::json::hex(x);
        let status = json!({
            "state": "running",
            "startHeight": self.start,
            "cursor": b.cursor().map(|(h, x)| json!({"height": h, "hash": hex(&x)})),
            "head": self.head.map(|h| h.height),
            "atHead": self.at_head,
            "synced": synced,
            "held": b.held(),
            "heldConfig": b.pending().is_some(),
            "lastSync": b.last_sync(),
            "rescan": b.rescan().len(),
            "rescanFloor": b.rescan_floor(),
            "rescanDue": reason_names(due),
            "progress": self.progress(due),
            "rootEpoch": self.st.root_epoch(),
            "sequence": self.st.sequence(),
            "revokedKeys": self.st.revoked().len(),
            "notes": self.st.notes().iter().map(|n| format!("{n:?}")).collect::<Vec<_>>(),
            "baselineNote": self.st.baseline_note(),
            "lastError": self.last_error,
            "admin": self.admin_last,
            "counters": {"blocks": c.blocks, "candidates": c.candidates, "adopted": c.adopted, "revoked": c.revoked, "later": c.later,
                "early": c.early, "earlyDeferred": c.early_deferred, "passes": c.passes, "reads": c.reads, "rewinds": c.rewinds, "rewoundToStart": c.rewound_to_start, "skipped": c.skipped, "refused": c.refused,
                "submittedAdopted": c.submitted_adopted, "submittedRefused": c.submitted_refused},
        });
        *self.shared.status.lock().unwrap_or_else(|e| e.into_inner()) = status;
    }
}

/// The names of the reasons in a mask (`REASON_*`), for the status.
fn reason_names(mask: u8) -> Vec<&'static str> {
    [(REASON_ROOTS, "roots"), (REASON_EPOCH, "epoch"), (REASON_ROOM, "room")].iter().filter(|(r, _)| mask & r != 0).map(|(_, n)| *n).collect()
}

fn hex32(b: &[u8; 32]) -> String {
    super::presence::json::hex(b)
}
