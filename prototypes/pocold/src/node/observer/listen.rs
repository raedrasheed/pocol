//! The check-in listener (Unix): one `poll` loop over non-blocking sockets (VA-SPEC §8.10, §8.11; B5).
//!
//! Admission, in order: a place (at most `Tune::places`), a place of the source group (at most `Tune::per_group`;
//! groups are IPv4 /16 and IPv6 /32, kept only as an 8-byte keyed hash under a key replaced every hour), a Hello within
//! PRE_TICKET, and a challenge from the budget: the global bucket (CHALLENGE_RATE, CHALLENGE_BURST) of which
//! TICKET_SHARE_PCT is reserved for ticket holders, and a bucket of the source group (GROUP_RATE, GROUP_BURST): one
//! for its Hellos without a ticket and one for its ticket holders, so a group gets at most GROUP_RATE challenges a
//! second of each kind. A refused Hello costs nothing (an honest group above its rate is still served at its rate).
//! Failures are charged to the source group, never to a record: a late Hello, a bad frame, a Challenge closed without
//! an answer (an honest miner does so only when its own checks of the Challenge fail, §8.11), a late, expired or
//! `not-eligible` Presence one token each; a Presence that is provably not the miner's (a bad signature, another
//! record, a replay, another record's ticket) FAIL_PENALTY. An accepted record is not attested again within
//! `Tune::record_gap` (monotonic clock), and is issued at most one ticket per `Tune::ticket_gap` (an accepted Presence
//! within it gets Result 0 without a ticket). A ticket is looked at only while the observer can attest (its key active
//! and in its window, an eligible database, batching on, room in the queue and the record table); otherwise the Hello
//! is served as one without a ticket and the ticket is kept, so an observer that answers Hellos but cannot attest
//! never spends the reserved share. A ticket is consumed when its Challenge is granted; when the observer itself
//! refuses the Presence (its state changed in the seconds since the Hello) or the Challenge ends in a configuration
//! fetch, the same ticket is given back, at most GIVEBACKS_MAX (2) times per id (so one ticket claims the reserved
//! share at most three times).
//! The peer's address lives only in the connection (for the group hash and `locate`) and is dropped with it: it is
//! never logged, stored or answered.
use super::wire::{self, Challenge, Msg};
use super::*;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::io::AsRawFd;
use std::time::Instant;

/// Frames a client may send are at most this long (Hello, Presence, GetConfig).
const IN_FRAME_MAX: usize = wire::MAX_FRAME_MESSAGE;
/// The longest the loop sleeps in poll (it checks stop, the hour and revocation between).
const TICK: Duration = Duration::from_millis(100);

enum Stage {
    Hello,
    /// `sent`: when the Challenge was written (the 2-second rule is measured on it, not in whole seconds).
    Challenged { c: Box<Challenge>, sent_at: u64, sent: Instant, ticket: Option<([u8; 16], u64, [u8; 16])> },
    /// Writing the last frame, then closing.
    Closing,
    /// Serving configuration frames, then closing.
    Config { frames: VecDeque<Arc<Vec<u8>>> },
}

struct Conn {
    s: TcpStream,
    /// Only for the group hash (at accept) and `locate`; never stored elsewhere.
    ip: IpAddr,
    group: (u64, u64),
    stage: Stage,
    rbuf: Vec<u8>,
    wbuf: Vec<u8>,
    wpos: usize,
    deadline: Instant,
    accepted: Instant,
    config_slot: bool,
}

struct Bucket {
    tokens: f64,
    at: Instant,
}

impl Bucket {
    fn full(burst: u64) -> Bucket {
        Bucket { tokens: burst as f64, at: Instant::now() }
    }
    fn refill(&mut self, rate: u64, burst: u64) {
        let now = Instant::now();
        self.tokens = (self.tokens + now.duration_since(self.at).as_secs_f64() * rate as f64).min(burst as f64);
        self.at = now;
    }
}

struct Group {
    conns: usize,
    /// Configuration fetches the group is being served.
    configs: usize,
    bucket: Bucket,
    /// Challenges to ticket holders of this group.
    tickets: Bucket,
}

/// Source groups under an hourly key.
struct Groups {
    secret: [u8; 32],
    hour: u64,
    generation: u64,
    map: HashMap<u64, Group>,
}

/// Bytes from the OS generator; None if it fails (the listener then refuses to start, or answers retry, never using
/// a predictable secret or nonce).
fn random<const N: usize>() -> Option<[u8; N]> {
    let mut b = [0u8; N];
    getrandom::getrandom(&mut b).ok().map(|_| b)
}

/// The group's bytes: IPv4 /16, IPv6 /32 (a mapped address as IPv4). For an address with no public group (tests
/// with `allow_local`) the same prefix of the address itself.
fn group_bytes(ip: IpAddr) -> Vec<u8> {
    match crate::net::group_of(ip) {
        Some(crate::net::Group::V4(b)) => [&[4u8][..], &b].concat(),
        Some(crate::net::Group::V6(b)) => [&[6u8][..], &b].concat(),
        None => match ip {
            IpAddr::V4(v) => [&[4u8][..], &v.octets()[..2]].concat(),
            IpAddr::V6(v) => [&[6u8][..], &v.octets()[..4]].concat(),
        },
    }
}

impl Groups {
    fn new(secret: [u8; 32]) -> Groups {
        Groups { secret, hour: now_s() / 3600, generation: 1, map: HashMap::new() }
    }
    /// A new key every hour: the table starts over (connections of the old hour are no longer counted). If the
    /// generator fails, the old key stays (the table still starts over).
    fn rotate(&mut self) {
        let hour = now_s() / 3600;
        if hour != self.hour {
            if let Some(k) = random() {
                self.secret = k;
            }
            self.hour = hour;
            self.generation += 1;
            self.map.clear();
        }
    }
    fn key(&self, ip: IpAddr) -> u64 {
        let mac = wire::hmac_sha256(&self.secret, &[&self.hour.to_be_bytes()[..], &group_bytes(ip)].concat());
        // 0 is the overflow entry.
        u64::from_be_bytes(mac[..8].try_into().unwrap()).max(1)
    }
    fn entry(&mut self, k: u64, burst: u64) -> &mut Group {
        let k = if self.map.contains_key(&k) || self.map.len() < GROUPS_MAX { k } else { 0 };
        self.map.entry(k).or_insert_with(|| Group { conns: 0, configs: 0, bucket: Bucket::full(burst), tickets: Bucket::full(burst) })
    }
    fn release(&mut self, (k, generation): (u64, u64), config: bool) {
        if generation == self.generation {
            if let Some(g) = self.map.get_mut(&k) {
                g.conns = g.conns.saturating_sub(1);
                if config {
                    g.configs = g.configs.saturating_sub(1);
                }
            }
        }
    }
    /// Idle groups with full buckets carry nothing and go.
    fn prune(&mut self, rate: u64, burst: u64) {
        self.map.retain(|_, g| {
            g.bucket.refill(rate, burst);
            g.tickets.refill(rate, burst);
            g.conns > 0 || g.bucket.tokens < burst as f64 || g.tickets.tokens < burst as f64
        });
    }
}

/// What a ticket's MACs bind besides the id, the expiry and the record (§8.11): this chain and this observer.
#[derive(Clone)]
struct TicketCtx {
    chain_id: u64,
    genesis_hash: [u8; 32],
    id: String,
}

/// Give-backs one ticket id may have (a configuration fetch, served or refused for slots, or a refusal for the
/// observer's own reasons): so one ticket claims the reserved share at most GIVEBACKS_MAX + 1 times. Two cover the
/// honest worst case of a Presence refused because the configuration changed, then the fetch of the new one, then the
/// check-in (owner decision 2026-12-05 item 3: no unlimited priority reuse, no penalty for observer-local failures).
pub(super) const GIVEBACKS_MAX: u8 = 2;

/// A consumed id: its expiry, how often it was given back, and whether it is in use now (consumed and not given back).
#[derive(Clone, Copy, Debug)]
struct Spent {
    expiry: u64,
    givebacks: u8,
    out: bool,
}

/// Tickets (§8.11, the recommended format): a secret made at start (so a restart lapses every ticket: their holders
/// are admitted as new miners). An id is consumed when the Hello that carries it is granted its Challenge (§8.11's
/// "at Hello", owner decision 2026-12-04 C) and remembered until its expiry. When the Challenge ends in a configuration
/// fetch or in a refusal for the observer's own reasons, the ticket is given back (`restore`), at most GIVEBACKS_MAX
/// times per id; after that it stays consumed whatever follows. Ticket times run on a process-monotonic clock (`now`):
/// a wall-clock step can neither expire a consumed id early (and so allow its replay) nor stretch a ticket's life.
struct Tickets {
    secret: [u8; 32],
    ctx: TicketCtx,
    consumed: HashMap<[u8; 16], Spent>,
    cap: usize,
    /// (wall-clock seconds at start, the monotonic instant at start).
    clock: (u64, Instant),
}

impl Tickets {
    /// Seconds on the process-monotonic clock (the wall clock at start plus the monotonic time since).
    fn now(&self) -> u64 {
        self.clock.0 + self.clock.1.elapsed().as_secs()
    }
    fn macs(&self, record: &[u8; 20], id: &[u8; 16], expiry: u64) -> ([u8; 16], [u8; 16]) {
        wire::ticket_macs(&self.secret, self.ctx.chain_id, &self.ctx.genesis_hash, &self.ctx.id, record, id, expiry)
    }
    /// A new ticket for `record` (empty if the OS generator fails: no ticket rather than a predictable id).
    fn issue(&self, record: &[u8; 20], now: u64) -> Vec<u8> {
        let Some(id) = random::<16>() else { return Vec::new() };
        let expiry = now + TICKET_LIFETIME;
        let (a, b) = self.macs(record, &id, expiry);
        [&id[..], &expiry.to_be_bytes(), &a, &b].concat()
    }
    /// macA, the expiry and an id not in use: Some((id, expiry, macB)); None otherwise (the holder is then admitted
    /// as one without a ticket). A full id table honours no new ticket rather than forget one. The id is consumed by
    /// `consume` once its Challenge is granted (a holder refused for budget keeps it).
    fn check(&self, t: &[u8], now: u64) -> Option<([u8; 16], u64, [u8; 16])> {
        let (id, expiry, mac_a, mac_b) = wire::ticket_parts(t)?;
        if expiry <= now || expiry > now + TICKET_LIFETIME {
            return None;
        }
        let known = match self.consumed.get(&id) {
            Some(e) if e.out => return None,
            Some(_) => true,
            None => false,
        };
        let (want_a, _) = self.macs(&[0; 20], &id, expiry);
        if !wire::same(&want_a, &mac_a) {
            return None;
        }
        // Full: no new ticket is honoured (housekeeping prunes expired ids once a second; no scan per Hello). A
        // ticket given back already holds its entry.
        if !known && self.consumed.len() >= self.cap {
            return None;
        }
        Some((id, expiry, mac_b))
    }
    /// Whether a ticket presented at Hello is `record`'s (macB).
    fn holder_is(&self, record: &[u8; 20], (id, expiry, mac_b): &([u8; 16], u64, [u8; 16])) -> bool {
        wire::same(&self.macs(record, id, *expiry).1, mac_b)
    }
    fn consume(&mut self, id: [u8; 16], expiry: u64) {
        let e = self.consumed.entry(id).or_insert(Spent { expiry, givebacks: 0, out: true });
        e.out = true;
    }
    /// Gives a consumed ticket back (a configuration fetch, or the observer refused for its own reasons): the same
    /// bytes are returned, so nothing new is minted, and its id may be honoured again. At most GIVEBACKS_MAX times per
    /// id; after that it stays consumed and nothing is returned.
    fn restore(&mut self, t: Option<([u8; 16], u64, [u8; 16])>) -> Vec<u8> {
        let Some((id, expiry, mac_b)) = t else { return Vec::new() };
        match self.consumed.get_mut(&id) {
            Some(e) if e.out && e.givebacks < GIVEBACKS_MAX => {
                e.out = false;
                e.givebacks += 1;
            }
            _ => return Vec::new(),
        }
        let (mac_a, _) = self.macs(&[0; 20], &id, expiry);
        [&id[..], &expiry.to_be_bytes(), &mac_a, &mac_b].concat()
    }
    /// Forgets expired ids, never an unexpired one (run once a second, only while the table is over half full).
    fn prune(&mut self, now: u64) {
        if self.consumed.len() * 2 > self.cap {
            self.consumed.retain(|_, e| e.expiry > now);
        }
    }
}

/// When each record was last issued a ticket (monotonic clock), for TICKET_GAP. Only records whose Presence was
/// accepted enter (they are eligible, so ELIGIBLE_MAX bounds it); a full table issues no ticket to a new record
/// rather than forget one inside its gap.
struct Issued {
    last: HashMap<[u8; 20], Instant>,
    gap: Duration,
    cap: usize,
}

impl Issued {
    fn allow(&self, record: &[u8; 20], at: Instant) -> bool {
        match self.last.get(record) {
            Some(t) => at.saturating_duration_since(*t) >= self.gap,
            None => self.gap.is_zero() || self.last.len() < self.cap,
        }
    }
    fn note(&mut self, record: [u8; 20], at: Instant) {
        if !self.gap.is_zero() {
            self.last.insert(record, at);
        }
    }
    fn prune(&mut self, at: Instant) {
        let gap = self.gap;
        self.last.retain(|_, t| at.saturating_duration_since(*t) < gap);
    }
}

struct Loop {
    sh: Arc<Shared>,
    s_set: Vec<[u8; 18]>,
    conns: Vec<Conn>,
    groups: Groups,
    global: Bucket,
    tickets: Tickets,
    issued: Issued,
    /// Answered sNonces until their Challenge's notAfter.
    used: HashMap<[u8; 32], u64>,
    /// Records attested within `Tune::record_gap`, on the monotonic clock (only eligible records enter, so the
    /// eligible set bounds it).
    records: HashMap<[u8; 20], Instant>,
    notices: NoticeCache,
    config_serving: usize,
    /// The view last seen (a weak reference: its address cannot be reused while held, and it keeps no view alive).
    view_seen: std::sync::Weak<View>,
    last_prune: Instant,
    /// After an accept error other than "would block" (EMFILE, ENFILE, …) the listener is not polled until then.
    accept_pause: Option<Instant>,
}

fn frame_of(m: &Msg) -> Vec<u8> {
    wire::encode(m)
}

fn result(status: u64, retry_after: u64, ticket: Vec<u8>) -> Vec<u8> {
    frame_of(&Msg::Result { status, retry_after: retry_after.min(wire::RETRY_CAP), ticket })
}

pub(super) fn run(sh: Arc<Shared>, l: TcpListener) {
    if l.set_nonblocking(true).is_err() {
        *lock(&sh.state) = json!({"state":"failed","code":"listen","detail":"cannot make the listener non-blocking"});
        return;
    }
    let tune = sh.settings().tune.clone();
    let (Some(group_secret), Some(ticket_secret)) = (random::<32>(), random::<32>()) else {
        *lock(&sh.state) = json!({"state":"failed","code":"randomness","detail":"the OS random generator failed: no secret, so no listener"});
        return;
    };
    let mut lp = Loop {
        s_set: s_set(&sh.settings().public),
        conns: Vec::with_capacity(tune.places),
        groups: Groups::new(group_secret),
        global: Bucket::full(tune.challenge_burst),
        tickets: Tickets {
            secret: ticket_secret,
            ctx: TicketCtx { chain_id: sh.settings().chain_id, genesis_hash: sh.settings().genesis_hash, id: sh.settings().id.clone() },
            consumed: HashMap::new(),
            cap: tune.ticket_ids,
            clock: (now_s(), Instant::now()),
        },
        issued: Issued { last: HashMap::new(), gap: Duration::from_secs(tune.ticket_gap), cap: ELIGIBLE_MAX },
        used: HashMap::new(),
        records: HashMap::new(),
        notices: NoticeCache::new(),
        config_serving: 0,
        view_seen: std::sync::Weak::new(),
        last_prune: Instant::now(),
        accept_pause: None,
        sh,
    };
    let mut fds: Vec<libc::pollfd> = Vec::with_capacity(tune.places + 1);
    while !lp.sh.stopping() {
        fds.clear();
        let accepting = lp.conns.len() < tune.places && lp.accept_pause.is_none_or(|t| Instant::now() >= t);
        fds.push(libc::pollfd { fd: l.as_raw_fd(), events: if accepting { libc::POLLIN } else { 0 }, revents: 0 });
        for c in &lp.conns {
            let ev = if c.wpos < c.wbuf.len() { libc::POLLOUT } else { libc::POLLIN };
            fds.push(libc::pollfd { fd: c.s.as_raw_fd(), events: ev, revents: 0 });
        }
        let now = Instant::now();
        let wait = lp.conns.iter().map(|c| c.deadline.saturating_duration_since(now)).min().unwrap_or(TICK).min(TICK);
        // SAFETY: `fds` is a valid array of `fds.len()` pollfd entries that outlives the call.
        let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, wait.as_millis().max(1) as libc::c_int) };
        let t = Instant::now();
        if n < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() != std::io::ErrorKind::Interrupted {
                std::thread::sleep(Duration::from_millis(10));
            }
            continue;
        }
        // Connections in poll order (index i + 1 in fds); new ones are appended after.
        let ready: Vec<i16> = fds[1..].iter().map(|f| f.revents).collect();
        for (i, rev) in ready.iter().enumerate().rev() {
            if *rev != 0 {
                lp.service(i, *rev);
            }
        }
        if accepting && fds[0].revents & libc::POLLIN != 0 {
            lp.accept(&l);
        }
        lp.housekeeping();
        let us = t.elapsed().as_micros() as u64;
        lp.sh.counters.loop_micros_max.fetch_max(us, Ordering::Relaxed);
    }
}

impl Loop {
    fn accept(&mut self, l: &TcpListener) {
        let tune = self.sh.settings().tune.clone();
        self.accept_pause = None;
        let mut errors = 0;
        // At most ACCEPT_BATCH per turn, so a flood of connections cannot hold the loop away from the others.
        for _ in 0..ACCEPT_BATCH {
            if self.conns.len() >= tune.places {
                break;
            }
            let (s, peer) = match l.accept() {
                Ok(x) => x,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return,
                // Out of descriptors or memory: the pending connection stays queued, so pause instead of a busy loop
                // on its readiness.
                Err(e) if matches!(e.raw_os_error(), Some(libc::EMFILE | libc::ENFILE | libc::ENOBUFS | libc::ENOMEM)) => {
                    self.accept_pause = Some(Instant::now() + ACCEPT_PAUSE);
                    return;
                }
                // Anything else (an aborted connection, a pending network error, an interrupt) consumed its own
                // connection or nothing: retry, as accept(2) advises; a whole turn of errors (a denial that leaves the
                // connection queued) pauses too.
                Err(_) => {
                    errors += 1;
                    if errors == ACCEPT_BATCH {
                        self.accept_pause = Some(Instant::now() + ACCEPT_PAUSE);
                    }
                    continue;
                }
            };
            let ip = match peer.ip() {
                IpAddr::V6(v) => v.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(IpAddr::V6(v)),
                v => v,
            };
            self.groups.rotate();
            let k = self.groups.key(ip);
            let g = self.groups.entry(k, tune.group_burst);
            if g.conns >= tune.per_group {
                self.sh.counters.refused_group.fetch_add(1, Ordering::Relaxed);
                drop(s);
                continue;
            }
            if s.set_nonblocking(true).is_err() {
                continue;
            }
            g.conns += 1;
            let _ = s.set_nodelay(true);
            self.sh.counters.accepted_conns.fetch_add(1, Ordering::Relaxed);
            let now = Instant::now();
            let key = if self.groups.map.contains_key(&k) { k } else { 0 };
            self.conns.push(Conn {
                s,
                ip,
                group: (key, self.groups.generation),
                stage: Stage::Hello,
                rbuf: Vec::with_capacity(IN_FRAME_MAX + 4),
                wbuf: Vec::new(),
                wpos: 0,
                deadline: now + PRE_TICKET,
                accepted: now,
                config_slot: false,
            });
        }
        // Over the places: the excess waits in the kernel's backlog (not accepted, nothing read) until a place
        // frees, at most PLACE_HOLD later.
    }

    /// A bad frame: one token, charged once (close charges it for a connection holding a Challenge).
    fn bad_frame(&mut self, i: usize) {
        if !matches!(self.conns[i].stage, Stage::Challenged { .. }) {
            self.charge(i, 1.0);
        }
        self.close(i);
    }

    /// Closes a connection; a Challenge left unanswered costs its group one token (see the module doc).
    fn close(&mut self, i: usize) {
        if matches!(self.conns[i].stage, Stage::Challenged { .. }) {
            self.sh.counters.unanswered.fetch_add(1, Ordering::Relaxed);
            self.charge(i, 1.0);
        }
        self.drop_conn(i);
    }

    /// Closes a connection.
    fn drop_conn(&mut self, i: usize) {
        let c = self.conns.swap_remove(i);
        if c.config_slot {
            self.config_serving -= 1;
        }
        self.groups.release(c.group, c.config_slot);
        let _ = c.s.shutdown(std::net::Shutdown::Both);
    }

    /// Charges a failure to the connection's group: `tokens` of its bucket (down to −burst at most).
    fn charge(&mut self, i: usize, tokens: f64) {
        let (rate, burst) = (self.sh.settings().tune.group_rate, self.sh.settings().tune.group_burst);
        let k = self.conns[i].group;
        if k.1 == self.groups.generation {
            if let Some(g) = self.groups.map.get_mut(&k.0) {
                g.bucket.refill(rate, burst);
                g.bucket.tokens = (g.bucket.tokens - tokens).max(-(burst as f64));
            }
        }
    }

    fn send_then_close(&mut self, i: usize, frame: Vec<u8>) {
        let c = &mut self.conns[i];
        c.wbuf = frame;
        c.wpos = 0;
        c.stage = Stage::Closing;
        c.deadline = c.deadline.max(Instant::now() + Duration::from_millis(500)).min(c.accepted + PLACE_HOLD + Duration::from_millis(500));
        self.flush(i);
    }

    /// Writes what it can; Some(i) if the connection is still open.
    fn flush(&mut self, i: usize) -> bool {
        loop {
            let c = &mut self.conns[i];
            while c.wpos < c.wbuf.len() {
                match c.s.write(&c.wbuf[c.wpos..]) {
                    Ok(0) => {
                        self.close(i);
                        return false;
                    }
                    Ok(n) => c.wpos += n,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return true,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => {
                        self.close(i);
                        return false;
                    }
                }
            }
            // The frame is out.
            c.wbuf = Vec::new();
            c.wpos = 0;
            match &mut c.stage {
                Stage::Closing => {
                    self.close(i);
                    return false;
                }
                Stage::Config { frames } => match frames.pop_front() {
                    // One frame copy per connection at a time; the queue shares the cached frames.
                    Some(f) => {
                        c.wbuf = f.to_vec();
                    }
                    None => {
                        self.close(i);
                        return false;
                    }
                },
                _ => return true,
            }
        }
    }

    fn service(&mut self, i: usize, rev: i16) {
        if rev & (libc::POLLERR | libc::POLLNVAL) != 0 {
            self.close(i);
            return;
        }
        if self.conns[i].wpos < self.conns[i].wbuf.len() {
            if rev & (libc::POLLOUT | libc::POLLHUP) != 0 {
                self.flush(i);
            }
            return;
        }
        // Read what is there, never past one frame.
        let mut tmp = [0u8; IN_FRAME_MAX + 4];
        let c = &mut self.conns[i];
        let want = if c.rbuf.len() >= 4 {
            let len = u32::from_be_bytes(c.rbuf[..4].try_into().unwrap()) as usize;
            if len > IN_FRAME_MAX {
                self.sh.counters.frame_errors.fetch_add(1, Ordering::Relaxed);
                self.bad_frame(i);
                return;
            }
            4 + len - c.rbuf.len()
        } else {
            4 - c.rbuf.len()
        };
        match c.s.read(&mut tmp[..want.max(1)]) {
            Ok(0) => {
                self.close(i);
                return;
            }
            Ok(n) => c.rbuf.extend_from_slice(&tmp[..n]),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => return,
            Err(_) => {
                self.close(i);
                return;
            }
        }
        if c.rbuf.len() < 4 {
            return;
        }
        let len = u32::from_be_bytes(c.rbuf[..4].try_into().unwrap()) as usize;
        if len > IN_FRAME_MAX {
            self.sh.counters.frame_errors.fetch_add(1, Ordering::Relaxed);
            self.bad_frame(i);
            return;
        }
        if c.rbuf.len() < 4 + len {
            return;
        }
        let frame = std::mem::take(&mut c.rbuf);
        match &c.stage {
            Stage::Hello => self.on_hello(i, &frame),
            Stage::Challenged { .. } => self.on_answer(i, &frame),
            // Nothing more is read once the observer has answered.
            _ => self.close(i),
        }
    }

    fn on_hello(&mut self, i: usize, frame: &[u8]) {
        let (c_nonce, x, ticket) = match wire::decode(frame, &[wire::MSG_HELLO]) {
            Ok(Msg::Hello { c_nonce, x, ticket }) => (c_nonce, x, ticket),
            Err("version") => return self.send_then_close(i, result(wire::RESULT_UNSUPPORTED, 0, vec![])),
            _ => {
                self.sh.counters.frame_errors.fetch_add(1, Ordering::Relaxed);
                self.charge(i, 1.0);
                return self.close(i);
            }
        };
        // X must be one of S (a relay keeping X reaches another address; one rewriting X breaks the echo).
        if !self.s_set.contains(&x) {
            self.sh.counters.x_not_local.fetch_add(1, Ordering::Relaxed);
            self.charge(i, 1.0);
            return self.send_then_close(i, result(wire::RESULT_WRONG_ADDRESS, 0, vec![]));
        }
        let now = now_s();
        let sh = self.sh.clone();
        let s = sh.settings();
        let key = s.key.address().0 .0;
        let Some(view) = sh.view() else {
            sh.counters.retry.fetch_add(1, Ordering::Relaxed);
            return self.send_then_close(i, result(wire::RESULT_RETRY, 60, vec![]));
        };
        let (config_sequence, role) = match key_role(&view, &s.id, &key) {
            Ok(r) => (view.adopted.as_ref().map_or(0, |c| c.sequence), r),
            Err("key-revoked" | "entry-revoked") => {
                // Revoked: nothing is signed, nothing answered.
                sh.counters.revoked_closed.fetch_add(1, Ordering::Relaxed);
                return self.drop_conn(i);
            }
            Err(_) => {
                sh.counters.retry.fetch_add(1, Ordering::Relaxed);
                return self.send_then_close(i, result(wire::RESULT_RETRY, 60, vec![]));
            }
        };
        // The anchor: the newest canonical block, usable only while now + 2 s stays before notAfter.
        let snap = sh.snapshot();
        let not_after = snap.ts.saturating_add(wire::CHALLENGE_LIFETIME);
        if snap.height == 0 || now + wire::PRESENCE_DEADLINE > not_after || snap.ts > now + wire::CLOCK_TOLERANCE {
            sh.counters.retry.fetch_add(1, Ordering::Relaxed);
            return self.send_then_close(i, result(wire::RESULT_RETRY, 30, vec![]));
        }
        // The answered sNonces are bounded by the budget (SNONCES_MAX); a full table answers retry rather than forget
        // one before its notAfter.
        if !sh.room() || self.used.len() >= SNONCES_MAX {
            sh.counters.retry.fetch_add(1, Ordering::Relaxed);
            return self.send_then_close(i, result(wire::RESULT_RETRY, 60, vec![]));
        }
        // Whether a Presence could be attested now. If not (key on standby or outside its window, no eligible
        // database, batching off, the record table full), the Challenge still serves a configuration fetch, but the
        // ticket is not looked at: it is neither consumed nor given the reserved share, and the holder keeps it.
        let attest = role.0 == KeyRole::Active
            && view.adopted.as_ref().is_some_and(|c| may_attest(c, &role.1, now))
            && sh.batching()
            && self.records.len() < ELIGIBLE_MAX
            && geo_for(&sh, sh.min_release(&view).as_deref(), now).is_ok();
        // A ticket is checked here and consumed only if its Challenge is granted.
        let t = if ticket.is_empty() {
            None
        } else if !attest {
            sh.counters.tickets_deferred.fetch_add(1, Ordering::Relaxed);
            None
        } else {
            match self.tickets.check(&ticket, self.tickets.now()) {
                Some(t) => {
                    sh.counters.tickets_honoured.fetch_add(1, Ordering::Relaxed);
                    Some(t)
                }
                None => {
                    sh.counters.tickets_refused.fetch_add(1, Ordering::Relaxed);
                    None
                }
            }
        };
        // The challenge budget: the global bucket (its reserve for ticket holders), and the group's bucket for its
        // ticket holders or the others.
        let tune = &s.tune;
        self.global.refill(tune.challenge_rate, tune.challenge_burst);
        let reserve = tune.challenge_burst as f64 * TICKET_SHARE_PCT as f64 / 100.0;
        let g = self.conns[i].group;
        let ticketed = t.is_some();
        let group_ok = g.1 == self.groups.generation
            && self.groups.map.get_mut(&g.0).is_some_and(|g| {
                let b = if ticketed { &mut g.tickets } else { &mut g.bucket };
                b.refill(tune.group_rate, tune.group_burst);
                b.tokens >= 1.0
            });
        let ok = group_ok && if ticketed { self.global.tokens >= 1.0 } else { self.global.tokens - 1.0 >= reserve };
        if !ok {
            // Refused for budget: no charge (an honest group above its rate is still served at its rate).
            sh.counters.budget_refused.fetch_add(1, Ordering::Relaxed);
            let retry = 5 + (random::<1>().unwrap_or([0])[0] as u64 % 26);
            return self.send_then_close(i, result(wire::RESULT_RETRY, retry, vec![]));
        }
        let Some(s_nonce) = random::<32>() else {
            // The observer's own failure: retry, nothing charged.
            sh.counters.retry.fetch_add(1, Ordering::Relaxed);
            return self.send_then_close(i, result(wire::RESULT_RETRY, 30, vec![]));
        };
        if let Some((id, expiry, _)) = t {
            self.tickets.consume(id, expiry);
        }
        self.global.tokens -= 1.0;
        if let Some(g) = self.groups.map.get_mut(&g.0) {
            if ticketed {
                g.tickets.tokens -= 1.0;
            } else {
                g.bucket.tokens -= 1.0;
            }
        }
        let mut c = Challenge {
            chain_id: s.chain_id,
            genesis_hash: s.genesis_hash,
            observer_id: s.id.clone(),
            key,
            config_sequence,
            anchor_hash: snap.hash,
            anchor_time: snap.ts,
            not_after,
            c_nonce,
            x,
            s_nonce,
            sig: [0; 65],
        };
        c.sig = s.key.sign_hash(&B256::from(c.digest()));
        sh.counters.challenges.fetch_add(1, Ordering::Relaxed);
        let f = frame_of(&Msg::Challenge(Box::new(c.clone())));
        let conn = &mut self.conns[i];
        conn.stage = Stage::Challenged { c: Box::new(c), sent_at: now, sent: Instant::now(), ticket: t };
        conn.deadline = conn.accepted + PLACE_HOLD;
        conn.wbuf = f;
        conn.wpos = 0;
        self.flush(i);
    }

    fn on_answer(&mut self, i: usize, frame: &[u8]) {
        let msg = match wire::decode(frame, &[wire::MSG_PRESENCE, wire::MSG_GETCONFIG]) {
            Ok(m) => m,
            // An unsupported version after a Challenge (this observer just spoke version 1 to it): a bad frame.
            Err("version") => {
                self.charge(i, 1.0);
                return self.send_then_close(i, result(wire::RESULT_UNSUPPORTED, 0, vec![]));
            }
            Err(_) => {
                // A bad frame after the Challenge: one token (charged by close, as for an unanswered Challenge).
                self.sh.counters.frame_errors.fetch_add(1, Ordering::Relaxed);
                return self.close(i);
            }
        };
        let sh = self.sh.clone();
        let s = sh.settings();
        let key = s.key.address().0 .0;
        let now = now_s();
        let Stage::Challenged { c, sent_at, sent, ticket } = std::mem::replace(&mut self.conns[i].stage, Stage::Closing) else { return self.close(i) };
        let Some(view) = sh.view() else {
            let t = self.tickets.restore(ticket);
            return self.send_then_close(i, result(wire::RESULT_RETRY, 60, t));
        };
        let role = match key_role(&view, &s.id, &key) {
            Ok(r) => r,
            Err("key-revoked" | "entry-revoked") => {
                sh.counters.revoked_closed.fetch_add(1, Ordering::Relaxed);
                return self.drop_conn(i);
            }
            Err(_) => {
                let t = self.tickets.restore(ticket);
                return self.send_then_close(i, result(wire::RESULT_RETRY, 60, t));
            }
        };
        match msg {
            Msg::Presence { record, sig } => self.on_presence(i, &view, role, &c, (sent_at, sent), ticket, record, sig, now),
            Msg::GetConfig { from_root_set_hash: _, have_sequence } => {
                // A configuration fetch issues no ticket, so the one consumed at Hello is given back (GIVEBACKS_MAX per id): the
                // holder still has it.
                let _ = self.tickets.restore(ticket);
                let g = self.conns[i].group;
                // A connection of the previous hour's key is counted only globally.
                let group_configs = if g.1 == self.groups.generation { self.groups.map.get(&g.0).map_or(0, |x| x.configs) } else { 0 };
                if self.config_serving >= CONFIG_SERVING_MAX || group_configs >= CONFIG_PER_GROUP {
                    sh.counters.retry.fetch_add(1, Ordering::Relaxed);
                    return self.send_then_close(i, result(wire::RESULT_RETRY, 30, vec![]));
                }
                sh.counters.config_fetches.fetch_add(1, Ordering::Relaxed);
                self.notices.refresh(&sh, &view);
                let mut frames: VecDeque<Arc<Vec<u8>>> = VecDeque::new();
                if let Some((seq, f)) = &self.notices.config {
                    if *seq > have_sequence {
                        frames.push_back(f.clone());
                    }
                }
                for f in &self.notices.frames {
                    frames.push_back(f.clone());
                    sh.counters.notices_served.fetch_add(1, Ordering::Relaxed);
                }
                let counted = g.1 == self.groups.generation;
                if let Some(x) = self.groups.map.get_mut(&g.0).filter(|_| counted) {
                    x.configs += 1;
                }
                let conn = &mut self.conns[i];
                // Released per group only when it was counted there (Groups::release checks the generation too).
                conn.config_slot = true;
                self.config_serving += 1;
                conn.deadline = conn.accepted + CONFIG_HOLD;
                match frames.pop_front() {
                    None => self.close(i),
                    Some(first) => {
                        conn.wbuf = first.to_vec();
                        conn.wpos = 0;
                        conn.stage = Stage::Config { frames };
                        self.flush(i);
                    }
                }
            }
            _ => self.close(i),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn on_presence(
        &mut self,
        i: usize,
        view: &Arc<View>,
        role: (KeyRole, Observer),
        c: &Challenge,
        (sent_at, sent): (u64, Instant),
        ticket: Option<([u8; 16], u64, [u8; 16])>,
        record: [u8; 20],
        sig: [u8; 65],
        now: u64,
    ) {
        let sh = self.sh.clone();
        let s = sh.settings();
        let refuse = |me: &mut Loop, status: u64, tokens: f64| {
            sh.counters.presences_refused.fetch_add(1, Ordering::Relaxed);
            me.charge(i, tokens);
            me.send_then_close(i, result(status, 0, vec![]))
        };
        // A Presence only under the active key, an unexpired configuration and the entry's window.
        let cfg = view.adopted.as_ref();
        if role.0 != KeyRole::Active || !cfg.is_some_and(|cfg| may_attest(cfg, &role.1, now)) || c.config_sequence != cfg.map_or(0, |c| c.sequence) {
            // The observer's own standing changed: not the miner's failure (its ticket is given back).
            sh.counters.presences_refused.fetch_add(1, Ordering::Relaxed);
            let t = self.tickets.restore(ticket);
            return self.send_then_close(i, result(wire::RESULT_REFUSED, 0, t));
        }
        // The 2-second rule, on the monotonic clock from the Challenge's write (§8.11 `late`). The whole-second rule
        // of `observer_check_presence` then sees the monotonic elapsed time too (a wall-clock step changes neither).
        let elapsed = sent.elapsed();
        if elapsed > Duration::from_secs(wire::PRESENCE_DEADLINE) {
            sh.counters.late.fetch_add(1, Ordering::Relaxed);
            return refuse(self, wire::RESULT_REFUSED, 1.0);
        }
        let _ = sent_at;
        let sent_at = now.saturating_sub(elapsed.as_secs());
        let snap = sh.snapshot();
        let used = &self.used;
        match wire::observer_check_presence(c, &record, &sig, sent_at, now, &|n| used.contains_key(n), &|r| snap.eligible.contains(r)) {
            Ok(_) => {}
            // Not eligible at this node's head (it may lag a new bond, or the key is not bonded): one token.
            Err("not-eligible") => {
                sh.counters.not_eligible.fetch_add(1, Ordering::Relaxed);
                return refuse(self, wire::RESULT_NOT_ELIGIBLE, 1.0);
            }
            // `expired`: notAfter passed on the wall clock (an honest miner cannot cause it within 2 s): one token.
            Err("expired") => return refuse(self, wire::RESULT_REFUSED, 1.0),
            // Provably not the miner's: a bad signature, another record, a replayed sNonce.
            Err(_) => return refuse(self, wire::RESULT_REFUSED, FAIL_PENALTY),
        }
        // A ticket presented at Hello must be this record's.
        if ticket.as_ref().is_some_and(|t| !self.tickets.holder_is(&record, t)) {
            return refuse(self, wire::RESULT_REFUSED, FAIL_PENALTY);
        }
        self.used.insert(c.s_nonce, c.not_after);
        // One attestation per record per `record_gap` (monotonic): a record checking in again sooner gets retry, no
        // attestation and no ticket (the one it presented was consumed at Hello), so neither the attestation queue nor
        // the ticket table can be filled by one record. An honest miner checks in once per intervalSec, far apart.
        let gap = Duration::from_secs(s.tune.record_gap);
        if let Some(last) = self.records.get(&record) {
            let since = last.elapsed();
            if since < gap {
                sh.counters.record_gap.fetch_add(1, Ordering::Relaxed);
                return self.send_then_close(i, result(wire::RESULT_RETRY, (gap - since).as_secs() + 1, vec![]));
            }
        }
        if self.records.len() >= ELIGIBLE_MAX && !self.records.contains_key(&record) {
            sh.counters.retry.fetch_add(1, Ordering::Relaxed);
            let t = self.tickets.restore(ticket);
            return self.send_then_close(i, result(wire::RESULT_RETRY, 60, t));
        }
        // Batching off (the sequence state not established): nothing is attested; the miner fails over.
        if !sh.batching() {
            sh.counters.batching_off.fetch_add(1, Ordering::Relaxed);
            let t = self.tickets.restore(ticket);
            return self.send_then_close(i, result(wire::RESULT_RETRY, 60, t));
        }
        // The database must be eligible now (D6); else the miner fails over (its ticket given back).
        let min = sh.min_release(view);
        let db = match geo_for(&sh, min.as_deref(), now) {
            Ok(db) => db,
            Err(_) => {
                sh.counters.retry.fetch_add(1, Ordering::Relaxed);
                let t = self.tickets.restore(ticket);
                return self.send_then_close(i, result(wire::RESULT_RETRY, 60, t));
            }
        };
        // locate(), never lookup(): an address that is not public unicast is never looked up (not locatable).
        let source = s.tune.test_source.unwrap_or(self.conns[i].ip);
        let country = match db.locate(source) {
            Some(Some(cc)) => {
                sh.counters.located.fetch_add(1, Ordering::Relaxed);
                cc.to_vec()
            }
            _ => {
                sh.counters.not_locatable.fetch_add(1, Ordering::Relaxed);
                Vec::new()
            }
        };
        let mut db_release = [0u8; 7];
        db_release.copy_from_slice(&db.release().as_bytes()[..7]);
        let pushed = sh.push(Attestation {
            record,
            country,
            db_release,
            observed_at: now,
            config_sequence: c.config_sequence,
            key: c.key,
            anchor_hash: c.anchor_hash,
            anchor_time: c.anchor_time,
            not_after: c.not_after,
            c_nonce: c.c_nonce,
            x: c.x,
            s_nonce: c.s_nonce,
            miner_sig: sig,
        });
        // The queue is full (checked under the inbox lock): retry, no attestation, the ticket given back.
        if !pushed {
            sh.counters.retry.fetch_add(1, Ordering::Relaxed);
            let t = self.tickets.restore(ticket);
            return self.send_then_close(i, result(wire::RESULT_RETRY, 60, t));
        }
        sh.counters.presences_ok.fetch_add(1, Ordering::Relaxed);
        if !gap.is_zero() {
            self.records.insert(record, Instant::now());
        }
        // At most one ticket per record per ticket_gap, whatever its check-ins: within it (or with the issuance table
        // full) the Presence is still accepted, without a new ticket.
        let at = Instant::now();
        let t = if self.issued.allow(&record, at) { self.tickets.issue(&record, self.tickets.now()) } else { Vec::new() };
        if t.is_empty() {
            sh.counters.tickets_withheld.fetch_add(1, Ordering::Relaxed);
        } else {
            self.issued.note(record, at);
        }
        self.send_then_close(i, result(wire::RESULT_ACCEPTED, 0, t));
    }

    /// Deadlines, the hourly key, pruning, and revocation: a revoked key closes every connection at once.
    fn housekeeping(&mut self) {
        let now = Instant::now();
        let mut i = 0;
        while i < self.conns.len() {
            if now >= self.conns[i].deadline {
                if matches!(self.conns[i].stage, Stage::Hello) {
                    self.sh.counters.hello_timeouts.fetch_add(1, Ordering::Relaxed);
                    self.charge(i, 1.0);
                }
                self.close(i);
                continue;
            }
            i += 1;
        }
        if let Some(v) = self.sh.view() {
            if !std::sync::Weak::ptr_eq(&self.view_seen, &Arc::downgrade(&v)) {
                let key = self.sh.settings().key.address().0 .0;
                if matches!(key_role(&v, &self.sh.settings().id, &key), Err("key-revoked" | "entry-revoked")) {
                    let n = self.conns.len() as u64;
                    while !self.conns.is_empty() {
                        self.drop_conn(0);
                    }
                    self.sh.counters.revoked_closed.fetch_add(n, Ordering::Relaxed);
                }
                self.view_seen = Arc::downgrade(&v);
            }
        }
        if now.duration_since(self.last_prune) >= Duration::from_secs(1) {
            self.last_prune = now;
            let t = now_s();
            self.groups.rotate();
            let tune = &self.sh.settings().tune;
            self.groups.prune(tune.group_rate, tune.group_burst);
            self.used.retain(|_, na| *na >= t);
            let gap = Duration::from_secs(tune.record_gap);
            self.records.retain(|_, last| last.elapsed() < gap);
            let tn = self.tickets.now();
            self.tickets.prune(tn);
            self.issued.prune(now);
        }
    }
}

/// The ticket table at its full size (TICKET_IDS, TICKET_LIFETIME, TICKET_GAP), on simulated clocks: honest capacity
/// and adversarial exhaustion (owner decision 2026-12-05), and no unexpired id ever forgotten.
#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> (Tickets, Issued) {
        let ctx = TicketCtx { chain_id: 777_962, genesis_hash: [2; 32], id: "obs-1".into() };
        (
            Tickets { secret: [7; 32], ctx, consumed: HashMap::new(), cap: TICKET_IDS, clock: (1_900_000_000, Instant::now()) },
            Issued { last: HashMap::new(), gap: Duration::from_secs(TICKET_GAP), cap: ELIGIBLE_MAX },
        )
    }
    fn rec(i: usize) -> [u8; 20] {
        let mut r = [0u8; 20];
        r[..8].copy_from_slice(&(i as u64 + 1).to_be_bytes());
        r
    }

    #[derive(Debug, Default)]
    struct Run {
        /// Unexpired consumed ids, at most (after the first TICKET_LIFETIME).
        peak: usize,
        honoured: u64,
        /// Tickets not honoured because the table was full.
        full: u64,
        /// Accepted check-ins answered without a new ticket (TICKET_GAP).
        withheld: u64,
        checkins: u64,
    }

    /// `events`: (second, record) check-ins, each one accepted (eligible, within its record gap rules); the miner keeps
    /// its stored ticket when a Result carries none (the B6 rule), and presents it at its next Hello.
    fn run(mut events: Vec<(u64, usize)>, records: usize) -> Run {
        events.sort();
        let (mut tk, mut is) = table();
        let (t0, i0) = (1_900_000_000u64, Instant::now());
        let mut held: Vec<Vec<u8>> = vec![Vec::new(); records];
        let mut r = Run::default();
        let mut last_prune = 0;
        for (sec, who) in events {
            let now = t0 + sec;
            let at = i0 + Duration::from_secs(sec);
            if sec > last_prune {
                last_prune = sec;
                let unexpired = tk.consumed.values().filter(|e| e.expiry > now).count();
                tk.prune(now);
                assert_eq!(tk.consumed.values().filter(|e| e.expiry > now).count(), unexpired, "an unexpired id was forgotten");
            }
            r.checkins += 1;
            if !held[who].is_empty() {
                // Refused for a full table: a ticket that would otherwise be honoured (not a consumed one).
                let full = tk.consumed.len() >= tk.cap && wire::ticket_parts(&held[who]).is_some_and(|p| !tk.consumed.contains_key(&p.0) && p.1 > now);
                match tk.check(&held[who], now) {
                    Some((id, expiry, mac_b)) => {
                        assert!(tk.holder_is(&rec(who), &(id, expiry, mac_b)));
                        tk.consume(id, expiry);
                        r.honoured += 1;
                    }
                    None if full => r.full += 1,
                    None => {}
                }
            }
            if is.allow(&rec(who), at) {
                held[who] = tk.issue(&rec(who), now);
                is.note(rec(who), at);
            } else {
                r.withheld += 1;
            }
            if sec >= TICKET_LIFETIME {
                r.peak = r.peak.max(tk.consumed.values().filter(|e| e.expiry > now).count());
            }
        }
        r
    }

    /// A deterministic generator (the simulation must not depend on the OS generator).
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self, n: u64) -> u64 {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) % n
        }
    }

    /// Honest miners at intervalSec ± jitterSec (§8.3 policy bounds 300–3600 s, jitter at most a quarter), each from a
    /// random phase, for 4 h: unexpired ids per miner, and so the miners one observer's table holds with every
    /// ticket honoured.
    fn honest(n: usize, interval: u64, jitter: u64) -> (Run, f64, usize) {
        let mut g = Lcg(interval * 31 + jitter);
        let mut events = Vec::new();
        for m in 0..n {
            let mut t = g.next(interval);
            while t < 4 * 3600 {
                events.push((t, m));
                t += interval - jitter + g.next(2 * jitter + 1);
            }
        }
        let r = run(events, n);
        let per = r.peak as f64 / n as f64;
        (r, per, (TICKET_IDS as f64 / per) as usize)
    }

    #[test]
    fn honest_capacity_of_the_ticket_table() {
        for (interval, jitter) in [(300, 75), (600, 120), (1800, 450), (3600, 900)] {
            let (r, per, cap) = honest(1_000, interval, jitter);
            eprintln!(
                "B5 TICKETS honest: intervalSec {interval} jitterSec {jitter}: {:.2} unexpired ids per miner at most; one observer's table holds {cap} such miners with every ticket honoured; {} check-ins, {} honoured, {} without a new ticket (TICKET_GAP)",
                per, r.checkins, r.honoured, r.withheld
            );
            assert_eq!(r.full, 0);
            assert!(per <= (TICKET_LIFETIME / TICKET_GAP) as f64, "{per}");
            if interval >= 600 {
                assert_eq!(r.withheld, 0, "a miner at intervalSec >= 600 gets a ticket at every check-in");
            }
        }
        // The default policy (600 ± 120): about 11 ids per miner, so about 2,900 miners per observer.
        let (_, _, cap) = honest(1_000, 600, 120);
        assert!(cap >= 2_500, "{cap}");
    }

    #[test]
    fn adversarial_exhaustion_of_the_ticket_table() {
        // A record is issued at most one ticket per TICKET_GAP and each expires after TICKET_LIFETIME, so it holds at
        // most 24 unexpired ids: filling 32,768 takes at least 1,366 eligible (bonded) records, each checking in at
        // every issuance and again RECORD_GAP later (the earliest its record gap allows) to consume the new ticket.
        let attack = |records: usize, until: u64| -> Run {
            let mut events = Vec::new();
            for m in 0..records {
                let mut t = (m as u64) % TICKET_GAP;
                while t < until {
                    events.push((t, m));
                    // Faster check-ins (every RECORD_GAP) add no id: the extra ones get no ticket.
                    events.push((t + RECORD_GAP, m));
                    t += TICKET_GAP;
                }
            }
            run(events, records)
        };
        let below = attack(1_350, 3 * 3600);
        eprintln!("B5 TICKETS adversary: 1,350 records, each checking in at every issuance and 60 s later, for 3 h: at most {} unexpired ids of {TICKET_IDS}; {} not honoured for a full table", below.peak, below.full);
        assert_eq!(below.full, 0, "{below:?}");
        assert!(below.peak <= 1_350 * 24);
        let above = attack(1_380, 3 * 3600);
        eprintln!("B5 TICKETS adversary: 1,380 records the same way: the table fills ({} unexpired at most); {} tickets not honoured (their holders served as ones without a ticket)", above.peak, above.full);
        assert!(above.full > 0, "{above:?}");
        assert!(above.peak <= TICKET_IDS);
    }

    #[test]
    fn a_full_table_drains_by_expiry_and_honours_again() {
        let (mut tk, _) = table();
        let now = 1_900_000_000u64;
        // Fill the table with ids that expire over the next two hours.
        for k in 0..TICKET_IDS {
            let t = tk.issue(&rec(k), now - (k as u64 % TICKET_LIFETIME));
            let (id, expiry, _) = tk.check(&t, now).unwrap();
            tk.consume(id, expiry);
        }
        let fresh = tk.issue(&rec(0), now);
        assert!(tk.check(&fresh, now).is_none(), "full: not honoured");
        // Replay of a consumed id is refused whatever the table's state.
        let old = tk.issue(&rec(1), now);
        let (id, expiry, _, _) = wire::ticket_parts(&old).unwrap();
        tk.consumed.insert(id, Spent { expiry, givebacks: 0, out: true });
        // Pruning before anything expired forgets nothing.
        let n = tk.consumed.len();
        tk.prune(now);
        assert_eq!(tk.consumed.len(), n);
        assert!(tk.check(&old, now).is_none());
        // Half the lifetime later about half the ids have expired: pruned, and a new ticket is honoured again.
        let later = now + TICKET_LIFETIME / 2;
        tk.prune(later);
        assert!(tk.consumed.len() < TICKET_IDS);
        assert!(tk.consumed.values().all(|e| e.expiry > later));
        let t = tk.issue(&rec(5), later);
        assert!(tk.check(&t, later).is_some());
        assert!(tk.check(&old, later).is_none(), "the consumed id is still remembered until its expiry");
    }

    /// A ticket is given back at most GIVEBACKS_MAX times (owner decision 2026-12-05 item 3): a holder looping Hello
    /// + GetConfig, or meeting the observer's own refusals again and again, claims the reserved share at most three
    /// times per ticket.
    #[test]
    fn a_ticket_is_given_back_a_bounded_number_of_times() {
        let (mut tk, _) = table();
        let now = 1_900_000_000u64;
        let t = tk.issue(&rec(1), now);
        let mut honoured = 0;
        let mut given_back = 0;
        for _ in 0..10 {
            // Hello: honoured and consumed when its Challenge is granted; then GetConfig gives it back.
            let Some((id, expiry, mac_b)) = tk.check(&t, now) else { break };
            honoured += 1;
            tk.consume(id, expiry);
            let back = tk.restore(Some((id, expiry, mac_b)));
            if !back.is_empty() {
                assert_eq!(back, t, "the same bytes, nothing minted");
                given_back += 1;
            }
        }
        assert_eq!((honoured, given_back), (GIVEBACKS_MAX as usize + 1, GIVEBACKS_MAX as usize));
        // The id stays remembered (in use) until its expiry, then is pruned like any other.
        let (id, ..) = wire::ticket_parts(&t).unwrap();
        assert!(tk.consumed[&id].out);
        // A ticket given back is honoured even with the table full (it already holds its entry); a new one is not.
        let u = tk.issue(&rec(2), now);
        let (uid, ue, ub) = tk.check(&u, now).unwrap();
        tk.consume(uid, ue);
        tk.restore(Some((uid, ue, ub)));
        tk.cap = tk.consumed.len();
        assert!(tk.check(&u, now).is_some());
        assert!(tk.check(&tk.issue(&rec(3), now), now).is_none());
        // The clock: a later process-monotonic second, never a step back.
        assert!(tk.now() >= tk.clock.0);
    }

    #[test]
    fn issuance_gap_is_per_record_and_bounded() {
        let mut is = Issued { last: HashMap::new(), gap: Duration::from_secs(TICKET_GAP), cap: 2 };
        let t0 = Instant::now();
        assert!(is.allow(&rec(1), t0));
        is.note(rec(1), t0);
        assert!(!is.allow(&rec(1), t0 + Duration::from_secs(TICKET_GAP - 1)));
        assert!(is.allow(&rec(1), t0 + Duration::from_secs(TICKET_GAP)));
        assert!(is.allow(&rec(2), t0), "another record has its own gap");
        is.note(rec(2), t0);
        assert!(!is.allow(&rec(3), t0), "a full table issues no ticket to a new record rather than forget one");
        is.prune(t0 + Duration::from_secs(TICKET_GAP));
        assert!(is.last.is_empty());
        assert!(is.allow(&rec(3), t0 + Duration::from_secs(TICKET_GAP)));
    }
}
