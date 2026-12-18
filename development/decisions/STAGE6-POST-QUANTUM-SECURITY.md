# Stage 6 — Post-quantum security

| Record | Value |
|---|---|
| Date and revision | 2026-12-17 · revision 1 |
| Authority | Owner request to document the roadmap discussed on 2026-12-03 |
| Status | Planning record. Algorithms, migration policy, protocol rules and activation — owner decision pending. |
| Source baseline | [Mainnet code at adc74c60](https://github.com/raedrasheed/pocol/tree/adc74c606df72f874e4224bd508068ddb5429e8f) |
| Related work | [Stage 4](STAGE4-REVISION5-AND-IMPLEMENTATION-PLAN.md) · [Stage 5](STAGE5-DNS-AND-DECENTRALIZED-PEER-DISCOVERY.md) · [Development workflow](../README.md) |

## 1. Continuity objective

Prepare PoCol to replace vulnerable authentication mechanisms while users retain control of their
accounts. Continue PoCol Mainnet on chain ID `2656089850` with the existing [genesis](../../README.md)
and canonical history. Preserve valid balances, nonces, contract state, registrations, rewards and
bonds across the transition. No reset, manual credit, new genesis or forced miner re-registration
is part of this roadmap. Prior blocks must remain verifiable under the rules at their heights.

Keeping the same account address while changing its authorization key is a **design objective**.
It requires a consensus specification and interoperability evidence. A backup that restores an old
key may cease to authorize new spending after migration. Users need a tested replacement backup
and a clear recovery procedure before their legacy authorization can be retired.

This record selects no production scheme, changes no wallet or key, sets no activation height
and makes no claim of post-quantum protection for the current release.

## 2. Baseline and inventory

Start PQR-1 with these sources. Trace every signing and verification path, including offline
tools and restore flows. For each use record the protected object, algorithm, key holder,
public-key exposure, signature encoding, domain, verifier, lifetime, rotation and recovery
procedures, protocol dependencies and test coverage. Use public fixtures only.

| Scope | Starting evidence | Question to resolve |
|---|---|---|
| Accounts, transactions and EVM | [Execution rules](../m1/reference/execution.md) and [address recovery](../../prototypes/lp1-node/src/hashes.rs#L126) | Which checks recover a secp256k1 signer, and which contracts depend on recovery or a fixed signature length? |
| Mining and consensus | [Consensus rules](../m1/reference/consensus.md) and [validation spec](../VA-SPEC.md) | Enumerate signed blocks, shares, registrations and evidence. Identify historical replay and resource limits for each. |
| Wallets and applications | [Wallet engine](../../prototypes/pocold/src/wallet.rs), [key storage](../../prototypes/pocold/src/keyfile.rs) and [browser model](../m1/reference/browser.md) | Test Linux, Windows, Android, the Chrome extension, Studio, IDE, CLI, offline signing and encrypted backup compatibility. |
| Observer and presence | [Observer](../../prototypes/pocold/src/node/observer.rs) and [signed configuration](../../prototypes/pocold/src/node/presence/config.rs) | Map root, observer and miner credentials, rotation, revocation, check-ins and offline configuration recovery. |
| Releases and operations | [Ed25519 release procedure](../../deploy/release/README.md) and [key operations](../public-network/KEYS.md) | How can an installed client authenticate a new trust root before the old one becomes unreliable? |
| Network and discovery | [Network rules](../m1/reference/network.md) and [Stage 5](STAGE5-DNS-AND-DECENTRALIZED-PEER-DISCOVERY.md) | Separate peer authentication, confidential transport and discovery. Keep DNS outside account and consensus trust. |

## 3. Nine proposed work packages

Inventory and risk analysis can proceed alongside earlier planning. Record unresolved decisions
before implementation. The identifiers describe scope. Dependencies determine execution order.

| ID | Work | Review deliverable and dependency |
|---|---|---|
| PQR-1 | Cryptographic audit | Versioned inventory from section 2 with source locations, owners of each trust role and uncovered paths. |
| PQR-2 | Threat model | From PQR-1, prioritize exposed and dormant accounts, forged authorizations, lost keys, long-lived roots, downgrade, resource exhaustion and confidentiality needs. State assumptions and residual risks. |
| PQR-3 | Cryptographic agility | From PQR-1/2, propose versioned algorithm identifiers, canonical envelopes, domain separation, length bounds, key rotation, unsupported-version behavior and historical verification. |
| PQR-4 | Experimental evaluation | Compare PQR-3 alternatives with the current baseline on an isolated network. Publish reproducible vectors, benchmark data and limits before choosing parameters. |
| PQR-5 | Account migration | Specify registration, proof of control, rotation, backup, recovery and legacy retirement for each account type. Demonstrate same-account restoration under the candidate rules. |
| PQR-6 | Consensus upgrade | Integrate the selected PQR-4/5 design into a proposed sequential fork. Specify transaction, miner, block, evidence, fee, state, RPC and historical validation rules. |
| PQR-7 | Infrastructure upgrade | Plan the client, extension, release, peer, observer and root transitions. Verify upgrade and revocation paths from an older supported build. Coordinate with PQR-5/6. |
| PQR-8 | Security validation | Exercise the combined design on a separate test network. Require independent review, recorded findings, fixes and retests before a Mainnet proposal. |
| PQR-9 | Mainnet activation | Present an explicit owner decision with signed releases, readiness evidence, activation conditions, user guidance, monitoring, stop criteria and a recovery plan. |

## 4. Candidates for measurement

These are the initial PoCol hypotheses from planning. NIST standardizes the primitives.
Selection for each PoCol role, security level and transition mode remains open.

| Candidate | Initial use to evaluate | Required comparison |
|---|---|---|
| ML-DSA-44 | Account and transaction signatures | Transaction size, fees, signing latency and verification throughput |
| ML-DSA-65 | Miner and block authentication | Block propagation, share volume, verification cost and synchronization |
| ML-DSA-87 | High-sensitivity signing keys | Security requirements, offline custody, size and operational cost |
| SLH-DSA | Release manifests and long-lived trust anchors | Signature size, offline signing time, recovery and verifier compatibility |
| ML-KEM | Establishing a shared secret where a transport threat model warrants it | Authenticated protocol integration, handshake cost and downgrade resistance. ML-KEM does not sign messages. |
| SHA-256 and AES-256 | Initial retention candidates where applicable | Review each use and security target. Inventory Keccak-256 and other existing primitives separately. |

Compare classical, hybrid and post-quantum modes under identical workloads. A hybrid policy must
specify precisely which signatures are required at each height. Allowing a legacy signature alone
to override the new key would leave that account dependent on legacy security. Reject ambiguous
encodings, unknown identifiers and silent fallback under the proposed new rules.

## 5. Account migration proposal

The current signer-recovery model ties the address to a classical key. Evaluate an explicit
authorization record for an existing account. A wallet-only preference cannot change how all
validators authorize a transaction. The following sequence is a proposal for testing.

1. **Prepare.** A supported client checks network identity and sync, generates a new key locally,
   writes an encrypted backup with scheme and version metadata, and verifies an independent restore.
   Keep recovery material off chain and outside reports.
2. **Bind.** While the old credential is still trustworthy, test a migration operation authorized
   by the existing account with proof of possession of the new key. Bind both proofs to the chain,
   account, operation, new credential and a unique sequence. Specify the exact authorization and
   fee rules before accepting any binding.
3. **Confirm.** Show pending and confirmed states separately. Reconcile a reorganization, restart
   or conflicting binding against canonical state. Verify the same address, nonce progression,
   balance net of authorized fees, contract access, miner identity, bond and reward destination.
4. **Transition.** Define an explicit policy for migrated and unmigrated accounts, hybrid signing,
   key replacement, supported client versions and the end of legacy authority. Test that an old
   backup cannot silently replace a newer binding.
5. **Recover.** Rehearse restoration on another supported device using the updated backup. Specify
   what happens to lost keys, dormant accounts, shared custody and contracts with fixed ECDSA
   checks. An already compromised legacy signature cannot by itself establish original ownership.

**Owner decision pending** on how to handle exposed or unmigrated keys, whether to require both
schemes during transition, exceptions for contract accounts, key-loss recovery and retirement
conditions. Record the risks of both indefinite legacy access and permanent lockout. No automatic
conversion, confiscation or administrative reassignment is assumed.

## 6. Evidence required for a release proposal

Define the workloads, hardware, repetitions and numerical acceptance limits before benchmarking.
Report the build, dependencies, test vectors, commands, failures and raw measurements. Use
synthetic accounts on an isolated network with a distinct identity. Keep private material out
of logs, CI and evidence bundles.

| Check | Evidence to present |
|---|---|
| Interoperability | Known-answer and cross-client vectors cover every envelope and signing domain. Invalid lengths, versions, altered messages and cross-chain replays are rejected consistently. |
| Cost and availability | Measure key and signature bytes, signing and verification latency, CPU, peak RAM, disk growth, bandwidth, block propagation, sync time, fees and Android energy. Include worst permitted workloads and the existing A13 resource review. |
| Ownership and recovery | Restore old and updated backups, migrate and rotate across supported clients. Test conflicts, unsupported clients, lost credentials and interrupted writes. Record every account class that cannot migrate. |
| State continuity | Replay a controlled pre-fork history and compare state at the same height. Account for every authorized change after activation. Verify contracts, fees, rewards, shares and bonds across restarts and reorganizations. |
| Mixed versions and partitions | Rehearse before, at and after activation, including isolated miners, late joiners and old clients. Document incompatibility and recovery. Never infer acceptance from peer count or DNS. |
| Operational trust | Rehearse signed upgrades, root rotation, revoked keys and offline recovery for releases and presence. Demonstrate a verified path from existing trusted software. |
| Independent review | Publish scope, findings, disposition, retest evidence and residual risks. Report missing, skipped and failed tests explicitly. |

## 7. Activation boundary

Follow the [repository workflow](../README.md) and [VA-SPEC](../VA-SPEC.md) for a new sequential
fork version, consensus-source lock history and review. Publish the proposed activation rule,
minimum client versions, migration window, compatibility matrix and user recovery instructions
before asking for activation. Require evidence that independent operators can upgrade.

Before activation, rehearse postponement and verify that the old rules still apply. After
activation, assume old binaries may reject valid new history. Prepare a coordinated, reviewed
recovery plan that preserves canonical history and keys. A unilateral downgrade or balance edit
is unsafe. Record separate owner decisions for protocol design, release and Mainnet activation.

## 8. Standards and guidance

- [NIST FIPS 203](https://doi.org/10.6028/NIST.FIPS.203) — ML-KEM key establishment.
- [NIST FIPS 204](https://doi.org/10.6028/NIST.FIPS.204) — ML-DSA digital signatures.
- [NIST FIPS 205](https://doi.org/10.6028/NIST.FIPS.205) — SLH-DSA digital signatures.
- [NIST CSWP 39 update 1](https://csrc.nist.gov/pubs/cswp/39/upd1/considerations-for-achieving-crypto-agility/final) — cryptographic agility.
