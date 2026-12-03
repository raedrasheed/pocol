# PoCol P0: Network Partition Resilience and Deep Fork Recovery

**Tracking ID:** P0-NPR-2026-12-03  
**Status:** Open — incident analysis and design proposal; no implementation or deployment approved by this note.  
**Priority:** P0, proposed release acceptance gate.  
**Recorded:** 2026-12-03  
**Source baseline:** main at `0fad6d13d16f402e098d12982fd1218f123d4b88`.

## 1. Purpose

Preserve the investigation and the owner's requirement to consider **multiple independent mining networks**, not merely an individual disconnected miner. A connected component can contain many apparently healthy peers, keep producing blocks and accepting transactions, and yet be disconnected from the wider network. A peer count greater than zero, a recent local head, or a successful seed connection is not sufficient evidence of network-wide convergence.

This is a separate resilience workstream to be considered alongside Stage 4. It does not supersede the [approved-in-principle geolocation architecture and its revision 5 plan](STAGE4-REVISION5-AND-IMPLEMENTATION-PLAN.md), alter the existing PR sequence, or authorize a consensus change.

## 2. Incident record (sanitized)

On 2026-12-03, an Android miner reported a locally displayed balance orders of magnitude larger than the balance reported by the mainnet explorer.

**Observed during the read-only investigation:**

- Independent observations from three mainnet nodes agreed on a common reference block hash and state root. Their separately queried available balances also agreed with the explorer's live RPC.
- The explorer's balance accounted for available funds plus the registered mining bond; the local wallet discrepancy was not explained by the distinction between bonded and available funds.
- The indexed top-level transaction history contained funding and mining-registration activity but no direct outgoing transfer accounting for the discrepancy. This is not a full independent audit of every possible state transition.
- The registered miner's last credited share stopped advancing on the observed canonical chain. A proposer-template observation also changed around that height. This is circumstantial evidence, not an identified fork point.
- The reported local height and the last credited share were consistent in order of magnitude with the apparent excess balance under a simple isolated-mining reward estimate. This is not a probability, exact reward reconstruction, or verification of the effective deployed issuance schedule.
- Periodic connection observations showed changes in external connectivity. No protocol evidence established that an observed network address belonged to the affected wallet. One node lacked historical logs for the relevant interval.
- The sampled mainnet nodes remained mutually connected and continued producing blocks. Local reorganization counters and discovery telemetry demonstrated a need to review recovery and peer diversity; they did not establish the affected device's chain.

**Leading hypothesis:** the device may have continued mining on a separate chain, possibly with one or more other miners, and may have become unable to recover through normal synchronization. Alternative explanations remain open, including stale or incorrect wallet state, a different network identity, a version-specific defect, and inconsistent reward accounting.

**Not established:** the device's head hash, state root, cumulative work, fork ancestor, local finality floor, effective version, or actual peer topology. The investigator did not have access to the affected phone. The main branch code examined was not proven to match the installed binary. There is no confirmed exploit, theft, or proof of a loss of previously canonical funds from this evidence.

**Handling:** the owner offered to compensate the affected miner from another wallet, after safe recovery and verification. Any compensation is a separate discretionary transfer, not a protocol entitlement, issuance adjustment, automatic reimbursement rule, or proof that a local reward was canonical. Completion of the device recovery or compensation has not been verified.

Public documentation deliberately omits wallet identifiers, precise incident heights and balances, addresses of nodes, network endpoints, peer logs, credentials, and identifying information. Retain any authorized raw evidence separately under appropriate access controls; never commit keys, backup files, passphrases, or raw operational logs.

## 3. Existing code observations and questions

These observations describe the inspected source baseline, not proof of behavior on a particular deployed device.

| Area | Observation / investigation target |
| --- | --- |
| Fork choice | [chain.rs, `better` and `key`](../../prototypes/pocold/src/chain.rs#L2251-L2268) compares cumulative work first. Equal-work ordering uses local timeliness/import sequence as well as signed status and hash. Review convergence under different arrival orders; distinguish transient equal-work disagreement from failure to converge after work differs. |
| Local retention | [chain.rs, `finalized_h`](../../prototypes/pocold/src/chain.rs#L565-L573) documents a persisted, monotone **local** irreversibility floor, not a consensus validity rule or committee finality. Review what happens when a valid heavier branch diverges below that floor, including after restart. The inspected configuration uses an R_KEEP window of 2048 blocks; it is not a universal finality guarantee. |
| Import | [node.rs, block import](../../prototypes/pocold/src/node.rs#L1486-L1496) includes refusal below the retention floor. Determine what diagnostics, fetch paths and safe rebuild options exist when a needed ancestor has been pruned. Never simply bypass validation or delete the floor in a live home. |
| Production | [node.rs, production](../../prototypes/pocold/src/node.rs#L2461-L2523), [fallback and mining](../../prototypes/pocold/src/node.rs#L2676-L2711), and [miner events](../../prototypes/pocold/src/node.rs#L2872-L2921) show no explicit connected-peer requirement in these inspected paths. Whether a partition can keep producing depends on actual membership, assignment, difficulty, timing, and other validity rules. Reproduce under controlled conditions. |
| Discovery | [outbound.rs](../../prototypes/pocold/src/node/discovery/outbound.rs#L163-L177) distinguishes useful non-seed connections from seed connections. Inspect independent peer availability, NAT, address diversity, starvation, and reconnection. A peer is not a vote or proof of chain validity. |
| Wallet | [wallet.rs](../../prototypes/pocold/src/wallet.rs) and [Android README](../../prototypes/pocol-android/README.md) describe local wallet/node state and encrypted key recovery. Review which status fields distinguish synchronization, uncertainty, local balances and chain confidence. |
| Existing recovery | [Key recovery runbook](../public-network/RECOVERY.md) concerns key continuity. Key restoration alone must not be confused with rebuilding an incorrect local chain. |

## 4. Required design principles

1. Preserve existing mainnet genesis, chain ID, cryptographic identities, keys, and valid canonical history. No network reset, arbitrary account credit, or forced re-registration merely to repair a local replica. A legitimate reorganization can change previously provisional balances, mining rewards and transactions; absolute preservation of all competing histories is impossible.
2. Keep consensus validity independent of discovery, geolocation, explorer availability, or a particular operator. No privileged server, DNS response, majority of socket connections, unverified height or advertised work may dictate the winning chain.
3. Validate every adopted branch according to the applicable consensus rules and verified cumulative work. Equal-work behavior must be specified and tested. Any proposed change to consensus-visible rules requires separate specification, compatibility analysis and explicit activation approval.
4. Respect the distinction between probabilistic confidence and mathematical finality. A completely isolated component cannot in general prove that no heavier chain exists elsewhere. Aim for honest uncertainty while disconnected and eventual convergence after connectivity and required valid history become available; do not promise unconditional detection or recovery.
5. Keep availability and safety tradeoffs explicit. Automatically suspending mining or spending can help users but must not create a trivial denial of service, depend on a fixed trusted operator, or silently redefine block validity. Compare candidate local policies before adoption.
6. Recovery must preserve key custody and signing safety, be resource-bounded, resumable, crash-consistent, auditable and reversible before the final verified switch. Never run two active miners using one identity.
7. Preserve privacy and avoid introducing a location-based consensus rule. Presence observers and geolocation can be complementary telemetry, not a source of consensus authority.

## 5. Scenario and test matrix

Build deterministic, repeatable tests on isolated devnets using synthetic wallets and controllable transport, clock, hash power, topology and retention settings. No production fault injection. Record the seed, configuration, software revision, initial state, event schedule, and expected results.

| ID | Scenario | Expected behavior to specify and verify |
| --- | --- | --- |
| NPR-01 | One isolated miner; wallet-only and wallet-and-miner modes | Local confidence is honest; reconnect and converge when valid history is available. |
| NPR-02 | Two components with unequal mining power | Both may advance; after healing, converge on the valid heavier chain, not the largest peer group or largest height. |
| NPR-03 | Three or more independent, internally connected components | Exercise every healing order, including partial healing, relay through intermediaries and eventual full healing. |
| NPR-04 | Equal or near-equal work; different delivery order and clocks | Document tie behavior and test convergence once work differs; no oscillation or hidden permanent lock-in. |
| NPR-05 | Shorter heavier chain versus longer lighter chain | Verify work from validated history; height is not the selection rule. |
| NPR-06 | Forks within, at and beyond the retention boundary; asymmetric floors | Detect blocked normal import; exercise independently validated deep recovery, including pruned ancestors, missing history and unavailable archival sources. |
| NPR-07 | All bootstrap sources unavailable, ordinary peers still connected | Test discovery resilience and liveness without mandatory operator services; do not mistake missing seeds for proof of a partition. |
| NPR-08 | NAT, mobile sleep, address changes, IPv4/IPv6 asymmetry, relay-only clients, one-way and intermittent links | Reconnect safely without assuming peer counts equal independent network reachability. |
| NPR-09 | Multiple partitions with competing spends, transaction dependencies, fees, registration, bond changes and reward settlement | Correct rollback and replay of state, valid transaction pool reconciliation and no double credit, invalid spend or balance inflation. |
| NPR-10 | Stale/duplicate/Sybil peers, false work or head advertisements, eclipse and hostile recovery inputs | Validate independently; reject invalid candidates; bound resource use and avoid relying on a peer majority. |
| NPR-11 | Network identity mismatch, protocol/version mismatch and mixed-version rolling upgrades | Explicit compatibility behavior; no cross-network import, unintended split or silent downgrade. |
| NPR-12 | Repeated disconnect/reconnect, crash, restart or power loss in each recovery phase | Persist progress safely; restart from a consistent state; never lose identity, signing records or verified canonical state. |
| NPR-13 | Low disk, insufficient RAM, slow network, damaged local state, interrupted download | Fail closed or degrade clearly; maintain usable recovery information; no unbounded retry or destructive automatic deletion. |
| NPR-14 | Android/Windows/Linux wallet recovery and reinstallation; backup validation and same-account restore | Verify unchanged address, correct network identity, verified chain state, expected balances, and safe mining resume. |
| NPR-15 | Dynamic mining membership, reserves, proposer absence, fallback production, difficulty changes and late shares across components | Verify actual PoCol rules, not an assumed generic PoW model. |
| NPR-16 | A partition remains disconnected indefinitely or lacks enough history to validate a candidate | Clearly report uncertainty and inability to recover; do not claim successful convergence. |

Run the matrix at small boundary-focused sizes, then realistic long histories (including divergence beyond the current retention window), unequal hash power, several random seeds, and measured Android resource limits. Include adversarial negative tests and independent code review.

## 6. Proposed work packages (not yet approved)

- **WP0 — Reproduce and establish baseline.** Pin the deployed and test builds, confirm effective consensus parameters and reward accounting, establish a minimal reproducer. Add a safe read-only diagnostic report with network identity, head height/hash, state root, verified cumulative work, synchronization progress and local retention floor; exclude secrets and unnecessary peer identifiers.
- **WP1 — Peer discovery and confidence.** Assess independent discovery paths, DNS as address hints only, network diversity, verified common ancestry and work summaries; expose confidence states without asserting that isolated nodes can know the global head.
- **WP2 — Deep recovery architecture.** Compare bounded historical fetch/replay, independently verified checkpoint/state reconstruction and staged full rebuild. Specify how to verify a candidate from trusted genesis or explicitly justified verification anchors, how to acquire pruned history, how to compare validated work, and how to atomically switch. Retain the old state until safe commit; protect the identity, signature/equivocation records and wallet activity. Never adopt an unsigned state snapshot merely because peers agree.
- **WP3 — Mining, transactions and wallet UX.** Evaluate local suspend/resume policies, timeouts and hysteresis; distinguish local, provisional, confirmed-by-policy and uncertain balances; show meaningful divergence/recovery warnings. Reconcile transactions, shares, reward settlement and registry/bond state after recovery. Add a deliberate **Resync Blockchain** operation that preserves identity and network configuration, checks key backups and storage, supports cancellation and prevents duplicate mining.
- **WP4 — Diagnostics and operations.** Bounded local journal retention and structured events for transitions, verified divergence, fork ancestor, work, reorg depth and recovery outcomes. Privacy-filtered diagnostic export; monitoring and incident runbook. No public exposure of operational endpoints or sensitive user data.
- **WP5 — Verification and controlled rollout.** Run all scenarios; test old and new binaries together and resource limits; decide whether changes can remain node-local. If consensus changes are needed, produce a versioned specification, activation and rollback plan. Obtain owner approval at each implementation/deployment stage.

## 7. Acceptance criteria and release gate

- [ ] Reproduce the leading incident hypothesis or document a supported alternative; keep the original case marked unconfirmed unless device evidence establishes it.
- [ ] All tested honest nodes converge on the same valid canonical head, state root and verified cumulative work after full healing and sufficient valid history/work, including 3+ partitions and divergence beyond retention.
- [ ] No invalid branch, fabricated work claim, foreign genesis, peer majority or unauthenticated snapshot can trigger adoption.
- [ ] Correct accounting across reorgs: no duplicated issuance, rewards, bond or transaction credit; no valid state transition is bypassed.
- [ ] No silent key replacement, identity loss, double signing caused by recovery, or destructive data removal before safe verification.
- [ ] Uncertainty and blocked recovery are explicit in wallet/node status; isolated local rewards are never presented as unconditionally network-final.
- [ ] Crash/restart, disk and memory tests pass, with measured recovery time, peak memory, disk and bandwidth on supported platforms.
- [ ] Discovery and monitoring do not require centralized trust; avoid avoidable liveness failures and abuse-induced pause loops.
- [ ] Backward/rolling compatibility, consensus identity, and upgrade/rollback boundaries are documented and tested; independent review has passed.
- [ ] Owner reviews and approves the design and release gate before implementation changes are merged or deployed.

## 8. Immediate user recovery (separate from the engineering fix)

Do not delete an affected application or erase its data until diagnostic evidence is preserved where possible, the wallet is disconnected, and the encrypted key backup has been independently verified to restore the same public address. Keep the backup and passphrase private and separate. If a fresh local node is needed, use the official compatible wallet/network file and restore the same account without running duplicate miners. Synchronize with mining disabled, validate the network identity and canonical state, then verify balance and resume only after confidence is restored. An ordinary key restore does not itself clear an existing chain state. The proposed built-in resync feature remains unimplemented in this note.

See [Android key backup and restore](../../prototypes/pocol-android/README.md#key-backup-and-restore) and the [key recovery runbook](../public-network/RECOVERY.md).

## 9. Next decision

Before selecting a solution, review the current consensus and sync specification, existing partition tests and known retention tradeoffs, and measure a synthetic multi-component reproduction. Decide which work can be node-local and which requires consensus governance. No production restart, configuration edit, source implementation, deployment, or balance modification is authorized by this document.
