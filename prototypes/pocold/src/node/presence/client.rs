//! The presence check-in client's rules (Stage 4 PR B6; VA-SPEC §8.8–§8.13, §8.22): node-local, never consensus, off
//! unless the operator consents. This module holds the parts that are pure functions of their inputs (consent, the
//! gate, the assignment and sticky sets, the answer filter and dialing order, the configuration source, the
//! disclosure); `checkin` runs them on the client's thread.
//!
//! Isolation (owner decision 2026-12-05, B6): nothing here is a prerequisite of mining, block production, consensus,
//! rewards, transactions, wallet access or synchronization. Every presence network activity needs the four-condition
//! gate of §8.13 (an eligible record, the miner role, consent, an armed mining key); a check-in also needs the synced
//! rule and an unexpired adopted configuration.
use super::config::{self, Config, Observer, RevokedSet, Tier};
use super::json::{self, Json};
use crate::hashes::keccak256;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

/// The disclosure version this engine asks consent for (owner decision 2026-12-05 B6 A9). A material change to the
/// disclosure raises it, which turns presence off until the operator answers again (VA-SPEC §8.13).
pub const DISCLOSURE_VERSION: u64 = 1;
/// The consent file in the engine home (VA-SPEC §8.13).
pub const CONSENT_FILE: &str = "presence.json";
/// The durable withdrawal record: while anything exists under this name in the engine home, consent is off, whatever
/// `presence.json` says (it is written first on every withdrawal, so an unchangeable `presence.json` cannot bring
/// sharing back after a restart). Only giving consent again removes it.
pub const WITHDRAWN_FILE: &str = "presence-withdrawn";
/// The probe that checks the engine home can record a withdrawal (created and removed at once).
pub const PROBE_FILE: &str = "presence-probe.tmp";
/// The largest consent file read (VA-SPEC §8.13, vectors `consentMaxBytes`).
pub const CONSENT_MAX: usize = 4096;
/// The synced rule's window: a signed (non-fallback) block within the last N blocks. Provisional, set by the owner
/// (2026-12-05 B6 A3) until the G2 measurement of Mainnet's signed-block rate; node-local, not a consensus parameter.
pub const SYNC_WINDOW_BLOCKS: u64 = 60;
/// The synced rule's head age: strictly less than this many seconds (vectors `headMaxAgeSec`, `headAgeSec-180`).
pub const HEAD_MAX_AGE: u64 = 180;
/// Accepted resolver answers dialled per endpoint (VA-SPEC §8.9).
pub const DIAL_MAX: usize = 4;
/// Ticket lifetime the client respects (B5's TICKET_LIFETIME; tickets stay opaque: timed from their receipt).
pub const TICKET_KEEP_SECS: u64 = 7_200;
/// After a fetched configuration failed verification, no fetch from that observer for this long (VA-SPEC §8.10).
pub const FETCH_BAN_SECS: u64 = 86_400;

/// The engine's English disclosure (revision 5 §5.3 with the points owner decision 2026-12-05 B6 A9 requires). The
/// apps and D5 deliver the final English and Arabic presentation; a material change raises DISCLOSURE_VERSION.
pub const DISCLOSURE_EN: &str = "\
Share your miner's network country (optional, off unless you turn it on).

If you turn this on, while mining is switched on, this device connects about every 10 minutes to observers listed in
PoCol's signed configuration. Each time, an observer sees this account's miner address together with this device's
public IP address, which it uses only to determine the country of your internet connection. Observers keep only the
country: no raw IP address is retained in any PoCol presence record. Your DNS resolver also sees the observer names
this device looks up.

The explorer map then counts your miner in that country, even if it is the only miner there. Block winners and mining
rewards are public on the blockchain, so anyone may be able to work out that your miner address, and the wallet that
receives its rewards, is in that country, especially where few miners are located. They could also keep their own
record of when it appears on and disappears from the map.

About once a day, while this is on and mining is switched on, this device also downloads PoCol's observer list over
HTTPS with no account or miner identifier. That web host (and its CDN) sees your IP address and may log it under its
own retention.

For each closed UTC day, PoCol permanently publishes blocks and rewards per country for countries with at least 3
contributing miners. With the public block winners, these totals can still help link your miner to its country.

The country is that of your internet connection, which a VPN, proxy or mobile carrier can change. It is not
necessarily where you are. No GPS or precise location is ever used.

Refusing, or turning this off later, does not affect mining, rewards, balances or the wallet in any way. You can turn
it off at any time; your miner then stops being counted on the live map within about one hour. Daily statistics
already published, and copies others have made of earlier maps, are not removed.";

// ---------------------------------------------------------------------------------------------------------------
// Consent (VA-SPEC §8.13).
// ---------------------------------------------------------------------------------------------------------------

/// Whether a consent file's bytes (None: no file) say "on" for disclosure version `current`: at most CONSENT_MAX
/// bytes holding a JSON object with exactly `consent` ("on" or "off") and an integer `disclosureVersion`, consent
/// exactly "on" and the version equal to `current`. Anything else is off (the 17 consent vectors).
pub fn consent_on(raw: Option<&[u8]>, current: u64) -> bool {
    let Some(raw) = raw else { return false };
    if raw.is_empty() || raw.len() > CONSENT_MAX {
        return false;
    }
    let Ok(v) = json::parse(raw) else { return false };
    let Some(m) = v.obj() else { return false };
    if m.len() != 2 {
        return false;
    }
    let consent = m.get("consent").and_then(Json::str);
    let version = m.get("disclosureVersion").and_then(Json::int);
    matches!(consent, Some("on" | "off")) && consent == Some("on") && version == Some(current)
}

/// The consent file's bytes as `set_presence` and `pocol presence on|off` write them.
pub fn consent_bytes(on: bool, version: u64) -> Vec<u8> {
    format!("{{\"consent\":\"{}\",\"disclosureVersion\":{version}}}\n", if on { "on" } else { "off" }).into_bytes()
}

pub fn consent_path(home: &Path) -> PathBuf {
    home.join(CONSENT_FILE)
}

/// Reads the consent file fail-safe: a missing, unreadable, non-regular, symlinked or oversized file is off, and so
/// is any file while a withdrawal record exists (or cannot be ruled out: an error other than "not found").
pub fn read_consent(home: &Path) -> bool {
    !withdrawal_recorded(home) && consent_on(read_small(&consent_path(home), CONSENT_MAX).as_deref(), DISCLOSURE_VERSION)
}

/// A withdrawal record exists, or its absence cannot be established.
pub fn withdrawal_recorded(home: &Path) -> bool {
    !matches!(std::fs::symlink_metadata(home.join(WITHDRAWN_FILE)), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
}

/// Whether the engine home can keep the consent state safely: `presence.json` (when present) can be written in place
/// (not immutable, not on a read-only file system) and the home accepts a new file (where a withdrawal record would
/// go). Sharing runs only while this holds (fail closed): a withdrawal must always be recordable.
pub fn consent_storage_ok(home: &Path) -> bool {
    let path = consent_path(home);
    if std::fs::symlink_metadata(&path).is_ok() && open_write_nofollow(&path).is_err() {
        return false;
    }
    let probe = home.join(PROBE_FILE);
    let _ = std::fs::remove_file(&probe);
    let made = create_private(&probe).is_ok();
    let removed = std::fs::remove_file(&probe).is_ok();
    made && removed
}

/// Whether a write is known to be on disk: None when confirmed (the data flushed and, where a name changed, the
/// directory synced); Some(reason) when it was written, and is visible now, but reaching the disk is unconfirmed (a
/// crash or power loss before the system flushes it could lose it).
pub type Unconfirmed = Option<String>;

/// presence.json rewritten as off in place (no symlink followed, a regular file only): Err when it could not be
/// written, Ok(Some) when written but the flush failed.
fn rewrite_off_in_place(path: &Path) -> std::io::Result<Unconfirmed> {
    use std::io::Write;
    let mut f = open_write_nofollow(path)?;
    if !f.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    f.set_len(0)?;
    f.write_all(&consent_bytes(false, DISCLOSURE_VERSION))?;
    Ok(sync_note(CONSENT_FILE, f.sync_all()))
}

/// `store::write_atomic`, keeping its "written but durability unconfirmed" answer.
fn write_durably(path: &Path, tmp: &Path, bytes: &[u8]) -> std::io::Result<Unconfirmed> {
    let note = super::store::write_atomic(path, tmp, bytes)?;
    #[cfg(test)]
    let note = note.or_else(|| unsynced::hit(path.file_name().and_then(|n| n.to_str()).unwrap_or("")));
    Ok(note)
}

/// Confirms a change of names in the engine home (a file removed) on disk: the directory synced. Windows offers no
/// directory sync, so a removal there stays unconfirmed (the write-through rename `store::write_atomic` uses
/// covers the normal path).
fn sync_home(home: &Path) -> Unconfirmed {
    #[cfg(unix)]
    let synced = super::store::sync_dir(home);
    #[cfg(not(unix))]
    let synced: std::io::Result<()> = {
        let _ = home;
        Err(std::io::Error::other("this platform cannot confirm a removed file on disk"))
    };
    sync_note("directory", synced)
}

fn sync_note(what: &str, r: std::io::Result<()>) -> Unconfirmed {
    #[cfg(test)]
    if let Some(n) = unsynced::hit(what) {
        return Some(n);
    }
    r.err().map(|e| format!("{what} sync: {e}"))
}

/// Test-only: makes the durability check of the named files (or "directory") report a failed sync, the way a
/// filesystem whose flush fails would; nothing else changes.
#[cfg(test)]
pub(crate) mod unsynced {
    use std::cell::RefCell;
    thread_local!(static NAMES: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) });
    pub(crate) fn set(names: &[&'static str]) {
        NAMES.with(|n| *n.borrow_mut() = names.to_vec());
    }
    pub(crate) fn hit(what: &str) -> Option<String> {
        NAMES.with(|n| n.borrow().contains(&what)).then(|| format!("{what} sync: injected failure"))
    }
}

#[cfg(unix)]
fn open_write_nofollow(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().write(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY).open(path)
}

#[cfg(not(unix))]
fn open_write_nofollow(path: &Path) -> std::io::Result<std::fs::File> {
    if std::fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err(std::io::Error::other("a symlink"));
    }
    std::fs::OpenOptions::new().write(true).open(path)
}

#[cfg(unix)]
fn create_private(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)
}

#[cfg(not(unix))]
fn create_private(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new().write(true).create_new(true).open(path)
}

/// Writes the consent file atomically (a private temporary file, synced, renamed, the directory synced). `version`
/// must be the current disclosure version: consent given to another disclosure is refused (owner decision
/// 2026-12-05 B6 A9: the app must have shown the current one). Ok(Some(reason)): written, but reaching the disk is
/// unconfirmed (for `on` that can only be lost toward off: a lost write leaves the earlier state or the withdrawal
/// record in place).
///
/// Giving consent (`on`) fails closed: only where the home can record a later withdrawal (`consent_storage_ok`), and
/// only once an earlier withdrawal record is removed; otherwise sharing stays off and the error says why.
pub fn write_consent(home: &Path, on: bool, version: u64) -> Result<Unconfirmed, String> {
    if version != DISCLOSURE_VERSION {
        return Err(format!("disclosureVersion {version} is not the current disclosure ({DISCLOSURE_VERSION}): show it and ask again"));
    }
    if on && !consent_storage_ok(home) {
        return Err(format!("{}: the PoCol home cannot record a later withdrawal (read-only or unchangeable), so sharing stays off", home.display()));
    }
    let path = consent_path(home);
    let tmp = home.join(format!("{CONSENT_FILE}.tmp"));
    let mut note = write_durably(&path, &tmp, &consent_bytes(on, version)).map_err(|e| format!("{}: {e}", path.display()))?;
    if on {
        match std::fs::remove_file(home.join(WITHDRAWN_FILE)) {
            Ok(()) => note = note.or_else(|| sync_home(home)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: an earlier withdrawal could not be cleared ({e}), so sharing stays off", home.display())),
        }
    }
    Ok(note)
}

/// What a withdrawal left on disk. Every Ok outcome is visible at once (the running client reads it before every
/// connection); they differ in what is confirmed to survive a crash or power loss.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Withdrawn {
    /// The withdrawal record and `presence.json` (rewritten as off, or removed) both say off, both confirmed on disk.
    Saved,
    /// One of the two is confirmed on disk and alone keeps sharing off after a restart; the other could not be
    /// written or is unconfirmed.
    SavedPartly,
    /// Written, but neither is confirmed on disk (a flush or directory sync failed): it holds for this run and across
    /// an orderly restart, but a crash or power loss before the system flushes it could lose it. Never "saved".
    Unconfirmed(String),
}

/// The withdrawal record written (again), or, where it cannot be rewritten, an earlier one flushed.
fn record_withdrawal(home: &Path) -> Result<Unconfirmed, String> {
    let body = format!("{{\"version\":1,\"withdrawnAt\":{}}}\n", crate::node::now_s());
    let marker = home.join(WITHDRAWN_FILE);
    match write_durably(&marker, &home.join(format!("{WITHDRAWN_FILE}.tmp")), body.as_bytes()) {
        Ok(note) => Ok(note),
        Err(e) => match std::fs::symlink_metadata(&marker) {
            // An earlier record (a regular file) still counts; it is confirmed only once flushed with its directory.
            Ok(m) if m.is_file() => Ok(sync_note(WITHDRAWN_FILE, open_nofollow(&marker).and_then(|f| f.sync_all())).or_else(|| sync_home(home))),
            _ => Err(format!("{}: {e}", marker.display())),
        },
    }
}

/// presence.json made off: rewritten atomically, else removed (a missing file is off; one already missing counts),
/// the removal confirmed by a directory sync, else (a home that takes no new file, a file still writable) rewritten
/// in place; a torn in-place write is invalid JSON, which reads as off.
fn consent_off(home: &Path) -> Result<Unconfirmed, String> {
    let path = consent_path(home);
    write_consent(home, false, DISCLOSURE_VERSION).or_else(|e| match std::fs::remove_file(&path) {
        Ok(()) => Ok(sync_home(home)),
        Err(x) if x.kind() == std::io::ErrorKind::NotFound => Ok(sync_home(home)),
        Err(_) => rewrite_off_in_place(&path).map_err(|_| e),
    })
}

/// Withdraws consent on disk: first the durable withdrawal record (`presence-withdrawn`), then `presence.json` made
/// off. Each is "saved" only once confirmed on disk (VA-SPEC §8.22 item 8). Err only when nothing could be written:
/// then no record of the withdrawal exists, the caller stops the running client in memory, and a restart cannot know
/// of it (sharing would resume if the home became writable again before it; while it stays unwritable,
/// `consent_storage_ok` keeps sharing off).
pub fn withdraw_file(home: &Path) -> Result<Withdrawn, String> {
    let record = record_withdrawal(home);
    let file = consent_off(home);
    let confirmed = |r: &Result<Unconfirmed, String>| matches!(r, Ok(None));
    match (confirmed(&record), confirmed(&file)) {
        (true, true) => Ok(Withdrawn::Saved),
        (true, false) | (false, true) => Ok(Withdrawn::SavedPartly),
        (false, false) => match (record, file) {
            (Err(_), Err(e)) => Err(format!("{e}; no withdrawal record could be written either")),
            (record, file) => {
                let why: Vec<String> = [(WITHDRAWN_FILE, record), (CONSENT_FILE, file)]
                    .into_iter()
                    .filter_map(|(name, r)| match r {
                        Ok(Some(n)) => Some(format!("{name}: {n}")),
                        Ok(None) => None,
                        Err(e) => Some(format!("{name}: not written ({e})")),
                    })
                    .collect();
                Ok(Withdrawn::Unconfirmed(why.join("; ")))
            }
        },
    }
}

/// A small file's bytes, opened without following a symlink and without blocking on a FIFO, only if it is a regular
/// file of at most `max` bytes; None otherwise (missing, unreadable, too large, not regular).
pub fn read_small(path: &Path, max: usize) -> Option<Vec<u8>> {
    use std::io::Read;
    let f = open_nofollow(path).ok()?;
    let m = f.metadata().ok()?;
    if !m.is_file() || m.len() > max as u64 {
        return None;
    }
    let mut raw = Vec::with_capacity(m.len() as usize);
    f.take(max as u64 + 1).read_to_end(&mut raw).ok()?;
    (raw.len() <= max).then_some(raw)
}

#[cfg(unix)]
pub fn open_nofollow(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY).open(path)
}

#[cfg(windows)]
pub fn open_nofollow(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    // A reparse point (symlink or junction) is opened as itself, then refused as not a regular file.
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let f = std::fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(path)?;
    if f.metadata()?.file_type().is_symlink() {
        return Err(std::io::Error::other("a reparse point"));
    }
    Ok(f)
}

#[cfg(not(any(unix, windows)))]
pub fn open_nofollow(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::open(path)
}

// ---------------------------------------------------------------------------------------------------------------
// The gate (VA-SPEC §8.13, revision 5 §4.2 and §2.3).
// ---------------------------------------------------------------------------------------------------------------

/// What the gate looks at.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GateInput {
    /// The armed key's record is eligible at the head (status 1, not a tomb, bond HELD or ACCRUING).
    pub eligible: bool,
    /// The device is in the miner role (`pocol start`, or an app's miner role; never raw `pocold run`).
    pub miner_role: bool,
    /// `presence.json` says on for the current disclosure.
    pub consent: bool,
    /// The mining key is armed.
    pub mining_key_armed: bool,
    /// Seconds since the head's timestamp (None: no head).
    pub head_age_sec: Option<u64>,
    /// The beacon walk is at the head with no re-check due.
    pub beacon_at_head: bool,
    /// A signed (non-fallback) block lies within the last SYNC_WINDOW_BLOCKS blocks.
    pub signed_in_window: bool,
    /// An adopted configuration that has not expired.
    pub config_unexpired: bool,
}

/// What the gate allows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GateOutput {
    /// Any presence network activity at all (DNS, connections, the fetch-wanted marker, incoming pickup).
    pub activity: bool,
    /// A Presence (the synced rule and an unexpired adopted configuration as well).
    pub check_in: bool,
    /// A configuration fetch (check-in GetConfig, the HTTPS download the marker asks for).
    pub config_fetch: bool,
}

impl GateInput {
    /// The synced rule (§8.7): a head less than HEAD_MAX_AGE old, the walk at the head, a signed block in the window.
    pub fn synced(&self) -> bool {
        self.head_age_sec.is_some_and(|a| a < HEAD_MAX_AGE) && self.beacon_at_head && self.signed_in_window
    }
}

/// The gate (the 9 gate vectors): activity needs all four conditions; a check-in also needs the synced rule and an
/// unexpired adopted configuration; a configuration fetch needs only activity.
pub fn gate(i: &GateInput) -> GateOutput {
    let activity = i.eligible && i.miner_role && i.consent && i.mining_key_armed;
    GateOutput { activity, check_in: activity && i.synced() && i.config_unexpired, config_fetch: activity }
}

// ---------------------------------------------------------------------------------------------------------------
// Assignment, sticky sets and failover (VA-SPEC §8.2, §8.8).
// ---------------------------------------------------------------------------------------------------------------

/// `keccak("PoCol presence assignment v1" ‖ 0x0a ‖ record ‖ len(id) ‖ id)` (not a signing domain: no 0x19).
pub fn assignment_score(record: &[u8; 20], id: &str) -> [u8; 32] {
    keccak256(&[&b"PoCol presence assignment v1\n"[..], record, &[id.len() as u8], id.as_bytes()].concat())
}

/// `ids` ordered by assignment score for `record`, descending as 256-bit big-endian integers, ties by id.
pub fn by_score<'a>(record: &[u8; 20], ids: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut v: Vec<([u8; 32], String)> = ids.into_iter().map(|id| (assignment_score(record, id), id.to_string())).collect();
    v.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    v.into_iter().map(|(_, id)| id).collect()
}

/// A record's observers under a configuration at `now`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Assignment {
    pub sticky: Vec<String>,
    pub failover: Vec<String>,
    pub majority: bool,
}

/// The sticky set and failover order (§8.8): eligible observers by score; the first 3 in majority mode (at least
/// `majorityAt` trusted eligible observers), else the first `observersPerCheckin`, never more than are eligible.
pub fn assign(cfg: &Config, record: &[u8; 20], now: u64, revoked: &dyn RevokedSet) -> Assignment {
    let eligible = config::eligible_ids(cfg, now, revoked);
    let trusted = cfg.observers.iter().filter(|o| o.tier == Tier::Trusted && eligible.contains(&o.id)).count() as u64;
    let majority = trusted >= cfg.policy.majority_at;
    let size = if majority { 3 } else { cfg.policy.observers_per_checkin } as usize;
    let mut order = by_score(record, eligible.iter().map(String::as_str));
    let failover = order.split_off(size.min(order.len()));
    Assignment { sticky: order, failover, majority }
}

/// The expired-file path's order (§8.10): every entry that is not revoked and whose active key is not revoked,
/// windows and tiers ignored, by score.
pub fn expired_order(cfg: &Config, record: &[u8; 20], revoked: &dyn RevokedSet) -> Vec<String> {
    let ids = cfg.observers.iter().filter(|o| !o.revoked && !o.keys.iter().all(|k| revoked.contains_key(k))).map(|o| o.id.as_str());
    by_score(record, ids)
}

pub fn entry<'a>(cfg: &'a Config, id: &str) -> Option<&'a Observer> {
    cfg.observers.iter().find(|o| o.id == id)
}

// ---------------------------------------------------------------------------------------------------------------
// Dialing (VA-SPEC §8.9).
// ---------------------------------------------------------------------------------------------------------------

/// Whether an address passes the answer filter (`allow_local`: tests only, never reachable from production).
pub fn answer_ok(ip: IpAddr, allow_local: bool) -> bool {
    matches!(config::answer_class(ip), "v4" | "nat64" | "v6") || (allow_local && (ip.is_loopback() || is_private(ip)))
}

fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => a.is_private(),
        IpAddr::V6(_) => false,
    }
}

/// The addresses to dial, from resolver answers in resolver order: those the filter accepts, without duplicates, at
/// most DIAL_MAX (the dialing vectors).
pub fn dial_list(answers: &[IpAddr], allow_local: bool) -> Vec<IpAddr> {
    let mut out: Vec<IpAddr> = Vec::new();
    for ip in answers {
        if answer_ok(*ip, allow_local) && !out.contains(ip) {
            out.push(*ip);
            if out.len() == DIAL_MAX {
                break;
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------
// The configuration source (VA-SPEC §8.10, §8.22; owner decision 2026-12-05 B6 A1).
// ---------------------------------------------------------------------------------------------------------------

/// Where the client takes its observers from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// The adopted configuration, unexpired: check-ins (and fetches of newer configurations).
    Adopted(Box<Config>),
    /// The adopted configuration, expired: configuration fetches only, windows ignored (§8.10's expired path).
    Expired(Box<Config>),
    /// Nothing adopted: the release's verified, unexpired compiled default, read-only, for configuration retrieval
    /// only (never adopted, never a Presence).
    Bootstrap(Box<Config>),
    /// No usable source (a reason for status).
    None(&'static str),
}

/// What the published state says, for [`source`].
pub struct SourceInput<'a> {
    /// The published view exists (the state loaded; a lost, refused or corrupt state publishes none).
    pub view_loaded: bool,
    pub adopted: Option<&'a Config>,
    /// The view's root epoch, root set hash and stored sequence.
    pub root_epoch: u64,
    pub roots_hash: [u8; 32],
    pub sequence: u64,
    /// The release's compiled anchors: epoch and the verified default (None without a default).
    pub compiled_epoch: u64,
    pub default: Option<&'a Config>,
    pub now: u64,
}

/// The source rule. The bootstrap source is used only while the state loaded, holds nothing adopted, stands at the
/// compiled epoch and at the default's own root set (the known chain: a node whose set moved on cannot fall back to a
/// default signed by an earlier set), has no stored sequence above the default's (anti-rollback), and the default is
/// unexpired. An expired or disqualified default restores nothing.
pub fn source(i: &SourceInput) -> Source {
    if !i.view_loaded {
        return Source::None("state-not-loaded");
    }
    if let Some(a) = i.adopted {
        return if i.now < a.not_after { Source::Adopted(Box::new(a.clone())) } else { Source::Expired(Box::new(a.clone())) };
    }
    let Some(d) = i.default else { return Source::None("no-configuration") };
    if i.root_epoch != i.compiled_epoch || d.root_epoch != i.root_epoch {
        return Source::None("bootstrap-epoch");
    }
    if d.roots.hash() != i.roots_hash {
        return Source::None("bootstrap-roots");
    }
    if i.sequence > d.sequence {
        return Source::None("bootstrap-rollback");
    }
    if i.now >= d.not_after {
        return Source::None("bootstrap-expired");
    }
    Source::Bootstrap(Box::new(d.clone()))
}

// ---------------------------------------------------------------------------------------------------------------
// Answers (VA-SPEC §8.10; owner decision 2026-12-05 B6 B4).
// ---------------------------------------------------------------------------------------------------------------

/// How the client reacts to an observer's Result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reaction {
    /// Accepted.
    Done,
    /// Wait this long, then the same observer again (Result 1 after a verified Challenge; capped by retryCapSec).
    RetrySame(u64),
    /// Keep the observer and try at the next interval (Result 2: its head may lag the record's bond).
    NextInterval,
    /// Fail over (Result 3, a silent close, a Result before the Challenge).
    Failover,
    /// Forget the cached address, resolve again, then fail over (Result 4).
    Reresolve,
    /// The observer is unusable until the configuration changes (Result 5).
    Unusable,
}

/// The reaction to `status` (after a verified Challenge when `verified`; a Result before it is unauthenticated, so
/// its retryAfter is not honoured).
pub fn reaction(status: u64, retry_after: u64, verified: bool, retry_cap: u64) -> Reaction {
    // A Result before any verified Challenge is unauthenticated (anyone answering on a dialled address can send it):
    // it never counts as success, never marks the observer unusable and never changes its cached address.
    if !verified {
        return Reaction::Failover;
    }
    match status {
        0 => Reaction::Done,
        1 if verified => Reaction::RetrySame(retry_after.min(retry_cap).min(super::super::observer::wire::RETRY_CAP)),
        1 => Reaction::Failover,
        2 => Reaction::NextInterval,
        4 => Reaction::Reresolve,
        5 => Reaction::Unusable,
        _ => Reaction::Failover,
    }
}

/// Refusal codes of a submitted document that are the node's own (not the document's fault): they never start the
/// 24-hour rule and never consume the fetch opportunity.
pub fn local_refusal(code: &str) -> bool {
    matches!(code, "store" | "compiled" | "revoked-store-full" | "revoked-full")
}

/// A fetch ban (wall seconds) in force at `now`; a ban further ahead than FETCH_BAN_SECS (the clock moved back) is
/// not honoured beyond that span.
pub fn banned(ban_until: Option<u64>, now: u64) -> bool {
    ban_until.is_some_and(|b| now < b && b <= now.saturating_add(FETCH_BAN_SECS))
}

/// Whether an equal-sequence (notice) fetch is due: never made, made `span` seconds ago or more, or dated more than
/// ten minutes ahead (the clock moved back).
pub fn equal_due(last: Option<u64>, now: u64, span: u64) -> bool {
    last.is_none_or(|t| t > now.saturating_add(600) || now >= t.saturating_add(span))
}

/// B7 (owner decision 2026-12-05 B6): what the miner knows of a Challenge's anchor from its own canonical window
/// (`recent`: (hash, time), newest first, as the head hook publishes it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    /// The anchor is a canonical block of the window.
    Canonical,
    /// Its time falls strictly inside the window's span and no canonical block of the window has its hash: the
    /// canonical chain here does not contain it (block times strictly increase along a chain: the attempt window of H-pre
    /// item 4 starts after the parent's time).
    NotCanonical,
    /// Outside the window (newer than the head, older than the window, or no window yet): not verified locally.
    Unknown,
}

pub fn anchor_check(recent: &[([u8; 32], u64)], hash: &[u8; 32], time: u64) -> Anchor {
    if recent.iter().any(|(h, _)| h == hash) {
        return Anchor::Canonical;
    }
    match (recent.last(), recent.first()) {
        (Some(&(_, oldest)), Some(&(_, newest))) if oldest < time && time <= newest => Anchor::NotCanonical,
        _ => Anchor::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh, empty engine home for one durability test.
    fn home(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pocol-consent-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A directory where the temporary file of `name` goes: the atomic write of `name` then fails (without root).
    fn block_atomic(home: &Path, name: &str) {
        std::fs::create_dir_all(home.join(format!("{name}.tmp")).join("x")).unwrap();
    }

    fn on(home: &Path) {
        assert_eq!(write_consent(home, true, DISCLOSURE_VERSION), Ok(None));
        assert!(read_consent(home));
    }

    #[test]
    fn a_confirmed_withdrawal_is_saved() {
        let h = home("saved");
        on(&h);
        assert_eq!(withdraw_file(&h), Ok(Withdrawn::Saved));
        assert!(!read_consent(&h) && withdrawal_recorded(&h));
        assert!(!consent_on(read_small(&consent_path(&h), CONSENT_MAX).as_deref(), DISCLOSURE_VERSION));
        let _ = std::fs::remove_dir_all(&h);
    }

    /// A failed flush or directory sync is never "saved": with one of the two confirmed, partly; with neither
    /// confirmed, unconfirmed with the reasons. Either way sharing is off at once (the files say so now).
    #[test]
    fn an_unconfirmed_sync_is_never_reported_as_saved() {
        for (case, unsynced_names, want) in [
            ("record", &[WITHDRAWN_FILE][..], Some(false)),
            ("file", &[CONSENT_FILE][..], Some(false)),
            ("both", &[WITHDRAWN_FILE, CONSENT_FILE][..], None),
        ] {
            let h = home(&format!("unsynced-{case}"));
            on(&h);
            unsynced::set(unsynced_names);
            let r = withdraw_file(&h);
            unsynced::set(&[]);
            match want {
                Some(_) => assert_eq!(r, Ok(Withdrawn::SavedPartly), "{case}"),
                None => {
                    let Ok(Withdrawn::Unconfirmed(why)) = r else { panic!("{case}: {r:?}") };
                    assert!(why.contains(WITHDRAWN_FILE) && why.contains(CONSENT_FILE) && why.contains("injected"), "{why}");
                }
            }
            assert!(!read_consent(&h) && withdrawal_recorded(&h), "{case}: off at once");
            let _ = std::fs::remove_dir_all(&h);
        }
    }

    /// presence.json cannot be rewritten atomically, so it is removed: the removal counts only once the directory
    /// sync confirms it (never on Windows, which has no directory sync).
    #[test]
    fn a_removal_counts_only_with_a_directory_sync() {
        for (case, unsynced_names, want_saved) in [("synced", &[][..], cfg!(unix)), ("unsynced", &["directory"][..], false)] {
            let h = home(&format!("remove-{case}"));
            on(&h);
            block_atomic(&h, CONSENT_FILE);
            unsynced::set(unsynced_names);
            assert_eq!(consent_off(&h).map(|n| n.is_none()), Ok(want_saved), "{case}");
            unsynced::set(&[]);
            assert!(!consent_path(&h).exists(), "{case}: removed");
            let _ = std::fs::remove_dir_all(&h);
        }
        // With the record unconfirmed too, the whole withdrawal is unconfirmed (and the reason names the directory).
        let h = home("remove-both");
        on(&h);
        block_atomic(&h, CONSENT_FILE);
        unsynced::set(&[WITHDRAWN_FILE, "directory"]);
        let r = withdraw_file(&h);
        unsynced::set(&[]);
        let Ok(Withdrawn::Unconfirmed(why)) = r else { panic!("{r:?}") };
        assert!(why.contains("directory sync"), "{why}");
        // A file already missing is confirmed the same way.
        assert_eq!(withdraw_file(&h), Ok(if cfg!(unix) { Withdrawn::Saved } else { Withdrawn::SavedPartly }));
        unsynced::set(&["directory"]);
        assert!(matches!(consent_off(&h), Ok(Some(_))));
        unsynced::set(&[]);
        assert!(!read_consent(&h));
        let _ = std::fs::remove_dir_all(&h);
    }

    /// An earlier record that cannot be rewritten still counts, and is confirmed only by flushing it with its
    /// directory (so never on Windows).
    #[test]
    fn an_earlier_record_is_confirmed_by_a_flush() {
        let h = home("earlier");
        on(&h);
        assert_eq!(withdraw_file(&h), Ok(Withdrawn::Saved));
        block_atomic(&h, WITHDRAWN_FILE);
        assert_eq!(record_withdrawal(&h).map(|n| n.is_none()), Ok(cfg!(unix)));
        unsynced::set(&["directory"]);
        assert!(matches!(record_withdrawal(&h), Ok(Some(_))));
        unsynced::set(&[]);
        // No earlier record and none writable: not written at all.
        std::fs::remove_file(h.join(WITHDRAWN_FILE)).unwrap();
        assert!(record_withdrawal(&h).is_err());
        let _ = std::fs::remove_dir_all(&h);
    }

    /// The in-place rewrite (the last resort) reports a failed flush.
    #[test]
    fn an_in_place_rewrite_reports_a_failed_flush() {
        let h = home("in-place");
        on(&h);
        assert_eq!(rewrite_off_in_place(&consent_path(&h)).unwrap(), None);
        unsynced::set(&[CONSENT_FILE]);
        assert!(rewrite_off_in_place(&consent_path(&h)).unwrap().is_some());
        unsynced::set(&[]);
        assert!(!read_consent(&h));
        let _ = std::fs::remove_dir_all(&h);
    }

    /// Nothing writable: Err, never Saved or Unconfirmed.
    #[test]
    fn nothing_written_is_an_error() {
        let h = home("nothing");
        block_atomic(&h, WITHDRAWN_FILE);
        block_atomic(&h, CONSENT_FILE);
        // presence.json a non-empty directory: cannot be removed or rewritten in place.
        std::fs::create_dir_all(consent_path(&h).join("x")).unwrap();
        let r = withdraw_file(&h);
        assert!(r.as_ref().is_err_and(|e| e.contains("no withdrawal record could be written either")), "{r:?}");
        let _ = std::fs::remove_dir_all(&h);
    }

    /// Giving consent reports an unconfirmed write (which can only be lost toward off) instead of dropping it.
    #[test]
    fn an_unconfirmed_consent_is_reported() {
        let h = home("consent-unsynced");
        unsynced::set(&[CONSENT_FILE]);
        assert!(matches!(write_consent(&h, true, DISCLOSURE_VERSION), Ok(Some(_))));
        unsynced::set(&[]);
        assert!(read_consent(&h));
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn consent_text_round_trips() {
        assert!(consent_on(Some(&consent_bytes(true, DISCLOSURE_VERSION)), DISCLOSURE_VERSION));
        assert!(!consent_on(Some(&consent_bytes(false, DISCLOSURE_VERSION)), DISCLOSURE_VERSION));
        assert!(!consent_on(Some(&consent_bytes(true, DISCLOSURE_VERSION + 1)), DISCLOSURE_VERSION));
        assert!(!consent_on(None, DISCLOSURE_VERSION));
    }

    #[test]
    fn disclosure_states_the_required_points() {
        for p in ["optional", "public IP address", "country", "no raw IP address is retained", "does not affect mining, rewards, balances or the wallet", "turn\nit off at any time"] {
            assert!(DISCLOSURE_EN.contains(p), "{p}");
        }
    }

    #[test]
    fn reactions() {
        assert_eq!(reaction(1, 900, true, 300), Reaction::RetrySame(300));
        assert_eq!(reaction(1, 30, false, 300), Reaction::Failover);
        assert_eq!(reaction(2, 0, true, 300), Reaction::NextInterval);
        assert_eq!(reaction(3, 0, true, 300), Reaction::Failover);
        assert_eq!(reaction(4, 0, true, 300), Reaction::Reresolve);
        assert_eq!(reaction(5, 0, true, 300), Reaction::Unusable);
        // Unauthenticated (before any verified Challenge): never success, never a lasting mark.
        for st in [0, 1, 2, 3, 4, 5, 9] {
            assert_eq!(reaction(st, 30, false, 300), Reaction::Failover, "{st}");
        }
    }

    #[test]
    fn anchors() {
        let w = vec![([3u8; 32], 300), ([2u8; 32], 200), ([1u8; 32], 100)];
        assert_eq!(anchor_check(&w, &[2u8; 32], 200), Anchor::Canonical);
        assert_eq!(anchor_check(&w, &[9u8; 32], 250), Anchor::NotCanonical);
        assert_eq!(anchor_check(&w, &[9u8; 32], 300), Anchor::NotCanonical);
        // The oldest time itself may belong to a block below the window; newer than the head is unknown.
        assert_eq!(anchor_check(&w, &[9u8; 32], 100), Anchor::Unknown);
        assert_eq!(anchor_check(&w, &[9u8; 32], 301), Anchor::Unknown);
        assert_eq!(anchor_check(&w, &[9u8; 32], 50), Anchor::Unknown);
        assert_eq!(anchor_check(&[], &[9u8; 32], 250), Anchor::Unknown);
    }

    #[test]
    fn fetch_limits_survive_clock_steps() {
        assert!(!banned(None, 100));
        assert!(banned(Some(200), 100));
        assert!(!banned(Some(200), 200));
        // A ban further ahead than its own span (the clock went back) is not honoured.
        assert!(!banned(Some(100 + FETCH_BAN_SECS + 1), 100));
        assert!(equal_due(None, 100, 86_400));
        assert!(!equal_due(Some(100), 100 + 86_399, 86_400));
        assert!(equal_due(Some(100), 100 + 86_400, 86_400));
        assert!(equal_due(Some(100 + 601), 100, 86_400));
        assert!(!equal_due(Some(100 + 600), 100, 86_400));
    }
}
