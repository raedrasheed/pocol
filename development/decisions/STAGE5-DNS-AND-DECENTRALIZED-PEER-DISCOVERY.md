# Stage 5 — DNS and decentralized peer discovery

| Record | Value |
|---|---|
| Date and revision | 2026-12-17 · revision 1 |
| Authority | Owner request to document the roadmap discussed on 2026-12-03 |
| Status | Planning record. Implementation and production policy — owner decision pending. |
| Source baseline | [Mainnet code at adc74c60](https://github.com/raedrasheed/pocol/tree/adc74c606df72f874e4224bd508068ddb5429e8f) |
| Related work | [Stage 4](STAGE4-REVISION5-AND-IMPLEMENTATION-PLAN.md) · [Stage 6](STAGE6-POST-QUANTUM-SECURITY.md) · [Development workflow](../README.md) |

## 1. Outcome and limits

A new node should be able to find reachable PoCol peers as public addresses change. A returning
node should be able to rejoin through peers it already knows when DNS or founder infrastructure
is unavailable. The design should reduce dependence on any one operator. Multiple names under
one administrative domain still share failure modes.

Preserve PoCol Mainnet chain ID `2656089850`, its [genesis and history](../../README.md),
existing homes, wallet keys, account state, miner registrations and bonds. Keep the existing
validation and cumulative-work rules. This record changes no seed, DNS zone, listener, firewall,
invitation, client binary or production service.

**Failure boundary.** A fresh node with no reachable source of peer addresses cannot discover
a network by itself. It should report that condition, retry within limits and allow the operator
to supply a peer. Even a well-connected node can see only part of the network.

## 2. Existing behavior that the design must preserve

| Evidence in the repository | Consequence for Stage 5 |
|---|---|
| [Invitation and home binding](../../prototypes/pocold/src/launcher.rs#L119-L124) | `content_key` hashes the original seed socket addresses and files. Replacing seed IPs with names or resolved addresses would break the existing binding. |
| [Operations and seed retirement](../public-network/OPERATIONS.md) | The invitation already supports a separate bootstrap list and `seedsRetired`. Preserve the retirement process and explicit discovery controls. |
| [Address book](../../prototypes/pocold/src/addrbook.rs) and [outbound selection](../../prototypes/pocold/src/node/discovery/outbound.rs) | Reuse persisted anchors, peer exchange, address grouping and connection limits. Measure their behavior before adding another source. |
| [Validation specification](../VA-SPEC.md) and [Stage 4 client](../../prototypes/pocold/src/node/presence/client.rs) | Stage 4 resolves observer endpoints for a separate, consent-based purpose. It supplies no directory of public peers. |

The [P0 partition and recovery proposal](https://github.com/raedrasheed/pocol/blob/160de57a9ad2cd342ba8f30ffbf77afdc967ff15/development/decisions/POCOL-P0-NETWORK-PARTITION-RESILIENCE.md)
tracks deep forks, isolation, wallet confidence and recovery separately. Share evidence on
peer diversity and reconnect behavior with that work. Finding another peer cannot settle
an equal-work fork, certify a balance or establish that a node sees the global head.

## 3. Proposed design

### 3.1 Sources and trust

1. Honor explicit peer configuration and the client's discovery settings. With automatic
   discovery disabled, issue no automatic seed lookups.
2. On restart, try suitable saved anchors and verified addresses. Keep existing peer exchange
   and invitation bootstrap paths available. Define a bounded trigger for DNS on first use,
   address exhaustion or prolonged lack of useful connections.
3. Resolve a small set of seed names asynchronously. Apply timeouts, response limits, expiry,
   backoff with jitter and cancellation on shutdown. Keep answers outside the invitation
   and its fingerprint. A DNS address record supplies an IP. Specify the P2P port separately.
4. Normalize and deduplicate candidates. Reject unusable addresses under the network's public
   address policy, including local and private destinations in public mode. Apply source,
   address-group and connection budgets before dialing. Keep room for independent peers.
5. Admit useful peers through the existing handshake, identity and chain checks. Treat answers
   as unverified candidates until then. DNS operators, socket counts, the explorer and reported
   heights have no authority over consensus. A successful handshake alone cannot certify a chain.
6. If DNS fails, continue with permitted local, exchanged, bootstrap and manual addresses.
   Honor seed retirement and avoid reintroducing a retired operator list as a hidden fallback.

### 3.2 DNS seeder and operation

The names `seed.pocol.net`, `seed1.pocol.net`, `seed2.pocol.net` and `seed3.pocol.net`
are examples from planning. Their availability, operators and delegation remain undecided.
Evaluate independently administered zones, networks, resolvers and hosting providers.

The proposed seeder learns candidate public listeners from permitted P2P sources or explicit
operator enrollment. Verify reachability, network identity and protocol compatibility before
publishing a rotating, diverse subset through A and AAAA records. Define freshness, removal,
opt-out and outage behavior. Expire stale entries and prevent one source from filling the list.
Do not derive candidates from private wallet connections, miner identities, observer check-ins
or geolocation reports. Document what DNS queries disclose to resolvers and operators.

Client adoption requires an initial software update. Once clients support the agreed policy,
ordinary address rotation should need only record updates and normal cache expiry. Test this
with running clients and cached answers before promising a recovery interval.

## 4. Proposed work packages

These identifiers organize future reviews. No package is marked implemented by this document.

| ID | Deliverable | Evidence for review |
|---|---|---|
| DNS-1 | Inventory first start, restart, stale addresses, retirement and explicit peers on Linux, Windows and Android. | Trace each source and capture baseline connection time, diversity, retries and resource use on an isolated network. |
| DNS-2 | Specify source order, configuration, resolver limits, address policy, ports, operator diversity and privacy. | Review the compatibility matrix, failure model and proposed numerical limits before coding. |
| DNS-3 | Integrate optional DNS candidates into existing outbound selection. | Show unchanged home binding, bounded resource use, fallback and cancellation on each client. |
| DNS-4 | Build the seeder and an operator runbook after DNS-2. | Demonstrate admission, rotation, expiry, removal and outage handling in a test zone. |
| DNS-5 | Exercise DNS-3 and DNS-4 together with partition and recovery tests. | Publish the matrix below, compare with DNS-1 and document every failure or skipped case. |
| DNS-6 | Prepare an opt-in rollout and a reversal drill. | Review signed client packages, monitoring, ownership, rollback and an explicit production decision. |

## 5. Acceptance evidence

Use isolated nodes, synthetic addresses and a controlled resolver. Record the exact build,
platform, topology, policy, repetitions, raw observations and verdict for each case. Set time,
memory, battery and connection budgets before measuring compliance.

| Case | Expected result |
|---|---|
| First start with valid DNS and an unavailable founder endpoint | A reachable independent peer completes normal verification and the node syncs to the known test history. |
| Restart with DNS and founder endpoints unavailable | A reachable saved peer suffices. A clean home with no viable source reports discovery failure without claiming sync. |
| Timeout, negative response, expired cache or address rotation | Retries remain bounded, stale records expire and running clients learn the replacement within the agreed budget. |
| Duplicate, private, wrong-network or concentrated answers | Invalid candidates fail the applicable checks. Healthy independent connections remain available. |
| Manual-only mode, retired seeds and offline startup | Each setting is honored. No automatic DNS calls in manual-only mode and no restoration of retired seeds. |
| Mixed old and new clients, including upgraded homes | Existing invitations still load. Compare `content_key`, genesis, account, registration, bond and balance at the same canonical block. |
| Partition, then reconnection to independently verified peers | Record competing heads and convergence under current rules. Report unresolved disagreement to P0 even if discovery recovered. |
| Seeder shutdown, restart and removal request | Expired or withdrawn addresses leave the served set under the documented cache policy. No miner-to-address mapping is published. |

## 6. Decisions before release

**Owner decision pending** on operators and names, public listener publication policy, port
handling, resolver and retry budgets, DNSSEC policy, diversity thresholds, client defaults
and rollout order. Compare independent-operator coverage as well as the number of hostnames.

For a proposed pilot, first keep the established bootstrap paths available. Measure time to
first verified peer, time to sync, source concentration, lookup errors and Android overhead.
If safety checks fail, disable the new source, withdraw the test records, account for cached
answers and verify rejoin through existing paths. Keep homes and keys intact. Seed retirement
remains a separate decision under the [operations runbook](../public-network/OPERATIONS.md).

## 7. External reference

The [Bitcoin developer guide on peer discovery](https://developer.bitcoin.org/devguide/p2p_network.html)
describes dynamic seeds, peer address exchange, persistent storage and fallback. It also explains
the isolation risk of trusting a single DNS source. PoCol's own compatibility rules govern this plan.
