//! The test-port reservation (tests/support/ports.rs; 2026-12-13, Public Testnet Compatibility and Operations job
//! 151124850831: "rpc bind 127.0.0.1:39413: Address already in use"). A port probed with bind 127.0.0.1:0 and
//! released lies in the kernel's ephemeral range, from which every outbound connection's source port is drawn, so a
//! concurrent test's connection could take it before the node bound it (reproduced: the failing test under a load of
//! live outbound loopback connections). A reserved port lies below that range and is handed out once per process.
#[path = "support/ports.rs"]
mod ports;
use std::collections::HashSet;
use std::net::{TcpListener, TcpStream};

/// Reservations from many threads at once (as the suites' parallel tests make them) are distinct, inside the window
/// right below the ephemeral range, and free.
#[test]
fn reserved_ports_are_distinct_free_and_below_the_ephemeral_range() {
    let (start, end) = ports::window().expect("a window below the ephemeral range");
    assert_eq!(end, ports::ephemeral().0, "the window ends where the ephemeral range starts");
    let all: Vec<u16> = (0..16).map(|_| std::thread::spawn(|| (0..32).map(|_| ports::reserve()).collect::<Vec<u16>>())).collect::<Vec<_>>()
        .into_iter().flat_map(|t| t.join().unwrap()).collect();
    let set: HashSet<u16> = all.iter().copied().collect();
    assert_eq!(set.len(), all.len(), "no port is handed out twice");
    assert!(all.iter().all(|p| (start..end).contains(p)), "every port in {start}..{end}");
    for p in &all {
        TcpListener::bind(("127.0.0.1", *p)).unwrap_or_else(|e| panic!("reserved port {p} binds: {e}"));
    }
}

/// While many outbound loopback connections are alive (each holding an ephemeral source port), none of them holds a
/// reserved port, and every reserved port can still be bound: the race the probe-and-release pattern lost cannot
/// happen to a reserved port.
#[test]
fn no_outbound_connection_takes_a_reserved_port() {
    let reserved: Vec<u16> = (0..64).map(|_| ports::reserve()).collect();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let to = server.local_addr().unwrap();
    let accepted = std::thread::spawn(move || (0..1500).map(|_| server.accept().unwrap().0).collect::<Vec<_>>());
    let held: Vec<TcpStream> = (0..1500).map(|_| TcpStream::connect(to).unwrap()).collect();
    let low = ports::ephemeral().0;
    let sources: HashSet<u16> = held.iter().map(|s| s.local_addr().unwrap().port()).collect();
    assert!(sources.iter().all(|p| *p >= low), "positive control: every source port is in the ephemeral range (from {low})");
    assert!(reserved.iter().all(|p| !sources.contains(p)), "no connection holds a reserved port");
    for p in &reserved {
        TcpListener::bind(("127.0.0.1", *p)).unwrap_or_else(|e| panic!("reserved port {p} binds while 1500 connections are alive: {e}"));
    }
    drop(held);
    drop(accepted.join().unwrap());
}
