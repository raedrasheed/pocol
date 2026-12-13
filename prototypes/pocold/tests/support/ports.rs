//! Loopback ports for the servers a test starts later (a node's P2P listener or RPC port, a pocold process's --rpc),
//! reserved where no outbound connection can take them (2026-12-13, CI job 151124850831).
//!
//! The pattern this replaces asked the kernel for a free port (bind 127.0.0.1:0), dropped that listener and passed
//! the number on: the port came from the kernel's ephemeral range, the same range every outbound connection's
//! source port is drawn from, so between the drop and the node's own bind any connection of a concurrent test (the
//! suites run their tests in parallel, each with nodes dialling peers) could take it: "rpc bind 127.0.0.1:39413:
//! Address already in use" (consensus.rs, a_sync_session_refetches_an_evicted_branch_and_serves_it). Holding the
//! listener until just before the bind narrows that window without closing it.
//!
//! Here a port comes from the SPAN ports right below the ephemeral range (Linux: ip_local_port_range; elsewhere the
//! usual 32768), which the kernel never gives an outbound connection, and is handed out once per process (an atomic
//! index, from a per-process offset): no connection and no other reservation of this process can take it between the
//! reservation and the server's bind. Each candidate is checked with a bind probe (a server outside the test that
//! holds it is skipped); the search is bounded to one pass over the window. Test harness only: no production code.
#![allow(dead_code)]
use std::net::{SocketAddr, TcpListener};
use std::sync::atomic::{AtomicUsize, Ordering};

/// How many ports below the ephemeral range are used.
pub const SPAN: u16 = 8192;
/// The lowest port ever used (below it lie registered service ports more likely to be in use).
const FLOOR: u16 = 10_000;

/// The kernel's ephemeral range (first, last): Linux reads it; elsewhere the common 32768..=60999.
pub fn ephemeral() -> (u16, u16) {
    std::fs::read_to_string("/proc/sys/net/ipv4/ip_local_port_range")
        .ok()
        .and_then(|s| {
            let mut it = s.split_whitespace().map(|x| x.parse::<u16>().ok());
            Some((it.next()??, it.next()??))
        })
        .unwrap_or((32768, 60999))
}

/// The reservation window [start, end): the SPAN ports right below the ephemeral range. None when that range starts
/// too low to leave one above FLOOR (a host configured so; then `reserve` panics rather than reserve inside it).
pub fn window() -> Option<(u16, u16)> {
    let low = ephemeral().0;
    (low >= FLOOR + SPAN).then(|| (low - SPAN, low))
}

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// A loopback port for a server the test starts later: below the ephemeral range, never handed out twice by this
/// process, and free when returned (a bind probe). Bounded: at most one pass over the window.
pub fn reserve() -> u16 {
    let (start, end) = window().unwrap_or_else(|| panic!("the ephemeral range starts at {}: no test port window below it", ephemeral().0));
    let span = (end - start) as usize;
    let offset = (std::process::id() as usize).wrapping_mul(2_654_435_761) % span;
    for _ in 0..span {
        let i = NEXT.fetch_add(1, Ordering::Relaxed);
        if i >= span {
            break;
        }
        let p = start + ((offset + i) % span) as u16;
        if TcpListener::bind(("127.0.0.1", p)).is_ok() {
            return p;
        }
    }
    panic!("no free test port left in {start}..{end}");
}

/// `reserve` as a loopback address.
pub fn reserve_addr() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], reserve()))
}

/// A listener on a reserved port, for the tests that hold a port until the node binds it (dropped just before):
/// once dropped, its port is still outside the ephemeral range.
pub fn listener() -> TcpListener {
    for _ in 0..64 {
        if let Ok(l) = TcpListener::bind(("127.0.0.1", reserve())) {
            return l;
        }
    }
    panic!("no reserved port could be bound");
}
