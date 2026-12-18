# Network convergence investigation (2026-12-09)

Branch `claude/network-convergence-hardening`, from main `adc74c60`. Kept apart from the Wallet UX work (PR #138), which
does not touch any path below. Revised 2026-12-10 after two rounds of independent adversarial review (read-only lenses;
findings checked by independent verifiers where those runs completed); the appendix lists what they found and what changed. Nothing here changes consensus rules, fork choice, a consensus-pinned file
(`consensus-sources.lock`), an approved resource limit or network compatibility. Nothing was deployed or published,
and the live network was not touched.

## 1. Failure signatures

| # | Where | Signature | Reading |
|---|---|---|---|
| S1 | Mainnet E2E, run 48139746386, job 147737989934, `e2e_devnet.py` section 4c | `f stores c's tip` not met within 60 s. Node f, a copy of b's store, was sent c's lighter 10-block branch tip-first by a raw peer. `f held 0/9 late blocks` is the precondition before sending, not a count afterwards. | **Most likely a node robustness defect.** The mechanism it fits is reproduced deterministically in a synthetic fixture and corrected (§4). The CI run itself was not reproduced, and its logs were not available here, so the tie to that run is an inference. |
| S2 | Mainnet E2E, job 148588777287, `e2e_public_genesis.py:293` | `assert len(roots) == 1`: two block hashes with identical stateRoot and receiptsRoot at one height, sampled once, 3 blocks below the lowest head. | **Most likely test design:** one sample below the local confirmation depth, during a same-template sibling race. Supported by 18/18 local runs, not established (§2.1). The test is corrected (§3). |
| S3 | Local, `e2e_devnet.py` run 3 of 4 (the earlier partition investigation's frozen-tips item, "B6") | `frozen tips: identical canonical hash/stateRoot/receiptsRoot at heights 1..104, at most one block below the lowest head`: equal-work tips two blocks apart after the miners stopped. | **Valid equal-work split under the local tie-break.** Evidence preserved; nothing changed this round (§5). |

## 2. Evidence (sanitized)

Where each part ran (one Linux host, 4 CPUs, release builds):
- §2's runs: the Wallet UX branch's build.
- §4's tests and §5.1's trials: this branch's final code.
- §5.2's trials: main's `adc74c60`.

- Neither failing path depends on the Wallet UX changes.
- Raw work directories, keys and journals stay out of the repository.
- The excerpts below are node log lines (block and template hashes only).

### 2.1 Public genesis, 18 runs (diagnostic copy of the test, sampling as the test did)

Reproduce with `POCOL_E2E_DIAG=1 python3 -B tests/e2e_public_genesis.py`. The diagnostic is now an option of the test itself. It prints the same `DIAG` line: the old single sample 3 below the lowest head, and each node's counters.

All 18 runs passed. Every node agreed at the first sample (h = lowest head − 3).

The diagnostic copy also read `pocol_finality` on every node after the check:
- `reorgs` and `maxReorgDepth` are counted since each node's last start;
- f2 is restarted by the test, so its counts are short.

| Run | h | heads | reorgs f1/f2/f3/n1 | maxReorgDepth f1/f2/f3/n1 |
|---|---|---|---|---|
| 1–3 | 37, 30, 39 | 40, 33, 42 | (not recorded) | (not recorded) |
| 4 | 28 | 31 | 14/0/7/4 | 3/0/3/2 |
| 5 | 29 | 32 | 6/1/8/5 | 1/1/1/2 |
| 6 | 34 | 37 | 5/2/10/8 | 3/1/3/3 |
| 7 | 38 | 41 | 4/0/12/9 | 1/0/2/2 |
| 8 | 33 | 36 | 6/2/11/6 | 1/1/1/1 |
| 9 | 29 | 32 | 3/2/7/4 | 1/1/1/1 |
| 10 | 32 | 35 | 12/0/11/4 | 3/0/3/3 |
| 11 | 29 | 32 | 4/2/9/5 | 3/1/2/1 |
| 12 | 30 | 33 | 2/1/10/3 | 3/1/**8**/1 |
| 13 | 30 | 33 | 9/0/12/5 | **7**/0/**7**/1 |
| 14 | 36 | 39 | 3/2/12/8 | 1/1/4/2 |
| 15 | 33 | 36 | 1/1/10/4 | 1/2/5/2 |
| 16 | 32 | 35 | 3/1/10/5 | 1/1/4/1 |
| 17 | 48 | 51 | 12/1/21/15 | 6/3/6/3 |
| 18 | 30 | 33 | 0/2/12/4 | 0/1/6/1 |

The diagnostic read `retention.kSafe` from f1 only, in runs 4–18: 6 each time (the default).

- A reorganization of depth d (old head − fork height) changes the blocks above head − d, so only depth ≥ 4 can retake the test's sample 3 below the head.
- Depth ≥ 4 occurred:
  - on f1 in runs 13 (7) and 17 (6);
  - on f3 in runs 12 (8), 13 (7), 14 (4), 15 (5), 16 (4), 17 (6) and 18 (6).
- The counters are per-node maxima since each node's start, with no height or time attached. They may come from the phases where f1 and f2 mine before peering, the late join or the restart, far from the sampled height.
- So "a kSafe-deep single sample can be retaken" is an inference from these maxima, not an observation. A bounded wait at a fixed height (§3) guards against it either way.
- The 18/18 passes support the timing explanation of S2, but **do not establish it**: the CI failure itself was not reproduced.

**Mechanism of identical roots with different hashes.**
- A PoCol v3 block is a proposer-signed template plus a miner's PoW nonce.
- Two founders that solve the same template make siblings: same parent, transactions and state, so identical stateRoot and receiptsRoot, but different nonces and hashes.
- They have equal cumulative work. Fork choice (consensus.md §9, chain selection) breaks the tie locally (timely, signed, import order, hash at the first divergence), so nodes can hold different siblings until a later block extends one.
- The siblings do **not** share what follows them:
  - The next proposer draw and nonce partition are seeded by the parent's seal (consensus.md §5–§6), and seal = keccak256(TemplateID‖nonce) (§1). Different nonces therefore mean different seals, and in general different next proposers.
  - The next block's state also differs, because ParentResult records each sibling's own winner.
  - Only the ASERT target is the same.
  - So the race lasts until a block extends one side and reaches the other side's nodes. The spec gives no reason it should be prolonged.
- This matches the S2 signature.

### 2.2 Devnet, 4 runs (`e2e_devnet.py`, `POCOL_E2E_KEEP` set)

| Run | Result | 4c: blocks sent tip-first, stored? | 4b (d adopts heavier branch tip-first) | Frozen tips a/b/c |
|---|---|---|---|---|
| 1 | PASS | 9 (h=21..29), yes | 7 blocks, 1 reorg | 106: 0x0171d9 / 0xfa24d2 / 0x0171d9; shared to 105 |
| 2 | PASS | 10 (h=21..30), yes | 7 blocks, 1 reorg | 106: 0x6c5bae / 0xcae0d5 / 0xafa9bb; shared to 105 |
| 3 | **FAIL (S3)** | 9 (h=21..29), yes | 7 blocks, 1 reorg | 106: 0xfefefa / 0xfefefa / 0x3d16e3; **shared to 104** |
| 4 | PASS | 9 (h=21..29), yes | 6 blocks, 1 reorg | 106: 0xf15255 / 0x49db7e / 0xf15255; shared to 105 |

- All four runs ended the frozen-tips stage with equal-work siblings at the top.
- In three of them they were one block deep, which the test tolerates; in run 3 they were two.
- 4c passed locally in all four. The mechanism of §4 needs side-state pressure in f's copied store, which these runs did not happen to create. §4 creates that pressure deterministically. Whether the CI run's store had it is not known: its logs were not available here.

Run 3's sanitized evidence is committed in `development/reports/evidence-2026-12-09-frozen-split/`: every node log, the throwaway genesis description and the kept manifest, as `scripts/e2e_evidence.py` produced them. The journals and keys are not committed, so `split_resume.py` (§5) needs a locally kept run.

Run 3, sanitized log excerpt. Every node locked the same template at 105; c found a different nonce. Then the templates differed at 106 (the parents differed):

```
[a] lock h=105 a=0 PROP tid=0x6ad18e9d18    [a] head h=105 0xf936ae97a83a signed=true
[b] lock h=105 a=0 PROP tid=0x6ad18e9d18    [b] head h=105 0xf936ae97a83a signed=true
[c] lock h=105 a=0 PROP tid=0x6ad18e9d18    [c] head h=105 0x26522fcbebbd signed=true
[a] lock h=106 a=0 PROP tid=0x7849bc6cf5    [a] head h=106 0xfefefaafc711 signed=true
[b] lock h=106 a=0 PROP tid=0x7849bc6cf5    [b] head h=106 0x3d16e3daf737   (c's 106: heavier than b's 105)
                                            [b] head h=106 0xfefefaafc711   (equal work: consistent with the import-order tie-break at 105)
[c] lock h=106 a=0 PROP tid=0xd11dd386fe    [c] head h=106 0x3d16e3daf737 signed=true
```

All three heads have total work 0x166bd0. In run 3, f.log had no TrieRebuild line and no "budget spent" line, consistent with 4c passing there.

### 2.3 Hypotheses ruled out for S1

Each was checked against the code and the run-3 logs:
- peer handshake, scoring and rate limits;
- the Hello deadline;
- the orphan pool bounds (64 parents, 16 per parent, 16 MiB: the branch is about 10 blocks);
- the retention floor and R_keep;
- the evicted set (`EVICTED_MAX`);
- `Future`;
- `Duplicate`;
- K_hist (the fork is within 32);
- a rebuild bucket drained before the test peer connects;
- the discovery address book (loopback is not learned without `--discover-local`);
- a blocked main loop (open and replay finish before the peer connects).

The surviving hypothesis was the orphan-release retention cascade. §4 reproduces its mechanism deterministically. That the CI failure arose this way is the best remaining explanation, but it is not proven.

The evidence upload (§6) cannot confirm it: it ships together with the correction, and it uploads only when a run fails.

What would confirm it:
- f's own log from job 147737989934, if the reviewer can reach it, showing the node's "deep-rebuild budget spent" line during section 4c; or
- a run of `e2e_devnet.py` with main's original node and `POCOL_E2E_KEEP` set that happens to fail 4c, then the same check on its kept f.log.

## 3. S2 correction (test only): agreement at a fixed kSafe depth

`e2e_public_genesis.py`'s convergence check now works as follows:
- It reads each node's own `retention.kSafe` and checks its documented semantics (consensus.md §12, OPERATIONS.md):
  - all equal;
  - 1 ≤ kSafe < K_hist = 32;
  - the default 6 unless `POCOL_K_SAFE` overrides it;
  - every node's own `safe` height is max(head − kSafe, finalized).
- It fixes **one** height h = lowest head − kSafe and never moves it.
- It waits at most `AGREE_TIMEOUT` = 120 s (about 60 block intervals at the measured ~2 s) for every node to report one (hash, stateRoot, receiptsRoot) at h.
- PR #139 final review (F1): the kSafe-deep height alone missed a persistent split whose fork point lies less than kSafe below the head; the check it replaced sampled 3 below. So the lowest head's height at that point (the tip) is fixed too (`agree_at_tip`). Once every node has built kSafe blocks above it (bounded, 300 s), every node must report one triple there within the same 120 s bound. A transient tie settles; a persistent split fails. The self-test shows a split forked 2 below the tip passing the kSafe check and failing the tip check.

On a timeout it fails and reports every node's:
- height;
- totalWork;
- head hash;
- maxReorgDepth;
- triple at h.

kSafe is the node's local, probabilistic confirmation depth (consensus.md §12). It is not irreversible finality, and the test says so. Every other check of the test (transfer, registration, rewards, balances, restart and replay) is unchanged.

`e2e_public_genesis.py --self-test` (run in CI before the e2e) proves three things about the check:
1. A **persistent** disagreement at the fixed height still fails it. The self-test uses same-template siblings: identical roots, different hashes.
2. A transient one passes.
3. Only the fixed height is ever read.

## 4. S1: orphan-state retention (node.rs), reproduced and corrected

### 4.1 Mechanism

The chain of events in `Node::import_with`, as it was:
1. Orphan children are released only after their parent is inserted.
2. Before that, `Chain::settle` keeps at most side_max (2 on a devnet) side states, ranking unprotected states by work.
3. A block of a lighter branch ranks below two heavier side states, so its state is pruned at insert, before its child is taken.
4. Each child then needs a deep TrieRebuild of its parent. As an unsolicited block, that is charged to the node's rebuild bucket (REBUILD_BURST = 8, one token per second).
5. The rebuild re-executes the branch from the fork point.
6. The release is synchronous. The bucket refills only by wall time (one token per second), so a release of a fraction of a second (160–240 ms measured) gets nothing back.
7. The block after the 8th charged rebuild is dropped as `Evicted` (a non-verdict), and every block above it stays stranded in the orphan pool.

### 4.2 Deterministic regression (`tests/orphan_release.rs`), on the original code first

The fixture:
- a canonical chain of 40;
- two heavier side branches near the head, holding both side states;
- a short low side branch (heights 13–14; the stand-in for a sync session's protected state);
- a valid lighter branch forked 20 or 30 deep (within K_hist).

The branch is delivered tip-first with the bucket's clock held still. Every delivery and its control (the first block's own cost) start with a full bucket.

Measured (`b3_measure`, 3 isolated runs each, identical counts). Peak RSS is VmHWM minus VmRSS at the start, in KiB; 0–72 KiB on both codes is within allocator noise.

| Branch | Code | Stored | Tip | Blocks re-executed | Tokens spent | Release time | Peak RSS over baseline |
|---|---|---|---|---|---|---|---|
| 10 blocks, fork at 20 (20 deep) | original | **9/10** (30 `Evicted`) | no | **36** (1+2+…+8) | **8/8** | 216–229 ms | 0 KiB |
| 10 blocks, fork at 20 (20 deep) | corrected | 10/10 | yes | 0 | 0 | 57–63 ms | 0 KiB |
| 25 blocks, fork at 10 (30 deep) | original | **9/25** (20 `Evicted`, 21..35 stranded) | no | 36 | 8/8 | 211–236 ms | 0 KiB |
| 25 blocks, fork at 10 (30 deep) | corrected | 25/25 | yes | 0 | 0 | 197–218 ms | 72 KiB |

(The first fixture, without the low branch, gave 8/10 and 28 re-executions on the original code: the fork point's own rebuild took one token there.)

The final test file against three versions of `node.rs` (counts from the same runs):

| Test | Original (`adc74c60`) | Round-1 pin | Final |
|---|---|---|---|
| 10-block branch stored whole | **fails**: 9/10, the tip `Evicted`, 36 re-executed, 8 tokens | passes | passes |
| 25-block branch stored whole | **fails**: 9/25, 20 `Evicted`, 21..35 stranded | passes | passes |
| two branches from one orphan parent: at most one rebuild beyond the first block's | **fails**: 12 re-executed, 6 tokens | passes (no rebuild) | passes (one rebuild of the shared parent) |
| malformed branch: every invalid block judged, at most one rebuild per state-reading sibling, at most one heavier side state displaced, every pin released | **fails**: 16 re-executed, 7 tokens | **fails**: both heavier side states displaced (stacked pins) | passes |
| orphan flood (pool full checked), then the branch stored whole | **fails**: 9/10 | passes | passes |
| heavier branch tip-first: adopted, nothing re-executed | **fails**: 6 re-executed, 3 tokens | passes | passes |
| junk siblings cannot prune a protected (session) state | **fails**: 9/10 stored, budget spent | **fails**: the session state pruned | passes |
| no pin when protected states fill side_max: the budget-bounded path, session states kept | passes (it is the original path) | **fails**: the session state pruned | passes |

### 4.3 Correction (smallest safe change, `node.rs` only)

`Node::pin_for_release` puts a just-inserted non-canonical block whose orphan children are waiting into the chain's protected set before `settle`. That set already ranks a sync session's blocks above unprotected states and exempts them from the side cap.

**One pin, node-wide (`orphan_pin`).**
- It moves to the newest released block that has children waiting. A branch released in order therefore keeps exactly its next parent's state.
- A parent whose pin moved on to a child's subtree gets no new one; its later children draw a charged rebuild, as before.
- So junk siblings cannot make several pins coexist. Round 1 held one pin per pending parent, and the review showed free junk siblings could stack them.

**Never at a sync session's expense.**
- The pin is taken only while the protected side states that hold a state, plus the pin, fit within side_max. settle therefore never prunes a protected (session) state for it.
- It is never taken over a block a session already protects, and never past `protect_max`.

**Released on every path.**
- Right before the block's last waiting child is imported. No settle runs between the release and that child's validation, so the state is still there when it is read; the child's own settle may then prune it.
- Again when the block's import returns, whatever its children's outcome. No pin outlives a release.
- `tests/orphan_release.rs` asserts the protected set is exactly the session's after every scenario.

Properties:
- **settle still keeps at most side_max states.** The pin only chooses which ones.
  - With one pin, it displaces at most one unprotected side state at a time, rebuilt on demand and charged as before.
  - Asserted after the release, in the in-order and the multi-child (malformed) scenarios.
  - Peak RSS shows no difference beyond noise (table above).
- **Unchanged.**
  - Live checkpoints (they record no protected set: `checkpoint::protect_of`).
  - Fork choice, validity, the orphan bounds, `REBUILD_BURST` / `REBUILD_REFILL_MS` / `SESSION_REBUILD_MAX`, and recursion depth (still bounded by the orphan pool: at most 64 parents).
- **What an attacker needs.**
  - A pin applies only to a block that passed full validation: PoW at the target, plus either the drawn proposer's signature or an unsigned fallback template built exactly as Build_fb, and in both cases a winner signature by the owner of the winning nonce's range (consensus.md §8, items 3, 12, 13).
  - Junk costs nothing to queue: an unknown parent is answered before any PoW check. But junk is never pinned, and it gets its verdict when released or stays an orphan within the pool's bounds (tested).
  - With side_max protected states held, no pin is taken: the release takes the budget-bounded path, as before the correction (tested).
- **Interaction with sessions (review rounds 1 and 2).**
  - `on_session_branch` treats a protected parent as on the session's branch, and only an `on_branch` block draws on `SESSION_REBUILD_MAX`.
  - `on_branch` requires the block to be solicited. A solicited non-canonical block is protected by the session before `pin_for_release` runs, so no pin is taken for it. Within the synchronous release, children inherit their parent's solicited flag, so an unsolicited release never reaches the allowance.
  - The tests stand in for a session by protecting blocks directly. They cover the pruning of a session's states, not the allowance path itself, which this argument covers.
- **Recursion and responsiveness.**
  - The release is synchronous and recursive, as before. Its depth is bounded by the orphan pool: at most 64 parents.
  - Before the correction, a lighter branch's cascade was cut at about 9 levels by the budget, but a heavier branch's was not.
  - After it, a valid lighter branch is validated to the end, like a heavier one. Measured: 25 blocks in 197–218 ms, against 211–236 ms for the original's 9-block cascade, which re-executed 36 blocks.
  - A full 64-parent cascade was **not measured**. The branches measured are 10 and 25 blocks. A worst-case figure for 64 parents would be an extrapolation from them, and this report gives none. Building such a cascade needs 64 valid blocks (PoW).
  - Measured with the node's own event loop (`b3_release_responsiveness`). The node runs `start_network` and `run` with a P2P listener and an RPC port, and a raw peer sends the branch tip-first over P2P. Meanwhile a client asks the RPC port without pause, alternating `eth_blockNumber` and `pocol_status`.
    - What was measured here is RPC latency on the node. Wallet command latency and the miner's share forwarding were measured separately, on a real `pocol wallet` process, in the PR #139 final review (`PR-139-MERGE-READINESS-2026-12-13.md` §4, `tests/cascade_wallet_mining.rs`); the RPC figures below are not a stand-in for them.
    - Results, three runs each on this host (4 CPUs):

| Branch | Code | Stored | RPC latency, idle (p50 / p99 / max) | RPC latency during the release (p50 / p99 / max) |
|---|---|---|---|---|
| 10 blocks, fork at 20 (20 deep) | original | 9/10 | 1.5 / 5.9–7.2 / 7.9–16 ms | 1.5–1.6 / 4.7–6.7 / **218–329 ms** |
| 10 blocks, fork at 20 (20 deep) | final | 10/10 | 1.4–1.6 / 4.6–7.2 / 7.9–23 ms | 1.5–1.7 / 4.9–7.0 / **56–63 ms** |
| 25 blocks, fork at 10 (30 deep) | original | 9/25 | 1.5–1.6 / 6.6–7.3 / 11–13 ms | 1.5 / 5.4–6.9 / **297–441 ms** |
| 25 blocks, fork at 10 (30 deep) | final | 25/25 | 1.5 / 5.5–6.9 / 8.8–13 ms | 1.5–1.6 / 6.5–7.6 / **157–242 ms** |

    - The release holds the event loop for one stretch (the maximum). p50 and p99 stay at their idle values, and after the release they return to idle.
    - The corrected release holds the loop for less time than the original's while storing the whole branch: the original re-executed the branch at each rebuild.
- **Residual effect (review round 2, accepted).**
  - An attacker can queue a free junk orphan under a valid lighter block it relays (an honest stale block will do), so that block is pinned for its import.
  - Its settle then prunes one heavier unprotected side state that the original code would have kept.
  - If that state is extended later, it costs one charged rebuild from the same bounded bucket.
  - No more than one state per relayed valid block, no protected state, and no bound changes.

### 4.4 Focused tests run

All 648 pass on the final code (release build of this branch, `Compiling pocold v0.5.0 (/home/user/pocol-net/prototypes/pocold)`; the shared target directory is a build cache only):

| Suite | Passed | Covers |
|---|---|---|
| `--lib` | 341 | node, net, presence, mobile unit tests |
| `tests/consensus.rs` | 170 (10 ignored: spec-depth runs) | fork choice, D133, sync sessions, the PR4 rebuild budget, retention, adoption |
| `consensus_guard` | 21 | the pinned consensus sources |
| `net` | 67 | RPC security controls, peers |
| `relay`, `rejoin` | 9, 2 | relay without a session, rejoin |
| `memory_bounds`, `memory_retention`, `memory_window`, `eviction_memory` | 9, 5, 1, 1 | the A13 bounds, side states, the window |
| `v3_fork_choice` | 14 | v3 fork choice |
| `orphan_release` | 8 (1 ignored: the measurement) | B3 |

End to end on the final code, one validation run each:
- `e2e_public_genesis.py`: PASS, twice. Every node agreed at fixed height 25 (kSafe 6) at the first sample. The second run, with `POCOL_E2E_DIAG=1`, also passed the kSafe and `safe`-height checks and printed `DIAG`: the old sample agreed at 28, maxReorgDepth 1/1/2/2, kSafe 6 on all four nodes.
- `e2e_devnet.py`: PASS, 44 checks. 4c stored c's 10-block branch through the orphan pool.

## 5. S3 and B4: equal-work splits

S3 is preserved as evidence (§2.2).

This round changes neither:
- fork choice;
- its local tie-break;
- the frozen-tips assertion.

### 5.1 B4: do valid equal-work splits persist when mining resumes and when nodes reconnect?

Method (`scripts/split_resume.py`, this branch's final build):
- Run 3's split was restarted from its kept data: every kept file of a, b and c except the lock (the journal, its commit marker, the signed-template record, the address book and the retention marker). The data stores were rebuilt by replay.
- a/b were at 105 `0xf936ae97a83a`, 106 `0xfefefaafc711`; c at 105 `0x26522fcbebbd`, 106 `0x3d16e3daf737`; all at work 0x166bd0.
- Three trials, each from a fresh copy:
  - **R:** a, b and c restarted connected to each other with no miner, observed for 60 s.
  - **M:** the same nodes restarted with their miners until every head was at least 8 above 106 (bound 300 s).
- At each sample the harness also records which of the other nodes' 105/106 blocks each node stores.

| Trial | R: split after 60 s connected | R: peers (start–end), reorgs, sessions | R: each node stores the others' 105/106 | M: canonical 105/106 on every node | M: agreement up to lowest head − kSafe | M: sessions, reorgs |
|---|---|---|---|---|---|---|
| 0 | persists | 4–4, 0, 0 | yes, all four blocks | a/b's branch, at the first sample | yes (heads 140–141) | 0/1/1, 0/0/1 |
| 1 | persists | 2–4, 0, 0 | yes | c's branch, at the first sample | yes (heads 121) | 1/0/0, 1/1/0 |
| 2 | persists | 2–4, 0, 0 | yes | a/b's branch, at the first sample | yes (heads 120–128) | 0/0/1, 0/5/7 |

Reading:
- **Reconnecting alone does not resolve a valid equal-work split.**
  - A sync session starts only for a peer head the node does not store with at least its work (`Node::wants`). An equal-work head would qualify if it were unknown.
  - Here every node already stores the other side's tips, so no session starts.
  - Fork choice (unchanged) keeps each node's own sibling by the local tie-break (consensus.md §9).
  - Not tested here: by `Node::wants`, a node that did not store the other tip would start a session for it, and by the tie-break would still keep its own (every node stored every tip in these trials).
- **Resuming mining resolves it.**
  - The first block that extends either sibling outweighs the other side. It reaches the other nodes by relay, the orphan path or a sync session (sessions were counted in every trial), and every node adopts it.
  - In all three trials this happened before the first sample after the nodes answered. The nodes restart hours after the kept genesis time, so their first blocks come at once, and the time to agreement cannot be measured more finely here.
  - Which branch wins is not fixed: a/b's twice, c's once.
- So the frozen-tips check's one-block tolerance holds only when the split is one block deep. Run 3's two-block split is a valid outcome while mining is frozen, because the equal-work tie-break is local. Changing the assertion, or fork choice, is a decision this round leaves open, as directed.
- An earlier set of three trials on the review-round-1 build gave the same outcome (a/b's branch twice, c's once).

### 5.2 The same trials with main's original node (`adc74c60`)

| Trial | R: split after 60 s connected | R: peers, reorgs, sync sessions | M: canonical 105/106 on every node | M: agreement up to lowest head − kSafe |
|---|---|---|---|---|
| 0 | persists | 2–4 each, 0, 0 | c's branch, at the first sample | yes (heads 123–124) |
| 1 | persists | 2–4 each, 0, 0 | c's branch, at the first sample | yes (heads 117–118) |
| 2 | persists | 2–4 each, 0, 0 | c's branch, at the first sample | yes (heads 122–123) |

(These trials ran before the harness recorded which blocks each node stores.)

The behaviour is the same:
- the split persists while connected nodes do not mine;
- it resolves as soon as mining resumes (c's branch all three times here).

The B3 correction does not change it.

### 5.3 Proposal: a protocol-correct frozen-tips and convergence check (not yet applied)

CI failed the frozen-tips check again on PR #138 (run 48558253593): three heads at 106 with identical total work, the common prefix ending at 104. Under fork choice (consensus.md §9) that is a valid state. Equal-work siblings stay apart while no block extends them, at any depth, so a fixed depth tolerance is not something the protocol promises. The proposal keeps every existing check and moves the convergence requirement to where the protocol does promise it: once mining resumes.

Frozen phase (miners stopped, a, b and c restarted connected):
1. **Unchanged:** one total work on every node, within 60 s.
2. **Unchanged:** independent work validation. Each head's total work equals the W computed by the test from the committed targets of its canonical chain.
3. **Common-prefix integrity:** identical hash, stateRoot and receiptsRoot at every shared height 1..shared, with no depth tolerance.
4. **New, an equal-work tie, not a missing branch:** every node stores every other node's head (`eth_getBlockByHash`). A node that lacks another's branch fails here, whatever the depth.

Mining resumed (the same nodes with their miners):

5. **New, replacing the one-block tolerance with a stronger check:**
   - One target height H is fixed when mining resumes: the highest frozen head plus kSafe, the nodes' own local confirmation depth (consensus.md §12), never finality.
   - Within a bounded wait (240 s to grow kSafe past H, 120 s to agree), every node must report the same hash, stateRoot and receiptsRoot at every height 1..H. That includes the heights where the frozen heads differed.
6. **New:** each new head's total work again equals the independently computed W.

Then the miners stop again, and the existing restart and replay checks run unchanged: each node's live head is reproduced by its replay, and two independent replays agree.

Fork choice, consensus and the other checks are unchanged. Every assertion is either kept or replaced by a stronger one. It is prototyped on branch `claude/frozen-tips-proposal` (from `ab28fa4e`, `prototypes/pocold/tests/e2e_devnet.py` only; not in either PR) and validated once end to end (47 checks, PASS):

- **Frozen:** heads 106:0x0b4299 / 106:0xf11fa3 / 106:0xb72253, all at work 0x13bf00 and each equal to the independent W. The chains are identical to 101: an equal-work split five blocks deep, which the old check (shared ≥ 105) would have failed. Every node stored every other head.
- **Mining resumed:** H = 112. All three nodes agreed at every height 1..112, with heads at 118 and total work equal to the independent W.
- **Replay:** each node reproduced its live head (119), and two independent replays agreed.

A five-block equal-work split while connected and mining is valid, but it bears on B4. Splits are not only one or two blocks deep, and they end when one side's next block outweighs the other. Applying the proposal is a decision for the owner.

## 6. CI evidence on failure (B1)

`public-mainnet-e2e.yml` runs the public-genesis and devnet e2e steps with `POCOL_E2E_KEEP` set.

What a failed or interrupted run keeps (never uploaded as it is):
- **e2e_devnet:** its logs, journals and a status snapshot of each node (head, peer count, stats) taken while the nodes still run. An interrupt (a CI cancel) is kept too.
- **e2e_public_genesis:** its logs and error first (instant), then each node's `pocol_status` / `pocol_finality` head, retention and stats, through one 2-second request per call. The snapshots carry no peer list.
- Node logs do carry addresses: `pocol start` prints its status, with peers and discovery addresses, every 10 s.

On any failure or cancellation (a hang that reaches `timeout-minutes`), `scripts/e2e_evidence.py` copies only allowlisted files into the uploaded artifact:
- logs;
- the kept manifest;
- the snapshots;
- the throwaway genesis description.

Excluded:
- every key, credential, journal, data store, invitation and profile;
- symlinked files and run directories.

Redaction, in every copied file:
- the key values found in the run's own key files (text keys, and raw 32-byte `pocol-key` files as hex and base64);
- `secret… / private key… / password / passphrase / mnemonic / …token / api key` pairs and `Bearer` credentials;
- every IP address except loopback and the unspecified address. Each candidate is checked with Python's `ipaddress`, so compressed, `::`-led, IPv4-embedded and zone-indexed IPv6 forms are caught, while clock times, MACs, hashes and versions are kept. The real devnet logs of §2.2 come through byte-identical, with nothing redacted.

Bounds:
- A file within its bound is never cut; one over it keeps its last 1 MiB of output, from a line start.
- The artifact holds at most 400 files and 40 MiB.
- Its `INDEX.json` lists everything left out and why.

`e2e_evidence.py --self-test`, run in CI, checks each of these cases with 11 assertions.

The same workflow runs the eight `orphan_release` tests with one result line each, and checks the totals: 8 passed, 0 failed, the two measurements ignored. It then prints both measurements (`b3_measure`, `b3_release_responsiveness`).

The native release workflow (`five-device-build.yml`, owner approval 2026-12-10) runs the Observer's `sustained_load_and_floods_at_the_production_limits` alone, after the other Observer tests. In PR #139's run, sharing the runner with them, it measured 52 challenges/s against the 76.8 floor (60 % of 128).
- On this host, alone, three runs each gave 128.0/s sustained, at 40.5–42.0 s of process CPU for its whole run (15.3–16.4 s user, 60–63 s system for the test binary, about 80 s wall).
- Inside the full parallel suite here it also gave 128.0/s.
- Its workload, duration, thresholds and assertions are unchanged.
- The workflow checks that every non-ignored Observer test ran (21 with the others plus this one) and prints its `B5` lines.

**Isolated, CI still fell short (run 48556538644).** Sustained 57.53/s against the 76.8 floor and the 128 target, with 15,314 Hellos/s offered, 30.99 s of process CPU and a 2,149 µs maximum listener-loop turn. Isolation alone did not fix it. What was examined (2026-12-10):

- **Request processing (code).** A Hello reaches the challenge budget after a connection place (256), a group place (16), the Hello deadline (500 ms) and two observer-state checks (anchor age, attestation queue). The global bucket (128/s, 256 deep, 64 reserved for tickets) is the binding limit once Hellos arrive faster than 128/s. Groups are not the limit: 64 groups × 4/s = 256/s, and each group is refilled while idle up to 16. A Presence refused for the record gap costs its group nothing.
  - So with 15,314 Hellos/s offered, the code grants 128/s unless Hellos fail before the budget, or groups are charged (late Hellos, unanswered Challenges, bad frames).
  - The failing log's own server counters would show which. Its summary line does not include them.
- **CPU availability and scheduling (local, 4-CPU host).** The test alone sustained 128.0/s in every configuration:
  - three plain runs, at 40.5–46 s of process CPU, 37–44k Hellos/s offered;
  - pinned to 1 CPU: 19.5 s CPU, 44.5k Hellos/s;
  - pinned to 2 CPUs;
  - with four busy loops competing on every CPU: 25.4 s CPU, 37.7k Hellos/s;
  - inside the full parallel Observer suite.
- **Socket pressure (local).** TIME_WAIT is not the limit either way:
  - at the kernel's 65,536 TIME_WAIT limit, with 707,601 discarded (TCPTimeWaitOverflow);
  - with the limit raised to 1,000,000, so that 509,290 accumulated (no overflow).

  In both cases there were no listen-queue overflows or drops and no client read failures, and 128.0/s held.
- **Client-side load generation (local).** All 16 client threads offered within 1 % of each other (45.7k–51.4k Hellos each), and round trips were p99 1–2 ms (max 8 ms). The server's `challenges` counter equals the clients' count (2,751).

So the CI shortfall is not reproduced here, and none of the local mechanisms explains it. The test now prints a `B5 DIAG` line so the next CI run shows where it comes from. It reports, over the 20 s phase:
- the server's own counters (Challenges granted; Hellos refused for budget, for retry, for places, groups and Hello timeouts; unanswered and late);
- Hellos offered and Challenges received per second, and Hellos per client thread;
- failed reads and round-trip percentiles;
- the listener thread's and the client threads' CPU and run-queue wait (schedstat), and involuntary switches;
- process user and system CPU, host CPU by kind including steal, the busiest other processes, load and CPU pressure;
- the kernel's TCP drops and overflows, and its TCP settings.

The workload, duration, thresholds, assertions and the Observer code are unchanged. A correction will follow the evidence: whether the server grants fewer, or clients receive fewer than it grants, and whether the runner's CPU is taken elsewhere (steal, other processes) or by this test.

Not covered (pre-existing): on failure, `e2e_public_genesis.py` prints the last 3000 characters of each node log, and its result JSON prints the host address, into the job's own log. That log is outside the artifact. The host is a CI runner's private address.

## 7. Reproduction

```bash
cd prototypes/pocold
cargo build --locked --release --bins
# S1 (deterministic): the regression and adversarial tests, then the before/after measurement
cargo test --locked --release --test orphan_release
cargo test --locked --release --test orphan_release b3_measure -- --ignored --exact --nocapture
# S2: the corrected check, its self-test, then the e2e
python3 -B tests/e2e_public_genesis.py --self-test
python3 -B tests/e2e_public_genesis.py
POCOL_E2E_DIAG=1 python3 -B tests/e2e_public_genesis.py   # §2.1's diagnostic line (repeat for more runs)
cargo test --locked --release --test orphan_release b3_release_responsiveness -- --ignored --exact --nocapture --test-threads=1
# S1/S3 end to end (a failed run is kept, with its journals and keys, in POCOL_E2E_KEEP: never commit it)
POCOL_E2E_KEEP=/tmp/pocol-keep python3 -B tests/e2e_devnet.py
python3 -B -I scripts/e2e_evidence.py --self-test
python3 -B -I scripts/e2e_evidence.py --out /tmp/pocol-evidence /tmp/pocol-keep
# B4: a kept run whose frozen tips split, restarted connected without and then with miners (3 trials)
POCOLD=target/release/pocold python3 -B scripts/split_resume.py /tmp/pocol-keep/<e2e_devnet-...>/work /tmp/pocol-split 3
```

## Appendix: independent review (2026-12-10)

Two rounds of read-only review lenses: the pin, the pin under attack, the tests, the B2 test, CI evidence and report accuracy. Findings were checked by independent verifiers where those runs completed, and a final completeness check went requirement by requirement. The findings and what changed:

- **Pin (round 1, important).** Free junk siblings could stack pins that out-ranked a sync session's protected states. → One node-wide pin, taken only while protected states plus the pin fit within side_max (§4.3). Tests that fail on the round-1 code were added (§4.2).
- **Pin (round 2).** A free junk orphan under a relayed valid lighter block displaces one heavier unprotected side state. → Accepted and documented (§4.3). The session allowance path is unreachable for a pin (§4.3).
- **Tests.** Loose or vacuous assertions, unasserted preconditions, a random signer and figures from an old fixture. → Exact or invariant assertions, a displacement check in the multi-child test, a deterministic bucket and signer, and every figure re-measured on the current file (§4.2).
- **CI evidence.**
  - Node logs carry addresses.
  - A file within its bound lost lines after redaction.
  - Rust's compressed IPv6 forms were missed.
  - Raw 32-byte key files gave no values to redact.
  - A cut could split a secret, and bounds were exceeded after encoding.
  - Symlinks were followed.
  - Nothing was uploaded on a cancel, and a cancel could kill the run before its logs were kept.
  - → All fixed and covered by the collector's 11-check self-test (§6). The job log's own tails are a pre-existing gap (§6).
- **B2.**
  - A transient HTTP error aborted the wait. → Retried within the bound.
  - kSafe was not checked against its documented semantics. → Its range and default are asserted, and every node's `safe` is checked to equal max(head − kSafe, finalized).
  - The diagnostic was not reproducible from the repo. → It is now `POCOL_E2E_DIAG=1`.
- **Report.** Corrected throughout:
  - the proposer draw of siblings (seal includes the nonce);
  - what a fallback block needs;
  - the S1 and S2 certainty, and what would confirm S1;
  - why no session starts in §5 (each node stores the other tips), with the trials re-run on the final build;
  - the counts, units and citations.

## Appendix: PR #139 final review (2026-12-13)

The final independent review (the pin invariant and session protection, bounds, the evidence collector and job log, consensus and test strength), its confirmed findings F1–F4 and their fixes, the wallet and mining measurement on a real `pocol wallet` process, and the merge-readiness assessment: `PR-139-MERGE-READINESS-2026-12-13.md`.
