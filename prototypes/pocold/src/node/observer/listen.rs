//! The check-in listener (Unix): one `poll` loop over non-blocking sockets (VA-SPEC §8.10, §8.11; B5).
//!
//! Admission, in order: a place (at most `Tune::places`), a place of the source group (at most `Tune::per_group`;
//! groups are IPv4 /16 and IPv6 /32, kept only as an 8-byte keyed hash under a key replaced every hour), a Hello
//! within PRE_TICKET, and a challenge from the budget: the global bucket (CHALLENGE_RATE, CHALLENGE_BURST) of which
//! TICKET_SHARE_PCT is reserved for ticket holders, and, without a ticket, the group's bucket (GROUP_RATE,
//! GROUP_BURST). Failures are charged to the source group, never to a record. The peer's address lives only in the
//! connection (for the group hash and `locate`) and is dropped with it: it is never logged, stored or answered.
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
    Challenged { c: Box<Challenge>, sent_at: u64, ticket: Option<([u8; 16], u64, [u8; 16])> },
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
    bucket: Bucket,
}

/// Source groups under an hourly key.
struct Groups {
    secret: [u8; 32],
    hour: u64,
    generation: u64,
    map: HashMap<u64, Group>,
}

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    // A failure of the OS generator leaves zeros only in a hash key or a nonce; a check-in then fails closed at
    // the miner (a repeated sNonce is refused by the aggregator as duplicate). It is reported by the start check.
    let _ = getrandom::getrandom(&mut b);
    b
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
    fn new() -> Groups {
        Groups { secret: random(), hour: now_s() / 3600, generation: 1, map: HashMap::new() }
    }
    /// A new key every hour: the table starts over (connections of the old hour are no longer counted).
    fn rotate(&mut self) {
        let hour = now_s() / 3600;
        if hour != self.hour {
            self.secret = random();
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
        self.map.entry(k).or_insert_with(|| Group { conns: 0, bucket: Bucket::full(burst) })
    }
    fn release(&mut self, (k, generation): (u64, u64)) {
        if generation == self.generation {
            if let Some(g) = self.map.get_mut(&k) {
                g.conns = g.conns.saturating_sub(1);
            }
        }
    }
    /// Idle groups with a full bucket carry nothing and go.
    fn prune(&mut self, rate: u64, burst: u64) {
        self.map.retain(|_, g| {
            g.bucket.refill(rate, burst);
            g.conns > 0 || g.bucket.tokens < burst as f64
        });
    }
}

/// Tickets (§8.11, the recommended format): a secret made at start (so a restart lapses every ticket: their holders
/// are admitted as new miners), ids consumed at Hello and remembered until their expiry.
struct Tickets {
    secret: [u8; 32],
    consumed: HashMap<[u8; 16], u64>,
    cap: usize,
}

impl Tickets {
    fn issue(&self, sh: &Shared, record: &[u8; 20], now: u64) -> Vec<u8> {
        let s = sh.settings();
        let id: [u8; 16] = random();
        let expiry = now + TICKET_LIFETIME;
        let (a, b) = wire::ticket_macs(&self.secret, s.chain_id, &s.genesis_hash, &s.id, record, &id, expiry);
        [&id[..], &expiry.to_be_bytes(), &a, &b].concat()
    }
    /// macA, the expiry and a fresh id: Some((id, expiry, macB)) and the id is consumed; None otherwise (the holder
    /// is then admitted as one without a ticket). A full id table honours no new ticket rather than forget one.
    fn check(&mut self, sh: &Shared, t: &[u8], now: u64) -> Option<([u8; 16], u64, [u8; 16])> {
        let s = sh.settings();
        let (id, expiry, mac_a, mac_b) = wire::ticket_parts(t)?;
        if expiry <= now || expiry > now + TICKET_LIFETIME || self.consumed.contains_key(&id) {
            return None;
        }
        let (want_a, _) = wire::ticket_macs(&self.secret, s.chain_id, &s.genesis_hash, &s.id, &[0; 20], &id, expiry);
        if !wire::same(&want_a, &mac_a) {
            return None;
        }
        if self.consumed.len() >= self.cap {
            self.consumed.retain(|_, e| *e > now);
            if self.consumed.len() >= self.cap {
                return None;
            }
        }
        self.consumed.insert(id, expiry);
        Some((id, expiry, mac_b))
    }
}

struct Loop {
    sh: Arc<Shared>,
    s_set: Vec<[u8; 18]>,
    conns: Vec<Conn>,
    groups: Groups,
    global: Bucket,
    tickets: Tickets,
    /// Answered sNonces until their Challenge's notAfter.
    used: HashMap<[u8; 32], u64>,
    notices: NoticeCache,
    config_serving: usize,
    view_seen: usize,
    last_prune: Instant,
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
    let mut lp = Loop {
        s_set: s_set(&sh.settings().public),
        conns: Vec::with_capacity(tune.places),
        groups: Groups::new(),
        global: Bucket::full(tune.challenge_burst),
        tickets: Tickets { secret: random(), consumed: HashMap::new(), cap: tune.ticket_ids },
        used: HashMap::new(),
        notices: NoticeCache::new(),
        config_serving: 0,
        view_seen: 0,
        last_prune: Instant::now(),
        sh,
    };
    let mut fds: Vec<libc::pollfd> = Vec::with_capacity(tune.places + 1);
    while !lp.sh.stopping() {
        fds.clear();
        let accepting = lp.conns.len() < tune.places;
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
        while self.conns.len() < tune.places {
            let (s, peer) = match l.accept() {
                Ok(x) => x,
                Err(_) => return,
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

    fn close(&mut self, i: usize) {
        let c = self.conns.swap_remove(i);
        if c.config_slot {
            self.config_serving -= 1;
        }
        self.groups.release(c.group);
        let _ = c.s.shutdown(std::net::Shutdown::Both);
    }

    /// Charges a failure to the connection's group: one token of its bucket.
    fn charge(&mut self, i: usize) {
        let (rate, burst) = (self.sh.settings().tune.group_rate, self.sh.settings().tune.group_burst);
        let k = self.conns[i].group;
        if k.1 == self.groups.generation {
            if let Some(g) = self.groups.map.get_mut(&k.0) {
                g.bucket.refill(rate, burst);
                g.bucket.tokens = (g.bucket.tokens - 1.0).max(-(burst as f64));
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
                self.charge(i);
                self.close(i);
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
            self.charge(i);
            self.close(i);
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
                self.charge(i);
                return self.close(i);
            }
        };
        // X must be one of S (a relay keeping X reaches another address; one rewriting X breaks the echo).
        if !self.s_set.contains(&x) {
            self.sh.counters.x_not_local.fetch_add(1, Ordering::Relaxed);
            self.charge(i);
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
        let config_sequence = match key_role(&view, &s.id, &key) {
            Ok(_) => view.adopted.as_ref().map_or(0, |c| c.sequence),
            Err("key-revoked" | "entry-revoked") => {
                // Revoked: nothing is signed, nothing answered.
                sh.counters.revoked_closed.fetch_add(1, Ordering::Relaxed);
                return self.close(i);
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
        // The answered sNonces are bounded by the budget; a full table (unreachable under it) answers retry rather
        // than forget one before its notAfter.
        if !sh.room() || self.used.len() >= SNONCES_MAX {
            sh.counters.retry.fetch_add(1, Ordering::Relaxed);
            return self.send_then_close(i, result(wire::RESULT_RETRY, 60, vec![]));
        }
        // A ticket is consumed here, honoured or not.
        let t = if ticket.is_empty() {
            None
        } else {
            match self.tickets.check(&sh, &ticket, now) {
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
        // The challenge budget.
        let tune = &s.tune;
        self.global.refill(tune.challenge_rate, tune.challenge_burst);
        let reserve = tune.challenge_burst as f64 * TICKET_SHARE_PCT as f64 / 100.0;
        let ok = if t.is_some() {
            self.global.tokens >= 1.0
        } else {
            let g = self.conns[i].group;
            let group_ok = g.1 == self.groups.generation
                && self.groups.map.get_mut(&g.0).is_some_and(|g| {
                    g.bucket.refill(tune.group_rate, tune.group_burst);
                    g.bucket.tokens >= 1.0
                });
            group_ok && self.global.tokens - 1.0 >= reserve
        };
        if !ok {
            sh.counters.budget_refused.fetch_add(1, Ordering::Relaxed);
            let retry = 5 + (random::<1>()[0] as u64 % 26);
            return self.send_then_close(i, result(wire::RESULT_RETRY, retry, vec![]));
        }
        self.global.tokens -= 1.0;
        if t.is_none() {
            let g = self.conns[i].group;
            if let Some(g) = self.groups.map.get_mut(&g.0) {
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
            s_nonce: random(),
            sig: [0; 65],
        };
        c.sig = s.key.sign_hash(&B256::from(c.digest()));
        sh.counters.challenges.fetch_add(1, Ordering::Relaxed);
        let f = frame_of(&Msg::Challenge(Box::new(c.clone())));
        let conn = &mut self.conns[i];
        conn.stage = Stage::Challenged { c: Box::new(c), sent_at: now, ticket: t };
        conn.deadline = conn.accepted + PLACE_HOLD;
        conn.wbuf = f;
        conn.wpos = 0;
        self.flush(i);
    }

    fn on_answer(&mut self, i: usize, frame: &[u8]) {
        let msg = match wire::decode(frame, &[wire::MSG_PRESENCE, wire::MSG_GETCONFIG]) {
            Ok(m) => m,
            Err("version") => return self.send_then_close(i, result(wire::RESULT_UNSUPPORTED, 0, vec![])),
            Err(_) => {
                self.sh.counters.frame_errors.fetch_add(1, Ordering::Relaxed);
                self.charge(i);
                return self.close(i);
            }
        };
        let sh = self.sh.clone();
        let s = sh.settings();
        let key = s.key.address().0 .0;
        let now = now_s();
        let Some(view) = sh.view() else { return self.send_then_close(i, result(wire::RESULT_RETRY, 60, vec![])) };
        let role = match key_role(&view, &s.id, &key) {
            Ok(r) => r,
            Err("key-revoked" | "entry-revoked") => {
                sh.counters.revoked_closed.fetch_add(1, Ordering::Relaxed);
                return self.close(i);
            }
            Err(_) => return self.send_then_close(i, result(wire::RESULT_RETRY, 60, vec![])),
        };
        let Stage::Challenged { c, sent_at, ticket } = std::mem::replace(&mut self.conns[i].stage, Stage::Closing) else { return self.close(i) };
        match msg {
            Msg::Presence { record, sig } => self.on_presence(i, &view, role, &c, sent_at, ticket, record, sig, now),
            Msg::GetConfig { from_root_set_hash: _, have_sequence } => {
                if self.config_serving >= CONFIG_SERVING_MAX {
                    sh.counters.retry.fetch_add(1, Ordering::Relaxed);
                    return self.send_then_close(i, result(wire::RESULT_RETRY, 30, vec![]));
                }
                sh.counters.config_fetches.fetch_add(1, Ordering::Relaxed);
                let mut frames: VecDeque<Arc<Vec<u8>>> = VecDeque::new();
                if let (Some(doc), Some(cfg)) = (view.document.as_ref(), view.adopted.as_ref()) {
                    if cfg.sequence > have_sequence {
                        frames.push_back(Arc::new(frame_of(&Msg::Config { kind: 1, document: doc.to_vec() })));
                    }
                }
                self.notices.refresh(&sh, &view);
                for d in &self.notices.docs {
                    frames.push_back(Arc::new(frame_of(&Msg::Config { kind: 2, document: d.to_vec() })));
                    sh.counters.notices_served.fetch_add(1, Ordering::Relaxed);
                }
                let conn = &mut self.conns[i];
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
        sent_at: u64,
        ticket: Option<([u8; 16], u64, [u8; 16])>,
        record: [u8; 20],
        sig: [u8; 65],
        now: u64,
    ) {
        let sh = self.sh.clone();
        let s = sh.settings();
        let refuse = |me: &mut Loop, status: u64| {
            sh.counters.presences_refused.fetch_add(1, Ordering::Relaxed);
            me.charge(i);
            me.send_then_close(i, result(status, 0, vec![]))
        };
        // A Presence only under the active key, an unexpired configuration and the entry's window.
        let cfg = view.adopted.as_ref();
        if role.0 != KeyRole::Active || !cfg.is_some_and(|cfg| may_attest(cfg, &role.1, now)) || c.config_sequence != cfg.map_or(0, |c| c.sequence) {
            return refuse(self, wire::RESULT_REFUSED);
        }
        let snap = sh.snapshot();
        let used = &self.used;
        match wire::observer_check_presence(c, &record, &sig, sent_at, now, &|n| used.contains_key(n), &|r| snap.eligible.contains(r)) {
            Ok(_) => {}
            Err("not-eligible") => {
                sh.counters.not_eligible.fetch_add(1, Ordering::Relaxed);
                return refuse(self, wire::RESULT_NOT_ELIGIBLE);
            }
            Err(_) => return refuse(self, wire::RESULT_REFUSED),
        }
        // A ticket presented at Hello must be this record's.
        if let Some((id, expiry, mac_b)) = ticket {
            let (_, want_b) = wire::ticket_macs(&self.tickets.secret, s.chain_id, &s.genesis_hash, &s.id, &record, &id, expiry);
            if !wire::same(&want_b, &mac_b) {
                return refuse(self, wire::RESULT_REFUSED);
            }
        }
        self.used.insert(c.s_nonce, c.not_after);
        // The database must be eligible now (D6); else the miner fails over.
        let min = sh.min_release(view);
        let db = match geo_for(&sh, min.as_deref(), now) {
            Ok(db) => db,
            Err(_) => {
                sh.counters.retry.fetch_add(1, Ordering::Relaxed);
                return self.send_then_close(i, result(wire::RESULT_RETRY, 60, vec![]));
            }
        };
        if !sh.room() {
            sh.counters.retry.fetch_add(1, Ordering::Relaxed);
            return self.send_then_close(i, result(wire::RESULT_RETRY, 60, vec![]));
        }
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
        sh.push(Attestation {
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
        sh.counters.presences_ok.fetch_add(1, Ordering::Relaxed);
        let t = self.tickets.issue(&sh, &record, now);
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
                    self.charge(i);
                }
                self.close(i);
                continue;
            }
            i += 1;
        }
        if let Some(v) = self.sh.view() {
            let p = Arc::as_ptr(&v) as usize;
            if p != self.view_seen {
                self.view_seen = p;
                let key = self.sh.settings().key.address().0 .0;
                if matches!(key_role(&v, &self.sh.settings().id, &key), Err("key-revoked" | "entry-revoked")) {
                    let n = self.conns.len() as u64;
                    while !self.conns.is_empty() {
                        self.close(0);
                    }
                    self.sh.counters.revoked_closed.fetch_add(n, Ordering::Relaxed);
                }
            }
        }
        if now.duration_since(self.last_prune) >= Duration::from_secs(1) {
            self.last_prune = now;
            let t = now_s();
            self.groups.rotate();
            let tune = &self.sh.settings().tune;
            self.groups.prune(tune.group_rate, tune.group_burst);
            self.used.retain(|_, na| *na >= t);
            if self.tickets.consumed.len() * 2 > self.tickets.cap {
                self.tickets.consumed.retain(|_, e| *e > t);
            }
        }
    }
}
