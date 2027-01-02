# VA-spec v1 — PoCol peer validation and synchronization (experimental TCP transport)

Status: specification for LP6 written before/with the peer code in
`prototypes/pocold/src/net.rs` and `node.rs`; reviewed against consensus.md
§4, §8 (envelope classes D129–D140), §9 (D133) and §10 (D118). An experimental
TCP transport (devnets and testnets, loopback or remote peers); it is not the
production P2P design of network.md (libp2p, Noise, gossipsub).

## 1. Transport and framing
- TCP on the operator-selected listener: a loopback bind stays local; a private or public bind accepts remote
  peers, each of which must pass the Hello identity check (§2). Outbound connections go to the configured peers
  (one dialer each, backing off to 30 s after failures; seeds among them follow §1a.8) and, with automatic
  outbound (§1a.7; on by default), to addresses from the book.
- Inbound limits (local policy, `net::Limits`): at most `peers_max` established connections (their
  first eligible Hello accepted, §1b; default 32, `--peers-max N` or `POCOL_PEERS_MAX`, 1..128; seeds
  run at the default) and, counted apart, at most `handshaking_max` (8) still waiting for their Hello,
  so the physical bound is their sum, `inbound_max` (40). A full established set evicts one peer for
  an eligible newcomer, or closes the newcomer (§1b). At most `per_group_max` (a fixed default 4;
  `--per-group-max`, or `POCOL_PER_GROUP_MAX` for `run`; 0 off) connections per public address
  group: IPv4 /16, IPv6 /32, an IPv6 address carrying an IPv4 address (6to4, Teredo, NAT64, mapped)
  counting as that address, and Yggdrasil 200::/7 (key-derived) as one group. A full group has one
  spare place (`GROUP_SPARE`): the newcomer that takes it must evict the youngest unprotected member
  of its own group at its first eligible Hello (§1b.6), or it is closed, so the group's established
  members stay within `per_group_max` and one idle host cannot lock the rest of its /16 out. A
  connection past the spare place is refused even while other places are free: nodes behind one NAT
  or one provider range share these places. Groups are counted per address, so one host that
  reaches the node from several groups (an IPv4 /16 and an IPv6 /32, say) holds a full set of places
  in each. Addresses that are not globally reachable (`net::group_of`: loopback, private, link-local,
  shared 100.64/10, benchmarking, documentation, reserved, unique-local fc00::/7 including cjdns,
  ...) are not grouped, and neither are the node's configured peers, by their exact address.
- A configured peer is redialed after a failed connect, or a connection that lasted less than 60 s, with a
  doubling delay, 0.6 s, 1.2 s, ... at most 30 s (`net::redial_delay`); a connection that lasted 60 s or more
  resets it to 300 ms. A node that evicts or refuses this one, and a peer that is down, therefore see its
  redials settle down.
- Frame = `u32 BE length || RLP([type, ...fields])`, `1 <= length <= MAX_FRAME` (256 KiB).
- Decoding is strict: canonical RLP, exact arity, minimal integers, fixed
  32-byte hashes, 8-byte nonces; re-encoding must equal the received bytes.
- Any malformed frame closes the connection. Malformed input never reaches
  block state, is never stored and never marks a block invalid.

| type | message | fields |
|---|---|---|
| 0 | Hello | chainId, genesisHash, headHash, headHeight, totalWork (32 B), nodeName, protocolVersion (the sender's maximum wire version, §2.2), consensusIdentity (32 B, §2.1), listenPort (0..65535; 0: none), nonce (8 bytes; 0: none) |
| 1 | Block | headerBytes, bodyBytes |
| 2 | Template | signed-template shell (header encoding with nonce 0), body |
| 3 | Share | TemplateID, nonce (8 bytes) |
| 4 | GetBlock | blockHash |
| 5 | GetRange | startHeight, count (<= 512) |
| 6 | Tx | raw signed envelope |
| 7 | GetFrom | locator (1..32 concatenated 32-byte hashes), count (<= 512) |
| 8 | GetAddr | (no fields) |
| 9 | Addr | records: one byte string of 0..64 records of 18 bytes, a 16-byte IPv6 address (IPv4 as `::ffff:a.b.c.d`) and a nonzero big-endian u16 port |

## 1a. Peer discovery (local policy)
Local node policy (`node::Limits::discovery`): it never changes validity, chain state, cfg or admission, and
GetAddr and Addr are not gossip (NodeLocal.gossip and R15 do not cover them). A malformed frame closes the
connection (§1); any other discovery fault drops an entry or a message and is counted. No peer is banned.
1. Advertising. A listening node with discovery on sends its listener's port in `Hello.listenPort` (0
   otherwise). listenPort and the nonce (§2) are sent only on a connection that can reach the listener:
   every connection for an unspecified bind, a loopback peer's for a loopback bind, otherwise a connection
   on the bound address; elsewhere both are 0. They are read from a connection's first Hello only.
2. Learning. (a) An inbound connection's first compatible Hello with listenPort != 0: the address (the
   connection's source IP, listenPort), never another IP, as a self-advertisement; with listenPort 0 and a
   nonzero nonce (a listening node that no longer advertises), the unverified self-advertisements at that
   public source IP are forgotten, except those another live connection advertises. (b) The first compatible
   Hello of a connection this node dialed: the dialed address is verified when listenPort != 0 and forgotten
   when it is 0; an entry keeps its source, and an address an automatic slot or feeler took from the book that
   left it while dialed is not stored again (an anchor or bootstrap address is, as its own source). (c) The one Addr that answers this node's GetAddr on a connection it dialed, within 120 s:
   at most 64 addresses, heard from that peer. Nothing else is learned.
3. Never stored: ports below 1024 (configured addresses exempt); IPv6 outside 2000::/3; unspecified,
   multicast, broadcast, link-local and reserved addresses; addresses without an address group (§1) unless
   `--discover-local` is on and the address came from a peer that has none either; this node's own
   addresses. Learned addresses are never exempt from the inbound group limit.
4. Address book: at most 1024 entries, 8 per address group (local mode: each local endpoint is its own
   group), 2 ports per IP, 64 unverified per answering peer and 256 self-advertised. A newcomer replaces only
   an entry that is terrible, except that a peer's newcomer may replace that peer's oldest unverified entry,
   a self-advertisement one of the most crowded group's, and a verified newcomer an unverified one; a
   verified entry, and a live entry of a full IP, are never replaced. Most crowded (netgroup-largest): among
   the unverified self-advertisements, by address group when the 256 or the book is full, by subnet (IPv4
   address, IPv6 /64) inside the newcomer's full group; that group gives up its entry advertised longest ago
   if it holds at least 2 more than the newcomer's. Terrible: never verified and 3 counted failures; 10
   failures and no verification for 7 days; or nothing heard, advertised or verified for 30 days; terrible
   entries are dropped at load and at each save. A failure counts only if some dialed connection was verified
   since the entry's last counted failure. Closed before any Hello (a full listener, say) is no failure for a
   verified entry and a failure for an unverified one, as is a remote unreachable error; a connect that this host
   could not hand over (a local failure) is neither. An entry is dialed again 10 min after a failed or short
   attempt if never verified, 1 min if verified (at once after a connection that verified it), and a verified
   entry at once while the node has no compatible peer.
   Another release holds an entry back min(10 min · 2^(n-1), 6 h); another chain or genesis removes it.
5. Answers: GetAddr is answered once per inbound connection and never on a connection this node dialed, with
   an Addr of at most 64 entries (possibly none): entries verified or self-advertised within 7 days, verified
   entries not learned from a self-advertisement first, at most 2 per address group, never the requester's own advertised address, local entries only to a
   local requester, from a list rebuilt at most once a minute (an entry that leaves the book leaves the list
   at once); it is queued only while the requester's queue
   is below half (§4). A node sends GetAddr once per connection it dialed (not feelers).
6. Persistence: `<data dir>/addrbook`, bound to chainId and genesis and checksummed, written atomically 60 s
   after start, every 15 min, when the anchors change and at a clean stop, read with a 1 MiB bound. Every
   entry read passes 3 and 4 again; a damaged, foreign or oversized file is ignored (empty book). These
   periods, the refresh of live entries and the 120 s of 2(c) run on the wall clock: when it steps back, no
   deadline stays more than its period ahead, and a GetAddr sent "in the future" expires.
7. Automatic outbound (`--outbound N`, 0..8, or `auto`, the default: 4 with a listener, 2 without; POCOL_OUTBOUND;
   0 with discovery off): N slots, one connection each, at most one per address group (local mode: per endpoint),
   never to a configured peer, a seed, this node, an inbound peer's advertised address or an address already
   connected; plus one spare slot. Choice: verified or unverified entries 50/50 when both can be dialed; in each, by
   source (all self-advertisements one source), then group, then fewest failures; once 128 self-advertised entries
   are verified, no slot (the feeler and the extra included) dials an unverified one. A slot waits min(1 s · 2^k, 60 s)
   after k failures. An address family is skipped only while this host has no route for it (a local probe).
   Spare slot: with every slot up or without candidates, one feeler every 2 min (10 min without a listener, plus up
   to 30 s) connects to an unverified entry, sends nothing, reads the peer's Hello, verifies the address
   (listenPort != 0) or forgets it, and closes; it is never a peer, and the peer, which never receives its Hello,
   evicts nobody for it (§1b). While stalled (the head's timestamp older than W = max(120 s, 12·T_blk)) or quiet (no
   block from a peer moved the head within 4W), the spare is an extra full slot to a new source (bootstrap
   addresses first while no seed can be wanted); if it moves the head it replaces the slot that was useful longest
   ago (never the sync peer), else it closes after W. Useful: a new block within 2 of the head delivered first, or
   a template that locked; a copy of a stored block never, even one the peer's own sync session asked for. Anchors: up to 2 automatic peers connected 10 min,
   useful within W, in distinct groups, saved with the book (not while stalled) and dialed first after a restart
   (once, within 24 h of their save). Configured peers + slots <= 18 (network.md:157), checked at boot; `auto` is
   lowered to fit.
8. Seeds (`--seed`, the invitation's seeds unless it retires them; with N > 0; with N = 0 they are configured
   peers): they bootstrap and refill, and at most 2 are wanted at once; a seed not wanted is not dialed. For the
   first minute seeds are wanted only while the book cannot fill the N slots (slots dialing or up, groups of
   dialable verified entries, anchors), and one by a node that does not listen. Then a node wants one seed while it does not listen, has fewer than 2 useful
   peers (either direction, at least one outbound, outside the seeds' groups), has a slot without candidates and
   fewer than N peers, or is stalled; a listening node releases it 2 min after 2 useful peers hold. A released seed
   has been compatible 30 s, its GetAddr answered or expired, and is not the sync peer. A wanted seed not compatible
   within 30 s is held 1 min, doubling to 6 h (1 min, uncounted, while this host has no compatible peer and no
   route to it), and the next is wanted. A failure counts (and doubles) only if a handshake this node dialed verified
   an address since the seed's last counted failure, so an upstream outage behind a working route leaves each seed
   held at its current backoff; a first compatible peer after none, or a route's return, clears the holds.
   While stalled, a seed held for W without
   session progress is replaced by the next. A node that finds a seed is itself (§2, its exact `--listen`, or a local
   listener on the seed's port) keeps all other seeds.
9. Bootstrap addresses (`--bootstrap`, at most 16, ports >= 1024; the invitation's optional `bootstrap`, not part
   of the network's identity): at each network start each is an unverified entry of its own source, dialed by 7
   and never answered (5) before verified. A node whose seeds are gone reaches the network through its anchors, its
   book, its bootstrap addresses or its configured peers.

## 1b. Inbound eviction (local policy)
Local node policy (`net::Net::establish`, `net::Limits::evict`), after Bitcoin Core's SelectNodeToEvict without
its latency and relay-type steps (there is no Ping message). It never changes validity, chain state, cfg or
admission, and no message or wire field is added.
1. When. An inbound connection's first eligible Hello while `peers_max` connections are held, or the first
   eligible Hello of a connection that took its full group's spare place (§1) while that group still holds
   more than `per_group_max` places; a group that shrank meanwhile makes it an ordinary newcomer. Held:
   established and still open; a victim already closed but not yet released does not count.
2. Eligible: the Hello passes the one acceptance predicate of §2 (`identity::accepts`: chainId and
   genesisHash equal, protocolVersion >= PROTOCOL_VERSION_MIN, consensusIdentity equal), and its nonce is not
   this node's own. An ineligible Hello is never established, never evicts and
   never counts as held; the node then closes it (§2) or finishes it as a self-connection.
3. Candidates: the other established, open, non-exempt inbound connections. A connection established less
   than `grace` (30 s) ago is never chosen, so a flood of newcomers cannot evict the honest peers that joined
   just before it; it still counts in its key's size (step 4e).
4. Victim (`net::victim`, every order ends in the connection id, so the result does not depend on the input
   order); a candidate is a connection past its grace that no step protected:
   a. a keyed netgroup lottery: the eviction keys ranked by a hash keyed at random per process, and the
      oldest candidate of each of the first 4 keys protected;
   b. per kind of delivery (a new block, a template that locked, a transaction that entered the pool, a
      valid new share), the `max(4, peers_max/16)` candidates that delivered one most recently, each kind
      its own quota, so cheap shares cannot take a template relayer's place;
   c. the older half of the remaining candidates (by connection order, rounded down);
   d. with no candidate left, no victim;
   e. the eviction key with the most established non-exempt connections, protected and graced ones
      included (credits cannot shrink a key's apparent size), among the keys that still have a candidate,
      ties to the key with the youngest candidate; its youngest candidate is the victim.
5. Credits (step 4b, `Node::credit`): a block new to this node (a duplicate, an orphan or an invalid one
   earns nothing), a template that locked, a transaction admitted to the pool at once (a duplicate earns
   nothing, and so does one queued behind the D-7 backlog, which does not record its sender), and a valid
   new share. Each is the time of the connection's last delivery of that kind; a peer already gone earns
   nothing.
6. A full group (`net::victim_in`): the newcomer in the spare place evicts within its own group only: among
   the connections that hold a place in that group (not a configured address's further connections, which
   share its key but hold none) past their grace, the oldest and the latest deliverers of a new block and of a
   locked template are kept, and the youngest of the rest goes. Other groups are untouched. With none, the
   newcomer is refused by group.
7. Budget. A newcomer's eviction key evicts at most once per `key_interval` (30 s; a ring of the latest 64
   charges), and all newcomers together at most `burst` (8) at once, then one per `refill` (2 s), a GCRA.
   A newcomer the budget refuses is closed, as every newcomer to a full set was before eviction existed, so
   a spent budget fails safe.
8. Configured peers. As many open connections from a configured peer's exact address as there are
   configured peers at it are exempt: never candidates, never charged, and when no victim exists such a
   newcomer may exceed `peers_max` by at most min(configured peers, `handshaking_max`/2), so at least half
   of the handshake places remain. Further connections from that address are ordinary candidates.
9. Outcome. A refused newcomer is closed before its Hello reaches the node. A victim is closed (its queued
   frames dropped) and keeps its inbound and group places until its reader releases them, so physical
   inbound connections stay within `inbound_max` even while consensus is stalled.
10. Eviction keys (`net::EvictKey`), from the canonical address: a public address's group (§1, computed
    also with `per_group_max` 0); all of fc00::/7 (cjdns and ULA overlays, where addresses are cheap) one
    key; another ungrouped IPv6 address its /32 (loopback, link-local, ...); an ungrouped IPv4 address
    (LAN, loopback) itself. Only eviction uses these keys; the per-group cap stays on §1's groups.

The group cap and eviction from the largest key are the real limit on how many places one host, one /16 or
one flood can hold. Usefulness buys only the capped per-kind protection of step 4b, since forging it is
nearly free (relaying honest data first, shares below `nonce_max`, cheap transactions). Peers that connect
first after a restart win uptime protection (step 4c) for up to half of the unprotected places, each /16
within its 4 places plus 1 spare; this is Core's trade-off. `handshaking_max` connections that never send a
Hello, renewed every 5 s, still keep newcomers out (as a group's spare place does for its group); per-source
accept rate limiting is future work.

Status (`pocol_status`): `inboundEstablished`, `inboundMax` (`peers_max`), `stats.inboundEvicted`,
`stats.inboundEvictedInGroup`, `stats.inboundRefusedFull`, `stats.inboundRefusedRate`,
`stats.inboundRefusedByGroup`, and `stats.creditsBlock`, `creditsTemplate`, `creditsTx`, `creditsShare`.

## 2. Network identity
A Hello is accepted iff `identity::accepts(local, chainId, genesisHash, protocolVersion, consensusIdentity)` is
Ok: chainId and genesisHash equal cfg (else `Network`), protocolVersion >= PROTOCOL_VERSION_MIN (else
`Wire(v)`), and consensusIdentity equals this node's (else `Consensus`). Inbound eviction (`net::Net::eligible`,
§1b.2) and the node's close decision use this one predicate. A refused peer is closed; `Network` forgets an address
this node dialed, any other refusal holds it (§1a). The build digest (`compatibilitySha256`) is never a peering
condition: it is informational install-integrity status. activeVersion is checked per header (H-pre 1b); the
handshake is self-declared, not remote attestation, and block validation stays authoritative.

### 2.1 Consensus identity
```
id = SHA-256( "pocol-consensus-identity-v1\0" ‖ chainId u64 ‖ genesisHash 32 B ‖ CONSENSUS_RULES_VERSION u32
            ‖ flags u8 ‖ n u8 (1..=16) ‖ (version u16 ‖ height u64) × n
            ‖ ["cap-raise" ‖ CODE_CAP u64 ‖ SLOT_CAP u64 ‖ ACCT_CAP u64 ‖ SYS_SLOT_MAX u32, if the schedule has fork 3]
            ‖ [sourcesAggregate 32 B, if bit1] )
```
The cap-raise bytes (FN-5, C10) are present exactly when the schedule names fork version 3, whose activation height
switches the four cap fields to the `capRaise` values devnet.json carries beside `forks` (`configured_cap_raise`); two
nodes with the same schedule and other raise values do not peer. Without a fork-3 entry the identity is unchanged byte
for byte.
Integers are big-endian; the schedule is the full configured fork schedule (`ForkSchedule::entries`). A node runs
only a schedule of versions 1, 2, ... in order, each once, starting `(1,0)`, at most MAX_FORK_VERSION = 3 (version 3
is the cap raise and needs `capRaise`)
(`configured_forks`; exactly `[(1,0)]`, `[(1,0),(2,H)]` or, on a spec-2 genesis with `capRaise`, `[(1,0),(2,H'),(3,H)]`;
version 3 cannot be scheduled on a spec-1 genesis, which admission refuses anyway, §2.3). The profile itself would
accept a skipped version; the runtime keeps refusing one (owner decision D3, recorded in V3-DECISIONS.md). The fresh
network's genesis schedule is `[(1,0)]`; a later in-place fork appends (2,H) first, a nonce-rule no-op under
nonceMode 1, then (3,H').
genesisHash
commits CP, sysCodeHash and the alloc. Flags: bit0 caps-test, taken from `pocol_lp4_execution::CAPS_TEST` (the
crate whose LOG_CAP it changes; a build enabling lp4's feature without pocold's does not compile); bit1 unpinned,
set when the build's consensus-boundary aggregate differs from the lock (§2.4), in which case the 32-byte aggregate
is appended, so an unpinned tree peers only with byte-identical unpinned trees. Bit2 is reserved: no build sets it.
Other bits are 0. Left out: the build digest, the crash-test and io-fault features, `r_keep`, admission and other
boot policy. A pinned ordinary release build's identity
is computable by anyone from public data (devnet.json and `consensusRulesVersion`): `identity.rs`
and `deploy/public-testnet/pocol_identity.py` compute it. Both pin the same test vector of the formula, a synthetic
network rather than a release identity: chain 777915, genesis `0x5a…5a`, rules 1, flags 0, `[(1,0),(2,1000)]` gives
`633afe4beab508ba5ab174300e3961d6ebb72235b68b994d597c508c5abd3021` (`identity::tests::a_scheduled_upgrade_identity_is_pinned`
and `test_pocol_identity.py`). Its rules value 1 is only a formula input; the release rules are 2. The fresh network's
own identity (rules 2) is pinned in those two tests once its genesis exists.

### 2.2 Wire range
PROTOCOL_VERSION = 2 is this build's maximum and PROTOCOL_VERSION_MIN = 2 its minimum. Hello item 7 is the sender's
maximum; a peer is accepted iff its maximum >= MIN, and the session runs at min(peer's maximum, ours). The 11-item
Hello layout is frozen across every accepted range: changing it requires raising MIN. A sender never emits a message
type or field above the negotiated version, and decoders stay strict (§1). Item 8 carries the sender's consensus
identity (§2.1); a first frame that fails to decode is refused.

Wire golden vectors (`pocold/tests/data/wire-golden.json`): one canonical frame per message type 0..9 and a
`v2/limits` entry (MAX_FRAME, the Hello arity and the field bounds), each keyed `v<version>/<name>`. The unit test
`net::tests::wire_golden` encodes each to its pinned bytes and decodes it back. The lock holds one `wire <sha256>
<key>` line per key, and the guard enforces: a key with v >= PROTOCOL_VERSION_MIN never changes and is never removed
(changing a frame needs a raised MIN, which retires the key); a new key needs v == PROTOCOL_VERSION and v greater
than every existing key's, since old decoders are strict. A wire change is re-pinned `kind=wire`.

### 2.3 Bump policy
Every change to a consensus-boundary file (§2.4) needs one appended history line in `consensus-sources.lock`:

| kind | when | requirement |
|---|---|---|
| `base` | the first history line, which creates the lock | only the first line; re-pin refuses it while the history has more than one line |
| `bump` | validity, state or receipt roots, rewards, genesis decoding or fork choice can differ for some input under a schedule or genesis an accepting build allows | CONSENSUS_RULES_VERSION += 1, **only together with a new genesis**; a rule change on a live chain is always a new fork version and a schedule entry |
| `neutral` | refactors with identical verdicts; logs and comments | note required |
| `neutral` + `gate=fork:V` | new rules reachable only through `active_version(h) >= V` | V greater than every `maxFork` on an earlier history line |
| `neutral` + `gate=spec:S` | new rules only under genesis specVersion >= S | S greater than every `spec` on an earlier history line |
| `neutral-vector` | a pinned vector file changed | note required; reviewers presume `bump` |
| `neutral-dep` | the dependency closure or a `rust-toolchain.toml` changed | note required; presumed `bump`; the release replay gate is mandatory |
| `wire` | only the wire golden file changed | the §2.2 rules |

"Released" means merged to main. Gate freshness is determined by the version constants recorded on earlier
history lines: `maxFork` (MAX_FORK_VERSION) and `spec` (genesis_spec::SPEC_VERSION). The release rules are the v3
rules: CONSENSUS_RULES_VERSION 2, both SPEC_VERSION copies 2, MAX_FORK_VERSION 3, PROTOCOL_VERSION and
PROTOCOL_VERSION_MIN 2. Fork version 2 is a nonce-rule no-op under nonceMode 1. Fork version 3 is the cap raise (C10,
D-V3-23 restricted to the cap fields): a schedule's fork-3 entry with its `capRaise` values switches ACCT_CAP,
SLOT_CAP, CODE_CAP and SYS_SLOT_MAX at that height (`ProfileIdentity::cp_at`). The fresh genesis schedules neither
(ForkSchedule `[(1,0)]`), so both take effect only through a release that schedules them (§2.1). Gates fork:2,
fork:3 and spec:2 are spent (the reset's `base` line records maxFork 3 and spec 2); the next fresh gates are fork:4
and spec:3. On the fresh network's chain only `fork:V` gates are usable: a `spec:3` gate means a new genesis
specVersion, which needs a new genesis. The guard code still accepts the `gate=spec:S` form of the table above; its
removal is a later boundary change on top of the reset.

Post-launch policy. A rule change on the running chain is a new fork version V ≥ 4: its rules are reachable only
through `active_version(h) >= V`, it is re-pinned `neutral gate=fork:V`, and it takes effect only when a release
schedules (V,H) after the signed announcement, at least 24 h (8,640 blocks at T_blk 10) before H
(development/m1/reference/governance.md, Upgrades). A new genesis specVersion is
`neutral gate=spec:3` and, like any `bump` of CONSENSUS_RULES_VERSION, needs a new genesis. A GenesisSpec of version 1
still decodes (`gsVersion <= 2`), but admission refuses it (R24, `lp4-execution/src/admission.rs`), and it refuses
nonceMode 0 the same way.

At the release cut before the fresh genesis the lock was reset once (Phase 8): the retired network's 41 history
lines were dropped and the history restarts at a single `history n=1 kind=base` line recording rules 2, maxFork 3,
spec 2, protocol 2 and protocolMin 2, `ref=Phase-8`. The reset changed no consensus-boundary file: the line's
`sources`, `vectors` and `deps` digests and the `file` and `dep` manifest are those of the retired lock's last line,
and of the `wire` lines only `v2/hello` and `v2/get-range` changed, because the canonical samples (§2.2) no longer
carry the retired network's chain ID and height. That reset is the one exception to the append-only check of §2.4,
and it is spent: the check accepts it only against the exact bytes of the retired lock, which main no longer has once the reset is
merged.
From the `base` line on the append-only rule applies unchanged. See development/decisions/V3-DECISIONS.md and
development/decisions/OWNER-DECISIONS-2026-11-13-FRESH-NETWORK.md.

The CP wire list (CP schema v2, 59 fields) is fields 0..51, in their original order, followed by the fields below,
in this exact order. All are unsigned canonical RLP integers; omitted fields are not allowed. GenesisSpec version 2
carries all 59 fields; a version-1 encoding (the 52-field prefix) decodes but is refused at admission (R24). Schema
validity is not ParamGate admission: cross-field bounds and measured values are checked by ParamGate (R1-R26) against
the committed profiles (development/decisions/FRESH-NETWORK-CP.md §2).

| CP index | Field | Width (bits) | Schema range |
|---|---|---:|---|
| 52 | H_half | 64 | 1..2^64-1 |
| 53 | S_tail | 256 | 0..2^256-1 |
| 54 | gamma_tip_bp | 16 | 0..10000 |
| 55 | baseFeeMin | 256 | 0..2^256-1 |
| 56 | R_react | 8 | 0..255 |
| 57 | C_react | 32 | 0..2^32-1 |
| 58 | rho_bp | 16 | 0..10000 |

### 2.4 Boundary, lock and enforcement
`pocold/consensus-boundary.txt` lists the consensus sources (paths relative to `prototypes/`): `+` includes (all of
`lp4-execution/src/` by default, so new modules are covered, minus the pool, RPC, bin and resources modules and
`*tests.rs` files that their parent declares only under `#[cfg(test)]` and that no `+` file loads without it),
the shared lp1 sources, the pocold validation, state,
history, signature-recovery, crate-root and identity sources, `build.rs`, the boundary code and file, the three
Cargo manifests, both `rust-toolchain.toml` files, the vector directories and the EVM-crypto path patches. Cargo.lock
is not hashed whole: the dependency closure of `root` crates (pocol-lp4-execution, k256, sha2, sha3) becomes one
`dep` line per package. Every other crate-root module is classified node-local (`=`), and a `+` file may reference an
`=` or `-` module (by `crate::`, `$crate::` in a macro, another crate's name, or a `self::`/`super::` path that climbs
to the crate root) only through a reviewed `~` line with its reason; other `$`-prefixed paths are macro metavariables
and are not resolved. The aggregate is
`SHA-256("pocol-consensus-sources-v1\0" ‖ (u64 len name ‖ name ‖ u64 len bytes ‖ bytes)*)`, with the `dep` lines as
one entry named `Cargo.lock#closure`.

`pocold/consensus-sources.lock` holds `history` lines (n, kind, rules, maxFork, spec, protocol, protocolMin, sources,
vectors, deps, wire digests, ref, note), append-only since the one reset to a single `base` line at the fresh genesis
(§2.3), and the `file`, `dep` and `wire` manifest, which re-pin mode rewrites: `POCOL_REPIN_CONSENSUS=<kind>
POCOL_REPIN_REF=<PR> POCOL_REPIN_NOTE=<why> [POCOL_REPIN_GATE=fork:V] cargo test --release --locked --test consensus_guard`. Re-pin refuses `neutral` over a changed vector or dependency
closure, `bump` without the incremented constant, and a spent gate. Enforcement:
- `build.rs` computes the aggregate. Equal to the last history line's `sources`: pinned. Otherwise the build is
  unpinned (bit1 and the aggregate in its identity, §2.1), and with `POCOL_RELEASE=1` (every packaging build) it fails
  with the instruction text. Build-info reports `consensusPinned`, `consensusSourcesSha256`, `consensusRulesVersion`,
  `protocolVersionMin` and `maxForkVersion`; `deploy/standalone/package.py` refuses a build whose `consensusPinned`
  is not true.
- The guard (`pocold/tests/consensus_guard.rs`, CI) checks the manifest, the aggregate build.rs saw, history
  consistency, the constants, module classification, the reference closure, `*tests.rs` declarations and the wire
  rules.
- `deploy/ci/check_lock_append_only.py` requires main's history lines to be a prefix of the branch's, and main's wire
  keys to obey §2.2. Its one exception, `RETIRED_BASE_LOCK_SHA256` (the sha256 of the retired network's last lock
  bytes), accepted the §2.3 reset: one `n=1 kind=base` line without a gate, at spec 2, with the retired last line's
  constants and `sources`, `vectors` and `deps`, the same `file` lines and the same wire keys, of which only `v2/hello` and `v2/get-range` (`RESET_WIRE_KEYS`, the
  neutral samples) could change sha. It cannot fire against
  any later main; Phase 10 deletes it.

The reference closure is a lexical scan, not a parser: an unusual construction errs towards an unclassified or
unannounced reference (fail closed). A consensus effect through a node-local module that no `+` file references is
outside what the guard can see; `chain.rs` validates everything it imports.

### 2.5 Diagnostics
A refusal is logged as `peer <name>: <reason>; closing` and counted in status `incompatiblePeers{network, wire,
consensus}`; `lastIncompatibleReason` holds the last `peer <name>: <reason>`, at most 160 characters (null when there
has been none). The reasons: "another network (chain id or genesis)",
"wire protocol v < MIN", or for a consensus mismatch (`identity::explain`, at most FORKS_MAX + RULES + 3 hashes, close
path only): "peer has not scheduled activation (v,H): it must apply the published network upgrade" (the peer's
identity is a prefix of our schedule); "peer runs consensus rules r; this node runs rules R"; "peer runs a caps-test
build" (or the reverse); for an unpinned node, "this node runs an unpinned (development) build; the peer runs the
pinned rules: re-pin consensus-sources.lock or use a released build" or "... which peers only with byte-identical
trees"; otherwise "different consensus rules, fork schedule or test build (ours X…, theirs Y…). If this node has not
applied a published network upgrade, apply it (Settings → Upgrade or `pocol upgrade`) or update PoCol". A pinned node
cannot recognise an unpinned peer (it does not know the peer's aggregate), so it reports the generic text.
These two fields are in `pocol_status` and wallet status. `pocol_status` and `pocol_getParams` also report
`protocolVersion`, `protocolVersionMin`, `consensusRulesVersion`, `maxForkVersion`, `consensusIdentity` and
`consensusPinned` beside the informational `compatibilitySha256`; `consensusCompatibilitySha256` (pocol_getParams)
is a deprecated alias of `consensusIdentity`.

Self-connections. A listening node draws a random nonzero 64-bit nonce per process and sends it in every Hello on a connection that
can reach its listener (§1a.1; others send 0). A
first Hello carrying the receiver's own nonce is a self-connection: it is closed before any Status is kept, and
an address the receiver dialed for it is not dialed again by that process.

## 3. Block import pipeline (H-pre, H-full, envelope classes)
1. Decode header (strict, <= 3067 B) and body (<= BODY_MAX, canonical).
2. Duplicate blockHash → ignored. Known-invalid blockHash or invalid parent →
   blockReject (ancestorInvalid).
3. Unknown parent → orphan pool (<= 16 per parent) and `GetBlock(parent)` to
   the sender; orphans are retried when the parent imports.
4. H-pre on the parent's header metadata only (height, timestamp, base fee, gas
   used, gas limit, finality: pruning, slimming and offloading keep them; consensus
   D75): 2 linkage and 10a H_END; Future (ts > C+Φ) → future queue (<= 64), retried
   on every tick; 3 form and signature; 4 window; 5 target = ASERT(parent); 6 nonce
   < nMax; 7 PoW; 8 winnerSig recovery; 9 shares; 10 parent not final; 11 gas limit
   and base fee; the body binding (envReject) and body limits; a fallback's empty
   body (12). A verdict already reached with the parent's state for this TemplateID
   and nonce (`seal`, which every copy of one template and nonce shares, whatever
   its sig, winnerSig, body or share list) is returned from a local cache (256,
   FIFO): an H-full blockReject, or owner(nonce), so a copy whose winnerSig signer
   differs is envReject. The cache is never a validity input.
5. Only then the parent's state: outside the K_hist window → TrieRebuild
   (re-execution with root checks), then retry; a retained state held as diffs is
   materialized. A block refused after a rebuild leaves no rebuilt state behind.
   Deep rebuilds are rate-bounded (local policy): an unsolicited block draws on a
   token bucket (burst 8, one token back per second), a solicited one on its sync
   session's allowance (4; past it the session ends as not reached and its peer's
   claim is set aside). Exhaustion drops the block without a verdict: it is not
   recorded invalid, not journaled and costs its sender nothing; a real branch
   returns through a sync session (§4).
6. H-full 12–17 on the parent's state: proposer = Draw(h,0); winnerSig signer =
   owner(nonce) (envOwn, D130) before any execution; then a fallback's UT equal
   to Build_fb, evidence, caps, apply (chain.rs). Failures depending only on
   `sig` or `winnerSig` bytes are **envReject**: this copy is dropped, the
   blockHash stays acceptable from another copy and is not recorded as invalid.
   Every other failure is **blockReject**: the blockHash is recorded invalid
   and so are its descendants (ancestorInvalid).
7. Accepted block → fsynced journal record → in-memory insert → D133 head
   update → relay to all peers except the sender.

## 4. Synchronization
(D-REORG-REDB revision; network.md D38: Status, locator <= 32, count <= 512, <= 4096 per branch.)
- On connect, and on every new head, a node sends Hello (its Status, with the head's cumulative
  work). A feeler (§1a.7) sends no Hello.
- A peer announcing work >= ours with a head we do not store starts a sync session at its first Hello,
  unless one started within SESSION_GAP (1 s): then it is asked in its turn (one session at a time; later Hellos only update its Status, and claimants are asked in turn). `GetFrom(locator, 512)`: the locator is our head and the 9
  blocks below it, doubling steps, our canonical block at depth R_keep, and genesis. The responder
  answers its canonical blocks after the highest locator hash on its canonical chain, in height order,
  stopping when the requester's queue is half full. The next round puts the last delivered block first
  in the locator. Only a stored block that is new, or a stored copy at a new height inside the R_keep window, is
  progress; the next round follows a round with progress. The session ends when the peer's head is
  stored or our work exceeds its claim, after 3 s without progress, or at the protected-branch bound.
  The last two set the peer's claim aside until its announced head changes.
- A new block at or below head-R_keep is refused before validation (local retention; never invalid).
- Blocks a session delivers are solicited: they are taken even if retention removed them before (an
  unsolicited copy of such a block is refused before validation), and while non-canonical they are
  protected from the side cap (at most 2·R_keep).
- `GetRange` (start height, count) is still answered (canonical blocks in height order). `GetBlock`
  answers any block held in memory (the eviction window and side blocks) except genesis, an offloaded one from
  its journal record (byte-equal); older canonical history is served by `GetRange`/`GetFrom`. Below the eviction
  window (C-1 S5, local retention) those read the node-local canonical index and the journal; the answers and
  the locator are unchanged. Each `GetFrom` locator hash that is not in memory costs one index read, at most 32 per locator
  (the wire's cap), so a peer whose locator leads with its own fork's blocks is answered from the first shared hash.
- Forks: blocks whose parents are unknown also recurse through `GetBlock(parent)` (short gaps); deep
  forks are fetched by the locator session; the heavier branch then wins by D133.

## 5. Templates and shares (consensus §4)
- Template: accepted only for the current parent at a=0 while in WAIT; checks
  signature, proposer = Draw(h,0), window, Φ, and that the UT equals the
  template rebuilt from apply(parent, body) (1b independence). Otherwise held
  (<= 64) for a parent not yet imported.
- Equivocation (type-1 evidence): a received template is observed only when its
  signature recovers to its proposer and Draw(h,0) is known without state: from
  the canonical block at that height (its `drawn`, the source evidence type 1 is
  checked against; this includes a template on a side parent whose signer is the
  canonically drawn proposer), or from a parent whose state is resident: the
  tip, or a side parent whose own Draw signed it (the pair is includable on that
  branch if it wins). It is observed only while its evidence can still be included (height +
  E_win >= head + 1, as evidence type 1 requires). Otherwise it is dropped (no
  record, no evidence, no penalty); observing a template never rebuilds or
  materializes state. An imported signed block's template is always recorded.
  The observations are kept per (parent, height, signer), so one signer's
  template never hides another's pair, and bounded (4096 keys); an overflow drops first the keys
  whose evidence can no longer be included, then all but the tip's (height above
  the head), so a flood of templates cannot hide a live equivocation.
- Share: accepted only for the locked TemplateID, `nonce < nMax`,
  `SHA256(TemplateID||be64(n)) <= T_share`; ownership follows from the range.
- Gossip (network.md:13, :15): a template is relayed to every peer except its
  sender, once per TemplateID, and only after it locked here (every check above
  passed). Those checks are deterministic on the parent state, so an honest relay
  never forwards a template that would be punished, and a punished sender is the
  peer that sent an invalid one. A new valid share for the locked template is
  relayed the same way, at most 4·S_max per template; an invalid, duplicate or
  unlocked one is dropped and never relayed. Fallback templates are built locally
  and never sent. A node that sees a second template from the same proposer
  (type-1 evidence, then the sticky fallback) relays neither that template nor the
  evidence yet, so each of an equivocator's templates spreads through the region
  that locked it, and only nodes that receive both switch to the fallback (evidence
  gossip, network.md, is future work).
- Shares and templates never change validity rules; they only feed the
  honest builder (shareList) and the proposer flow.

## 6. Bounds (local service policy)
Frame 256 KiB; inbound peers 32 established + 8 waiting for a Hello (seeds at the default, `--peers-max`
1..128), at most 4 per public address group plus one spare; inbound eviction (§1b) grace 30 s, one per key per
30 s, burst 8 then one per 2 s; relayed TemplateIDs
remembered 256; relayed shares 4·S_max per template; orphans 16/parent; future 64; held templates 64; GetRange 512;
rejects log 256; post-state verdicts per TemplateID+nonce 256; deep-rebuild budget (burst 8, one back per second, a
wall-clock step back delaying a refill by at most one second / session cap 4, for blocks on the session's branch; it
charges rebuilds of a missing parent state only, not slim restores of an entry's header and ranges); pool 32 MiB raw and <= 4096 transactions; RPC body 1 MiB, batch <= 20. Retention (D-REORG-REDB):
canonical blocks are kept whole; non-canonical blocks are metadata only (bytes in the journal),
at most R_keep unprotected plus 2·R_keep session-protected, none R_keep or more below the head;
states for K_hist canonical blocks and side_max side blocks; canonical entries more than E below the head in the
node-local canonical index, not in memory (default E 6,417, `--evict-depth`, 0 off; at least E_min, the largest of the
slim depth, 2·R_keep + E_win + 258 and in store mode the anchor reach); store-mode rebuild anchors <= 4 at the defaults. Peer discovery (§1a): book 1024 (8 per group,
2 ports per IP, 64 per answering peer, 256 self-advertised); Addr <= 64 records, one answer per inbound
connection, one Addr accepted per GetAddr within 120 s; automatic outbound <= 8 (auto 4 or 2) plus 1 spare;
configured + automatic <= 18; at most 2 seeds wanted; bootstrap addresses <= 16.

## 7. Verified scenarios
`prototypes/pocold/tests/e2e_devnet.py`: 3 processes, >= 100 H-full blocks,
late join, partition/heavier branch/heal, SIGKILL crash/restart, garbage
frames, wrong-network Hello, invalid block over P2P, RPC transactions,
identical hash/stateRoot/receiptsRoot at every height, deterministic replay.

`prototypes/pocold/tests/discovery.rs`, `prototypes/pocold/tests/e2e_discovery.py`: learning, answers,
self-connections, the book across restarts, outbound slots, seed release and loss, anchors across restarts,
the feeler without eviction, stall recovery, bootstrap with the seeds down.

## 8. Presence check-ins and the signed observer configuration (node-local; Stage 4 PR B1)
Status: **specification and golden vectors only.** No code in this PR verifies, sends or serves anything, and
merging it enables nothing. B2 (configuration and revocation library, owner tool), B3 (chain beacon reader), B5
(observer mode) and B6 (check-in client) implement this section against
`prototypes/pocold/tests/data/presence-vectors.json`. Sources: the owner-approved architecture, revision 4
(`STAGE4-GLOBAL-GEOLOCATION-ARCHITECTURE.md`, SHA-256
`eade432f64c17e7dddcdc14bfa0b9606175cfc63fbebad6827433e02fd2be16e`), as amended by revision 5
(`STAGE4-REVISION5-AND-IMPLEMENTATION-PLAN.md`, SHA-256
`d36e8510688982318479b4efba0c50eb2e9801013094d99f6eb293251c17eeb3`), which wins where they differ. Both are kept byte
for byte in `development/decisions/` with `development/decisions/SHA256SUMS.txt`, which the vector self-check verifies
(§8.16). This section restates every rule B2–B6 need, and revision 4 stays normative only where a rule here points
to it. Details that revision 4 left as drafts "to be fixed with test vectors" are fixed
here; §8.17 lists each such choice for review.

### 8.1 Scope, isolation and compatibility
- **Node-local.** Nothing here is consensus: no change to validity, state, rewards, fork choice, mining, templates,
  the P2P protocol (version, messages, port) or `hashes.rs`. No pinned file and no dependency change; the consensus
  guard shows no lock change. The vectors file is outside the consensus boundary (`consensus-boundary.txt`).
- **Failure isolation (normative for B2–B6).** Presence runs on its own threads: B3, the beacon worker; B5, the
  observer worker and a new `rpc.rs` dispatch lane; B6, the check-in thread, which alone resolves names. It never runs
  on the consensus, import, template or miner threads, never holds their locks while doing I/O, and reads chain state
  only through a snapshot the consensus thread publishes on each new head or through a read-only canonical-block
  reader (B3's catch-up and reorg rewind). The only consensus-thread hook allowed is B3's: it copies the calldata of
  transactions to the beacon address with the right prefix and size, for newly canonical blocks, into a bounded
  queue; parsing, canonical-JSON checks and signature recovery run on the beacon worker. The hook never blocks: when
  the queue is full it drops that block's items and flags the worker, which re-reads from its cursor through the
  canonical-block reader. The queue is only a fast path; the cursor is authoritative. B5's eligibility snapshot and
  B6's head facts are the two other hooks, under the same rules (bounded, panic-guarded, no I/O; §8.21 item 2, §8.22
  item 2). Every presence failure (a
  refused document, an unreachable observer, a full listener, a corrupt `presence.json`, a panic caught at the thread
  boundary) changes only presence state and its status fields: block import, sync, mining, templates, shares, RPC
  outside `pocol_presence` and `pocol_presenceVerify`, and wallet operations continue unchanged.
- **The two presence RPC methods** (revision 4 §8): `pocol_presence` (pending batches of the local observer) and
  `pocol_presenceVerify` (remote batches checked against this node's adopted configuration and revoked set) are
  served only to loopback peers (as `rpc::work_peer_ok`), are never on a public RPC or gateway allowlist, and run on
  the presence lane. Their answers hold per-miner countries before any aggregation.
- **Bounded memory.** Frames, documents, batches, `presence.json` (§8.10, §8.12, §8.13), the revoked set (§8.6), the
  sNonce and ticket sets (§8.11), and the observer's places and listener (§8.11, revision 4 §7.5 and §11.2) are all
  bounded, each with an A13 term in the PR that adds it (B5, B6).
- **Backward compatibility.** Old clients keep mining and appear as *no presence*. `network.pocol.json` is untouched.
  A node that never adopts a configuration, has no consent, or is not mining makes no presence contact (§8.13).
- **Forward compatibility.** Every document carries a schema tag, every signature a versioned domain tag, every
  message a wire version. Unknown keys, unknown message types and other versions are refused, never ignored: a new
  field or message needs a new schema, tag or wire version, published alongside the old one until clients upgrade
  (a `v2` file served next to `v1`, a `v2` message accepted by observers that still accept `v1`).
- **Federation is already in v1** (§8.15): tiers, `federatedInDraw`, `majorityAt` and `aggregators` exist, so moving
  from one observer to several, or adding federated observers later, needs configuration only.

### 8.2 Primitives and domains
- **Hash:** Keccak-256 (`hashes::keccak256`). **Signature:** 65 bytes `r ‖ s ‖ v`, secp256k1 over a 32-byte digest,
  `v` ∈ {0, 1}, low-s; shape and range checks of `hashes::check_sig_shape` in its order (length, r range, s range,
  high-s, v), recovery by `hashes::recover_address`. Signers use RFC 6979 (`txsign::Key::sign_hash`), so every
  signature in the vectors is reproducible byte for byte. **Address:** `keccak256(pub64)[12..]`.
- **Binary integers** in preimages: `be64` (8 bytes, big-endian). An observer id in a binary preimage is one length
  byte followed by its ASCII bytes.
- **Domain prefix:** `D(tag) = 0x19 ‖ ASCII(tag) ‖ 0x0a`, as the consensus tags `PoCol template` and `PoCol winner` in
  `hashes.rs`. No tag contains `0x0a`, so prefixes are prefix-free, and every tag differs from the consensus ones
  (checked by the vectors).

| Tag | Signed by | Digest |
|---|---|---|
| `PoCol observer config v1` | root keys | `keccak(D ‖ body bytes)` of a configuration (§8.4); also `keccak(D ‖ cjson(statement))` of a rotation statement, told apart by its schema tag (revision 4 §6.2) |
| `PoCol observer revocation v1` | root keys | `keccak(D ‖ body bytes)` of a revocation notice (revision 5 §2.4) |
| `PoCol presence challenge v1` | observer key | `challengeDigest = keccak(D ‖ rlp([2, 1, chainId, genesisHash, observerId, keyAddress, configSequence, anchorHash, anchorTime, notAfter, cNonce, X, sNonce]))`: the Challenge list without its last item (revision 5 §3.2) |
| `PoCol presence v1` | miner key | `keccak(D ‖ be64(chainId) ‖ genesisHash ‖ challengeDigest ‖ record)` (revision 5 §3.2 item 3.5) |
| `PoCol presence attestation v1` | observer key | `keccak(D ‖ rlp(batch without its signature))` (§8.12), empty batches included |
| `PoCol presence ticket v1` | HMAC-SHA256, observer's local secret | the ticket MACs (§8.11); never leaves the observer as a key |
| `PoCol presence header v1` | — | revision 4's once-per-anchor header, **retired** by revision 5's per-connection challenge; never used, never reused |

Non-signing derivations: the **beacon address** `keccak("PoCol observer beacon v1")[12..]`; the **assignment score**
`keccak("PoCol presence assignment v1" ‖ 0x0a ‖ record ‖ len(id) ‖ id)` (no 0x19, not a signing domain); the
**root-set hash** `keccak(cjson(roots))`; the **body hash** `keccak(body bytes)`.

### 8.3 Canonical JSON
Configurations, rotation statements and revocation notices are signed over canonical JSON bytes. The canonical form
is the only accepted one: a reader parses with duplicate keys, floats, exponents, `NaN`/`Infinity` and non-ASCII
bytes refused, serializes the result canonically, and refuses the document unless the bytes are identical.
- objects: keys sorted by byte value, unique; no whitespace anywhere; `,` and `:` as separators;
- strings: printable ASCII (0x20–0x7e) without `"` or `\`, so there are no escapes;
- numbers: non-negative integers without sign, fraction, exponent or leading zero, at most 2^53 − 1 (the same value
  on every platform, JavaScript and C# included);
- `true` and `false`; no `null`;
- hex values: `0x` and lowercase digits, fixed length (20-byte addresses, 32-byte hashes, 65-byte signatures);
- nesting: at most 1,000 arrays and objects inside one another, counted outside strings. A deeper document is refused
  while it is parsed, with the code of the document being parsed (`envelope` for the envelope, `body-canonical` for a
  body), so every implementation decides every input. A valid body nests at most 6 levels where it is constrained.
  Golden vectors: `envelope-nesting-1001`, `body-nesting-1001` and `schema-nesting-1000` (1,000 levels parse).

### 8.4 Documents
**Envelope** (configurations and revocation notices), at most 65,536 bytes on every path (check-in, HTTPS, import,
beacon):
`{"body":"<canonical body, each quote escaped as \">","signatures":[{"root":"0x…","sig":"0x…"},…]}`, in exactly
that byte form (no other key, no whitespace, no other escape). Entries are sorted strictly by `root`, unique, at
least one, and no more than the keys of the set that must sign; every entry must verify (a bad entry refuses the
document, it is not skipped).

**Configuration body** (`observers.pocol.json`, schema `pocol-observers-v1`). All keys required, no others:

| Key | Constraint |
|---|---|
| `schema` | `pocol-observers-v1` |
| `chainId`, `genesisHash` | the node's network |
| `rootEpoch` | ≥ 1, equal to the adopted epoch |
| `sequence` | ≥ 1; stored < `sequence` ≤ stored + 2^32 |
| `issuedAt`, `notAfter` | Unix seconds; `issuedAt < notAfter`, `notAfter − issuedAt` ≤ 200 days (revision 5 §2.5: 180-day validity, renewal every 90 days) |
| `roots` | `{"keys":[2–7 addresses, sorted, unique, non-zero],"threshold":2..len}` (production: 3 keys, threshold 2) |
| `rotation` | ≤ 16 rotation statements since the epoch's compiled root set (§8.5) |
| `policy` | the eight keys of the bounds table below |
| `geoip` | `{"minRelease":"YYYY-MM"}` only (revision 5 §2.6; the revision 4 SHA-256 pin is gone) |
| `configUrls` | 1–4 unique `https://host[/path]` URLs: `host` as an endpoint hostname (§8.9), path characters `A–Z a–z 0–9 . _ ~ / -`, no `//`, port, user information, query or fragment, at most 200 characters |
| `observers` | 1–64 entries, below |
| `aggregators` | ≤ 8 entries `{"id","url"}`, unique ids, HTTPS URLs as above |

**Observer entry** (all keys required): `id` (1–32 of `a–z 0–9 -`, not starting or ending with `-`, unique);
`operator` and `label` (1–64 characters, display only); `tier` (`trusted` or `federated`); `keys` (`[active]` or
`[active, standby]`, distinct); `endpoints` (1–4 unique strings, §8.9); `activeFrom < notAfter`; `revoked`
(boolean). A key appears in one entry only and is never a root key.

**Compiled bounds** (revision 4 §6.2, revision 5 §2.5; the configuration tunes within them, never beyond):

| Policy key | Default | Bound |
|---|---|---|
| `intervalSec` | 600 | 300–3600 |
| `jitterSec` | 120 | 0 – `intervalSec`/4 |
| `freshSec` | 1800 | `intervalSec` – 3·`intervalSec` + `jitterSec` |
| `observersPerCheckin` | 2 | 1–2 (3 only in majority mode, §8.8) |
| `majorityAt` | 3 | 3–64 |
| `retryCapSec` | 300 | 30–300 |
| `configFetchSec` | 86400 | 21,600–604,800 |
| `federatedInDraw` | false | boolean |

**Rotation statement** (an element of `rotation`): `{"signatures":[entries],"statement":{"chainId","genesisHash",
"index","newRoots","oldRootSetHash","rootEpoch","schema":"pocol-observer-rotation-v1"}}`, signed over
`cjson(statement)` under the configuration tag, by the threshold of the old set **and** the threshold of the new set
(a root in both counts for both; entries may name any key of either set). `index` runs 1, 2, … without gaps;
`chainId`, `index` and `rootEpoch` are integers (`true` is not 1); `newRoots` follows the `roots` rules.

**Revocation notice** (schema `pocol-observer-revocation-v1`, its own tag): body
`{"chainId","genesisHash","key","rootEpoch","rootSetHash","schema"}`, all required; `rootSetHash` is the hash of the
root set that signs it. Pre-signed at enrollment for the active and the standby key, stored in different places, and
re-signed at every root rotation and root-epoch release (revision 5 §2.4).

### 8.5 Configuration acceptance
Context: the adopted root epoch, root set and highest sequence (0 before any adoption), the revoked set, all stored
atomically in the home; `now = max(wall clock, timestamp of the synced head)`, so moving the clock back cannot revive
a file. The checks run in this order; the first failure refuses the document with its code (the vectors expect these
codes). Every check before the rotation walk is cheap, and no configuration signature is recovered before the entry
check.
1. `size`: 1–65,536 bytes. `envelope`: strict JSON object of the envelope shape. `body-canonical`: a non-ASCII
   character or backslash in the body. `envelope-canonical`: the envelope's byte form. `body-canonical`: a body that
   is not canonical (§8.3).
2. `schema`, then `fields` (the top-level key set and types).
3. `chain`, `genesis`, `epoch` (equal to the adopted epoch; a higher one arrives only with a release, a lower one is
   never adopted).
4. `roots-format`; `fields` for a zero `rootEpoch` or `sequence`; `fields` for the key set and types of `policy`,
   then `policy` for its values; `observers` for their count; then entry by entry, in order: `fields` (key set),
   `observers` (types, values, duplicates, root keys), `endpoint`; then `url`, `geoip`, `aggregators`, `rotation`
   (more than 16).
5. `sequence-old`, `sequence-jump`, `time-order`, `issued-future` (`issuedAt` > now + 600 s), `expired`
   (`notAfter` ≤ now), `validity`.
6. `rotation`: walk from the adopted set. If the adopted set's hash equals the `newRoots` hash of statement k (the
   last such k), start after k; else if it equals statement 1's `oldRootSetHash`, start at 1; with no statements, the
   result is the adopted set; otherwise refuse. Every statement's fields and values (chain, genesis, epoch, index,
   `newRoots`) are checked, walked or not; each statement walked must also name the current set's hash and carry
   valid signature entries for both thresholds. `roots-mismatch`: `roots` must equal the resulting set R.
7. `sig-entries` (every entry's root in R, sorted, unique, ≤ |R|), `sig-invalid` (shape or recovery), `threshold`.
8. Beacon only: the non-expansion rules of §8.7.

On acceptance the node stores, atomically, R, the epoch and the sequence; the adopted configuration replaces the
previous one. A listed key that is in the revoked set is treated as revoked (`valid-revoked-key-still-listed`). A
release with a higher compiled root epoch replaces the stored roots and resets the stored sequence to 0, and keeps
the revoked set; a binary with a lower compiled epoch than the stored one keeps the stored roots, epoch and
sequence (revision 4 §6.2).

### 8.6 Revocation acceptance
`size`, `envelope`, `envelope-canonical`, `body-canonical`, `schema`, `fields`, `chain`, `genesis`, `epoch`,
`root-set` (`rootSetHash` must equal the adopted set's hash: a client that adopted a rotation ignores a superseded
notice, which still serves clients that have not), `sig-entries`, `sig-invalid`, `threshold`, `revoked-full`. A
verified notice adds its key to the revoked set, even a key absent from the adopted configuration; a revoked key is
never re-admitted. Notices only remove trust. **Bound:** each revoked key is stored with the root epoch under which it
was revoked. Keys that the adopted configuration does not list when their notice arrives are kept up to 1,024 per root
epoch; beyond that, a notice for another unlisted key under the same epoch is refused (`revoked-full`). A notice for
a listed key is always accepted. The set, stored with the roots, survives a root-epoch release (revision 5 §2.4), and
junk added under stolen roots of an old epoch never blocks notices under the new one.

### 8.7 The chain beacon
- **Transaction.** An ordinary transaction to the beacon address, from any sender, with any value; its calldata is
  `"PoCol beacon v1" ‖ 0x0a ‖ kind ‖ document`, kind `0x01` (configuration) or `0x02` (revocation notice), document
  ≤ 65,536 bytes. Codes: `beacon-to`, `beacon-prefix` (also for a kind byte with no document), `beacon-kind`,
  `size`. Authority comes only from the signatures; the sender, value and receipt status grant nothing.
- **Reader** (B3; revision 5 §2.3). Walks the canonical chain from a stored (height, hash) cursor, rewinding to the
  fork point after a reorg; at startup from the release's compiled start height. Pre-filter, on a document whose
  envelope and canonical body parse, before any recovery and in this order: a configuration under another root epoch
  (`skip:epoch`) or with a sequence outside (stored, stored + 2^32] (`skip:sequence`); a notice for a key already in the
  revoked set (`skip:revoked`); any document with a signature entry for a key outside the current root set
  (`skip:roots`). A document that does not parse is refused by full verification with its code. Every other
  candidate is verified; none is dropped for budget, and the cursor never passes an unverified candidate. Adoption
  is monotone, so a reorg needs no undo.
- **Non-expansion** (revision 5 §2.2, made precise). The baseline is the adopted configuration of the current root
  epoch or, if there is none (a fresh install, or just after a release raised the epoch), the release's compiled
  default, used as the baseline even when it has expired. With no baseline the beacon adopts no configuration
  (`beacon-new-key`). A configuration from the beacon is adopted only if, after passing §8.5, it passes rule 1, then
  rules 2–7 for each entry in order, then rules 8–10:
  1. carries no new rotation and keeps the baseline's root set (`beacon-rotation`);
  2. lists only keys that the baseline lists under the same observer id (`beacon-new-key`);
  3. keeps revoked every entry the baseline marks `revoked` (`beacon-unrevoke`);
  4. lowers no entry's `activeFrom` (`beacon-activate`);
  5. adds no endpoint to an entry (`beacon-endpoint`): every consenting miner assigned to it would dial the new host
     and reveal its IP; observers move by DNS and their local S instead (revision 5 §3.2 item 7);
  6. turns no entry from federated to trusted (`beacon-tier`);
  7. keeps each entry's `operator` and `label`, which the consent and observer lists show (`beacon-display`);
  8. does not switch `federatedInDraw` on (`beacon-federated`);
  9. adds no configuration URL (`beacon-url`) and no aggregator (`beacon-aggregator`), which would expose the IPs of
     consenting devices or their attestations;
  10. does not lower `geoip.minRelease` (`beacon-geoip`).

  What remains possible is revision 5 §2.2's list (revoking or removing entries, swapping active and standby,
  changing policy within the bounds, extending the file's or an entry's `notAfter`) plus changes that only narrow
  trust, exposure or availability: removing endpoints, URLs, aggregators or a standby key, a tier downgrade, a later `activeFrom`, a
  shorter entry, and a higher `minRelease`. Anything else arrives only through check-ins, HTTPS or manual import.
- **Synced before check-in:** the head is less than 180 s old, the walk has reached the head, and a signed
  (non-fallback) block lies within the last N blocks (N set by the G2 measurement).

### 8.8 Eligibility, sticky sets and failover
- **Eligible observers at now:** not `revoked`, active key not in the revoked set, `activeFrom ≤ now < notAfter`,
  and trusted unless `federatedInDraw` is on.
- **Order:** by assignment score (§8.2), as a 256-bit big-endian integer, descending; ties by id.
- **Sticky set:** the first 3 in majority mode (at least `majorityAt` trusted eligible observers), otherwise the first
  `observersPerCheckin`, never more than are eligible. The rest are the failover order. Evidence from a failover
  observer never counts towards corroboration or a majority (revision 5 §3.2 item 6).

### 8.9 Endpoints, DNS and the answer filter
- **Endpoints** (revision 5 §3.2 item 1): `hostname:port`, `IPv4:port` or `[IPv6]:port`. Hostname: lowercase LDH
  labels of 1–63 characters, not starting or ending with `-`, no `xn--` (no IDN), at least two labels, the last
  starting with a letter (so no numeric form such as `8.8.8.0x8`, which `getaddrinfo` would parse as an address
  without DNS), at most 253 characters, no trailing dot. A host whose last label starts with a digit must be an IPv4
  literal. Port 1–65535 in decimal without leading zero. IPv4 literals in dotted decimal without leading zeros and
  accepted by the filter; IPv6 literals bracketed, in RFC 5952 form without a zone id, and native accepted addresses
  only (no NAT64 literal). The owner tool refuses IP literals without an explicit
  acknowledgement (B2), because a signed file can be copied onto the beacon and become permanently public.
- **Answer filter** for every resolver answer and every IP literal, built on `net::group_of`: IPv4 when it has a
  group; `64:ff9b::/96` when the embedded IPv4 has a group; other IPv6 only inside 2000::/3, outside 2002::/16 (6to4)
  and 2001::/32 (Teredo), and with a group. Everything else is refused (private, loopback, link-local, documentation,
  benchmarking, multicast, mapped and SIIT forms, 200::/7, …). The vectors pin the class of 42 addresses.
- **Resolution** (B6): the standard library resolver on the check-in thread only, under one deadline per round; the
  accepted answers in resolver order without duplicates, at most 4, each dialled with a 5 s timeout. The address that
  last produced a verified challenge is cached; the name is resolved again after a failure, a wrong-address result or
  24 hours. DNS establishes no trust: only the per-connection challenge does.
- **X**, the dialled address: the 16-byte IPv6 form (IPv4 as `::ffff:a.b.c.d`) and the port, big-endian, 18 bytes
  (the P2P `Addr` record form). The observer keeps S, its own public IP:port values, including the `64:ff9b::/96`
  form of its IPv4.

### 8.10 Wire
On the observer's check-in port, never the P2P port. Frames are `be32(length) ‖ RLP list`, strict canonical RLP
(`rlp.rs`), at most 512 bytes, or 65,552 for a Config; the length alone refuses a larger frame. Every list is flat
(a nested list is `rlp`) and starts with `type, version` (version 1). Codes: `frame`, `rlp`, `type` (not expected at
this step), `version`, `arity`, `field` (wrong size, value or character set; never a decoding crash).

| Type | Message | Fields after `type, version` |
|---|---|---|
| 1 | Hello (miner) | `cNonce` 32, `X` 18, `ticket` 0–64 opaque bytes |
| 2 | Challenge (observer) | `chainId`, `genesisHash` 32, `observerId` 1–32, `keyAddress` 20, `configSequence`, `anchorHash` 32, `anchorTime`, `notAfter`, `cNonce` 32, `X` 18, `sNonce` 32, `sig` 65 |
| 3 | Presence (miner) | `record` 20, `sig` 65 |
| 4 | Result (observer, unsigned) | `status` (0 accepted, 1 retry, 2 not eligible, 3 refused, 4 wrong address, 5 unsupported version), `retryAfter` ≤ 300 s, `ticket` 0–64 |
| 5 | GetConfig (miner) | `fromRootSetHash` 32, `haveSequence` |
| 6 | Config (observer) | `kind` (1 configuration, 2 revocation notice), `document` 1–65,536 bytes |

Flow: Hello → Challenge → either Presence → Result, or GetConfig → Config…; then close. A Hello whose X is not in S
gets Result 4 with no signature (`x-not-local`), charged to the source group. Retry-after is honoured only after a
verified Challenge and capped at 5 minutes.
- **Configuration fetch** (revision 4 §6.3). A miner sends GetConfig instead of Presence when the Challenge's
  `configSequence` is above its stored sequence, at most once per (observer, advertised sequence), and not again from
  that observer for 24 hours after a fetched configuration failed verification. So that notices published without a
  new configuration also reach clients (revision 5 §2.4: notices are served through check-ins), a miner may also
  send GetConfig at an equal sequence, at most once per observer per `configFetchSec`. `fromRootSetHash` is the hash
  of the miner's adopted root set and `haveSequence` its stored sequence. The observer answers with one Config of
  kind 1 (its adopted configuration, which carries the rotation chain) only if that is newer than `haveSequence`,
  then up to 16 Config frames of kind 2 (the most recently published or received revocation notices it holds that are signed by the
  set `fromRootSetHash` names or by its current set), then closes. The miner verifies the configuration (§8.5,
  channel check-in) first, then each notice (§8.6) against the set it has adopted by then; a notice refused with
  `root-set` or already known is ignored, and only a refused configuration starts the 24-hour rule. A connection that
  fetched sends no record.
- **Expired file** (revision 4 §6.3). A client whose adopted file expired connects to the endpoints of that file for
  GetConfig only: it accepts the entry's active or standby key and ignores the expiry of the file and of the entry,
  but not revocation; one failed Challenge or fetch ends this path and the client falls back to the HTTPS download.
  It never sends a record or a signature until it holds an unexpired file.
- **Schedule** (revision 4 §7.5, unchanged): a random phase per node; each interval drawn from `intervalSec ±
  jitterSec`; the first check-in 0–2 minutes after start, and after a reconnect only if the last success is older
  than one interval; failover to the next observer after 30–90 s; backoff capped at `retryCapSec`; return to the
  sticky set once its observer answers again.
- **HTTPS download** (revision 4 §6.3, by the platform layer, never by `pocold`): every URL in `configUrls`, in random
  order with a short random gap, once per `configFetchSec` with jitter and when the file expired; `User-Agent: PoCol`,
  no cookies and no identifier; at most 65,537 bytes read, a larger answer refused; each answer written atomically to
  `<home>/incoming/observers.<n>.json`. The engine opens each without following symlinks, requires a regular file of
  at most 65,536 bytes, verifies it as in §8.5 (channel HTTPS), adopts the valid one with the highest sequence and
  deletes them all.

### 8.11 Challenge, presence and replay protection
- **Miner checks a Challenge** (closing without sending anything on failure): `chain`, `genesis`, `observer-id` (the
  entry whose name or address it dialled), `observer-key` (the active key; the standby only for a configuration
  fetch), `observer-revoked`, `observer-inactive`, `cnonce-echo`, `x-echo`, `lifetime`
  (`anchorTime < notAfter ≤ anchorTime + 240 s`), `stale` (`notAfter` more than 300 s before now, or `anchorTime`
  more than 300 s after it), `challenge-sig`.
  On the expired-file path the entry's window is not checked (`observer-inactive`), its revocation still is.
  The miner also refuses an anchor it knows is not canonical: one whose time lies inside its own canonical window of
  §8.22 item 5 but that is none of its blocks (`anchor-not-canonical`); an anchor it cannot place is not verified.
- **Observer issues a Challenge** (revision 4 §7.2, §7.4): the anchor is the newest canonical block of its node, and
  the observer moves to a new anchor at least once a minute; `notAfter` ≤ `anchorTime` + 240 s; it never issues a
  Challenge when now + 2 s would pass `notAfter` (so an anchor older than about 238 s is never used), and answers
  Result 1 instead. `observedAt` is the observer's clock when it verifies the Presence.
- **Observer checks a Presence:** `replay` (sNonce answered before), `late` (more than 2 s after the Challenge),
  `expired` (after the Challenge's `notAfter`: the aggregator would refuse it as `observed-late`), `presence-sig`
  (shape), `record-mismatch` (the signature must recover to `record`), `not-eligible` (the snapshot). An sNonce is
  remembered until its Challenge's `notAfter`, after which `expired` refuses it anyway.
- **Admission** (revision 4 §7.5 and §11.2, unchanged): at most 256 places held about 3 s each, an event-driven
  listener or a small fixed pool (never one thread per connection), places and recoveries shared per source group
  (IPv4 /16, IPv6 /32, counted under an hourly-keyed hash) under global ceilings, a 500 ms pre-ticket stage, a
  reserved share of recoveries for ticket holders, and failures charged to the source group, never to a record.
- **What each binding stops:** cNonce and X in the observer's signature stop header replay and relays (revision 5
  §3.2 item 4: a relay keeping X is refused by S, a relay rewriting X breaks the echo); the challenge digest in the
  miner's signature binds observer id, key, anchor and both nonces, so a proof made for one observer or connection is
  useless elsewhere; sNonce is single-use and answered within 2 s; the anchor bounds the attestation's time (§8.12).
- **Ticket** (opaque to the miner; recommended observer format, 56 bytes): `ticketId` 16 ‖ `be64(expiry)` ‖ macA 16 ‖
  macB 16, with `base = D(ticket) ‖ be64(chainId) ‖ genesisHash ‖ len(id) ‖ id`,
  `macA = HMAC(secret, base ‖ 0x01 ‖ ticketId ‖ be64(expiry))[..16]`, checked at Hello for admission priority, and
  `macB = HMAC(secret, base ‖ 0x02 ‖ record ‖ ticketId ‖ be64(expiry))[..16]`, checked at Presence. A ticket id is
  consumed at Hello and remembered until expiry; the observer caps a ticket's lifetime and the number of remembered
  ids with constants that B5 sets with an A13 term. It carries no record. The miner keeps one ticket per observer in
  memory, presents it only to that observer, drops it 7,200 s after it arrived, and keeps it when a Result carries
  no new ticket (§8.22 item 7).

### 8.12 Attestations and batches
- **Attestation** (13 byte strings): `record` 20, `country` exactly 0 bytes (not locatable) or exactly 2 bytes (two
  upper-case ASCII letters); these are the only two allowed lengths, not a range, so a 1- or 3-byte country is a
  size error (`batch-shape`), `dbRelease` 7 (`YYYY-MM`), `observedAt`, `configSequence`, `challengeKey` 20 (the key that signed the
  Challenge), `anchorHash` 32, `anchorTime`, `notAfter`, `cNonce` 32, `X` 18, `sNonce` 32, `minerSig` 65: the fields
  that recompute the challenge digest, so the aggregator verifies the miner's signature itself, also for attestations
  made before an active/standby swap. X is the observer's own address, never the miner's. No IP is in any
  attestation, table, log or the address book.
- **Batch:** `[1, chainId, genesisHash, observerId, keyAddress, batchSeq, createdAt, [attestations], sig]`, at most
  200 attestations and 65,536 bytes, canonical RLP nested three deep (a deeper list is `batch-rlp`); an empty batch
  is a heartbeat, and each observer sends at least one per interval (revision 4 §7.5). Batch codes, in order:
  `batch-size`, `batch-rlp`, `batch-shape` (arity, or any field of the batch or of an attestation of the wrong size or
  type: the whole batch is refused), `batch-network`, `batch-key-unknown`, `batch-key-revoked` (the node's adopted
  configuration and revoked set, beacon adoptions included), `batch-sig` (active or standby key of the entry),
  `batch-stale` (`createdAt` outside now − `freshSec` … now + 60 s), `batch-replay` (`batchSeq` not above the last
  one this aggregator accepted for that observer and key; final for that batch). Batches come only from configured
  observers, under a per-observer rate and size cap.
- **Observer side:** `batchSeq` strictly increases per (observer, key) across restarts: persisted atomically before a
  batch is sent, as `max(last persisted + 1, createdAt · 2^16 + counter)`, so a clock step back never reuses one. Batches are sent in
  `batchSeq` order with at most one unacknowledged batch outstanding; on a transport failure, `batch-stale` or
  `batch-replay` the observer re-signs the still-unacknowledged attestations in a new batch with a higher `batchSeq`
  and a new `createdAt`. Any other refusal of a whole batch is an observer fault: the observer drops that batch and
  reports it, so one malformed attestation cannot block its stream. The aggregator keeps the last accepted
  `batchSeq` per (observer, key) across its restarts.
- **Each attestation** (refused alone, the rest of the batch stands): `attestation-key` (the challenge key is not a
  key of the entry, or is revoked), `duplicate` (an sNonce already accepted, in this batch or an earlier one),
  `anchor-not-canonical`, `observed-early` (before anchor time − 60 s), `observed-late` (after anchor time + 300 s or
  after `notAfter`), `observed-future` (more than 60 s after the aggregator's now), `observed-stale` (more than
  `freshSec` before the aggregator's now: old proofs cannot be re-batched), `lifetime`, `db-format`,
  `db-below-min` (below `geoip.minRelease`), `db-too-old` (more than two calendar months older than `observedAt`'s
  UTC month), `db-future` (later than the current UTC month), `country-format` (two bytes that are not upper-case
  ASCII letters), `miner-sig`; otherwise `located` or
  `not-locatable`. Accepted sNonces are remembered until at least their `notAfter` + 11,700 s (the compiled maximum
  `freshSec`, 3 · 3600 + 900), so everything `observed-stale` admits under any configuration is covered by
  `duplicate`.
- **Retention:** batches leave within 1 minute and are deleted once acknowledged, or unsent after `freshSec` (30
  minutes at the default; revision 4 §8), with a cap on the number held.

### 8.13 Consent and the check-in gate (option A)
- **`presence.json`** in the engine home, written by `set_presence` / `pocol presence on|off` as
  `{"consent":"on"|"off","disclosureVersion":N}`. Fail-safe reader: consent is on only for a file of at most 4,096
  bytes holding a JSON object with exactly these two keys, `consent` exactly `"on"` and an integer
  `disclosureVersion` equal to the current one. A missing, empty, truncated, duplicated-key, BOM-prefixed, older,
  newer or otherwise different file means off. Nothing is pre-selected: the apps' role switch and the Linux installer
  require an explicit choice. The engine re-reads the file while running; switching to *Wallet only* or turning
  consent off stops check-ins at once (revision 4 §12.2).
- **The gate** (revision 5 §4.2): any presence network activity (check-ins, DNS lookups of observer names, the
  configuration fetch over HTTPS or GetConfig, and the Linux `fetch-wanted` marker) needs all four of: the record is
  eligible at the head, the device is in the miner role, consent is on, and the mining key is armed. A check-in also
  needs the synced rule (§8.7) and an unexpired adopted configuration. With mining off, presence adds exactly
  nothing.

### 8.14 Privacy
- Country-level network location only: no GPS, no location permission, no precise location; the label says
  "network country", which a VPN, proxy or carrier changes.
- The IP exists only in the open socket and the check-in code (about 3 s), is never written to a table, attestation,
  log line (even with `--log`) or the address book, and never reaches the aggregator; source groups are counted under
  an hourly-keyed hash. No per-miner location history is stored by observers or the aggregator.
- **Owner decisions of 2026-11-29**, recorded with this PR: a single consenting miner may appear on the country map;
  the residual risk that the published per-epoch counts, combined with public chain data, let third parties infer
  that miner's country (and keep their own history of it) is accepted, **provided** it is disclosed explicitly and
  the miner gives informed consent (revision 5 §5.3); network-node counts stay without two-epoch confirmation; the
  Operator Reporters stay disabled; the D1 deployment is deferred.
- **Live-map contract** (revision 5 §5.2, implemented by D1): the singleton acceptance holds only with located-miner
  counts in fixed 30-minute epochs, two-epoch confirmation for appearances and rises, and no per-country blocks,
  rewards, activity or "connected" on the live map. Because the D1 deployment is deferred, no observer may be enabled
  and no miner located (gate G5) before D1 is deployed (revision 5 §5.2 item 6).
- The disclosure (revision 5 §5.3, D5) is versioned by `disclosureVersion`; changing it asks again.

### 8.15 Multiple observers and federation
One observer (model A) is a configuration with one entry; two give failover and *conflicting* detection; three or more
trusted give majority mode; federated observers enter the draw only with `federatedInDraw` and then never place a
miner alone (revision 4 §9.2). All of it is configuration: adding, revoking or replacing observers needs no client
release. Aggregators are listed for observers; remote intake (D4) uses the same batch format.

### 8.16 Vectors and self-checks
`prototypes/pocold/tests/data/presence-vectors.json` (LF, ASCII, `-text` in `.gitattributes`) is generated by
`prototypes/pocold/tests/presence_vectors.py` (standard library only), which builds each vector from a valid base and
one named mutation, then runs it through an independent reference checker of §8.5–§8.13. Every vector states its
intent: by its name (`valid…` accepts; any other name maps to one expected code or skip), by the verdict list of each
batch, or by an explicit `intent` field (answer filter, endpoints, URLs, consent, gate) or intended sticky-set size
(assignment). Generation fails unless every checked outcome matches its intent. Groups: keys, domains, root sets, configurations (positive, canonical-form, field,
bound, endpoint, time, rotation, epoch and signature cases), revocations, beacon transactions, frames, Hellos,
Challenges, Presences, batches, the answer filter, dialling, endpoints and URLs, assignment, tickets, consent and the
gate, and the signature records. Test keys come from public labels and must never be used elsewhere.
- `python3 -B prototypes/pocold/tests/presence_vectors.py --check` regenerates the file in memory, compares it byte
  for byte, re-checks every vector, and verifies the two source documents against `SHA256SUMS.txt` (CI, Linux and
  Windows).
- `cargo test --release --test presence_vectors` checks the file against the node's own primitives: test keys,
  domains, root-set hashes and the beacon address; every recorded signature (digest, `recover_address`, and the
  RFC 6979 bytes of `txsign::Key`); every signature entry of every configuration, revocation and beacon document,
  recomputed from its body; challenge, presence and batch digests from the frames, and the miner signature of every
  accepted attestation from its own fields; the answer-filter classes against
  `net::group_of`, X, dialling, assignment scores and order, and the ticket MACs (CI, Linux and Windows).
- B2–B6 load the same file and must reproduce every `expect`.

### 8.17 Choices fixed by B1 (for review)
Revision 4 called its formats drafts. B1 fixes these details, each consistent with revisions 4 and 5:
1. The canonical JSON subset (§8.3): no escapes, ASCII, integers ≤ 2^53 − 1.
2. The envelope's single byte form; signature entries sorted, unique, and all required to verify.
3. Rotation statements as `{statement, signatures}` objects inside the body, signed over `cjson(statement)` under the
   configuration tag (revision 4: "the configuration domain with its own schema tag"); indices from 1; the walk's
   starting rule; a root in both the old and the new set counts toward both thresholds.
4. Root sets of 2–7 sorted keys and the root-set hash definition.
5. Bounds that revision 4 left open: jitter ≤ interval/4, freshness ≥ interval, `observersPerCheckin` 1–2,
   `majorityAt` 3–64, retry cap ≥ 30 s, configuration fetch every 6 hours to 7 days, and the counts of observers,
   keys, endpoints, URLs, aggregators and rotation statements.
6. Observer keys unique across entries and never root keys.
7. The endpoint and URL grammar (§8.9).
8. The beacon's calldata prefix and kind byte; sender, value and status ignored; the pre-filter's skip codes; the
   non-expansion rules of §8.7 made precise: rule 2 requires the same observer id, and rules 3–8 close un-revoking an
   entry, an earlier `activeFrom`, an added endpoint, a tier upgrade, the federated switch and new download or
   aggregator hosts.
9. The wire framing (flat lists), type numbers, Result codes, the Config `kind` that also carries revocation notices,
   and the rule that a configuration fetch and a Presence never share a connection (a 64 KiB transfer cannot fit
   the 2 s Presence deadline); GetConfig's `haveSequence`, the equal-sequence fetch for notices, at most 16 notices
   per fetch, and the order in which a fetched configuration and notices are verified.
10. The ±5-minute clock tolerance of the Challenge check, the newest-block anchor rule, the observer's `expired`
    check and the definition of `observedAt`.
11. The attestation (with its challenge key) and batch formats, their sizes, caps and nesting, `batch-stale`,
    `batch-replay` with the observer's sequencing rules, `duplicate`, `observed-future`, `observed-stale`,
    `observed-late` also after `notAfter`, and `db-too-old` in calendar months.
12. The ticket's two MACs: revision 4's single `MAC(record ‖ expiry ‖ ticketId)` cannot be checked at Hello, which
    carries no record.
13. The assignment score, its tie-break, and the set-size rule.
14. The fail-safe `presence.json` reader.
15. The retirement of the revision 4 header tag.
16. The binary encodings: X as 18 bytes (IPv4 as `::ffff:a.b.c.d`), the challenge digest over the RLP Challenge list
    with its type and version, `be64` integers and length-prefixed observer ids in preimages.
17. The observer id grammar and the operator and label lengths; `rootEpoch` and `sequence` of at least 1.
18. Revocation notices accepted only under the adopted root set (`root-set`), and the 1,024-key bound per root epoch
    on unlisted revoked keys (`revoked-full`).
19. The hostname rule that the last label starts with a letter, and no IPv6 zone id.
20. The answer filter's "public" defined as "`net::group_of` returns a group".
21. The beacon baseline (adopted or compiled default), the per-entry rule order, and rules 7 and 10
    (`beacon-display`, `beacon-geoip`).
22. The exact order of codes in §8.5 steps 1 and 4 and in §8.7 (the reference checker's order), pinned by the
    two-fault vectors `envelope-whitespace-and-body-escape`, `policy-before-entry-fields`,
    `endpoint-before-next-entry-fields` and `new-endpoint-before-new-key`.
23. The sNonce memory of `notAfter` + the compiled maximum `freshSec`.

### 8.18 The B2 implementation and its choices (for review)
`pocold::node::presence` (`json.rs`, `config.rs`, `store.rs`) implements §8.3–§8.7 and §8.9. Its acceptance
functions port the reference checker check by check and reproduce every `expect` of the configuration, revocation,
beacon, endpoint, URL and answer-filter vectors (`tests/presence_config.rs`). The owner tool `pocol-observer-config`
and `pocol-sign --tip` are described in `development/public-network/KEYS.md`. Nothing calls the library from the node
yet. These choices go beyond the text above:
1. **Parser bound.** Normative since owner approval (2026-12-01): §8.3 bounds nesting at 1,000 levels, the reference
   checker applies it explicitly before parsing, and three golden vectors pin it. The reference checker's parser and
   canonical serializer are iterative (explicit stacks), so it decides every input the same way on every platform,
   whatever the interpreter's recursion limit or C stack (the Windows runner's smaller C recursion limit included).
   - Most of a valid body nests at most 6 levels, but the signatures of a rotation statement that the walk does not
     reach have no shape rule (§8.5 step 6), so any bound can be observed.
   - Before the bound was normative, Python's recursion limit stopped the reference at a depth that depended on the
     interpreter, measured as follows:

     | Python | Body | Envelope |
     |---|---|---|
     | 3.11 | about 330 levels | about 990 levels |
     | 3.12 and later | about 500 levels | about 9,997 levels |

     Past its limit the reference raised a recursion error instead of refusing. With the explicit bound and the
     iterative parser and serializer, the reference and the library now decide every input the same way on Python
     3.11, 3.12 and 3.13: all three regenerate the vectors byte for byte, even with the recursion limit forced down to
     120. The iterative parser agrees with `json.loads` (with the checker's hooks) on 600,120 differential-fuzz inputs.
   - 1,000 levels need about 0.4 MB of stack in a release build and about 1.5 MB in a debug build.
   - Values the canonical form cannot hold are refused while parsing, with the code the reference checker gives them
     later: `null`, signs, fractions, exponents and integers above 2^53 − 1.
2. **The state file** is `observers-state.json` in the engine home. It is canonical JSON with schema
   `pocol-presence-state-v1` and holds:
   - the chain and genesis, the root epoch, the root set and the sequence;
   - `rotationIndex`: how many statements of the epoch's rotation chain lie behind the stored set (item 4);
   - the adopted signed document (hex);
   - the revoked keys, each with its epoch and whether it was listed when revoked;
   - since B3, the beacon reader's section (`beacon`, §8.19 item 2): its cursor and processed points, the re-check
     list and floor, the hold, the held configuration and the last sync time.

   How it is written (owner decision 2026-12-01, existing dependencies only):
   - A new temporary file (`observers-state.json.tmp`; created exclusively, mode 0600 on Unix, write-through on
     Windows) is written and flushed (`fsync`; F_FULLFSYNC on Apple; FlushFileBuffers on Windows).
   - Unix: the directory is synced before the rename (so an unfinished write survives for recovery) and after it.
     Windows: the rename is `MoveFileExW` with `MOVEFILE_WRITE_THROUGH` (std's rename as the fallback, which also
     replaces a target that a scanner holds open), then the renamed file is flushed.
   - A write that fails before the rename leaves the file and the state in memory unchanged. A sync that fails after
     the rename is reported as "durability unconfirmed" (`Note::DurabilityUnconfirmed`), never ignored silently and
     never turned into an error that would let memory and disk disagree.
   - Real power-cut behaviour on Windows is tested on a VM hard reset in the G1 drills (`KEYS.md`).
   - One process owns the file. Two states opened on one home overwrite each other's changes.

   How a power loss or a crash is recovered (`State::load`):
   - A leftover temporary file (`.tmp`, or `.merge` from an interrupted recovery) that does not decode was never
     acknowledged and is discarded.
   - One that decodes is not trusted for that alone. It must be for the same network, of no higher root epoch than
     the running release, and a successor of the main file. Its revoked keys are added (revocation only restricts).
     Its root set, position, sequence and adopted document are taken only when its root set is the stored one, or is
     reached from it by signed rotation statements walked forward (or, with the main file missing, is on the running
     release's own chain). Its sequence and position never go back, and another document under the same sequence is
     refused.
   - Some unfinished writes adopted nothing, and have a root set the running release cannot confirm (a set followed at
     load from a release, or one the release has already carried past). Such a write contributes its revocations,
     then the release's own walk moves the stored set as far as it can verify.
   - The write's root set may be left behind only if the stored set then equals it or is strictly further along the
     chain (a higher `rotationIndex`). Otherwise presence fails closed (`state`) and the file is kept, so a newer
     release can recover it. A root set or position it recorded is never dropped silently.
   - With the main file missing, a release with an empty chain confirms only its own set.
   - Anything else that fails these checks stops presence (`state`, naming the refused file) and leaves every file in
     place for the owner.
   - When nothing new has to be written, the directory is synced before the unfinished writes are removed.
   - A recovery writes through its own temporary file (`.merge`). The unfinished write is removed only once the
     merged state is in place with confirmed durability, so a crash during recovery loses nothing.
   - A corrupted main file is never repaired automatically.

   First installation or lost state:
   - After the first state file, `observers-state.created` is written; a state file from an earlier build gains it at
     its next load.
   - No state file, no usable unfinished write and no marker: a first installation (`Note::FreshState`).
   - No state file but the marker: the state was lost. Presence stays off (`state-lost`) until the owner restores the
     file or calls `State::reset_after_loss`, after which every sealed notice is imported again.
   - Losing every presence file together, marker included (a wiped home or a new device), cannot be told from a
     first installation. Such a node starts from its release's anchors (its compiled default carries the current
     chain) and gets its revocations back from the sealed notices and, once B3 exists, from a beacon re-scan.
   - A fresh state, and a root epoch raised by a release, are written when the state is loaded. Going back to an older
     binary therefore never brings back an older epoch's roots or adopted file.
   - These rewrites at load (and a recovery, which adds only revocations the node had already accepted) may use 4 KiB
     beyond the file bound (a root set is at most about
     350 bytes), so a recovery release still starts when the file is at its bound. If such a write fails, loading
     fails with `store` (or `revoked-store-full`, beyond that slack).
   - The compiled anchors must be values the file can hold: chain id and root epoch at most 2^53 − 1, a root epoch of
     at least 1, and a valid root set. Anything else is refused with `compiled` before anything is written.

   What the reader refuses with `state`, leaving the file untouched and never resetting it:
   - a file over 16 MiB plus the 4 KiB load slack, not canonical, inconsistent or for another network;
   - a file whose adopted document no longer verifies under the stored root set.

   Removing a refused file is not a repair. The marker then reports `state-lost`, and only the explicit reset starts
   afresh, after which every sealed notice must be imported again (`KEYS.md`).
3. **A per-epoch bound** on the revoked keys: 4,096 per root epoch, listed and unlisted together. The unlisted ones
   also stay within §8.6's 1,024. Only stolen roots can reach the bound, by adopting configurations that list fresh
   keys and revoking them.
   - **Room is reserved** for every key the baseline lists:
     - a configuration is adopted only if all its unrevoked keys still fit (`revoked-store-full`); a configuration
       whose keys are all revoked already needs no room;
     - an unlisted notice is accepted only if it leaves that room (`revoked-full`).
     So a listed key stays revocable, through every channel, except in the two cases below.
   - **A release with a higher root epoch starts with an empty allowance.** Junk under a compromised epoch does not
     block the next epoch's configurations or notices, except at the file bound below.
   - **Exception 1, the whole file.** The file stays under 16 MiB, apart from the load-time rewrites of item 2 (at
     most 4 KiB more). That is some 40 to 50 separately compromised root
     epochs, each filled to its bound, and each needing its own release (about 50 at realistic epoch numbers; an
     entry is 76 to 93 bytes, depending on the digits of its epoch). Past it the writer refuses every change that
     grows the file with `revoked-store-full`, a listed revocation included, rather than write a file the reader would
     refuse. Nothing is weakened silently. A remedy needs an owner decision and is not part of B2.
   - **Exception 2, compiled defaults.** A compiled default is not adopted, so no room is reserved for it. While
     nothing is adopted in an epoch, each same-epoch release that changes the default can bring up to 128 new listed
     keys. A listed notice is accepted up to 128 keys beyond the epoch's bound, and the reader allows the same. Only
     some 24 such releases in one epoch, without any adoption, could exhaust that slack.
   - No limit drops a revoked key or lets a configuration re-admit one.
4. **"Listed" before any adoption** means the keys of the compiled default configuration of the current epoch,
   whatever its root set. A compiled default must verify under the compiled roots, and its rotation, if any, must not
   lead away from them.
   - **Following a rotation at load.** A release of the same epoch after a rotation compiles the new roots and a
     default carrying the rotation. When nothing is adopted, loading the state walks that rotation from the stored set
     (signatures checked), stores the compiled set and its position, and writes them.
   - **Only forward.** §8.5 lets a chain return to an earlier set, so the stored set alone does not say where in the
     chain a node is. The state therefore records `rotationIndex`: the length of the longest chain known to end at
     the stored set. It only grows within an epoch.
     - A fresh state records the compiled default's chain length.
     - At every load of the same epoch, adopted or not, the running release's default raises it to the stored set's
       last position in the default's chain. The release is trusted for this, since a higher position only ever
       blocks walks.
     - An adopted configuration records its chain length when that is longer.
     - A release without a default knows no position and records 0. It may therefore compile only the epoch's first
       root set, before any rotation; every later release of the epoch carries a default.
     - The walk at load starts only at or after `rotationIndex`, so an older release run after the chain returned to
       a set never walks the stored set back onto a retired one.
     - A configuration that would move the stored set must also walk from at or after `rotationIndex`; otherwise it
       is refused with `rotation-back`. This is a store rule beyond §8.5 (the stateless rules, and the B1 vectors,
       are unchanged). It stops a chain cut short before a return to an earlier set, signed by the set retired since,
       from moving the node back. Configurations that carry the whole chain since the epoch's first compiled set, as
       `KEYS.md` prescribes, always pass.
   - **Baseline.** The default is the beacon's baseline only while the stored set equals the compiled one. Otherwise
     (a default missing earlier statements, an older release run after a rotation) it is not, and the state reports
     it (`baseline_note`) instead of staying silent. A binary of an older root epoch, run after a root-epoch release,
     has no default of the stored epoch and no listed keys; `baseline_note` reports that too. HTTPS, check-ins and import still work, and the default's keys
     stay listed, so they stay revocable when the unlisted allowance is full.
   - An adopted configuration carries its own rotation, so the stored set is then left to it.
   - **Known chain** (owner decision 2026-12-01, R2). When the running release's default shows the stored set
     retired (the set appears in its chain before the end), only a configuration whose rotation extends that chain
     is adopted: the same statements, in order, compared by their statement objects, and every further statement
     walked with its signatures from the release's end set, with no shortcut past a statement that returns to an
     earlier set. Otherwise it is refused with `rotation-behind`, on every channel, the beacon included. A retired set therefore never keeps or regains
     authority over a node that runs a release which knows of the rotation, adopted or not. Notices keep their own
     rule (§8.6): they only remove trust, and the owner's superseded notices must keep working.
   - **Status** (R3). `State::notes` reports:
     - a stored set behind the release's chain (`RootsBehindRelease`);
     - a stored set ahead of it, when the adopted configuration's chain extends the release's (`RootsAheadOfRelease`:
       an older release, or a node captured by stolen roots of that release's set, which only a root-epoch release
       can tell apart);
     - a stored set off it (`RootsOffReleaseChain`; with an empty release chain, any set other than the release's);
     - an older-epoch release, and a default that is not the baseline;
     - a recovered unfinished write, a fresh state, and unconfirmed durability.

     The node shows these and never stops anything else because of them.
5. **Beacon calldata gas** is 21,000 + 16 per non-zero byte + 4 per zero byte (Cancun), the exact gas of a call to
   the code-less beacon address.
6. **Isolation, and requirements for B3 and B6** (owner decision 2026-12-01, R4; recorded here, not implemented in
   B2; B3 implements the cursor, the re-scan and the hold, §8.19).
   - **Isolation.** Every presence failure (a refused document, a refused, lost or unwritable state file, an
     unconfirmed write) is a code returned to the presence code alone. It turns presence off or shows a note, and
     never stops or slows mining, consensus, transactions, wallets or normal chain synchronization. B3, B5 and B6
     keep that boundary.
   - **B3 beacon cursor.** The beacon scan position is stored inside the presence state file and written with every
     adoption or revocation. A state that goes back after a power loss rewinds the cursor with it, so the chain
     delivers the same notices again.
   - **B3 re-scan.** After any change of the stored root set, B3 re-checks the beacon candidates it skipped as
     signed by other roots, from a bounded list. Unsigned hints that are cheap to forge never trigger network fetches.
   - **B3 and B6 ordering.** After a node has been offline longer than `configFetchSec`, beacon notices apply at
     once. Beacon configurations wait until one HTTPS or check-in round has completed successfully.
   - **A failed HTTPS attempt never lowers a check.** A configuration from any channel is adopted only under every
     rule of §8.5–§8.7 and the store rules above (sequence, rotation position, known chain). Failing, timing out or
     being blocked on HTTPS never makes a stale or attacker-signed configuration acceptable, and never releases the
     wait on beacon configurations. They stay paused until a fetch succeeds, while notices keep applying.
   - **Beacon-carried root rotations stay prohibited** (§8.7 rule 1; owner decisions D7-A and 2026-12-01).
7. **Filesystem.** The engine home must be on a local journaled or copy-on-write filesystem: ext4, XFS, btrfs, ZFS,
   APFS, NTFS, or f2fs on Android. It must not be on FAT or exFAT, which can lose both names in a crash, nor on a
   network filesystem (NFS, SMB), where directory syncs may be no-ops. The node does not check this; `KEYS.md`
   gives the recovery procedures.

### 8.19 The B3 implementation and its choices (for review)
`pocold::node::beacon` implements the reader of §8.7 (revision 5 §2.3) on B2's state. It runs only when a release sets
`Limits::beacon` (its compiled presence anchors, the start height and the engine home). No release does yet (gate G3),
so merging B3 changes nothing on Mainnet or on any running node. Tests: `tests/presence_beacon.rs` (real blocks of an
in-process devnet node) and the A13 test in `tests/network_budget.rs`; B2's verdict vectors are not repeated.
1. **Threads and isolation** (§8.1).
   - A worker thread, `beacon` (4 MiB stack), alone owns the state file. Parsing, canonical-JSON checks and signature
     recovery run there.
   - The consensus thread does two bounded, panic-guarded things that never block:
     - **The hook**, after each new head (`Node::import_with`): for the newly canonical blocks above the fork point
       (at most 16, each still resident, and 256 KiB of calldata in all), it copies the calldata of transactions to
       the beacon address with the prefix, a kind byte and a document of 1 to 65,536 bytes into a queue of 4
       messages. It walks the raw transaction's leading fields only (no signature recovery). A full queue drops the
       message and flags the worker. Anything larger goes through the reads.
     - **Reads**, served as events (`Event::Beacon`) like RPC reads: at most 16 canonical blocks and 1 MiB of
       calldata per read, reduced to those copies, or the canonical hashes of at most 65 heights. One read is
       outstanding at a time: after a read times out, its answer is waited for before another is sent. An index read
       error fails the read, and the read is retried; it never counts as "not canonical".
   - Failures change only the `beacon` block of `pocol_status`:
     - a state refused at load turns presence off with its code;
     - a write that fails pauses the walk before the block it could not record, and the walk retries every 5 s;
     - a panic turns presence off.

     Block import, sync, mining, templates, transactions, wallets and other RPC continue.
2. **The cursor** (§8.18 item 6). It is stored in the state file's `beacon` section: the processed points, ascending,
   with the cursor last; older points are thinned to about two per power of two of distance, at most 64 in all.
   - A block becomes the cursor only after every candidate in it has its verdict.
   - An adoption or a revocation is written with the cursor of the block before its own.
   - The cursor alone is written every 1,000 blocks, hourly at the head, after a rewind, and when the worker stops.
   - A state that goes back after a power loss takes the cursor back with it, and the walk repeats verdicts that are
     idempotent (an applied notice is `skip:revoked`, an adopted configuration `skip:sequence`).
   - In a recovery the section of the unfinished write with the lower cursor is kept (§8.18 item 2). It is held if
     either write was, keeps the earlier sync time, and keeps the held configuration of higher sequence.
   - The administrative replay record (item 11) is merged on its own, whichever section the cursor rule keeps (Codex
     review, PR #132). The last request is that of the record with the higher creation time, then the higher id,
     with its outcome. The other record's last request becomes the one before it, so both stay refused, and the
     replay floor never goes back. Only with three distinct requests in flight across a stop is one of the two
     earlier ones left to the floor and the 600 s read window alone.
3. **Reorgs and catch-up.**
   - Every read names the hash it must follow.
   - When the cursor is no longer canonical (a reorg, a crash that shortened the chain, rebuilt chain data), the walk
     rewinds to the highest processed point that still is, else to the start height. A live reorg's fork point comes
     with the hook's message.
   - At startup the walk goes from the cursor (or the start height) to the head.
   - Adoption is monotone, so a document adopted on a branch later abandoned stays adopted (revision 5 §2.3).
4. **Re-checks** (§8.18 item 6, "re-scan").
   - These candidates may verify after a change of the state:
     - `skip:roots`;
     - a configuration skipped (`skip:epoch`) or a notice refused (`epoch`) for a higher root epoch;
     - `root-set`;
     - `revoked-full` and `revoked-store-full`.
   - Their block goes on a list of at most 512 (height, hash and reasons). Beyond the list, a floor height covers the
     rest, with the union of the reasons of what it covers.
   - **Scoped by reason** (owner decision 2026-12-03). Each candidate waits for one condition:
     - **roots**: `skip:roots` and `root-set`; its condition is the root set, its position and the epoch;
     - **epoch**: a higher root epoch; its condition is the epoch;
     - **room**: `revoked-full` and `revoked-store-full`; its condition is the listed keys (the sequence and the
       compiled default of the epoch) and the epoch. Revoking more keys never frees room: a revoked listed key leaves
       the reserve as it enters the count.

     The state keeps, per reason, the generation of its condition when its entries were last re-checked
     (`rescanMark`). When a condition changes, only the list entries and floor that wait for it are verified again:
     every candidate of each such block, with its reasons recorded afresh (an entry with none left is removed).
     Blocks that wait only for other conditions are not read. A block beyond the full list that waits for a new
     reason widens the floor's reasons, so nothing is dropped.
   - The pass and the walk take turns, so new blocks (and new notices) keep being processed during a pass.
   - Every read of the pass confirms that the walk's cursor is canonical at that moment. A list entry leaves the list,
     and a floor range is passed, only against such a cursor: when it is not canonical, the pass changes nothing and
     the walk rewinds first. A rewind moves a running pass back with it, and the pass records afresh what does not fit
     the list above the rewind point. The floor never goes above the cursor. Nothing is dropped on a transient view
     of the chain, and nothing is dropped for space.
   - Cost: one read per due entry, and a due floor pass reads every block from the floor to the cursor.
     **Residual:** anyone can fill the list with self-signed junk (one beacon transaction in each of 512 blocks).
     Junk signed by unknown keys waits for **roots**, so after that only a change of the root set or epoch (rotations
     and releases: rare) reads the chain again from the floor; adoptions no longer do. New notices still apply while
     it does.
   - **Recent notices first** (owner decision 2026-12-03). While the walk is behind (catch-up, or waiting to retry),
     the notices in the newly canonical blocks the hook copies are verified at once, in full, under the current root
     set, epoch and revoked set (`State::accept_notice_early`, at most 256 per head message). They are applied when
     their key is listed now, or already revoked, and only while the epoch's revoked keys stay at least the largest
     listed set (`MAX_LISTED_KEYS`) below their bound. Nearer the bound they wait for the walk: one taken early could
     leave a configuration the walk has not reached without room for its keys, which chain order would have adopted.
     Early notices are not tried while a local failure waits for its retry, and the first local failure stops them.
     - The cursor does not move. The walk reaches those blocks in order and verifies every candidate again; a notice
       already applied is then `skip:revoked`.
     - Configurations are never applied early.
     - A notice for an unlisted key also waits for the walk. A configuration the walk has not reached yet may list
       that key, and applying it early would take a place of the epoch's unlisted bound that chain order would not
       give it.
     - A notice applied early stays applied after a reorg, as it would if the walk had applied it (adoption and
       revocation are monotone). It is written durably like any revocation.
5. **Held configurations** (§8.18 item 6, "B3 and B6 ordering").
   - Configurations are held when no sync is on record (a first installation, a lost state), or when more than the
     baseline's `configFetchSec` (86,400 s without a baseline) has passed since the walk last reached a head less
     than 180 s old. This is checked at start and before each step.
   - The hold ends only on a successful HTTPS or check-in round (`Link::round_succeeded`, which B6 calls), or by the
     administrative end of the hold (item 11). Either counts as being online.
   - The offline check runs before any block gets a verdict, on the hook's fast path as well as on reads. A sync time
     in the future (a clock that was ahead) re-arms the hold.
   - While held, a beacon configuration is verified in full, including the store's adoption rules (`rotation-behind`,
     `rotation-back`, room for its keys), so junk is refused at once, but it is not adopted.
     - The highest-sequence configuration that would be adopted is kept in the state (`pending`).
     - A kept one that no longer verifies under the current state is replaced, whatever its sequence.
     - One of another root epoch or root set is dropped when the state loads.
   - When the hold ends, the kept configuration is verified again and adopted, or refused. If the adoption fails
     locally (the state cannot be written), it stays held and is retried.
   - **Residual:** a kept configuration refused at release for a reason other than a local failure (for example the
     epoch's revoked-key room, or the file bound, used up by notices during the hold) is not kept for later. The
     HTTPS or check-in round that ended the hold carries the current configuration anyway.
   - Notices always apply at once.
   - Until B6, nothing calls `round_succeeded`, so beacon configurations stay held on every node.
6. **The start height** (`Settings::start_height`, at least 1). Release rule (`KEYS.md`):
   - It is at or below the first block that could carry a document signed by the compiled roots and not reflected in
     the compiled default.
   - Keys revoked on the chain before it are marked revoked in the default.
   - A stored cursor always wins: a later release never moves it forward.
   - A fresh or reset state walks again from the start height, which re-delivers the notices published since.
7. **For B5 and B6.**
   - `Link::view` publishes the root epoch, the root set, the sequence, the adopted configuration and the revoked set
     after every change. `pocol_presenceVerify` will check observer keys against it.
   - `Link::at_head` is the "walk has reached the head" condition of the synced gate (§8.7). It is false while a
     re-check is due for any reason.
   - `Link::round_succeeded` ends the hold.
   - The worker is the state file's only owner: B6's channels will submit documents through it.
8. **Bounds and A13** (`resources.rs`; counted only with `Limits::beacon`).
   - The thread inventory gains one thread.
   - The memory model gains these terms:
     - the hook's queue;
     - one read reply, plus the block being read;
     - the worker's stack;
     - the presence state, at **64 MiB** (owner decision 2026-12-03; it was 256 MiB).
   - **Streaming codec** (owner decision 2026-12-03, A and B). The state is encoded piece by piece into an exact-size
     buffer: the same canonical bytes as the reference encoder, which builds one JSON tree. It is decoded by scanning
     the top level and parsing the revoked list one entry at a time. Nothing large is built before it is checked: at
     most the ten top-level members, each a known key and within what a valid state can hold, are taken, and each
     revoked element is at most 128 bytes (a canonical row is at most 92), so a crafted file is refused as cheaply as
     a valid one is read. The decoder checks that the bytes are canonical by
     re-encoding the result against them. Acceptance rules, error codes and the schema are unchanged.
   - A recovery classifies and merges the unfinished writes one at a time, keeping only their paths, and encodes
     the merged state once. While the merged revoked set grows, it is held to the writer's rule, plus the bytes the
     merge's authority may still free (the adopted document's). A merge past that is refused at once
     (`revoked-store-full`); the exact rule is checked once more when the merged state is written. Before, such a
     merge was refused after it was built, as `revoked-store-full` or, when a per-epoch bound broke first, `state`.
     Either way the load is refused and nothing is changed.
   - Measured peak (`tests/presence_beacon.rs`, which fails above the term) for a state at the 16 MiB bound (212,998
     revoked keys):

     | Path | Before | Now |
     |---|---|---|
     | main file plus two unfinished writes merged, checked and written, then written again | 240,218,356 B (229 MiB) | 48,533,962 B (46.3 MiB) |
     | a half-full main file, a merge file with the other half, a full temporary file | — | 46,726,343 B |
     | a full main file and an unfinished write of other keys at the bound (refused) | — | 48,533,962 B |
     | crafted 16 MiB files that are not states (long arrays, repeated keys; refused `state`) | up to 256 MiB | at most 33,559,743 B (the bounded read) |

     State resident in memory: about 14 MiB. An adoption or revocation write: about 16 MiB besides it.
   - The streaming codec was checked against the reference on the state files of the tests and on 240,000 random
     mutations of them (60,000 in the test suite): both accept exactly the same files, decode them to the same state,
     and encode the same bytes; neither panics, and a nesting bomb is refused by both.
   - G2 must confirm these figures on Android devices (owner decision 2026-12-03). Further optimizations are not
     implemented unless measurements justify them.
   - The beacon section has a reserve of 196 KiB inside the file bound. A write that grows the rest of the file past
     16 MiB less that reserve is refused (`revoked-store-full`), so the reader's progress can always be written.
9. **State file.** The `beacon` key was added under `pocol-presence-state-v1`. A file without it is refused (`state`);
   none exists anywhere, since B2 ran in no node and no release. Its keys: `admin` (the last administrative request:
   `at`, `id`, `prevId`, `sequence`, `sha256`), `anchors`, `floorReasons`, `held`, `lastSync`, `pending`, `rescan` (entries `hash`, `height`,
   `reasons`), `rescanFloor`, and `rescanMark` (`epoch`, `room`, `roots`). Reasons are a mask of roots 1, epoch 2 and
   room 4. An entry's mask is 1 to 7, and the floor's is 0 exactly when there is no floor. The reserve accounts for
   entries of up to 120 bytes.
10. **Measurements** (this repository's CI-class Linux container, release build).
   - 250 documents that pass the pre-filter but carry a forged signature verify in 12 to 17 ms. That is a full
     block's worth of calldata (185 KB), the worst an attacker without root keys can produce.
   - A value-0 beacon transaction leaves no account at the beacon address and uses exactly its intrinsic gas.
   - Catch-up: about 9,400 blocks/s, costing the consensus thread about 14 µs per block (3,000 blocks in 188 reads).
11. **The administrative end of the hold** (owner decision 2026-12-03; `node::presence::admin`, `State::end_hold`;
    procedure in `KEYS.md`). It is for observer and non-mining nodes too, needs no check-in, and discloses no miner
    address.
    - `pocold presence-import --home DIR --end-hold FILE` writes a request into `DIR/presence-admin/`. The request
      holds the action, its creation time, a random 32-byte id and the document, as canonical JSON. The file is written
      atomically, and the directory is created with mode 0700. There is no RPC or network endpoint.
    - **Authorization** is the operating system's. On Unix the worker reads a request only if the directory and the
      file belong to the node's user, have no group or other permissions, and are not symbolic links. On Windows the
      engine home's access control list is relied on. Anything else is answered `request` and removed unread.
    - The worker looks for a request at least every 2 s and verifies it in full, like an import: network, epoch,
      rotation walk and position, signatures and threshold, expiry, an issue time in the future, and the store's
      adoption rules. It also requires:
      - a sequence at or above the stored one. At the stored sequence, only the adopted document itself, verified
        again, is accepted (`sequence-old` otherwise). No other document replaces an accepted sequence.
      - a sequence at or above that of the held beacon configuration, but only when that one still verifies in full
        under the current state (`below-held`). At its sequence, only that held document is accepted (`conflict`).
        Merely parsed or unverified candidates never set this floor.
      - an `issuedAt` at most 100 days before now (`stale`);
      - a request newer than the last one processed (`replay`), created at most 600 s earlier and at most 60 s ahead
        (`request-expired`). A recorded creation time more than 60 s ahead of the clock (a clock that was ahead and
        was corrected) is not trusted, as for the sync time; the request id still makes each request count once.
      - A request already recorded, left behind by a stop between the state write and its removal, is answered
        again as it was: `ok`, with the sequence and document SHA-256 the state recorded with it. If a recovery that
        merged an unfinished write held configurations again meanwhile, it is answered `processed-but-held` (also for
        the request before the last one), and a new request ends the hold. The request before the last one is
        otherwise answered `already-processed`; its outcome is not kept.
      - that the hold is on (`not-held`).
    - On success, one atomic state write does all of the following:
      - adopts the document, if it is newer;
      - ends the hold;
      - drops the superseded held configuration;
      - records the sync time and the request with its outcome, keeping the previous request's id (`admin`: `at`,
        `id`, `prevId`, `sequence`, `sha256`). The last two requests are both refused again (`replay`), and a recovery
        keeps them whichever cursor it keeps (item 2).

      Roots, rotation position, sequence and revocations only move forward. Any refusal changes nothing.
    - **Audit.** A result file (`end-hold.result`) and `pocol_status` `beacon.admin` give the request id, the outcome
      code, the sequence, whether it was adopted, and the document's SHA-256. The document is public, so nothing
      secret is written.
    - **Limit.** The 100-day rule and the administrator's acknowledgement do not, even together, prove that the
      imported document is the latest publication: a valid signature shows who signed it, not that nothing newer
      exists.
12. **Progress** (owner decision 2026-12-03). `pocol_status` `beacon.progress` gives these bounded figures:
    - `blocksBehind`;
    - the due reasons;
    - the re-check entries and floor blocks left in the running pass;
    - the notices applied and deferred ahead of the walk;
    - the passes completed.

    The counters add `early`, `earlyDeferred` and `passes`.
13. **Gates kept** (owner decision 2026-12-03): the G1 power-loss drill and the full-pool emergency revocation drill
    stay mandatory before production enablement, and G2 measures the memory on Android devices.


### 8.20 The B4 implementation and its choices (for review)
`pocold::node::geoip` is the observer's GeoIP reader (revision 4 §8, revision 5 §2.6). It reads the existing
`POCOLGEO` database, format version 1, that `deploy/rewards/pocol_geoip.py build` makes from DB-IP "IP to Country
Lite". It is node-local and nothing calls it until the observer (B5), so merging B4 changes no running node. Tests:
`tests/geoip.rs`, against `tests/data/geoip-vectors.json`, which `tests/geoip_vectors.py` regenerates from the Python
reader itself (CI checks it byte for byte).
1. **Format** (the Python reader's, unchanged).
   - A 96-byte header: the magic `POCOLGEO`; u16 version 1; u16 flags 0; the release `YYYY-MM` and one NUL (2000 to
     2099, months 01 to 12); the SHA-256 of the source CSV; the SHA-256 of the records; u32 IPv4 and IPv6 counts; 4
     zero bytes.
   - Then IPv4 records (u32 first, u32 last, 2-letter country; 10 bytes each) and IPv6 records (16 + 16 + 2 bytes).
   - All integers are big-endian.
2. **Validation when opened.** A lookup never meets a record that was not checked. Codes:
   - `io`: the file cannot be read, or is not a regular file. A device, a FIFO or a directory is refused by a check of
     the path, and again by a check of the opened descriptor before anything is read. Because the path can be
     replaced in between, it is opened without blocking (Unix, Android included: `O_NONBLOCK` and `O_NOCTTY`, which
     change nothing for a regular file), so a FIFO raced in cannot block the open (Codex review, PR #133). A Windows
     path names no FIFO.
   - `size`: the file is above `MAX_BYTES` (64 MiB, checked before reading), shorter than the header, changed while
     it was read (no more than its checked size is ever read), or not exactly the size its counts give.
   - `magic`.
   - `version`: another version, flags or reserved bytes.
   - `release`.
   - `digest`: the records do not match the header's SHA-256.
   - `record`: in either family, a record whose first address is above its last, that does not start strictly after
     the previous record, or whose country is not two upper-case ASCII letters or is `ZZ`.

   The Python reader checks the records only in `verify()`. The Rust reader accepts exactly what the Python reader's
   open followed by `verify()` accepts (the vectors' 29 damaged databases).
   - The source SHA-256 is informational, as in Python: the Stage 3 tools check the DB-IP file against its published
     hash.
   - The records digest sits in the same file. It detects damage, not deliberate tampering by someone who can write
     the file: the database is trusted to the same extent as the observer host's filesystem.
3. **Memory and speed.** The validated file is held in one buffer of its own size. Opening allocates nothing else;
   a lookup allocates nothing, and is a binary search on that buffer. The Python reader memory-maps the file; the Rust
   reader adds no crate, and a file replaced on disk is seen only on the next open (B5's reload policy). Measured at a
   DB-IP Lite size (300,000 IPv4 and 350,000 IPv6 ranges, 14,900,096 bytes) on this repository's CI-class Linux
   container, release build:
   - opening (read, SHA-256, every record checked) takes about 23 ms;
   - the heap peaks at the file size plus 7 bytes;
   - 1,000,000 mixed lookups average about 120 to 130 ns.

   B5 adds the database to A13: at most `MAX_BYTES`, and about 15 MB for a DB-IP Lite release.
4. **Lookups.** These are the Python reader's own rules.
   - `lookup` returns the country of the last record whose first address is at or below the address, if that
     record's last address is at or above it. An IPv4-mapped IPv6 address is searched as IPv4. Otherwise it returns
     nothing.
   - `public` is the Python reader's `public_address` filter, with the same tables:
     - IPv4 outside the special ranges;
     - IPv6 inside 2000::/3 and outside the IETF assignments (Teredo included), 2001:db8::/32, 2002::/16 and
       3fff::/20.
   - `locate` applies the filter and then the lookup: nothing for an address that is not public (never looked up);
     otherwise the country, or "not locatable".
   - The vectors cover every record edge, every edge of the filter's tables, IPv4-mapped forms, and random addresses
     in both families. A table changed in one language and not the other fails `--check` or the Rust test.
5. **Country only, no address kept.** A lookup returns a two-letter code or nothing.
   - The reader keeps, formats and logs no address.
   - Refusals name the file and a record index, never an address.
   - `Debug` shows only the release and the counts.

   The check-in path that will hold the address for about 3 s (revision 4 §8) is B5's.
6. **The release** (revision 5 §2.6). `check_release` applies the observer's side:
   - at least `geoip.minRelease` (`db-below-min`);
   - at most two calendar months older than the current UTC month (`db-too-old`);
   - not later than the current UTC month (`db-future`).

   These are the aggregator's codes of §8.12, with its month rule (years 2020 to 2099, `config::month_index`). A
   release or a `minRelease` outside that rule gives `db-format`: a database of 2000 to 2019, which the Python
   builder's grammar allows, opens but is never attested.
7. **Adversarial inputs.** 30,000 random mutations of the vectors' databases were tested: bytes changed, inserted or
   removed, files cut or extended, header fields rewritten, half of them with the records digest recomputed so that
   the record checks are reached. The reader never panics, and whatever it accepts answers every lookup as a linear
   scan does.
8. **Residuals.**
   - Country codes are not checked against the ISO list: any two upper-case letters other than `ZZ` pass, as in
     Python.
   - The bound applies to one open database; B5 decides how many it holds during a release changeover.

### 8.21 The B5 implementation and its choices (for review)
`pocold::node::observer` is observer mode (revision 4 §7, revision 5 §3, this section's §8.10–§8.12). It is node-local
and off by default: with `node::Limits::observer` unset (every node, including every miner) nothing of it runs, no
thread is started and nothing is allocated or counted in A13. The owner's decisions of 2026-12-04 (D1–D7, the
admission constants and the Unix-only platform) are recorded in
[OWNER-DECISIONS-2026-12-04.md](decisions/OWNER-DECISIONS-2026-12-04.md), and the corrections of 2026-12-05 (two-hour
tickets, one ticket per record every 5 minutes, tickets while the observer cannot attest, the batch sequence state,
the B6 obligations and the accepted limitations) in [OWNER-DECISIONS-2026-12-05.md](decisions/OWNER-DECISIONS-2026-12-05.md).
Tests: `tests/observer_wire.rs` (every B1
frame, Hello, Challenge, Presence, batch and ticket vector) and `tests/observer.rs` (an in-process devnet node with the
B3 beacon reader, miners checking in over TCP).
1. **Activation (D1).** `pocold run` validates `--observer-key-credential NAME`, `--checkin-listen ADDR`,
   `--checkin-public IP:PORT` (1 to 4), `--geoip FILE` and `--observer-id ID`, then refuses them in order: on Windows
   (P), with `--miner`, `--miner-key-file` or `--mine-threads`, on the Mainnet identity (chain id and genesis hash; this
   guard stays until gate G5 and the owner's approval), and without compiled presence anchors (G3; no build has them,
   so every build refuses). No key is read and no socket opened before these checks. Observer mode also needs the B3
   reader (`Limits::beacon`), whose adopted configuration and revoked set it reads; `Node::open` refuses it without.
2. **Threads and isolation.** Two threads: `observer` (the listener) and `observer-geoip` (the GeoIP manager). The
   consensus thread does one thing per new head (`Link::on_head`, panic-guarded, never waiting on the observer): it
   reads the head state's active list and each member's status word, publishes the eligible set (status 1, not a
   tomb, bond state HELD or ACCRUING: the same records `pocol_getMiners` shows with those values, tested), and records
   the newly canonical (hash, time) pairs in a ring of 12,288 anchors (a reorg drops the abandoned ones). Its cost is
   measured in status (`hook`). `pocol_presence` and `pocol_presenceVerify` run on the work port's connection threads,
   never on the consensus thread. Every observer failure (settings, bind, a batch file, GeoIP, a panic) changes only
   `pocol_status.observer`.
3. **The listener** (Unix: one `poll` loop over non-blocking sockets; existing `libc` only). In order:
   - a place (256 at most; the excess waits in the kernel's backlog, unread);
   - a place of the source group (IPv4 /16, IPv6 /32; 16 at most, C): the group is kept only as 8 bytes of
     HMAC-SHA256 under a key replaced every hour (the table starts over then); at most 64 connections are accepted per
     turn of the loop, and running out of descriptors or memory pauses accepting for 100 ms instead of spinning (other
     accept errors are retried at once, as accept(2) advises);
   - a Hello within 500 ms of the accept (the pre-ticket stage);
   - X in S (D4: each `--checkin-public` address and the `64:ff9b::/96` form of each IPv4 one), else Result 4;
   - the observer's standing under the adopted state: a revoked entry or key closes the connection without an
     answer; no adopted configuration, no entry or an unlisted key answers Result 1;
   - the anchor (the newest canonical block; a Challenge is never issued when now + 2 s would pass `notAfter` =
     anchor time + 240 s), else Result 1;
   - room for the attestation (2,000 waiting at most, plus up to 200 of a stale batch put back for re-signing) and
     for the answered sNonces, else Result 1;
   - a ticket, if any, checked (macA, expiry, an id not seen) only while the observer can attest: its key active
     and inside its window under an unexpired configuration, an eligible GeoIP database, batching on (item 6) and
     room in the record table (owner decision 2026-12-05 item 3). Otherwise the Hello is served as one without a
     ticket (the non-ticket buckets, no reserved share) and the ticket is neither checked nor consumed
     (`ticketsDeferred`): an observer that answers Hellos but cannot attest never spends the reserved share, and the
     miner keeps its ticket. A checked ticket is consumed only when its Challenge is granted;
   - the challenge budget: a global bucket (128 a second, 256 deep) of which 25% is reserved for ticket holders (C),
     and two buckets per source group (4 a second, 16 deep each): one for its Hellos without a ticket, one for its
     ticket holders, so a group gets at most 4 Challenges a second of each kind after a burst of 16; else Result 1
     with a retry of 5 to 30 s. A Hello refused for budget costs nothing, so an honest group above its rate (a carrier-grade NAT) is still
     served at its rate.

   Failures are charged to the source group, never to a record: a bad frame, a late Hello, X not in S, a Challenge
   closed without an answer (an honest miner does so only when its own checks fail, §8.11), a late, expired or
   `not-eligible` Presence (this node's head may lag a new bond) one token each; a Presence that is provably not the
   miner's (a bad signature, another record, a replayed sNonce, another record's ticket) three (`FAIL_PENALTY`); a
   bucket goes no lower than minus its depth. A bad frame is charged once (an unsupported version answering a
   Challenge counts as one). A Challenge answered with GetConfig costs only its grant token: a configuration fetch is
   legitimate and needs no record. A connection is held at most 3 s
   (a configuration fetch 15 s); a frame longer than 512 bytes closes it; nothing more is read after the observer
   answered (its last frame may take another 0.5 s to leave). Unsupported versions get Result 5. The secrets (group
   key, ticket key) and every sNonce and ticket id come from the OS generator: if it fails at start the listener does
   not start (`randomness`); for an sNonce it answers Result 1 without charging anyone; for a ticket id the answer
   carries no ticket; at the hourly rotation the previous key is kept. A group may be served at most 2 of the 16
   configuration fetches at once (connections accepted under the previous hour's key, at most 3 s old at the
   rotation, are counted only globally).
4. **Presence.** Only under the entry's active key, with an unexpired configuration and the entry inside its window
   (else Result 3), and with the Challenge's `configSequence` still the adopted one. `late` is measured on the
   monotonic clock from the moment the Challenge was written (more than 2 s: Result 3), then the checks of §8.11 in
   order (`replay`, `late`, `expired`, `presence-sig`, `record-mismatch`, `not-eligible`: Result 3, or 2 for
   `not-eligible`; the whole-second rule sees the monotonic elapsed time); a ticket presented at Hello must carry this
   record's macB. A record already attested within the last 60 s on the monotonic clock (`RECORD_GAP`; a miner checks
   in once per `intervalSec`) gets Result 1 with the remaining wait, no attestation and no ticket, so one bonded
   record can fill neither the attestation queue nor the ticket table (it still spends challenge tokens of its
   groups, as any Hello does). When the observer refuses a Presence for its own reasons (its state changed in the
   seconds since the Hello: its standing, its database, batching, a full queue or record table, no view) or the
   Challenge ends in a configuration fetch (which issues no ticket), the ticket consumed at Hello is given back
   unchanged, without charge and without minting anything, **at most twice per ticket id** (`GIVEBACKS_MAX`, owner
   decision 2026-12-05 item 3), whether the fetch was served or refused for slots: after that the id stays consumed
   whatever follows, so one ticket claims the reserved share at most three times, and a loop of Hello and GetConfig
   on one ticket gains nothing more. Two give-backs cover the honest worst case: a Presence refused because the
   configuration changed, the fetch of the new one, then the check-in. Ticket times run on a
   process-monotonic clock (the wall clock at start plus the monotonic time since): a wall-clock step can neither
   expire a consumed id early, which would allow its replay, nor stretch a ticket's life. (§8.11 says an id is consumed "at
   Hello"; B5 consumes it when that Hello is granted its Challenge, owner decision C.) The queue's bound is checked
   under the queue's lock. With batching off (item 6) the Presence is answered Result 1 (`batchingOff`). Then the
   GeoIP database must be eligible now (else Result 1), and the country is `locate(address)`: an address that is not
   public unicast is never looked up and is attested `not-locatable`. The attestation carries the observer's own X,
   never the miner's address. Result 0 carries a new ticket valid for two hours (`TICKET_LIFETIME`), at most one per
   record every 5 minutes on the monotonic clock (`TICKET_GAP`, owner decision 2026-12-05 item 1), counted at
   issuance whatever the record's attestations; an accepted Presence within that gap, or with the issuance table
   (one entry per eligible record, at most 65,536) full, gets Result 0 without a ticket (`ticketsWithheld`). No
   Presence is refused because no ticket can be issued.
5. **Revocation.** The listener reads the beacon reader's published view at every Hello and every Presence, and closes
   every open connection as soon as a new view revokes its key or entry (the last view seen is held as a weak
   reference and compared with `Weak::ptr_eq`: its allocation cannot be reused while held, and no superseded view
   is kept alive) (tested: a miner holding a Challenge when the
   notice lands gets no Result; the next Hello gets no Challenge). `pocol_presence` signs nothing under a revoked key
   and drops its outstanding batch.
6. **Batches and `pocol_presence` (D2).** On the loopback work port only (`--work-rpc`), never the main port (-32601
   there, so no reverse proxy or gateway allowlist reaches it). `{"ackThrough"?: n}`:
   - an `ackThrough` above the highest batchSeq handed out since this start is refused (-32602): nothing is deleted
     that was not sent; at or above the outstanding batch's sequence it deletes that batch; below, nothing changes
     (repeated acknowledgements are idempotent);
   - with no batch outstanding, a batch is made when attestations wait or a heartbeat is due (`intervalSec`): up to
     200 attestations and 65,536 bytes, `batchSeq = max(last persisted + 1, createdAt · 2^16)`, written atomically to
     `observer-batches.json` with the batch **before** it is handed out (a failed write hands out nothing and keeps
     the attestations);
   - the same outstanding batch is handed out until acknowledged (one at a time); one about to be stale at the
     aggregator (`createdAt + freshSec − 120 s`) is re-signed under a new batchSeq, keeping only attestations the
     aggregator would still accept; attestations older than `freshSec − 60 s` are dropped and counted;
   - after a restart the outstanding batch is handed out again (an acknowledgement before that is refused), and a
     heartbeat may follow at once;
   - the sequence state (owner decision 2026-12-05 item 4, the B2/B3 creation-marker approach):
     `observer-batches.created` is written once, before the first batch state is persisted (no batch is handed out
     while it cannot be written; a state loaded without it gets it then). At start, a missing `observer-batches.json` without the marker is
     a first start (sequence 0). A missing file with the marker (`batch-state-lost`), or an unreadable or malformed
     one (`batch-state`), is never reset: batching fails closed, across restarts, until the owner recovers it.
     `pocol_presence` then refuses (-32000, with the code and the recovery), Presences are answered Result 1 (the
     observer's own reason: no charge, the ticket not looked at), and configuration fetches, `pocol_presenceVerify`
     and the node go on; status shows `batches.failed` with the code, the detail and the recovery. With the file
     present, `batchSeq = max(last + 1, createdAt · 2^16)` only grows, whatever the clock does: a clock set back
     continues from the file (tested with a persisted sequence far above the clock's floor);
   - **recovery of a lost or unreadable sequence state** (the owner, the node stopped). Two numbers differ: the
     highest batchSeq the aggregator *accepted* and the highest the observer ever *issued* (handed out). They differ by
     any batch handed out and never accepted: in flight, refused, or the outstanding batch lost with the state. N
     must be at least the highest batchSeq this observer **issued** under any of its keys, taken as the largest of:
     the aggregator's highest accepted batchSeq for this observer (D2's persistent replay state); the highest
     batchSeq the gateway or aggregator has received or holds for it in any state (pending, refused, queued); any
     surviving copy (`observer-batches.json.tmp`, a backup, a log of `pocol_presence` answers); and, if the observer's
     clock may ever have run ahead of the present, `(t + 1) · 2^16` for the latest time t it may have shown. Write
     `observer-batches.json` as `{"version":1,"lastBatchSeq":N,"outstanding":null}`, owned by the node's user, mode
     0600; start the node. The next batch is `max(N + 1, now · 2^16)`. The attestations of a lost outstanding batch
     are lost (the miners' next check-ins replace them). `batch-state-lost` can also follow a first write that failed
     or was interrupted after the marker; N = 0 is right only when it is known that nothing was handed out (no
     `writeError` was reported, and the gateway and the aggregator hold no batch from this observer), otherwise N
     comes from the sources above. Deleting the marker as well is
     not a recovery: the state would then start from the clock alone.
     **What is and is not guaranteed.** While the file survives and every write of it was durable (no `writeError`),
     the sequence never repeats (it only grows, whatever the clock does). After a loss, B5 cannot prove that a batchSeq issued but never accepted is not issued again: with N
     from the aggregator's accepted sequence alone, a repeat needs a batch issued above N and never accepted, *and* a
     recovery-time `now · 2^16` not above it, that is, a clock that ran ahead before the loss (or more than 65,536
     batches within one second, which one outstanding batch at a time rules out in practice). What D2 enforces is
     unchanged: for each (observer, key) the aggregator never accepts a batchSeq at or below the last one it accepted
     (`batch-replay`), and never accepts an sNonce twice (`duplicate`), whatever the batch. So a repeated sequence
     under the same key arriving after an accepted batch with it is refused; under another key (a rotation), or when
     the first copy was refused for another reason (`batch-stale`), both copies are judged on their own merits, and
     only attestations not accepted before can be accepted. No attestation is ever counted twice; a batch refused as
     a replay loses its attestations (their miners check in again). A smaller N than the observer issued risks such a
     repeat; a larger one only skips sequence numbers;
   - without a published view (the presence state not loaded yet, or unreadable) or without an adopted configuration
     nothing is signed and the outstanding batch is withheld (`withheld` in the answer), never deleted;
   - the outstanding batch is judged by its own signer (its observer id and key), not by the key configured now
     (Codex review, PR #134): restored after a restart under another key (a rotation), it is handed out while its own
     key is still listed and not revoked (`batchKey` in the answer); it is dropped (`droppedInvalid`, `lastDropped` in
     status) only when the adopted state revokes its key or entry or no longer lists them, so a batch of a revoked or
     removed key never blocks new batches; dropping it keeps the sequence floor (`lastBatchSeq` unchanged). A
     configured key that is revoked or unlisted signs nothing, but a batch outstanding under another valid key is still
     handed out;
   - a write whose durability is unconfirmed (renamed into place, but a directory sync failed) is the state, as for
     every presence file (§8.18 item 2): the batch is handed out and `writeError` reports it in status; a failed write
     hands nothing out, and a batch being re-signed then stays outstanding;
   - the methods are answered only to loopback peers without an `Origin` header (a browser page's cross-origin
     simple POST, which needs no preflight, would otherwise reach them).

   The gateway (D2) acknowledges only after it has stored the batch's evidence, its replay state and its nonces
   durably and atomically.
7. **`pocol_presenceVerify` (D3).** `{"batch": hex, "lastBatchSeq": n|null, "acceptedSNonces"?: [hex] (at most
   1,024)}`, at most two at a time (-32005 beyond): `verify_batch` of §8.12 against the adopted configuration, the
   revoked set and the anchor ring. Answer: `{"ok":false,"code"}` for a refused batch, else every attestation's
   verdict with its record, country, release, `observedAt`, `notAfter` and sNonce (the caller's nonce store), and the
   configuration sequence used. Two informational fields, which change no verdict of §8.12, answer the owner's D3
   "eligibility": `entryActive` (the configuration unexpired and the batch's entry inside its window now) and, per
   attestation, `recordEligibleAtHead` (the record in the node's eligible set at its head, `headHeight`;
   `eligibleTruncated` if the active list was cut, and nothing is eligible before the first head). The B1 verdict
   contract is unchanged (owner decision 2026-12-05 item 2): both fields stay informational; an attestation is never
   refused because its record's eligibility or the entry's window changed after it was made; every rule of §8.12,
   revocations included, still applies. Checking eligibility at the attestation's anchor would be a separate
   specification proposal. The caller keeps the last accepted batchSeq per (observer, key) and the accepted sNonces,
   and serializes its own decisions per (observer, key).
8. **GeoIP (D5, D6).** The manager checks the file at start, every ten minutes, and when the adopted configuration
   changes:
   - a file whose identity differs from the one the database in use was adopted from (device, inode, size,
     modification and change times: an atomic replacement gets a new inode, an in-place write a new change time), or
     any file while none is eligible, is a candidate. A refused candidate is never taken for an adopted one (Codex
     review, PR #134): its identity is not recorded, so it is read again at every later check, since what refused it
     may change without the file changing (a `db-future` release at a month boundary, a directory's owner or mode
     corrected, the adopted configuration, a transient I/O error). Checks run every ten minutes and on each change of
     the adopted configuration, so retries are bounded (`refusedLoads` in status), and a candidate is never loaded
     beside more than the one database in use (the two buffers A13 counts);
   - provenance first: the given path is walked from the root, component by component: every directory owned by the
     node's user or root and writable by neither group nor others (or sticky with such an owner, as `/tmp`), every
     symlink owned by the node's user or root (its target walked the same way, at most 16 links); then the opened
     descriptor itself (`provenance` otherwise);
   - then the full B4 validation and the release rule; the database in use keeps serving while a candidate loads (two
     databases at once, both counted in A13), and is replaced only by an eligible one;
   - the database in use is re-checked at every check and at every Presence; when it is no longer eligible it is
     released, check-ins answer Result 1, and status shows `no-eligible-database` with the reason and the last
     refusal. Status also shows the release, source and records SHA-256 (no address).

   The source SHA-256 is not proof of authenticity: the installation procedure verifies the DB-IP file and the built
   database before publishing it atomically (Stage 3 runbook).
9. **The notice archive (D7).** `observer-notices.json` in the engine home holds the last 16 revocation notices the
   beacon reader verified and applied (at most 1 MiB, written atomically by the reader's thread after the revocation
   is in effect). Before a configuration fetch serves them, each is verified again under the adopted roots, chain,
   genesis and epoch, and served only if the adopted state holds its key as revoked (newest first). A missing,
   unreadable or corrupt archive is an empty one; it never restores or removes a revocation (`observers-state.json`
   stays authoritative; tested across restarts). A configuration fetch (GetConfig after a Challenge, active or
   standby key) gets the adopted signed document if newer than `haveSequence`, then the notices, then the close.
10. **Privacy.** The peer's address lives in the connection only (the group hash at accept, `locate` at Presence). It
    is in no log line, status field, table, batch, file or answer (tested on status, the node's status, both files
    and the batch bytes).
11. **A13** (`resources::observer_memory`, with `Limits::observer` only): two GeoIP buffers of 64 MiB and the
    validation overhead; the listener's places, frame buffers and configuration fetches; the group, ticket and
    sNonce tables; the waiting attestations, one outstanding batch and the one being made; the eligible snapshot
    (twice) and the anchor ring; the records within the record gap and those issued a ticket within the ticket gap;
    one frame set per configuration fetch; two verify calls. About 202 MiB in all at the defaults, 128 MiB of it the
    two database buffers; two threads of 1 MiB stack. **Operator note:** on the Mainnet profile (store mode with its
    files, M_max 10,000) the node's whole A13 bound with this term is 5,775,141,105 B, which needs 6,600,161,263 B
    with the 1/8 reserve: above the default 6 GiB budget, so `Node::open` refuses observer mode there until the
    operator raises `--memory-budget-bytes` (or `POCOL_MEMORY_BUDGET_BYTES`) to at least that (the measurement of
    item 12 uses 7 GiB). Without observer mode the same node fits the default budget. This held at the earlier
    193 MiB term too.
12. **Measurements** (`tests/observer.rs` and the listener's unit tests, one 4-core host, release build). Two kinds of
    throughput are reported apart: the **short-burst benchmark** raises the test's challenge budgets so that only CPU
    limits it (it measures the cost of a check-in, not what an observer admits), while the **sustainable production
    throughput** is the one at `Tune::default()`, the production buckets and limits (owner decision 2026-12-05
    item 7).
    - Short-burst benchmark (`measurements_under_load`, budgets raised): 400 check-ins from 8 client threads in 40
      source groups in 0.05–0.07 s (5,900–7,500 a second), 0.22–0.25 ms of process CPU per check-in (client side
      included), latency p50 1.0–1.2 ms, p99 1.9–3.3 ms, at most 5.0 ms; the listener's longest turn 15–32 ms; all
      256 places held by idle connections from 16 groups: an honest check-in got in after 357–403 ms (the pre-ticket
      stage); exactly the two observer threads; allocation peak about 0.3 MiB above the node's.
    - Sustainable production throughput (`sustained_load_and_floods_at_the_production_limits`, `Tune::default()`,
      256 eligible records, 64 source groups, 16 clients offering about 43,000 Hellos a second for 20 s): 2,751
      Challenges granted, 319 in the first second (the bucket's 192 unreserved tokens, 256 less the 64 kept for ticket
      holders, plus the rate), then **128.0 a second**
      sustained, exactly `CHALLENGE_RATE` (two runs); each group got between 27 and 61 over the 20 s (its own bound
      `GROUP_BURST` + 4 a second = 96); each record was attested once within its 60 s record gap; refused Hellos cost
      about 0.05 ms of process CPU each, client side included; the listener's longest turn 3.6–9.0 ms. So one
      observer admits at most 128 check-ins a second, about 76,800 per default `intervalSec` (600 s).
    - A flood at the production limits: 16 clients in 64 other groups offering about 41,000 Hellos a second for 15 s
      were granted 139 Challenges a second (the non-ticket share and the burst) and refused about 618,000; meanwhile 32
      ticket holders in 8 groups checked in one every 250 ms: **32 of 32 accepted on the first attempt** (two runs),
      latency p50 0.7–0.8 ms, at most 1.5 ms (the reserved share).
    - The ticket table at its full size (`listen.rs` unit tests, simulated clocks, the real table of 32,768 ids,
      every prune checked to forget no unexpired id). Honest load, 1,000 miners from random phases over 4 h: at
      `intervalSec` 600 ± 120 (the default) 11.05 unexpired ids per miner at most, so **about 2,960 miners** per
      observer keep every ticket honoured; at 300 ± 75, 15.6 ids (about 2,100 miners; check-ins less than 5 minutes
      apart get no new ticket, a third of them here); at 1,800 ± 450, 3.0 (about 10,800); at 3,600 ± 900, 1.0 (about
      31,500). Adversarial load: a record holds at most 24 unexpired ids (one per 5 minutes for 2 hours), so filling
      the table takes **at least 1,366 eligible (bonded) records**, each checking in at every issuance and again 60 s
      later to consume the new ticket: 1,350 such records reached 32,160 ids and none was refused, 1,380 filled it
      (893 otherwise valid tickets then not honoured, their holders served as miners without a ticket). A ticket is
      given back at most twice (unit test `a_ticket_is_given_back_a_bounded_number_of_times`; integration: a loop of
      Hello and GetConfig is honoured three times, then never). Under the 24-hour lifetime
      about 23 records sufficed.
    - The consensus thread's head hook: 5–7 µs with one member; on a 256-member registry 162–191 µs on average and
      183–335 µs at most per new head; at the largest eligibility snapshot the Mainnet profile admits (M_max 10,000
      members, all eligible; `the_head_hook_at_the_largest_eligibility_snapshot`, run on request because the
      10,000-member genesis takes the chain's admission gate about 100 s; store mode with its files, as a Mainnet node
      runs): all 10,000 eligible, not truncated, **47 ms on average and 115 ms at most per new head** (5 heads, the
      first one cold), about 4.7 µs per member as the status words are read from the state store. That time is spent
      on the consensus thread once per head (about 0.5% of T_blk 10 s on average). The observer's own bound,
      ELIGIBLE_MAX 65,536, is above any admissible M_max (a u16 below it); beyond it the snapshot is truncated and
      flagged.
    - A13 at the defaults: about 202 MiB (128 MiB of it the two GeoIP buffers); the measured allocation peak stays far
      below it.
13. **Independent review.** Three reviewers (protocol and revocation; denial of service and bounds; interfaces,
    storage, GeoIP and privacy), then two adversarial verification rounds of the fixes (seven and five agents). The
    first round of fixes overreached (a token charged for every refused Hello made a busy shared group collapse; a
    penalized group was held to fewer places than the owner approved); the second round removed both and is what
    this section describes. Every finding is fixed as described above, except those listed below. The corrections
    of 2026-12-05 had their own review (three reviewers: tickets, the batch sequence state, documentation and tests)
    and two verification rounds. It found that a configuration fetch gave a ticket back every time (one ticket could
    loop Hello and GetConfig on the reserved share; now at most two give-backs per id), that a batch could be handed
    out while the creation marker could not be written (now refused), that ticket expiry followed the wall clock (now
    a process-monotonic clock), and documentation errors; all fixed. The PR #134 follow-up (an outstanding batch judged
    by its own key, refused GeoIP candidates retried, the batch recovery text) had its own review (three reviewers and
    adversarial judges): it found a rare race in a GeoIP test step and recovery text that overstated what D2 refuses;
    both fixed.
14. **Residuals.**
    - Challenges are unauthenticated by design (the record is proven only by the Presence, and a configuration fetch
      needs none). A Challenge answered with GetConfig costs its group one token, so an attacker controlling about
      32 source groups (/16 or /32) can keep the non-ticket share of the global budget (128 a second ÷ 4 a group) and
      delay miners without a ticket; ticket holders keep the reserved part of the bucket (measured above). Eight groups
      can hold the 16 configuration-fetch slots (each held up to 15 s by a reader that does not read), delaying
      configuration fetches (miners fall back to HTTPS).
    - The ticket table under adversarial load: at least 1,366 bonded records, each checking in twice every 5 minutes,
      fill it; while that lasts no new ticket is honoured at this observer (nobody is excluded or replayed; the
      reserved share is lost to honest miners).
    - A ticket given back (a configuration fetch, or the observer's state changing between the Hello and the
      Presence) can claim the reserved share again, at most three times in all; while the observer cannot attest at
      Hello, no ticket is used at all (item 3). Before 2026-12-05 a configuration fetch gave the ticket back every
      time, so one ticket could loop Hello and GetConfig on the reserved share (found by the review of these
      corrections; fixed).
    - Miners checking in less than 5 minutes apart (`intervalSec` 300 with jitter) get a new ticket at about two
      check-ins in three; the others are admitted without priority.
    - A group's failures (late Hellos, bad frames) are charged to everyone in it, so an attacker inside a shared /16
      or /32 can reduce that group's Challenges (§8.11's design: failures are charged to the source group).
    - **Batch sequence after a loss** (item 6): B5 guarantees a sequence that never repeats while its state file
      survives; after a loss it relies on the recovery N and on the clock. A batchSeq issued but never accepted can be
      issued again for other content when N is taken from the aggregator's accepted sequence alone and the observer's
      clock had run ahead; D2 still accepts no attestation twice (per key, nothing at or below the last accepted
      batchSeq; across keys, no sNonce twice), but the two batches may both be judged, or one refused as a replay with
      its attestations lost. The same holds for a state lost together with its marker (the whole engine home lost, or
      both deleted: a first start, its sequence resting on the clock), and for a power loss after a write whose
      directory sync failed (status `writeError`): the file may then come back as of the last write whose directory sync
      succeeded (possibly several writes older); the next sequence still starts above it at `max(last + 1, now · 2^16)`, so only a clock set back since can repeat a sequence.
      An operator who sees `writeError` followed by a crash treats the state as suspect and applies item 6's recovery
      with N from every source it lists.
    - The provenance walk and the open are not one atomic step: a trusted owner of a directory or symlink on the path
      can still swap the file between them (the opened descriptor is checked again, so only for another file owned by
      the node's user or root). Accepted (item 15).
    - **The eligible set is read per head on the consensus thread** (for the owner): one storage word per active-list
      member, 47 ms on average and 115 ms at most per head at 10,000 members in store mode (item 12), during which the
      consensus thread does nothing else. Reading it on the observer's own thread from a published state, or
      incrementally, would remove that, but is a larger change than these corrections; it is not made here.
15. **Owner decisions of 2026-12-05 for B6, and the accepted limitations.**
    - **Mandatory B6 requirements** (not implemented in B5):
      1. The miner skips the observer active-window check only on the approved expired-configuration fetch path
         (§8.10). B1's `miner_check_challenge` skips it whenever `config_fetch_only` is set, so B6 sets that flag only
         on that path (or splits the flag).
      2. A Result 1 answer (retry) to a configuration fetch, such as all fetch slots busy, does not consume the
         miner's single configuration-fetch opportunity for that sequence.
    - **A further B6 requirement from B5's design** (not one of the owner's two; recorded so B6 implements it): a
      Result without a ticket leaves the miner's stored ticket in place (TICKET_GAP answers Result 0 without one, and
      the observer's own refusals may too); a stored ticket already consumed is then simply not honoured again, at no
      cost. §8.11 now states this rule, and B6 implements it (§8.22 item 7).
    - **Accepted limitations:** observer mode is Unix only (P; on Windows the options are refused and `Link::start`
      reports `platform`); tickets lapse on every restart (their secret is in memory; holders are then admitted as new
      miners); attestations not yet batched are lost on a restart (at most the time between two `pocol_presence`
      calls), while the outstanding batch and the sequence state stay protected (item 6); GeoIP provenance includes
      trusted filesystem administration (item 8 and the walk residual above).
    - Unchanged: observer mode is off by default, `pocold run` refuses every observer option without compiled
      presence anchors and on the Mainnet identity (item 1), and G1, G2 and G5 come before any production enablement.

### 8.22 The B6 implementation and its choices (for review)
`pocold::node::presence::checkin` is the miner's check-in client (revision 4 §6, revision 5 §4, this section's §8.8–
§8.11, §8.13, §8.14), with its pure rules in `pocold::node::presence::client` (consent, gate, assignment, answer
filter, the bootstrap source, the Result reactions, the anchor rule). The owner's request and the approval of
choices A1–A9 and B1–B11 with their amendments are recorded in
[OWNER-DECISIONS-2026-12-05-B6.md](decisions/OWNER-DECISIONS-2026-12-05-B6.md). Tests: `tests/presence_client.rs` (the
B1 consent, gate, assignment and dialing vectors; a miner node with the B3 reader against a real B5 observer node and
against scripted observers signing with the vectors' test keys) and the unit tests of both modules.
1. **Activation.** `node::Limits::presence` is set by the launcher's miner paths only (`pocol start`; the apps, which
   start in the role saved in Settings and switch it with `set_mode`), never by raw `pocold run`. The client starts
   only with `Limits::beacon` as well, which no build sets (no compiled presence anchors, gate G3), so no release
   runs it; nothing else guards it (B9: the compiled-anchor gate and the B5 Mainnet observer guard are unchanged). Off
   (either unset), nothing of it runs, is allocated or is counted. Once started it does nothing until the gate of §8.13
   holds: consent on for the current disclosure, the miner role, the mining key armed, the armed record eligible at
   the head.
2. **Threads and the head hook (A3, A4).** Two threads: `presence` (the scheduler, connections, incoming files, the
   marker) and `presence-dns` (item 6), each with a 1 MiB stack. The consensus thread does one thing per new head
   (`Link::on_head`, panic-guarded, counted in status `hook`): from the canonical chain at that head it publishes the
   head (height, hash, time), whether a signed block lies in the last `SYNC_WINDOW_BLOCKS` = 60 blocks (A3: node-local,
   provisional, a G2 measurement-dependent constant), those blocks' (hash, time) pairs, and whether the armed key's
   record is eligible (one registry word: status 1, not a tomb, bond HELD or ACCRUING, as the wallet and B5 read it).
   No networking, signing, waiting or disk write; a reorganization is handled by recomputing from the new canonical
   chain. A change of eligibility wakes the client (a loss cancels at once). The synced rule (§8.7) is: head younger
   than 180 s, the beacon reader at the head, a signed block in the window.
3. **Configuration sources (A1).** In order: the adopted configuration (unexpired: check-ins; expired: item 5's
   expired path); else the release's compiled default, read-only, for configuration retrieval only, never adopted and
   never used for a Presence, and only while the state loaded (a lost, refused or corrupt state publishes no view, so
   there is no source), nothing is adopted, the stored root epoch is the compiled one and the default's, the stored
   root set is the default's (the known chain: a node whose set moved on never falls back to a default signed by an
   earlier set), no stored sequence is above the default's (anti-rollback) and the default is unexpired. The stored
   revoked set applies to every source. Otherwise no source (`state-not-loaded`, `no-configuration`,
   `bootstrap-epoch`, `bootstrap-roots`, `bootstrap-rollback`, `bootstrap-expired`).
4. **Ending the hold (A2).** Documents go to the beacon worker over a new bounded submit path (`beacon::Submitter`,
   at most 20 s per document), which alone verifies them, adopts them durably and updates the security state, exactly
   as for B3's own documents (rotation, revocation, anti-rollback and recovery rules unchanged). The client calls
   `round_succeeded` only when the worker answered `Adopted` for a configuration fetched over a check-in connection
   whose Challenge passed every check, or for a file picked up from `incoming/`, and only after the notices served
   with that fetch were applied: the fetch must end with the observer's clean close, every notice must have been
   answered and applied by the worker, and nothing gate-relevant may have changed meanwhile (an adoption over a fetch
   that timed out, was cancelled or lost a notice stands, but does not end the hold). A Result 0, a clean close, an
   equal sequence, a busy answer, a failure, a timeout, a refusal or an unauthenticated answer never ends it. No protocol extension was needed; the remaining limitation is
   item 16.
5. **Challenges (B1, B7, B8; mandatory items 1 and 4).** Every Challenge is checked as §8.11 says
   (`miner_check_challenge`) with `accept_standby` (the standby key, for a configuration fetch only) and `skip_window`
   (only on the expired path; mandatory item 1); the revoked set always applies. B7: the anchor is also compared with
   this node's canonical window: an anchor whose time lies strictly inside the window's span but that is none of its
   blocks is refused (`anchor-not-canonical`; block times strictly increase along a chain, so the window holds every
   canonical block of that span); one outside the window (newer than the head, older than the window, or no window
   yet) is counted `anchorUnknown` and never reported as verified. A refused Challenge is answered by closing the
   connection without sending anything; on the expired path it ends that path. Fetch-only connections (B8) are the
   bootstrap fetch, the expired path's fetches and a fetch over a standby-signed Challenge; a check-in connection may
   fetch first (a newer advertised sequence, or the equal-sequence notice fetch at most once per observer per
   `configFetchSec`) and then checks in on a new connection.
6. **Endpoints, DNS and the answer filter (A5; §8.9).** The cached address that last produced a verified Challenge
   (24 hours, memory only) first, then each endpoint in order: literals and resolved answers, each through the answer
   filter (`client::dial_list`), up to 4 accepted addresses per endpoint, deduplicated, so an unreachable earlier
   endpoint never crowds out a later one (at most 17 addresses per observer: the cached one and 4 for each of at most
   4 endpoints); the filter is applied again to every address dialled. Names go to the one
   resolver helper with one lookup outstanding under a 10 s deadline per round; while a hung lookup is outstanding,
   later ones fail at once (`dns-busy`): no second resolver thread is ever started. Answers of abandoned lookups are
   discarded by request id (`dnsLateDiscarded`), and a gate, key, consent or configuration change between a lookup and
   its use discards its result (checked again before and right after every dial; a new configuration also clears the
   cached addresses). Connect 5 s; Challenge and Result 3 s each, as deadlines for the whole message however slowly it
   arrives; a whole fetch 15 s. A frame's length is checked before its body is read: at most 512 bytes, or 65,552
   where a Config frame is allowed (after GetConfig only).
7. **Schedule, Results and tickets (B4–B6; mandatory items 2–4).** The first check-in 0–2 min after the gate opens,
   then every `intervalSec ± jitterSec`, to the record's sticky observers (§8.8); failover to the next observer after
   30–90 s. Results: 1 after a verified Challenge waits its `retryAfter` (capped at `retryCapSec`, at most two retries
   of that observer per round); a Result before any Challenge is unauthenticated, so it changes nothing for the
   observer (no success, no unusable mark, no address change) and the next address is tried, then the next observer;
   after a verified Challenge, 2 waits for the next interval; 3 fails over; 4 forgets the cached address, then fails over; 5
   makes the observer unusable until the configuration changes. A fetch's opportunity (per observer and advertised
   sequence) is consumed only when a complete configuration frame was judged by the worker or the observer closed
   cleanly without one; Result 1 (busy) and transport failures never consume it (mandatory item 2). A fetched
   document the worker refuses for itself (not for a local failure, and not as merely not newer: `sequence-old`) bans
   that observer's fetches for 24 hours. Tickets: one per observer, memory only, dropped 7,200 s after receipt (the
   observer's lifetime; its 5-minute issuance gap and bounded reuse are the observer's, mandatory item 4), kept when a
   Result carries none (mandatory item 3), presented only to the observer that issued it and only while the record it
   was issued for is the armed one. A Result 1 after a configuration frame is not a busy answer (the frames' verdicts
   stand). The equal-sequence notice fetch honours the 24-hour ban too. A fetch cancelled by a gate change consumes
   nothing and counts as no failure. Tasks run in the order they are due; work planned under another configuration
   or source kind is dropped (so `skip_window` is never used outside the expired path), and the next round comes
   within the start delay (never at once, so nodes restarted or reconfigured together stay spread out). A new round
   is planned only when no check-in, failover or path task is queued, so the client then sleeps until the first queued
   task (a retry or a failover may lie beyond the interval), and only otherwise until the next round: it never wakes
   repeatedly for a round it cannot plan yet. A configuration or notice fetch answered busy (Result 1) inside a
   check-in round (newer or equal sequence) gets its own retry, fetch-only, after `retryAfter` (capped at
   `retryCapSec`) plus up to 10% jitter, whatever the check-in that followed did; it presents no ticket, sends no
   Presence, never moves to another observer, honours the ban and the fetch opportunity like any fetch, and is
   dropped with the round when the gate, the configuration or the source changes. The check-in's own retries count
   against the same limit: the fetch and at most two retries per observer and round. A pending fetch retry never
   postpones the next round; that round takes it over for the observers it checks in with (they fetch again first).
   An adoption by a fetch retry starts the next round within the start delay, not at once. Not synced, the client
   books no round and sleeps until its regular re-read (a minute) or until a head brings the synced inputs back (a
   signed block in the window again, or a fresh head after a stale one), which wakes it; when only the beacon walk
   is behind a fresh, signed head it looks again after 5 s. Once synced again, the round comes within the start
   delay, so nodes waking from a network-wide stall stay spread out.
8. **Consent and disclosure (A9, B10).** `presence.json` as §8.13, written atomically (private temporary file, sync,
   rename, directory sync). `client::DISCLOSURE_VERSION` = 1 and `client::DISCLOSURE_EN` (revision 5 §5.3 with the
   points A9 lists: optional; the observer sees the connection's IP only to determine its country; no raw IP in any
   PoCol presence record; refusing or withdrawing changes nothing for mining, rewards, balances or the wallet). The
   wallet's `set_presence {consent, disclosure_version}` accepts consent only for the current version (a withdrawal
   always); `pocol presence on|off|status [--home DIR]` prints the disclosure and turns sharing on only after a typed
   `yes`. Nothing is preselected. There is no `pocol presence import` or `inspect` (B10). The client reads the file
   at every pass (at least once a minute), before and after every dial and immediately before every Presence, so a
   withdrawal written by any process stops it before its next connection; `set_presence` also wakes it at once. A
   withdrawal always takes effect (`client::withdraw_file`, used by the wallet and the CLI): first a durable
   withdrawal record, `presence-withdrawn` in the engine home, then `presence.json` rewritten as off, or else removed
   (a missing file is off). While anything exists under the record's name (or its absence cannot be established),
   consent is off whatever `presence.json` says, so an unchangeable `presence.json` cannot bring sharing back after a
   restart; only giving consent again removes the record, and giving consent fails (sharing stays off) when the
   record cannot be removed. Fail closed: sharing runs only while the home can keep the consent state, that is while
   `presence.json` can be written in place and the home accepts a new file (`client::consent_storage_ok`, checked at
   most once a minute while sharing is on, and before consent is given); otherwise the client stops within a minute
   (status reason `consent-storage-not-writable`) and resumes when the home can again. Mining, the wallet and the
   node are never affected. The wallet's `set_presence` off also stops the running client in memory at once; the
   CLI's `pocol presence off` has no channel to the running node except these files, which it reads before every
   connection, before any Presence and at each pass. presence.json is rewritten atomically, else removed, else
   rewritten in place (a torn in-place write reads as off). When nothing can be written (neither the record nor the
   file), both say plainly that the withdrawal was not saved: the wallet stops the running client in memory for the
   rest of the run (a saved withdrawal lifts that stop, the disk keeping sharing off); the CLI, which has no other
   channel, says a running node may keep sharing unless it too cannot write the home (then it stops within a
   minute, fail closed) and to run it as the node's user. A restart while the home is still unwritable stays off;
   if the home becomes writable again before a restart, no record of that withdrawal exists and sharing resumes,
   which the messages say. This is a physical limit, not a guarantee of permanent withdrawal, and C1–C3 must
   present it clearly. Durability: a part of the withdrawal counts as saved only once confirmed on disk (the
   atomic write's flush and directory syncs succeeded, `store::write_atomic` returning no "unconfirmed" reason; a
   removal of `presence.json` confirmed by syncing the home directory; an in-place rewrite by its flush; an earlier
   record that cannot be rewritten by flushing it and the directory). Windows has no directory sync, so there a
   removal, and an earlier record that cannot be rewritten, always stay unconfirmed (the normal path, the
   write-through atomic write, is confirmable). `client::Withdrawn` is `Saved` (both confirmed), `SavedPartly` (one confirmed, which alone
   keeps sharing off after any restart) or `Unconfirmed` (written and in force now and across an orderly restart,
   but neither confirmed: a crash or power loss before the system flushes it could lose it). `Unconfirmed` is never
   reported as saved: the wallet keeps its in-memory stop for the run and says to check after a restart; the CLI
   exits 1 with the same warning. `write_consent` returns the unconfirmed reason for `on` too (lost only toward
   off); the CLI shows it.
9. **Status (A6).** `pocol_status.presence` and the wallet's `presence` field: the gate with each input, the
   configuration source, sequence, expiry and the hold, the sticky and failover ids, per observer the last success,
   failure and code and whether a ticket is held, the counters (rounds, attempts, check-ins, fetches, adoptions,
   refusals, notices, failovers, Challenge refusals, anchors canonical, unknown and refused, connect and DNS failures,
   late answers discarded, cancellations, incoming files, bytes in and out), the last outcome and the hook's cost. No
   address, key or ticket. The gate part is computed when status is read, so it is current even while the client
   waits; `incoming` names why `incoming/` is not read (`not-private`, `cannot-create`); a client thread that failed
   stays reported as `failed` (it then leaves no connection, key copy or marker behind, and takes no new key copy).
   Stage 4 PR C1 adds `manualImport` (the last manual import's SHA-256, result and time, memory only; §8.23 item 5)
   and the counters `importsProcessed` and `importsAdopted`.
10. **HTTPS pickup (A7).** The platform downloads (C1–C3); the engine reads `incoming/observers.<n>.json` (n decimal,
    1 to 8 digits, no leading zero) from `incoming/` in the engine home, which it creates private (mode 0700; on
    Windows a protected DACL granting only the current user, inherited by its files) and refuses to read when it is not
    (Unix: owner and mode as `admin::check_private`; Windows: every allowing entry names the current user, the DACL
    protected). Files are opened without following symlinks and without blocking on FIFOs, must be regular and at most
    65,536 bytes; at most 256 entries are scanned and 8 files processed per pass, in index order; each processed name
    is removed once the worker judged it (a symlink is unlinked, never followed; other names and directories stay; a
    file the worker did not answer, or refused for a local failure, stays for a later pass). Only the beacon worker
    adopts (channel HTTPS); an adoption ends the hold (item 4). The refresh is recorded only after an adoption (a
    "not newer" verdict is decided before the signatures are checked, so it proves nothing): garbage, a portal page or
    a tampered file never postpones the next download.
    Only while the gate holds. HTTPS notice downloads are out of scope. Stage 4 PR C1 adds manual imports,
    `incoming/import.<n>.json` (same rules), processed after the downloads of the pass (§8.23 item 5).
11. **The marker and restart state (A6, A8).** `presence-fetch-wanted` (the configuration URLs) exists only while the
    gate holds and an HTTPS refresh is due: the last pickup missing, invalid, future-dated (more than 10 minutes ahead,
    or a next time more than a day and its jitter after it) or older than its next time (one day plus up to 10% jitter), the expired path ended, or the bootstrap source in
    use; it is removed as soon as the gate closes. C1–C3 must check the gate again before downloading. Kept across a
    restart: `presence.json`, the withdrawal record `presence-withdrawn` (item 8), the B3 state, `presence-refresh.json`
    (`{"version":1,"last":t,"next":t'}`) and, so that a
    restart is no way around the fetch limits (A8, documented in the decision record), `presence-limits.json`: per
    observer id at most the consumed advertised sequence, the end of a fetch ban and the last equal-sequence fetch time
    (no address, ticket or key; at most 128 ids and 16 KiB; a ban further ahead than its 24-hour span and a fetch time
    ahead of the clock are clamped; a corrupt file reads as empty, which allows at most one fetch per observer and
    advertised sequence, exactly as on a first start, and is then rewritten valid; tested: one fetch of a refused
    document, then none). Tickets, assignments, retry state, cached addresses and observer selection are memory
    only.
12. **The mining key (B11).** `Node::set_mining_key` hands the client one copy (`Arc<Key>`; k256's signing key is
    zeroized on drop), created through `Zeroizing` and dropped when mining is disarmed; it is never logged or
    persisted. Immediately before signing a Presence the client checks the gate again (consent read from the file),
    that nothing changed since the round began (generation) and that the record still matches the armed key.
13. **Isolation and measurements.** Every client failure changes only `presence` status; the node's import, sync,
    mining, wallet and RPC never wait on it (tested with every observer unreachable, every name failing, a hung
    resolver and an expired configuration, while blocks keep importing). Cancellation: a withdrawal, disarm, role
    switch or eligibility loss bumps a generation, shuts the open socket and wakes the client (measured: the
    observer's side saw the connection close 1–2 ms after the withdrawal; the marker removed within 5 ms). The head
    hook over a 200-block synchronization: mean 11 µs, at most 63–67 µs per head; a reorganization replaced the
    window. With the gate closed by consent the client used no measurable CPU over 3 s; with the key disarmed it waits
    without wake-ups. With a retry or a failover queued beyond the round interval, 2 wake-ups and no measurable CPU
    in 2.5 s (the earlier scheduler spun: about half a core); not synced, none in 4 s, and the check-in follows the
    fresh head within the start delay. One check-in with a configuration fetch and its notice
    fetch: about 0.6 KB out and 2.8 KB in.
14. **A13.** `resources::presence_threads` (2) and `presence_memory` (`checkin::memory_bound`, 4,956,241 bytes: three
    Config frames and a parse of one, an incoming file, the consent, marker, refresh and limits files, four parsed
    configurations, three beacon views the client may keep alive at their bound (`VIEW_BYTES`, the revoked set at its
    maximum included), the observer table at 64 observers plus 128 kept for their fetch limits, the head facts three times, a resolver answer, the status
    twice), counted only with `Limits::presence` and `Limits::beacon`; plus the two stacks (2 MiB) with thread heap.
    About 7 MiB in all with the stacks, and nothing at all when presence is not configured (every build today).
15. **Windows.** The incoming directory's DACL (`presence::winacl`) uses `windows-sys` features already enabled
    (no dependency change). It is compile-checked for `x86_64-pc-windows-gnu` here and exercised by the Windows CI
    job only when the client runs there (no release runs it yet).
16. **Residuals (for the owner).**
    - **An equal sequence does not end the hold.** After a long offline period, a node whose observers all advertise
      the sequence it already stores keeps beacon configurations held until a newer configuration is published (over
      the beacon, a check-in or HTTPS) or the administrator ends the hold (`--end-hold`). Ending it on an observer's
      signed "nothing newer" would need a protocol change (a signed freshness statement), which A2 asked to present
      first; none is made.
    - **The HTTPS downloader is the platform's** (C1–C3): Windows has it since C1 (§8.23); until C2 and C3, the
      marker is written and nothing reads it on Android and Linux.
    - **Status and the wallet read `presence.json`** on every status call while the key is armed in the miner role (a
      small file, at most 4,096 bytes).

### 8.23 The C1 Windows integration and its choices (for review)

Stage 4 PR C1 (owner decisions 2026-12-06 C1 D1–D6, `development/decisions/OWNER-DECISIONS-2026-12-06-C1.md`): location
sharing in the Windows wallet (`prototypes/pocol-windows`), the Windows HTTPS downloader, and two narrow engine
extensions (the withdrawal outcome field and manual import). The engine stays the authority on consent, the gate,
configurations and the refresh; the app asks, shows what the engine reports, downloads only while the engine's gate
holds, and never treats an HTTP success as an adoption.

1. **Nothing visible before G3.** Every new screen, the consent questions and the downloader act only while the
   engine reports a presence client (`presence.available` with a `client` object), which needs `Limits::beacon`,
   set by no build (B9). In every current build the Settings card stays hidden, the role switch asks nothing new, no
   question is shown at start and nothing is downloaded.
2. **Consent (A9, D5).** Explicit, nothing preselected: the question has two equal buttons, *Share my country* and
   *Don't share*, neither default; closing it never means yes.
   - *Wallet and miner* (Settings, device role) cannot complete without an answer while none is recorded for the
     current disclosure version: cancel or close keeps wallet only. The app sends `set_mode miner`, then, once the
     engine answers `mode` with the miner role, `set_presence` with the answer (on or off). Wallet only closes the
     downloader before `set_mode wallet` is sent.
   - An existing miner home with no answer (neither `presence.json` nor `presence-withdrawn`) is asked once per
     start; *Decide later* writes nothing (sharing stays off; asked again at the next start). A consent recorded for
     another disclosure version is asked again (renewal); an answer of off, or a withdrawal record, asks nothing.
   - The app reads those two files only to decide whether to ask: anything but the exact bytes the engine writes
     (malformed, missing, a BOM, another version, a withdrawal record) is never read as yes.
   - Consent is sent only for the version the app presents (1) and only while the engine asks for that version;
     otherwise the controls are withheld and the card says to update the app.
   - The card keeps four things apart: the saved choice (the engine's reading of the files), whether sharing is
     effective (the client's state and gate), why it is not, and actual check-ins (the last accepted one, from the
     observers' `lastOk`): an open gate alone is never shown as shared. Also: the configuration's source, sequence,
     expiry and hold, the downloader's state, an `incoming` problem, a recorded withdrawal. No IP address, observer
     address, endpoint, ticket, key or record address is shown.
3. **Withdrawal outcomes (D2).** `set_presence` off answers with `withdrawal`: `saved` and `partly` in the
   `presence` status reply, `unconfirmed` and `not-saved` in the `error` reply, each with its message unchanged (so
   earlier apps read them as before). The app words the outcome from the field alone (EN/AR), never from the English
   text; an error without the field is not taken for a withdrawal outcome. `partly` says what was saved keeps sharing
   off after a restart; `unconfirmed` says sharing is off for this run and to check after a restart; `not-saved` says
   it is off for this run only and could resume after a restart if the folder becomes writable (the physical limit
   of item 8 of §8.22, which no app can remove). Answers are matched to commands in order (the engine answers
   strictly in order), so rapid On and Off each get their own wording. A withdrawal is written to the engine at once, never queued behind
   another pending command or a download, and closes the downloader before it is sent.
4. **The downloader (A6–A8, D3, D4).** `PresenceDownloader.cs`, `HttpWebRequest` over SChannel (no new
   dependency).
   - *Gate*, checked before each request, after each wait and before publication: the latest status snapshot is
     open and no older than 5 s (monotonic clock), meaning the miner role, mining on, a presence client whose gate has
     `eligible`, `minerRole`, `consent`, `miningKeyArmed`, `activity` and `configFetch` all true, state `active`, no
     `incoming` problem and 1–4 valid configuration URLs (any missing or malformed field closes it); the engine process
     alive; the app's own reading of `presence.json` (exactly "on" for version 1) with no withdrawal record; and the
     pass's URLs still the engine's. A pass starts only while the marker exists and lists the same URLs; within a
     pass every URL is fetched while the gate holds, even after the engine adopted one file and removed the marker.
   - *Cancellation*: a snapshot with the gate closed, the user turning sharing or mining off or choosing wallet only
     (before the command is sent), the engine exiting or the app closing cancel the pass and abort the request in
     flight; while a pass runs, a 250 ms watchdog aborts it once the last snapshot is older than 5 s, even with no
     new snapshot. The engine reports status every 2 s, so an eligibility loss or key disarm the app has not yet
     received is noticed within about 2 s plus the watchdog period; a silent engine within 5.25 s. Measured in the
     tests: under 0.06 s from the app learning of a change to the abort (50 ms test watchdog), 0.5 s for a 0.5 s
     staleness limit.
   - *Requests*: every authorized URL once per pass in random order, 5–30 s random gaps; TLS 1.2 or later (TLS 1.3
     where Windows offers it), normal certificate validation (no callback, and none tolerated in the process), no
     redirect followed (any 3xx refused), `User-Agent: PoCol`, no cookies, credentials, referer or compression, the
     system proxy allowed; a hard 60 s deadline from connection to last byte; HTTP 200 only; a declared length over
     65,536 refused before reading and any body read to 65,537 bytes refused (chunked or not).
   - *Publication* (A7): only into the engine's existing `incoming/` (never created by the app), opened once with a
     handle that denies delete sharing (the directory cannot be renamed, deleted or replaced by a junction while a
     document is written), checked as a plain directory (no reparse point) with a protected DACL whose allowing
     entries all name the user (the engine's rule); the document goes to a new temporary file `.pocol-dl-<random>.tmp`
     (create-new, write-through, no reparse point followed) whose final path must lie in that directory, the gate and
     the directory are checked again, and it is renamed by handle to the next free `observers.<n>.json`, never over an
     existing name; a failure or a closed gate deletes it. Cleanup removes at most 16 of the app's own stale
     temporary files and nothing else.
   - *Schedule* (D3): `presence-download.json` in the engine home, `{"version":1,"next":t,"failures":k}` (at most 256
     bytes read, written atomically: temporary file written through, then renamed over the file, on Windows with
     write-through so the rename itself is on disk before any request), only times and a count. Every read and write
     of it is serialized, so a pass reads, checks and reserves in one step; a reset the engine asked for before a
     pass reserved is discarded, never undoing that reservation, and only one reset runs at a time. Before
     any request the pass saves the next permitted time pessimistically: after the k-th consecutive pass the engine did
     not end (its marker still there), 1, 2, 4, 8, then 12 h, plus up to 10% jitter; a random 30–300 s delay follows
     each app start. A file that cannot be saved suspends automatic downloads until the app restarts. A corrupt file
     means an hour's wait, and one dated further ahead than the longest wait (the clock went back) is clamped to it;
     both are written back. The count returns to 0 only when the engine reports, with the gate open, that it no longer
     wants a refresh (it adopted a configuration, or none is due): never on an HTTP success. Neither a persistent
     marker, invalid answers, status polling nor restarts cause extra downloads.
   - *Idle cost*: no timer while no pass runs; with the gate closed a status snapshot costs no file or network
     access, and with it open and nothing wanted, none either once the count is known to be 0.
5. **Manual import (D1).** A narrow extension of the engine's `incoming/` pickup, with no command and no change to
   B10: `incoming/import.<n>.json` is submitted to the beacon worker as `Channel::Import`, which runs the same
   verification as HTTPS (signatures, roots and rotation, chain and genesis, sequence and anti-rollback, expiry,
   revocations). The worker, the state's only owner, refuses it while configurations are held (`import-held`), in
   the same step that would adopt, after evaluating the hold for the current time (an offline period that has just
   passed `configFetchSec`, or a clock that jumped, arms it there), so no window remains; and a manual import is never a successful round (it never
   ends a hold) and never records the HTTPS refresh. Only the administrator's `--end-hold` (§8.19) and a verified
   check-in or HTTPS round end a hold. Status `manualImport` reports the SHA-256 of the exact bytes and the result
   (`adopted`, a refusal code, `unreadable`).
   The app's review shows the file's name and size, the SHA-256 of the exact bytes it will submit, and what the file
   claims (sequence, issue and expiry dates) labelled *not verified*; it submits those bytes unchanged, only while the
   gate holds (the engine reads `incoming/` only then; importing never turns sharing on), and reports the engine's
   verdict matched by the SHA-256 and by a verdict time no earlier than the submission (the same bytes imported
   before keep their old verdict in status until the engine reads the new file, which it does at its next pass,
   within about a minute).
6. **Languages (D5).** English and Arabic strings for the new screens only (`PresenceText.cs`); Windows' display
   language picks one at start, a switch on the card and in the dialogs changes it for the session, and the new
   screens are laid out right to left in Arabic. The English disclosure is `DISCLOSURE_EN` byte for byte (checked by
   `deploy/standalone/test_windows_presence_text.py`, with the version constants); a paragraph's terminal line breaks
   are joined for display only. The Arabic disclosure is a faithful translation of that version 1 text, for review
   with D5 and the legal review before G3; any material change needs a new disclosure version and renewed consent.
7. **Tests.** Engine: `presence_client` (manual import refused while held, never ending the hold, no refresh, adopted
   when not held, tampered refused), `v3_execution` (the `withdrawal` field through the wallet protocol), unit tests.
   Windows app: `PresenceUiTests.cs` (in `WalletUiTests.exe`, real WPF) and `PresenceDownloaderTests.cs` (the
   downloader, with the real incoming/ ACL, junction and rename-race checks and real HTTPS through SChannel against a
   local TLS server: untrusted certificate refused; with a test root trusted for the run only, success, redirects,
   size limits with and without a length, deadline, cancellation and the request's headers), run by
   `build-windows-wallet.ps1` on the Windows runner (the test root only when `CI=true`, never on a developer's
   machine), which also renders the EN and AR screenshots, the Settings page laid out at exactly 1440 and 860 px
   (checked) and the dialogs.
   Here (Linux) the C# sources are only compile-checked (Roslyn, C# 5, the .NET Framework 4.8 reference assemblies)
   and the downloader's logic is run under Mono as a simulation (portable publisher; the Windows-only cases reported
   as not run); neither replaces the Windows run.
8. **Residuals (for the owner).**
   - Windows runtime results and screenshots come only from the Windows workflow (dispatch or PR, owner's approval).
   - The HTTPS success-path cases need a test root trusted on the runner for the run (added and removed by the test);
     where that is not possible they are reported as not run.
   - The disclosure points missing from `DISCLOSURE_EN` against revision 5 §5.3 (partner or federated observers, the
     explorer's memory of about a day, that the map shows when mining is on, the 15/45 timing) stay recorded for D5
     and the legal review before G3.
   - G1 drills and the G2 24-hour Windows and Linux soaks remain required before any release.

### 8.24 The C2 Android integration and its choices (for review)

Stage 4 PR C2 (owner decisions 2026-12-07 C2 A1–A8, `development/decisions/OWNER-DECISIONS-2026-12-07-C2.md`):
location sharing in the Android wallet (`prototypes/pocol-android`), the Android HTTPS downloader in the node service,
and one narrow engine change (request ids and priority withdrawal in the Android command loop, `src/mobile.rs`). All
B6 and C1 decisions hold: the engine is the authority on consent, the gate, configurations and the refresh; the app
asks, shows what the engine reports, downloads only while the engine's gate holds, and never treats an HTTP success
as an adoption. Nothing changes for a user before G3: every new screen and the downloader act only while the engine
reports a presence client (`presence.available`), which no current build runs.

1. **Where it runs (C2 brief §4).** The downloader (`PresenceCore.Downloader`, platform parts in `PresenceAndroid`)
   lives in `NodeService`, in the `:node` process next to the engine, created when the engine starts and shut down
   when the service stops, times out or is destroyed (cancelled first, before the engine is told to stop). It never
   depends on the activity. Its work runs on three background threads: a control thread (every decision and status
   read), a cancellation thread (aborting a connection) and one download thread (a pass); the `:node` main thread only
   flags and cancels (no file or network work). No new service, wake lock, alarm, scheduler or permission.
2. **Request ids (A1).** `pocol_mobile_command` assigns each accepted command a request id from a process-wide counter
   (unique within the engine run, independent of execution order) and answers `{"queued":true,"id":n,"run":r}`;
   `run` is a random 128-bit id fixed for the engine process. Each status carries `run`, `statusSeq` (incremented at
   every publication), and the answers kept by id: `responses` (the last 16 of any kind), `presenceResponses` (the
   last 16 `set_presence` answers, which no other traffic can push out) and `lastWithdrawal` (the latest withdrawal's,
   never pushed out), with `accepted` (the highest id accepted) and `queued` (the ids still waiting) taken together.
   An awaited id at or below `accepted` that is neither queued nor in a history was answered and pushed out: the app
   says so instead of waiting for ever (never silent). Status-shaped answers are kept compacted (`type`, and a
   withdrawal's `withdrawal`). `response`/`responseId` stay as before (backward compatible). The app (`Replies`)
   matches answers by id and run only (a request given up over the cap of 32 is reported as lost, and a reply of
   another run ends the earlier ones as restarted; the service echoes each command's kind, so no reply is matched by
   position): a status of another run ends every awaited request as "the engine restarted
   before it answered" and never matches an old run's answers; the awaited requests survive an activity recreation
   (process-wide, main thread only) and end when the service process dies.
3. **Priority withdrawal (A2).** A `set_presence` off is accepted even with the queue full (8), goes to the front,
   and removes every queued `set_presence` on ahead of it, each answered `{"type":"error","superseded":true,...}`
   (worded "a newer request turned sharing off"): no earlier On can run after a newer Off. A further Off before it
   runs joins it (one execution answers up to 16 request ids; every queued consent is cancelled before that cap applies; on
   the engine's stop a withdrawal still queued is carried out before the loop ends, and from then on (also when the loop ends
   any other way) every command is refused, a withdrawal with a message to check sharing after the restart: none is acknowledged that nothing would run). Only an On accepted after the Off (queued behind it)
   can enable sharing again. Nothing else is reordered or cancelled. The service cancels the download before the
   command reaches the engine (also for mining off and wallet only); `set_presence` is sent at once, never held behind
   another pending wallet request. The C1 D2 `withdrawal` outcomes are worded from the field.
4. **Status without polling (A3).** A `FileObserver` (inotify) on the engine home wakes the downloader for the three
   presence files only (the marker, `presence.json`, `presence-withdrawn`); other files' events cost a name check.
   At service start, after the C1 random delay of 30–300 s, one check picks up a marker left from before; an inotify
   overflow or the home itself moving makes a full re-check and renews the watch; a marker present while a wait is
   due makes one deferred check (at most hourly), cancelled when the gate closes; a pass the engine did not end (the marker stays)
   schedules the next permitted pass the same way, and the watch is renewed (at most 16 times) only when the home
   itself went and is back, events of a replaced watch being ignored. When a check finds the marker but cannot read a
   current status (the engine busy or starting), it checks again after 30 s, then at doubling intervals up to an hour, while the marker stays and no current status
   can be read (reset by any current status or marker change); a gate the
   engine itself reports closed needs no check (its next marker write is an event). The start delay is fixed when the
   downloader is created, so no event before `start` can skip it. Before a pass reserves its time or makes a request,
   the publisher is asked whether publication can work at all: where it cannot (item 7), the downloader stops with
   nothing requested. While a pass runs, a watchdog reads
   the engine's status every 250 ms; at no other time is there a timer. Nothing is read or woken while mining or
   consent is off (the engine writes no marker then), apart from a single check when a presence file changes.
   - *Freshness*: the engine publishes its status every 2 s with an advancing `statusSeq`. A status counts as current
     only after its count is seen to increase between two reads of the same run, for 5 s (`elapsedRealtime`) from the
     earlier read; a check waits up to 3 s for that. A frozen engine, a status without `run`/`statusSeq`, or a new run
     not yet seen advancing closes the gate.
   - *Marker removal*: a fresh status tells an adoption (gate still open, `fetchWanted` false: the pass goes on and
     fetches every remaining authorized URL, then the failure count is reset) from a closed gate (the pass is
     cancelled at once).
   - The C1 gate, files check (exact consent bytes, no withdrawal record, marker URLs equal to the status's, links
     never followed), schedule (`presence-download.json`, 1/2/4/8/12 h with 10% jitter, persisted before any request,
     corrupt → one hour, future-dated → clamped, unwritable → suspended) and the stale-reset generation are ported
     unchanged, with their tests.
5. **Battery, data and network (A4; `ACCESS_NETWORK_STATE` approved 2026-12-07).** A pass waits, and a running pass is
   cancelled, while no usable network is available (no default network, no internet capability, or not validated:
   a captive portal), while Data Saver restricts this app on a metered network (an unmetered one is never held by it),
   while Battery Saver is on, and while the device idles (Doze, and light Doze from API 33). Only availability,
   validation and metering are read: no network name, SSID, identifier, address or location, and nothing is kept or
   sent. A deferral uses no reservation and counts as no failure: it is checked before a pass reserves its time, and a
   pass interrupted by such a restriction before any server answered gives its reservation back (the schedule as it
   was) and resumes on the next change; a pass in which a server answered keeps it (a server answered once the response
   status arrived: a body cut afterwards by the network, the deadline or a cancellation is reported as `body-…` and
   counts). A change that arrives while a pass is still running is remembered and checked once the pass ends, so a
   network that returns during a deferred pass is not missed. Changes arrive as events: the power, idle and Data Saver
   broadcasts (receiver not exported) and the default-network callback, reduced to what the downloader uses (usable or
   not, metered or not, taken from the callback's own arguments, never by querying from inside it; a change of this
   app's blocked status always checks), so signal or link updates wake nothing. No polling, wake lock,
   alarm or battery exemption. The user's own actions latch downloads closed per reason (withdraw, mining off, wallet
   only, stopping), each lifted only by its own opposite once the engine accepted it.
6. **HTTPS (A5).** `HttpsURLConnection` over the platform TLS stack (Conscrypt) and its default trust and hostname
   verification (no trust manager, hostname verifier or certificate exception anywhere; the release manifest has no
   network security configuration). Every socket has only TLS 1.3 and 1.2 enabled (refused when neither is
   supported) and a negotiated protocol outside them closes it. No redirect (any 3xx refused), no cache, cookie
   (refused to run if a process-wide `CookieHandler` exists), credentials or identifier; `User-Agent: PoCol`,
   `Accept-Encoding: identity` (an encoded body is refused); HTTP 200 only; a declared length over 65,536 refused,
   and at most 65,537 bytes read; a hard 60 s deadline and the gate abort the connection from the cancellation thread.
   Each request has its own TLS context (the platform's default trust; the app's network security configuration
   applies) with an empty session cache, so no session or ticket links one download to the next; its sockets refuse
   to open once it is cancelled or past its deadline and are closed then. Limits: a DNS lookup in progress cannot be
   interrupted, and a cancellation landing during it may still let the platform open the TCP connection, but no TLS
   handshake or request follows. Every thread entry point catches everything thrown: presence never ends `:node`.
   The whole response a request may read (status line, headers, body, chunk framing) is bounded at 256 KiB at the
   socket, since the platform's HTTP stack does not bound headers; the wrapper forwards the platform's SNI and
   session-ticket setters and accepts only TLS 1.2 and 1.3 whoever enables protocols. The deadline runs on a monotonic
   scheduler. Doze includes light idle (API 33 and later). An overflow is a protocol error the platform never retries
   on another address, and the request's factory opens no further socket. Limit: with a system proxy (used as on
   Windows), the proxy's own CONNECT reply is read before TLS, outside that bound.
7. **Publication (A6; native helper approved 2026-12-07).** Into the engine's `incoming/` in app-private storage
   (`files/pocol/incoming`, created 0700 by the engine; backups stay excluded). For every publication the directory is
   opened afresh without following a link and must be a directory of this app's uid, readable, writable and searchable
   by it, with no group or other access; it is then pinned, and every later operation is relative to that descriptor.
   The document is written to a new temporary file (`O_CREAT|O_EXCL|O_NOFOLLOW`, 0600, checked private with one link)
   and synced. Just before publication the pinned directory is checked again and its path must still name it (device
   and inode), then the gate is asked. The bridge (`bridge.c`, `Native.publishNoReplace`) then gives the file its final
   name, never replacing one, descriptor-relative on the pinned directory:
   - API 30 and later: `renameat2(RENAME_NOREPLACE)`, used only when the C library exports it (looked up with
     `dlsym`, never by issuing the system call, so no seccomp policy is ever probed; bionic exports it from API 30,
     where its seccomp policy allows it);
   - API 26 to 29, and a filesystem without the flag: an exclusive `flock` on the directory, a check that the name is
     free (`fstatat`, no link followed) and `renameat`. The exclusive-writer invariant: every creator of
     `observers.<n>.json` and `import.<n>.json` is this publisher (automatic downloads and manual imports; one lock in
     the process, the directory lock across processes, each publication opening its own descriptor since the lock
     belongs to the open description); the engine only reads and removes those names. With the lock, eight processes
     publishing 320 documents at once lose none; without it the same contention loses most of them (host test).
   A taken name, or a link at it, moves to the next index. The temporary name is removed on failure and the directory
   synced. A directory swapped before publication is refused and nothing is written into the new one; one swapped in
   the last instant leaves the file in the pinned, now unnamed directory, reported. No hard link is used (Android's
   SELinux forbids them to apps). Only this app's own temporary files untouched for 10 minutes are cleaned up. The
   schedule file is written through a temporary file the same way (0600, no link followed, synced), renamed over its
   own name, the directory synced.
8. **Screens and languages (A8, C1 D1, D3, D5).** The Windows flow, ported: the role switch to Wallet and miner asks
   first when no answer is recorded for the current disclosure version (cancel keeps wallet only; the answer is sent
   after the engine confirms the role), an existing miner is asked once per start (Decide later writes nothing), a
   renewal for another version; two equal choices, nothing preselected, closing never means yes. The Settings card
   keeps the saved choice, effective sharing, the reason, actual check-ins, the configuration (sequence, expiry,
   hold), the download state (with "paused by Battery Saver, Data Saver or Doze"), withdrawal outcomes; Turn off is
   always offered; no IP address, endpoint, ticket or key is shown. The answer recorded on disk is read by the
   downloader's control thread on file events and passed with the status (no file read on the UI thread). The
   role-switch answer is checked against the status that carries the mode answer, and is dropped whenever set_mode is
   not sent, refused, lost or ends with a restart; an import's reply and verdict survive an activity recreation. Manual
   import uses the document picker (no storage permission), reads at most 65,537 bytes on a background thread, shows
   the SHA-256 of the exact bytes and the file's unverified claims, and submits those bytes to the service, which
   writes `import.<n>.json` while the gate holds; the engine's verdict (held, refused, adopted) is shown, matched by
   SHA-256 and time. Texts: `PresenceText.java`, generated from the Windows `PresenceText.cs` (same keys and texts,
   plus six Android keys), English disclosure equal to the engine's `DISCLOSURE_EN` and Arabic to the Windows one
   (`deploy/standalone/test_android_presence.py`). RTL: the manifest now declares `supportsRtl`; every existing screen
   and dialog is pinned left to right, and only the presence card and dialogs follow the chosen language (a switch on
   them changes it for the run).
9. **Tests.** Engine: `mobile::tests` (request ids, a withdrawal jumping a full queue and cancelling only earlier
   consents, accepted/queued, the withdrawal answer surviving full histories). Host JVM
   (`deploy/standalone/test_android_presence.py`, `hosttest/PresenceHostTest.java`, SIMULATED platform: portable
   publisher, fake HTTPS): the C1 downloader tests ported (34 closed gates, 15 file cases, all URLs in random order with
   gaps, the schedule's backoff, restarts, corrupt/future/unwritable/linked files and races, cancellation, no
   publication after closure, size limits, manual import), plus file events instead of polling, freshness, adoption
   versus closure, Battery Saver / Data Saver / Doze, request-id matching and the screens' decisions; mutation-checked
   (the stale-reset generation, freshness, adoption and energy guards). Static rules (no location API or new
   permission, TLS never weakened, private no-follow files, RTL pinning, downloader in `:node` only, arm64 release).
   Native publication on the host (`deploy/standalone/test_android_publish.c`): both paths, collisions, a link at the
   name, invalid names, eight concurrent processes, and the same contention without the lock losing documents.
   Emulator (`.github/workflows/android-emulator.yml`, API 26 and API 35 x86_64, test-only debug build, a test CA generated per
   run and trusted for `localhost` only; that configuration and the x86_64 libraries come from `src/emulatorTest`, used only with
   `-Ppocol.emulatorTest`, so an ordinary debug build has neither): Os publication (permissions,
   no overwrite, swapped/shared/linked/missing directory), the schedule on device storage, HTTPS against a local TLS
   server (success, untrusted certificate, wrong host name, redirects, sizes, encoding, deadline, cancellation, the
   headers and protocol the server saw), FileObserver wake-up and idle cost, Battery Saver / Data Saver / Doze, and
   the screens in English and Arabic at phone and wide sizes with screenshots. The release APK is unchanged in
   packaging (arm64-v8a, no test CA, no network security configuration); Gradle refuses a release with the emulator
   property.
10. **Residuals (for the owner).**
    - Emulator results and screenshots come only from the emulator workflow, which runs on a pull request or dispatch
      (owner's approval); no KVM is available in the development container.
    - The A6 helper and the A4 permission were approved on 2026-12-07 (items 5 and 7). Their runtime proof is the
      emulator job on API 26 and API 35 (publication under enforcing SELinux on both paths, collisions, concurrent
      publishers, cancellation, a swapped directory; network loss and return, Data Saver on a metered network; the
      engine's hold enforcement run as an Android executable), which runs on a pull request or dispatch.
    - G1 drills and the G2 physical-device measurements (low-end and mid-range arm64, Android 8 and current, Wi-Fi and
      LTE, screen-off, Doze, Battery Saver, Data Saver, batterystats and TrafficStats) remain required before G3;
      emulator and host figures are not device measurements.
    - The disclosure points recorded for D5 and the legal review stay open.

## 9. Wallet amounts and the MAX transfer (Wallet UX; node-local, no consensus change)

Owner authorization of 2026-12-08 (`development/decisions/OWNER-DECISIONS-2026-12-08-WALLET-UX.md`), a separate pull
request after C2, refreshed on main as PR #144 with the owner decisions of 2027-01 (5.1, one number format; 5.2, the
revalidation test hook out of the library), which replace the earlier input rule of item 2 and MAX fill of item 5; the
record keeps the historical requirements apart from these decisions. Nothing here changes consensus, fee policy,
transaction execution, stored balances, the engine's machine fields or any consensus-pinned file.

1. **Amounts a person reads (UX-01).** The engine keeps sending canonical decimal strings (`coins`: ASCII digits, an
   optional point and at most 18 digits, no separators); the apps keep them as they are for every command and only
   display them grouped: the whole part in groups of three digits separated by commas, the fraction untouched
   (`1,000,000.123456789012345678`, `0.000000000000000001`). Grouping is string work on the canonical form only (no
   float, rounding, truncation or exponent; anything else such as "—" is shown as it is), in the Android
   `WalletText.grouped` and the Windows `Wallet.Group`, at the balance, activity rows, mining card (bond, bond held, to
   earn), review rows (amount, bond, top-up, bond held and target, maximum fee and total) and the MAX note. Engine texts
   a person reads that name an amount (bond notes and limits, insufficient-balance messages) use the same grouping
   (`wallet::grouped`); machine fields never do. Addresses, hashes and identifiers are never grouped. Narrow screens: the
   Android balance stays on one auto-sized line; the Windows balance shrinks to fit (Viewbox, down only).
2. **Typed or pasted amounts (owner decision 5.1, 2027-01).** One format on both apps and in every language, whatever
   the device locale or Windows culture (neither is read for an amount):

   | place | rule |
   |---|---|
   | digits | `0123456789` in every language (no locale digits; WPF windows render digits as European) |
   | the amount field and MAX | digits without thousands separators and `.` as the decimal point when needed: `1234567.5` |
   | balance, activity, review, confirmation | `,` between thousands and `.` as the decimal point: `1,234,567.5 PCOL` (item 1) |
   | precision | up to 18 decimals, exact: string work (and Java `BigInteger`) only, no floating point, no rounding |

   The field's text is the exact value the engine receives (`WalletText.typedAmount` / `Wallet.Typed`): only ASCII space,
   tab, CR and LF around it are dropped, identically on both apps. Anything else is refused with a correction in the UI
   language (English or Arabic, the languages the apps have; `WalletText.amountProblem`/`amountMessage`,
   `Wallet.AmountProblem`/`AmountMessage`), never converted: any comma (`1,500` could mean 1500 or 1.5; a grouped
   `1,000.5` is refused too), digits other than 0-9 (Arabic-Indic, Persian, full-width), more than 18 decimals, zero,
   more than the largest U256 in wei, more than 80 characters (the engine's `wallet::amount` limit; only zeros at the
   start make an amount that long), and any other form (`1٫5`, `1 000`, `1'000`, signs, exponents, a bare point,
   U+00A0 and other whitespace). The same rule applies while typing and to a paste (the correction under the field, the
   text unchanged; a number still waiting for its decimals, such as `12.`, or a zero being typed shows none until
   Review), and at Review, which sends nothing then. The dialog states the rule under the field in the UI language, the
   field reads left to right in every layout direction, and the Android field shows the numeric keyboard without its
   key filter, so a pasted value reaches this check unchanged. On Windows, whose single-line box would keep only the
   first line of a paste, a paste with a line break is checked whole (`Wallet.Pasted`): refused with the correction and
   the box unchanged when a line break stays inside the amount. The rule text and the direction of the rule and the
   correction follow the current UI language each time the correction is updated.
   This replaces the UX-01 rule of 2026-12-08 (the strict comma-grouped form was also accepted and normalised) and the
   2027-01 review's comma-decimal locale rule (`WalletText.commaDecimal`/`maxField`, `Wallet.CommaDecimal`/`MaxField`,
   removed): a device's language no longer decides whether a comma means thousands or decimals.
3. **`max_send` (UX-02, approved API).** `{"method":"max_send","to":"0x…"}` (no other field) answers
   `{"type":"max_send","to","amount","amountWei","maximumFee","balance","basisHeight"}` (`to` added so an app can check
   the answer is for its recipient) or an error. It applies the send screen's recipient rule (shared with `quote_send`:
   a full 0x address, not zero, a precompile or a reserved system address, not an account with code) and the wallet's
   own checks (connected, not behind) and fee rule (21,000 gas, maximum fee = next base fee × 2 + 1 gwei). The basis is
   conservative: the smaller of the pending-state balance and the node's head-state balance less every pooled and parked
   transaction of this account at gas limit × maximum fee + value (`Node::spendable`, the pool's overdraft rule), so
   pending outgoing transfers are reserved at their worst case and pending incoming funds never count; bonds are held by
   the registry and are never in the balance. `amount = basis − 21,000 × maximum fee`, exact in U256 wei; when that is
   zero or less (the fee uses all of it, including a balance equal to the maximum fee) the answer is the error "Not
   enough PCOL to send: …"; an overflowing fee is "Fee overflow". It is read only: the quote slot is neither created,
   replaced nor cleared, nothing is signed, queued or broadcast. While the node is still revalidating its pending
   transactions after a new head (`Node::pool_pending`: this account's own unmined transactions may then be in neither
   the pool nor the pending state), MAX and Review answer "The node is still checking pending transactions after a new
   block. Try again in a moment." instead of an amount that ignores them.
4. **Review revalidates.** `quote_send` (and every quote through `Wallet::quote`) now checks the amount plus the maximum
   fee against the same conservative basis, so an amount resting on unconfirmed incoming funds, or a MAX made stale by a
   later transfer or fee change, is refused at Review with the reason instead of by the pool after signing; the amount is
   never reduced or increased. The explicit Confirm & sign is unchanged.
5. **MAX in the apps (UX-02).** A MAX button sits directly beside the amount field (at least 48 dp / the field's
   height), disabled unless the engine is connected and the recipient is a full 0x address; a note explains that the
   maximum network fee stays reserved and the amount stays editable. A MAX answer fills the field with the engine's
   canonical `amount` unchanged (owner decision 5.1: no grouping, in every language; `WalletText.fieldAmount` /
   `Wallet.FieldAmount`), only when its exact wei is the answer's `amountWei` (otherwise nothing is filled and the dialog
   says so), so the same dialog's Review sends exactly it in every language, also after a language change between the
   press and the answer; it shows the reserved fee; an error (insufficient funds, invalid recipient, offline) is shown in
   the dialog. The review shows the amount, the maximum fee and the maximum total by item 1's rule, with a short
   explanation in the UI language of what `,` and `.` mean (`WalletText.formatNote` / `Wallet.FormatNote`; Arabic right
   to left, the amounts left to right). Stale answers never
   fill it: Android sends MAX with its own kind over the C2 request ids (`SendMax` maps each accepted id to the press;
   only the open dialog's latest press counts, and only while its recipient, amount text and account are those of the
   press; an engine run change answers it as restarted). Windows has no request ids on stdio, so it relies on the
   engine's in-order answers and one request at a time: the answer while a MAX is in flight is that MAX's, and it fills
   only the same window's latest press with the same recipient, amount text, account and engine process; a second MAX
   is not sent while one is in flight, and output lines from an engine that has since been replaced are dropped.
   Closing the dialog, editing a field, another press, an engine restart or another account make an answer stale.
6. **Bottom navigation (UX-03, Android).** Items of equal width fill the bar's height (the tallest decides); icon and
   label each span the item's width with centred text and the pair is centred vertically; their line heights follow the
   system font scale and the label shrinks to fit (auto-size 7–11 sp) instead of clipping. Order, tabs per role, selected
   styling, content descriptions and focus are unchanged.
7. **Tests.** Owner decision 5.1 (2027-01): host (`test_android_jni.py` 'amounts') and Windows (`WalletUxTests.Amounts`,
   also run under Mono from the real sources) share one vector set, checked under en-US, de-DE, fr-FR, ar, ar-EG, fa-IR
   and hi-IN: accepted amounts with their exact wei (1 wei, 18 decimals, the largest U256), every refusal with its
   reason (commas, other digits, wrong separators, spaces, signs, zero, 19 decimals, one wei above U256, 10,000
   digits), MAX fill = Review = wei, and the corrections and explanation in English and Arabic. On the platforms
   (Android emulator API 26 and 35, phone and wide, font scales 1.3 and 2.0; Windows WPF, two widths and 144 dpi): for
   English, Arabic, German and French, a pasted and a typed comma refused with the correction in the UI language and
   nothing sent, MAX filling the canonical amount with the answer's wei, Review sending it unchanged, the review's
   grouped amount, fee and total and its explanation, right to left forced on the dialog (the amount still left to
   right), a language change between the MAX press and its answer, and an answer whose amountWei disagrees filling
   nothing. Engine (`the_wallet_max_send_wei_is_the_field_the_review_and_the_signed_value`): amountWei = amount = the
   Review quote = the signed, pooled and included value the recipient receives; MAX follows each head's fee, a
   recipient change, another account's own basis, and this account's pooled and parked (deferred) transactions each
   deducted exactly once while pending incoming funds count for nothing. Screenshots: `max-field-<lang>` and
   `review-<lang>` (Android, with `-rtl`, `-font13`/`-font20` and `-wide`; each says whether it was captured or rendered
   from the windows), `wallet-ux-max-field-<lang>`/`wallet-ux-review-<lang>` with `-narrow` and `-150` (Windows, rendered
   from the WPF visual tree), all with synthetic fixture values only; before: `before-send-amount-<lang>` (the base, no
   MAX) and, on this pull request only, `previous-max-field-<lang>`/`previous-review-<lang>` from its build before the
   decision (`a2975447`).
   Owner decision 5.2 (2027-01): `Node::requeue_unsettled`, the hook that queues a transaction for revalidation without
   settling it, exists only under `cfg(test)` in `node::wallet_revalidation_tests` (its waits and its POOL_MAX_BYTES
   cap, one byte over and exactly at it); the integration tests reach the same waits through the public path (a new head
   with more than one revalidation slice to do, `Limits::pool_slice` zero), and a `compile_fail` example on
   `Node::pool_pending` (run by `cargo test --doc pool_pending`) proves a consumer of the library cannot call it.
   Earlier tests: engine `grouped_amounts_keep_every_digit`, `max_transfer_reserves_exactly_the_maximum_fee`,
   `command_surface_is_closed` (max_send takes `to` only), and on a v3 node
   `the_wallet_max_send_reserves_the_maximum_fee_and_changes_nothing` (exact fields, a reviewed quote survives MAX and
   confirms, nothing pooled, pending outgoing reserved, pending incoming ignored, Review accepts the MAX amount unchanged
   and refuses a stale one, the balance equal to the maximum fee, empty account, invalid, reserved and contract
   recipients, offline) and `the_wallet_max_send_never_counts_a_locked_bond`. Host (`test_android_jni.py`): grouping and
   strict input vectors (up to the largest U256) and `SendMax` ordering. Android emulator (API 26 and 35, phone and wide):
   the grouped balance and activity, MAX beside the amount, its command and correlation cases (fill, edit after, changed
   recipient, edited amount, newer over older, insufficient funds, other account, engine restart, no engine, closed and
   reopened dialog), strict input, the canonical Review and explicit confirmation, and the navigation checks in both roles
   and at font scales 1.3 and 2.0. Windows WPF (`WalletUxTests`): the same on the real window. Screenshots: after, and
   before from the pull request's base build (evidence only, labelled `before-…`; Android 8 wide images are rendered from
   the windows and say so).
