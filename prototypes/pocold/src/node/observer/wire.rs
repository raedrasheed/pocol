//! The check-in wire and the attestation batch (VA-SPEC §8.2, §8.10–§8.12; B1's vectors are the reference): frames,
//! the six messages, the challenge and presence digests, attestations and batches with the aggregator's verdicts, the
//! recommended ticket and X. Pure functions: no I/O, no clock, no state. B6's client reuses the same codec.
use crate::hashes::{keccak256, recover_address};
use crate::node::presence::config::{self, Observer};
use crate::rlp::{self, Item};
use std::net::{IpAddr, SocketAddr};

pub const WIRE_VERSION: u64 = 1;
pub const MAX_FRAME_MESSAGE: usize = 512;
pub const MAX_FRAME_CONFIG: usize = 65_552;
pub const MSG_HELLO: u64 = 1;
pub const MSG_CHALLENGE: u64 = 2;
pub const MSG_PRESENCE: u64 = 3;
pub const MSG_RESULT: u64 = 4;
pub const MSG_GETCONFIG: u64 = 5;
pub const MSG_CONFIG: u64 = 6;
pub const TICKET_MAX: usize = 64;
pub const RETRY_CAP: u64 = 300;
/// `notAfter ≤ anchorTime + 240 s` (§8.11).
pub const CHALLENGE_LIFETIME: u64 = 240;
/// The miner's ±5-minute clock tolerance on a Challenge.
pub const CLOCK_TOLERANCE: u64 = 300;
/// A Presence must arrive within 2 s of its Challenge.
pub const PRESENCE_DEADLINE: u64 = 2;
pub const ATTEST_EARLY: u64 = 60;
pub const ATTEST_LATE: u64 = 300;
pub const ATTEST_FUTURE: u64 = 60;
pub const DB_MAX_AGE_MONTHS: u64 = 2;
pub const BATCH_MAX_ITEMS: usize = 200;
pub const BATCH_MAX_BYTES: usize = 65_536;
pub const TAG_CHALLENGE: &str = "PoCol presence challenge v1";
pub const TAG_PRESENCE: &str = "PoCol presence v1";
pub const TAG_ATTESTATION: &str = "PoCol presence attestation v1";
pub const TAG_TICKET: &str = "PoCol presence ticket v1";

/// Result statuses (§8.10).
pub const RESULT_ACCEPTED: u64 = 0;
pub const RESULT_RETRY: u64 = 1;
pub const RESULT_NOT_ELIGIBLE: u64 = 2;
pub const RESULT_REFUSED: u64 = 3;
pub const RESULT_WRONG_ADDRESS: u64 = 4;
pub const RESULT_UNSUPPORTED: u64 = 5;

/// A Challenge (type 2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Challenge {
    pub chain_id: u64,
    pub genesis_hash: [u8; 32],
    pub observer_id: String,
    pub key: [u8; 20],
    pub config_sequence: u64,
    pub anchor_hash: [u8; 32],
    pub anchor_time: u64,
    pub not_after: u64,
    pub c_nonce: [u8; 32],
    pub x: [u8; 18],
    pub s_nonce: [u8; 32],
    pub sig: [u8; 65],
}

/// A check-in message (§8.10).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Msg {
    Hello { c_nonce: [u8; 32], x: [u8; 18], ticket: Vec<u8> },
    Challenge(Box<Challenge>),
    Presence { record: [u8; 20], sig: [u8; 65] },
    Result { status: u64, retry_after: u64, ticket: Vec<u8> },
    GetConfig { from_root_set_hash: [u8; 32], have_sequence: u64 },
    Config { kind: u64, document: Vec<u8> },
}

fn uint(v: u64, out: &mut Vec<u8>) {
    let b = v.to_be_bytes();
    let first = b.iter().position(|x| *x != 0).unwrap_or(8);
    rlp::encode_bytes(&b[first..], out);
}

fn bytes(b: &[u8], out: &mut Vec<u8>) {
    rlp::encode_bytes(b, out);
}

fn list(payload: &[u8]) -> Vec<u8> {
    let mut o = Vec::with_capacity(payload.len() + 9);
    rlp::encode_list_payload(payload, &mut o);
    o
}

/// A canonical RLP unsigned integer of at most 8 bytes (no leading zero), as the reference's `rlp_to_uint`.
fn to_uint(b: &[u8]) -> Option<u64> {
    if b.len() > 8 || b.first() == Some(&0) {
        return None;
    }
    Some(b.iter().fold(0u64, |a, x| a << 8 | u64::from(*x)))
}

fn fixed<const N: usize>(b: &[u8]) -> Option<[u8; N]> {
    b.try_into().ok()
}

impl Challenge {
    /// The Challenge list without its signature, RLP-encoded: what the observer signs (§8.2).
    pub fn unsigned_rlp(&self) -> Vec<u8> {
        list(&self.unsigned_payload())
    }
    fn unsigned_payload(&self) -> Vec<u8> {
        let mut p = Vec::with_capacity(256);
        uint(MSG_CHALLENGE, &mut p);
        uint(WIRE_VERSION, &mut p);
        uint(self.chain_id, &mut p);
        bytes(&self.genesis_hash, &mut p);
        bytes(self.observer_id.as_bytes(), &mut p);
        bytes(&self.key, &mut p);
        uint(self.config_sequence, &mut p);
        bytes(&self.anchor_hash, &mut p);
        uint(self.anchor_time, &mut p);
        uint(self.not_after, &mut p);
        bytes(&self.c_nonce, &mut p);
        bytes(&self.x, &mut p);
        bytes(&self.s_nonce, &mut p);
        p
    }
    /// `challengeDigest` (§8.2).
    pub fn digest(&self) -> [u8; 32] {
        keccak256(&[config::domain(TAG_CHALLENGE), self.unsigned_rlp()].concat())
    }
}

/// The miner's signed digest of a Presence (§8.2).
pub fn presence_digest(chain_id: u64, genesis_hash: &[u8; 32], challenge_digest: &[u8; 32], record: &[u8; 20]) -> [u8; 32] {
    keccak256(&[config::domain(TAG_PRESENCE), chain_id.to_be_bytes().to_vec(), genesis_hash.to_vec(), challenge_digest.to_vec(), record.to_vec()].concat())
}

/// A message as a frame: `be32(length) ‖ RLP list`.
pub fn encode(m: &Msg) -> Vec<u8> {
    let mut p = Vec::with_capacity(128);
    let head = |t: u64, p: &mut Vec<u8>| {
        uint(t, p);
        uint(WIRE_VERSION, p);
    };
    let payload = match m {
        Msg::Hello { c_nonce, x, ticket } => {
            head(MSG_HELLO, &mut p);
            bytes(c_nonce, &mut p);
            bytes(x, &mut p);
            bytes(ticket, &mut p);
            list(&p)
        }
        Msg::Challenge(c) => {
            let mut q = c.unsigned_payload();
            bytes(&c.sig, &mut q);
            list(&q)
        }
        Msg::Presence { record, sig } => {
            head(MSG_PRESENCE, &mut p);
            bytes(record, &mut p);
            bytes(sig, &mut p);
            list(&p)
        }
        Msg::Result { status, retry_after, ticket } => {
            head(MSG_RESULT, &mut p);
            uint(*status, &mut p);
            uint(*retry_after, &mut p);
            bytes(ticket, &mut p);
            list(&p)
        }
        Msg::GetConfig { from_root_set_hash, have_sequence } => {
            head(MSG_GETCONFIG, &mut p);
            bytes(from_root_set_hash, &mut p);
            uint(*have_sequence, &mut p);
            list(&p)
        }
        Msg::Config { kind, document } => {
            head(MSG_CONFIG, &mut p);
            uint(*kind, &mut p);
            bytes(document, &mut p);
            list(&p)
        }
    };
    [(payload.len() as u32).to_be_bytes().to_vec(), payload].concat()
}

/// One frame, the types `expect` allows at this step (§8.10). Codes, in order: `frame`, `rlp`, `arity` (fewer than
/// two items), `type`, `version`, `arity`, `field`.
pub fn decode(frame: &[u8], expect: &[u64]) -> Result<Msg, &'static str> {
    if frame.len() < 4 {
        return Err("frame");
    }
    let n = u32::from_be_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize;
    let cap = if expect == [MSG_CONFIG] { MAX_FRAME_CONFIG } else { MAX_FRAME_MESSAGE };
    if n == 0 || n > cap {
        return Err("frame");
    }
    if frame.len() != 4 + n {
        return Err("frame");
    }
    let top = rlp::decode_with_depth(&frame[4..], 1).map_err(|_| "rlp")?;
    let items = top.list().ok_or("arity")?;
    if items.len() < 2 {
        return Err("arity");
    }
    let t = items[0].bytes().and_then(to_uint).ok_or("rlp")?;
    let v = items[1].bytes().and_then(to_uint).ok_or("rlp")?;
    if !expect.contains(&t) {
        return Err("type");
    }
    if v != WIRE_VERSION {
        return Err("version");
    }
    let arity = match t {
        MSG_HELLO => 3,
        MSG_CHALLENGE => 12,
        MSG_PRESENCE => 2,
        MSG_RESULT => 3,
        MSG_GETCONFIG => 2,
        MSG_CONFIG => 2,
        _ => return Err("type"),
    };
    if items.len() != 2 + arity {
        return Err("arity");
    }
    let f = &items[2..];
    let b = |i: usize| f[i].bytes().ok_or("field");
    let u = |i: usize| b(i).and_then(|x| to_uint(x).ok_or("field"));
    let fx = |i: usize, n: usize| b(i).and_then(|x| if x.len() == n { Ok(x) } else { Err("field") });
    let range = |i: usize, lo: usize, hi: usize| b(i).and_then(|x| if (lo..=hi).contains(&x.len()) { Ok(x.to_vec()) } else { Err("field") });
    Ok(match t {
        MSG_HELLO => Msg::Hello {
            c_nonce: fixed(fx(0, 32)?).ok_or("field")?,
            x: fixed(fx(1, 18)?).ok_or("field")?,
            ticket: range(2, 0, TICKET_MAX)?,
        },
        MSG_CHALLENGE => {
            let chain_id = u(0)?;
            let genesis_hash = fixed(fx(1, 32)?).ok_or("field")?;
            let id = range(2, 1, 32)?;
            let key = fixed(fx(3, 20)?).ok_or("field")?;
            let config_sequence = u(4)?;
            let anchor_hash = fixed(fx(5, 32)?).ok_or("field")?;
            let (anchor_time, not_after) = (u(6)?, u(7)?);
            let c_nonce = fixed(fx(8, 32)?).ok_or("field")?;
            let x = fixed(fx(9, 18)?).ok_or("field")?;
            let s_nonce = fixed(fx(10, 32)?).ok_or("field")?;
            let sig = fixed(fx(11, 65)?).ok_or("field")?;
            let observer_id = String::from_utf8(id).ok().filter(|s| config::id_ok(s)).ok_or("field")?;
            Msg::Challenge(Box::new(Challenge {
                chain_id,
                genesis_hash,
                observer_id,
                key,
                config_sequence,
                anchor_hash,
                anchor_time,
                not_after,
                c_nonce,
                x,
                s_nonce,
                sig,
            }))
        }
        MSG_PRESENCE => Msg::Presence { record: fixed(fx(0, 20)?).ok_or("field")?, sig: fixed(fx(1, 65)?).ok_or("field")? },
        MSG_RESULT => {
            let (status, retry_after, ticket) = (u(0)?, u(1)?, range(2, 0, TICKET_MAX)?);
            if status > RESULT_UNSUPPORTED || retry_after > RETRY_CAP {
                return Err("field");
            }
            Msg::Result { status, retry_after, ticket }
        }
        MSG_GETCONFIG => Msg::GetConfig { from_root_set_hash: fixed(fx(0, 32)?).ok_or("field")?, have_sequence: u(1)? },
        _ => {
            let (kind, document) = (u(0)?, range(1, 1, crate::node::presence::json::MAX_DOCUMENT)?);
            if kind != 1 && kind != 2 {
                return Err("field");
            }
            Msg::Config { kind, document }
        }
    })
}

/// X: the 16-byte IPv6 form (IPv4 as `::ffff:a.b.c.d`) and the port, big-endian (§8.9).
pub fn x_bytes(a: &SocketAddr) -> [u8; 18] {
    let ip = match a.ip() {
        IpAddr::V4(v4) => v4.to_ipv6_mapped().octets(),
        IpAddr::V6(v6) => v6.octets(),
    };
    let mut x = [0u8; 18];
    x[..16].copy_from_slice(&ip);
    x[16..].copy_from_slice(&a.port().to_be_bytes());
    x
}

/// What a miner knows when it checks a Challenge (§8.11): the entry it dialled, the revoked set, its clock, the cNonce
/// and X it sent, and two separate allowances (owner decision 2026-12-05 B6 item 1, approved split): the standby key
/// is accepted for any configuration fetch (`accept_standby`), while the entry's window is skipped only on the
/// expired-configuration fetch path (`skip_window`). Revocation is always checked.
pub struct MinerContext<'a> {
    pub chain_id: u64,
    pub genesis_hash: [u8; 32],
    pub entry: &'a Observer,
    pub revoked: &'a dyn Fn(&[u8; 20]) -> bool,
    pub now: u64,
    pub c_nonce: [u8; 32],
    pub x: [u8; 18],
    /// The connection may end in a configuration fetch: the entry's standby key is accepted as well as its active one.
    pub accept_standby: bool,
    /// Only on the expired-configuration fetch path (§8.10): the entry's `activeFrom`/`notAfter` window is not checked.
    pub skip_window: bool,
}

/// The miner's checks of a Challenge, in order (§8.11); Ok(challengeDigest).
pub fn miner_check_challenge(c: &Challenge, ctx: &MinerContext) -> Result<[u8; 32], &'static str> {
    if c.chain_id != ctx.chain_id {
        return Err("chain");
    }
    if c.genesis_hash != ctx.genesis_hash {
        return Err("genesis");
    }
    let e = ctx.entry;
    if c.observer_id != e.id {
        return Err("observer-id");
    }
    if e.keys.first() != Some(&c.key) && !(ctx.accept_standby && e.keys.contains(&c.key)) {
        return Err("observer-key");
    }
    if e.revoked || (ctx.revoked)(&c.key) {
        return Err("observer-revoked");
    }
    if !ctx.skip_window && !(e.active_from <= ctx.now && ctx.now < e.not_after) {
        return Err("observer-inactive");
    }
    if c.c_nonce != ctx.c_nonce {
        return Err("cnonce-echo");
    }
    if c.x != ctx.x {
        return Err("x-echo");
    }
    if !(c.anchor_time < c.not_after && c.not_after <= c.anchor_time.saturating_add(CHALLENGE_LIFETIME)) {
        return Err("lifetime");
    }
    if c.not_after < ctx.now.saturating_sub(CLOCK_TOLERANCE) || c.anchor_time > ctx.now.saturating_add(CLOCK_TOLERANCE) {
        return Err("stale");
    }
    let d = c.digest();
    if recover_address(&d, &c.sig).ok() != Some(c.key) {
        return Err("challenge-sig");
    }
    Ok(d)
}

/// The observer's checks of a Presence against the Challenge it sent on this connection (§8.11), in order:
/// `replay`, `late`, `expired`, `presence-sig`, `record-mismatch`, `not-eligible`. Times are the observer's clock in
/// whole seconds. Ok(the presence digest).
pub fn observer_check_presence(
    c: &Challenge,
    record: &[u8; 20],
    sig: &[u8; 65],
    sent_at: u64,
    received_at: u64,
    used: &dyn Fn(&[u8; 32]) -> bool,
    eligible: &dyn Fn(&[u8; 20]) -> bool,
) -> Result<[u8; 32], &'static str> {
    if used(&c.s_nonce) {
        return Err("replay");
    }
    if received_at.saturating_sub(sent_at) > PRESENCE_DEADLINE {
        return Err("late");
    }
    if received_at > c.not_after {
        return Err("expired");
    }
    let d = presence_digest(c.chain_id, &c.genesis_hash, &c.digest(), record);
    let who = recover_address(&d, sig).map_err(|_| "presence-sig")?;
    if &who != record {
        return Err("record-mismatch");
    }
    if !eligible(record) {
        return Err("not-eligible");
    }
    Ok(d)
}

// ---------------------------------------------------------------------------------------------------------------
// Attestations and batches (§8.12).
// ---------------------------------------------------------------------------------------------------------------

/// One attestation: the fields that recompute the challenge digest, the country and the database release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attestation {
    pub record: [u8; 20],
    /// Empty (not locatable) or two upper-case ASCII letters.
    pub country: Vec<u8>,
    pub db_release: [u8; 7],
    pub observed_at: u64,
    pub config_sequence: u64,
    pub key: [u8; 20],
    pub anchor_hash: [u8; 32],
    pub anchor_time: u64,
    pub not_after: u64,
    pub c_nonce: [u8; 32],
    pub x: [u8; 18],
    pub s_nonce: [u8; 32],
    pub miner_sig: [u8; 65],
}

/// A batch of attestations signed by an observer key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Batch {
    pub chain_id: u64,
    pub genesis_hash: [u8; 32],
    pub observer_id: String,
    pub key: [u8; 20],
    pub batch_seq: u64,
    pub created_at: u64,
    pub attestations: Vec<Attestation>,
    pub sig: [u8; 65],
}

impl Attestation {
    fn rlp(&self) -> Vec<u8> {
        let mut p = Vec::with_capacity(330);
        bytes(&self.record, &mut p);
        bytes(&self.country, &mut p);
        bytes(&self.db_release, &mut p);
        uint(self.observed_at, &mut p);
        uint(self.config_sequence, &mut p);
        bytes(&self.key, &mut p);
        bytes(&self.anchor_hash, &mut p);
        uint(self.anchor_time, &mut p);
        uint(self.not_after, &mut p);
        bytes(&self.c_nonce, &mut p);
        bytes(&self.x, &mut p);
        bytes(&self.s_nonce, &mut p);
        bytes(&self.miner_sig, &mut p);
        list(&p)
    }

    /// The challenge this attestation was made under, for the batch's observer.
    pub fn challenge(&self, b: &Batch) -> Challenge {
        Challenge {
            chain_id: b.chain_id,
            genesis_hash: b.genesis_hash,
            observer_id: b.observer_id.clone(),
            key: self.key,
            config_sequence: self.config_sequence,
            anchor_hash: self.anchor_hash,
            anchor_time: self.anchor_time,
            not_after: self.not_after,
            c_nonce: self.c_nonce,
            x: self.x,
            s_nonce: self.s_nonce,
            sig: [0; 65],
        }
    }
}

impl Batch {
    fn unsigned_payload(&self) -> Vec<u8> {
        let mut p = Vec::with_capacity(64 + 330 * self.attestations.len());
        uint(WIRE_VERSION, &mut p);
        uint(self.chain_id, &mut p);
        bytes(&self.genesis_hash, &mut p);
        bytes(self.observer_id.as_bytes(), &mut p);
        bytes(&self.key, &mut p);
        uint(self.batch_seq, &mut p);
        uint(self.created_at, &mut p);
        let atts: Vec<u8> = self.attestations.iter().flat_map(Attestation::rlp).collect();
        p.extend_from_slice(&list(&atts));
        p
    }
    /// The observer's signed digest (§8.2).
    pub fn digest(&self) -> [u8; 32] {
        keccak256(&[config::domain(TAG_ATTESTATION), list(&self.unsigned_payload())].concat())
    }
    /// The batch's canonical bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut p = self.unsigned_payload();
        bytes(&self.sig, &mut p);
        list(&p)
    }
}

/// A batch's bytes, decoded (§8.12 codes `batch-size`, `batch-rlp`, `batch-shape`).
pub fn decode_batch(raw: &[u8]) -> Result<Batch, &'static str> {
    if raw.is_empty() || raw.len() > BATCH_MAX_BYTES {
        return Err("batch-size");
    }
    let top = rlp::decode_with_depth(raw, 3).map_err(|_| "batch-rlp")?;
    let it = match top.list() {
        Some(l) if l.len() == 9 => l,
        _ => return Err("batch-shape"),
    };
    let atts_items = match it[7].list() {
        Some(a) if a.len() <= BATCH_MAX_ITEMS => a,
        _ => return Err("batch-shape"),
    };
    let ui = |x: &Item| x.bytes().and_then(to_uint).ok_or("batch-shape");
    if ui(&it[0])? != WIRE_VERSION {
        return Err("batch-shape");
    }
    let (chain_id, batch_seq, created_at) = (ui(&it[1])?, ui(&it[5])?, ui(&it[6])?);
    fn fx<'a>(x: &Item<'a>, n: usize) -> Result<&'a [u8], &'static str> {
        x.bytes().filter(|b| b.len() == n).ok_or("batch-shape")
    }
    let genesis_hash = fixed(fx(&it[2], 32)?).ok_or("batch-shape")?;
    let key = fixed(fx(&it[4], 20)?).ok_or("batch-shape")?;
    let sig = fixed(fx(&it[8], 65)?).ok_or("batch-shape")?;
    let observer_id = it[3].bytes().and_then(|b| std::str::from_utf8(b).ok()).filter(|s| config::id_ok(s)).ok_or("batch-shape")?.to_string();
    let mut attestations = Vec::with_capacity(atts_items.len());
    for a in atts_items {
        let f = match a.list() {
            Some(f) if f.len() == 13 => f,
            _ => return Err("batch-shape"),
        };
        let country = f[1].bytes().filter(|b| b.is_empty() || b.len() == 2).ok_or("batch-shape")?.to_vec();
        attestations.push(Attestation {
            record: fixed(fx(&f[0], 20)?).ok_or("batch-shape")?,
            country,
            db_release: fixed(fx(&f[2], 7)?).ok_or("batch-shape")?,
            observed_at: ui(&f[3])?,
            config_sequence: ui(&f[4])?,
            key: fixed(fx(&f[5], 20)?).ok_or("batch-shape")?,
            anchor_hash: fixed(fx(&f[6], 32)?).ok_or("batch-shape")?,
            anchor_time: ui(&f[7])?,
            not_after: ui(&f[8])?,
            c_nonce: fixed(fx(&f[9], 32)?).ok_or("batch-shape")?,
            x: fixed(fx(&f[10], 18)?).ok_or("batch-shape")?,
            s_nonce: fixed(fx(&f[11], 32)?).ok_or("batch-shape")?,
            miner_sig: fixed(fx(&f[12], 65)?).ok_or("batch-shape")?,
        });
    }
    let b = Batch { chain_id, genesis_hash, observer_id, key, batch_seq, created_at, attestations, sig };
    if b.encode() != raw {
        return Err("batch-rlp");
    }
    Ok(b)
}

/// What the batch checks read of the node (D3: everything but the aggregator's persistent replay and nonce state).
pub struct BatchContext<'a> {
    pub chain_id: u64,
    pub genesis_hash: [u8; 32],
    /// The adopted configuration's entries.
    pub observers: &'a [Observer],
    pub revoked: &'a dyn Fn(&[u8; 20]) -> bool,
    pub min_release: &'a str,
    pub now: u64,
    pub fresh_sec: u64,
    /// The time of a canonical block, by hash (None: not canonical, or not known).
    pub anchor: &'a dyn Fn(&[u8; 32]) -> Option<u64>,
    /// The last `batchSeq` the aggregator accepted for this observer and key (D3: supplied by it).
    pub last_batch_seq: Option<u64>,
    /// sNonces the aggregator already accepted (optional; D3: it checks its own store atomically in any case).
    pub accepted: &'a dyn Fn(&[u8; 32]) -> bool,
}

/// The aggregator's checks of one batch (§8.12): Err(batch code), or Ok(the batch and one verdict per attestation:
/// `located`, `not-locatable` or the refusal code).
pub fn verify_batch(raw: &[u8], ctx: &BatchContext) -> Result<(Batch, Vec<&'static str>), &'static str> {
    let b = decode_batch(raw)?;
    if b.chain_id != ctx.chain_id || b.genesis_hash != ctx.genesis_hash {
        return Err("batch-network");
    }
    let entry = match ctx.observers.iter().find(|o| o.id == b.observer_id) {
        Some(e) if e.keys.contains(&b.key) => e,
        _ => return Err("batch-key-unknown"),
    };
    if entry.revoked || (ctx.revoked)(&b.key) {
        return Err("batch-key-revoked");
    }
    if recover_address(&b.digest(), &b.sig).ok() != Some(b.key) {
        return Err("batch-sig");
    }
    if b.created_at < ctx.now.saturating_sub(ctx.fresh_sec) || b.created_at > ctx.now.saturating_add(ATTEST_FUTURE) {
        return Err("batch-stale");
    }
    if ctx.last_batch_seq.is_some_and(|last| b.batch_seq <= last) {
        return Err("batch-replay");
    }
    let mut seen = std::collections::HashSet::new();
    let verdicts = b
        .attestations
        .iter()
        .map(|a| {
            let v = check_attestation(a, &b, entry, &seen, ctx);
            if v.is_ok() {
                seen.insert(a.s_nonce);
            }
            v.unwrap_or_else(|e| e)
        })
        .collect();
    Ok((b, verdicts))
}

fn check_attestation(a: &Attestation, b: &Batch, entry: &Observer, seen: &std::collections::HashSet<[u8; 32]>, ctx: &BatchContext) -> Result<&'static str, &'static str> {
    if !entry.keys.contains(&a.key) || (ctx.revoked)(&a.key) {
        return Err("attestation-key");
    }
    if seen.contains(&a.s_nonce) || (ctx.accepted)(&a.s_nonce) {
        return Err("duplicate");
    }
    if (ctx.anchor)(&a.anchor_hash) != Some(a.anchor_time) {
        return Err("anchor-not-canonical");
    }
    if a.observed_at < a.anchor_time.saturating_sub(ATTEST_EARLY) {
        return Err("observed-early");
    }
    if a.observed_at > a.anchor_time.saturating_add(ATTEST_LATE) || a.observed_at > a.not_after {
        return Err("observed-late");
    }
    if a.observed_at > ctx.now.saturating_add(ATTEST_FUTURE) {
        return Err("observed-future");
    }
    if a.observed_at < ctx.now.saturating_sub(ctx.fresh_sec) {
        return Err("observed-stale");
    }
    if !(a.anchor_time < a.not_after && a.not_after <= a.anchor_time.saturating_add(CHALLENGE_LIFETIME)) {
        return Err("lifetime");
    }
    let db = std::str::from_utf8(&a.db_release).ok().and_then(config::month_index).ok_or("db-format")?;
    if config::month_index(ctx.min_release).is_some_and(|min| db < min) {
        return Err("db-below-min");
    }
    if crate::node::geoip::utc_month_index(a.observed_at).saturating_sub(db) > DB_MAX_AGE_MONTHS {
        return Err("db-too-old");
    }
    if db > crate::node::geoip::utc_month_index(ctx.now) {
        return Err("db-future");
    }
    if !a.country.is_empty() && !(a.country.len() == 2 && a.country.iter().all(u8::is_ascii_uppercase)) {
        return Err("country-format");
    }
    let d = presence_digest(b.chain_id, &b.genesis_hash, &a.challenge(b).digest(), &a.record);
    if recover_address(&d, &a.miner_sig).ok() != Some(a.record) {
        return Err("miner-sig");
    }
    Ok(if a.country.is_empty() { "not-locatable" } else { "located" })
}

// ---------------------------------------------------------------------------------------------------------------
// Tickets (§8.11, the recommended 56-byte format).
// ---------------------------------------------------------------------------------------------------------------

pub const TICKET_LEN: usize = 56;

/// HMAC-SHA256 (RFC 2104) over the existing `sha2`.
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let pad = |c: u8| k.iter().map(|x| x ^ c).collect::<Vec<u8>>();
    let inner = Sha256::digest(&[pad(0x36), msg.to_vec()].concat());
    Sha256::digest(&[pad(0x5c), inner.to_vec()].concat()).into()
}

fn ticket_base(chain_id: u64, genesis_hash: &[u8; 32], observer_id: &str) -> Vec<u8> {
    [config::domain(TAG_TICKET), chain_id.to_be_bytes().to_vec(), genesis_hash.to_vec(), vec![observer_id.len() as u8], observer_id.as_bytes().to_vec()].concat()
}

/// (macA, macB) of a ticket (§8.11).
pub fn ticket_macs(secret: &[u8; 32], chain_id: u64, genesis_hash: &[u8; 32], observer_id: &str, record: &[u8; 20], ticket_id: &[u8; 16], expiry: u64) -> ([u8; 16], [u8; 16]) {
    let base = ticket_base(chain_id, genesis_hash, observer_id);
    let a = hmac_sha256(secret, &[base.clone(), vec![1], ticket_id.to_vec(), expiry.to_be_bytes().to_vec()].concat());
    let b = hmac_sha256(secret, &[base, vec![2], record.to_vec(), ticket_id.to_vec(), expiry.to_be_bytes().to_vec()].concat());
    (a[..16].try_into().unwrap_or([0; 16]), b[..16].try_into().unwrap_or([0; 16]))
}

/// A ticket's parts: (ticketId, expiry, macA, macB).
pub fn ticket_parts(t: &[u8]) -> Option<([u8; 16], u64, [u8; 16], [u8; 16])> {
    if t.len() != TICKET_LEN {
        return None;
    }
    Some((t[..16].try_into().ok()?, u64::from_be_bytes(t[16..24].try_into().ok()?), t[24..40].try_into().ok()?, t[40..56].try_into().ok()?))
}

/// Constant-time equality of two MACs.
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}
