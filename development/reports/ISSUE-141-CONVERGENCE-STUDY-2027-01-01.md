# Issue #141 (P0, NPR-04): equal-work convergence study on an isolated devnet

| | |
|---|---|
| Date | 2027-01-01 |
| Scope | Test tooling and documentation only. The node binary is unmodified; no consensus, fork-choice, tie-break, work, validation, finality, mining or reward rule changed. Issue #141 stays open. |
| Binary | `pocold` built from `21ad7cec`; its node sources are identical to main `d4dd6e53` (`git diff --quiet 21ad7cec d4dd6e53 -- prototypes/pocold/src prototypes/lp1-node prototypes/lp4-execution …`). SHA-256 `efd8dc170c3d17abf968527c6e3667f55562d1a99f066627027630618bd66cd8`, recorded in every trial. |
| Harness | `prototypes/pocold/scripts/convergence_study.py` (self-test 8/8) and `convergence_study_summary.py`, this branch |
| Network | Throwaway loopback devnet, 3 miners a, b, c and an observer d without a miner; `init-devnet` with the `e2e_devnet.py` parameters; disposable keys. No Mainnet, real account or production key. |
| Evidence | `evidence-2027-01-01-issue-141-study/`: the pre-registered `PLAN.json`, and one row per trial in `summary.csv` and `summary.json` (split, per-step verdicts, times, reorg counters, restart and resume results, choices, flags). The full per-trial records (`results.jsonl`: every node's state per step and the event timeline) are delivered with the study but not committed, as the repository ignores `*.jsonl`; the work directories (journals, keys, node logs) stay local. |

## 1. The question

Does disagreement persist only while the competing branches carry equal work, or does a node stay on a lighter branch
after the heavier one has reached it, been validated and is eligible under the current rules?

## 2. What the code and the specification say

- `chain.rs` `Chain::better` (lines 2255-2267): a greater total work W wins. On equal W, the children `c1`, `c2` of the
  lowest common ancestor are compared by `Chain::key` (line 2251): `(untimely, unsigned, import_seq, hash)`, smaller is
  better.
- consensus.md §9 states the same order and its definitions. `timely` is fixed at a block's first import: a signed
  block is timely iff it arrived by T_j(local)+Φ; an attempt-0 fallback iff it arrived at or after T_j(local)−(Δ+Φ);
  attempts ≥ 1 are timely. The first-import wall time is persisted, so replay and restart give the same flag.
  `importSeq` is a local counter. §9: "Same-type sibling ties use local import precedence and cannot be ground. The
  arrival-qualified flag is local: it is not a globally identical arrival order and not a validity deadline."
- §9's transition lemma: the head changes only on an import, at most once per import. So, with no block mined, a tie
  that each node broke towards its own branch stays as it is.

Hence the expectation, which the study tests: on equal work, nodes may keep different heads indefinitely while no block
is mined (allowed behaviour, D133); once one branch carries more work and a node has imported (validated) it, that node
must switch to it. `eth_getBlockByHash` answers only from blocks the chain holds (imported, so validated, canonical or
not; `rpc.rs` 1101-1105, through `view_by_hash`); the orphan pool is separate. "Stored" below means exactly that.

## 3. Method

- **Topology and partition.** Every node runs with `--no-discovery`; a partition is a set of explicit `--peer`
  lists: one side is a single isolated node (no listener, no peer), the other a connected pair whose nodes know only
  each other's address. The isolation is ensured by that construction and recorded, not asserted: each split record
  keeps the peer counts of the restarted, non-mining nodes after the freeze (the lone node 0 in all 41 split trials;
  the pair's nodes 1 each in 17 trials and 2 each in 24, a connection in each direction). d's count is not recorded,
  and for the order and resume trials the counts are only in the events.
- **Exact depth.** One miner per side, started with `--stop-at base+depth` (the process exits as soon as its head
  reaches that height), so both sides reach the target depth without a polling race. A first smoke run showed that
  stopping several miners at once can itself freeze an equal-work tie (the study's subject) before the partition, so
  the base is prepared by stopping the miners one at a time (`bootstrap`).
- **Per step, per node** (tie, diff and skew trials): height, hash, totalWork, stateRoot, receiptsRoot, peer count,
  reorg counter, maximum reorg depth, sync sessions; the work is checked independently (W recomputed from every
  block's committed target, `pywork`, as `e2e_devnet.py` does) at the frozen split, after overtaking and at the end.
  The order and resume trials record the split, the observer's or the resume check's results and the final W only.
- **Steps of a split trial:**
  1. frozen partitioned split;
  2. reconnection (no miner), with a 60 s bound for every node to store what the case needs (both tips for a tie,
     the heavier tip otherwise); for a tie, a 30 s observation (1 s samples) for head changes; otherwise a 60 s bound
     for every node to be on the heavier tip;
  3. restart of all nodes (tie, diff and skew trials), and two disconnect/reconnect cycles (tie and skew trials, before
     any overtake);
  4. for a tie, a miner on one branch until its head grows (the overtake: one block in 7 trials, two in 1);
  5. the #143 criterion: mining resumes, H = highest head + kSafe; every node agrees at every height 1..H; the miners
     stop; one totalWork is required on one snapshot, and every head of that snapshot must equal its independently
     computed W.
- **Cases:** `ref` (no partition), `tie`, `diff` (one side a block deeper), `order` (observer d receives one side first,
  the other only after storing the first side's tip; the first side alternates), `skew` (libfaketime clock offsets of
  +0.5 s, −0.5 s and 0 on the three nodes, within the devnet's Δ = 1 s; the host clock is untouched), `resume` (one
  side's miners first, then all).
- **Pre-registration.** `PLAN.json` fixes the matrix, seeds, bounds and the counting rule before any run: a trial
  counts for the tie case only if the frozen sides carried equal totalWork and every node stored both tips; otherwise
  it is reported under the split it produced. After the main matrix, an extension (same bounds and rules) was
  registered in `PLAN.json` because ties are probabilistic: more seeds for `skew` and `order` at depth 1 and for `tie`
  at depths 2 and 5.

## 4. Results (43 trials, 54 minutes, no harness error)

| Case | Trials | Split produced | Outcome |
|---|---|---|---|
| Reference | 2 | none | identical hash, stateRoot and receiptsRoot at every shared height (24, 22); independent W on every node; peers 2 each |
| Equal-work tie | 14 (tie 4, order 6, skew 4) | depth 1: 13, depth 2: 1 | every node stored both tips; no head change in 30 s; each node kept a branch as §9's key orders it (table below); in the 8 tie and skew trials, restart and two disconnect/reconnect cycles: same heads (the 6 order trials had neither) |
| Near-equal work (one branch heavier) | 27 (tie 17, diff 4, order 2, skew 2, resume 2) | equal height with a small work difference, or one block deeper; difference 2,232 to 43,093 work units (median 4,579) | every node already on the heavier tip at the first check once every node stored it (the timer, ≤ 0.01 s, starts there; from the end of the reconnection step, 0.03–0.05 s by the events; the bound was 60 s); restart: same heads in the 23 trials that had one (not in the order-d2 and resume trials) |
| Tie broken by new work (overtake) | 8 | one block in 7 trials, two in `tie-d1-s3` (the miner made a second block before it was stopped) | every node already on the new heavier tip at the first check after the miner's restart (≤ 0.01 s; 0.02–0.03 s from the overtake block event); reorganization depth 1 (7 trials) or 2 (1) |
| Resumed mining (#143 criterion) | 41 checks (all trials but the 2 references) | — | 41/41: every node identical at every height 1..H, one totalWork on one snapshot, W equal for every head |
| Restart | 31 checks | — | 31/31 the same head before and after |

No trial ended with a node on a lighter tip after storing the heavier one (0 of 35 that had one), and no trial showed a
head change during an observation window (0 oscillations). The deepest reorganization seen was 5 blocks (a depth-5
near-equal split resolving on reconnection).

**Which branch each node kept in a tie.** `signed` is read from each node's own `head … signed=` and `lock … FB` log
lines for the fork point's children (for the depth-2 tie `tie-d2-s1`, the blocks at h=11, both fallbacks; the
`frozen_tip_signed` column of summary.csv holds the frozen tips' flags, which are the children only at depth 1); the
timely flag and `importSeq` are not exposed over RPC.

| Fork children | Trials | Choices |
|---|---|---|
| one signed, one fallback (attempt 0) | 8 | each side kept its own tip. At the side that produced the signed block it was timely, so it precedes the fallback; at the other side it arrived late (the sides were partitioned when it was made), so it is untimely there and the local fallback, still timely, precedes it (§9) |
| both fallback, attempt 0 | 6 | each side kept its own tip: same flags, so the first imported child (its own) wins |

**Delivery order (observer d).**
- In the 4 ties whose two children were both fallbacks (`order-d1-s3` to `-s6`), d kept the branch it received first,
  whichever side that was (cb, a, ab, c in turn).
- In the 2 ties with a signed and a fallback child, d ended on the fallback both times. In `order-d1-s1` it received the
  fallback first and kept it. In `order-d1-s2` it received a's **signed** tip first, then the pair's **fallback** tip,
  and switched to the fallback on importing it. The harness's verdict at the time was "UNEXPECTED", because its expectation then was "the
  first imported child is kept" without looking at the flags. Both blocks reached d late, because d was isolated while
  they were made, so the signed one is untimely at d and the fallback timely, and the fallback wins by §9's first key
  component. This is specified behaviour, and the expectation was corrected before the next `order` trials: they record
  the fork children's flags and expect import order only when the flags agree.
- In both near-equal order trials d received the lighter tip first and switched to the heavier one, received second (`order-d2-s1`, `order-d2-s2`). Heavier-first delivery was not run.

**Clock skew (±0.5 s).** 4 ties and 2 near-equal splits: the same outcomes as without skew; every check passed.

## 5. Answer

- **No evidence that a node stays on a lighter branch once it holds the heavier one.** In every one of the 35 trials
  where one branch carried more work (27 near-equal splits, as little as 2,232 units apart, and 8 overtakes after a
  tie), every node was on the heavier tip at the first check after it stored it, and a review of the node logs found
  no node returning to a head it had left. Restarts (23 of those trials) and reconnection cycles (19, all before any
  overtake) did not change the heads. The time from storing a block to switching is not measured separately; both fall
  within 0.05 s of the reconnection step.
- **Disagreement persisted only in exact equal-work ties**, as the key orders it. It stayed put for the whole
  observation, through restarts and reconnection cycles, and ended with the next block on either branch. This is the
  specified local tie-break (D133, §9), not a failure to converge after work differs.
- **Not settled by these runs:**
  - an exact tie deeper than 2 blocks through a partition. None occurred in 9 attempts at depth 5, and 8 of the 9 at
    depth 2 came out unequal, because the side that holds the slot's proposer produces a signed block with a wall-clock
    timestamp while the other side produces a fallback at a fixed one, so their targets (and work) diverge (across
    every trial aimed at depth 2, 14 of 15 came out unequal). Deeper
    frozen ties do occur in `e2e_devnet.py` (depths up to 5 in the PR #143 runs), where they resolved once mining
    resumed, by the same #143 criterion;
  - out-of-order and tip-first block delivery. This harness delivers branches through ordinary sync; the tip-first
    orphan paths are exercised by `e2e_devnet.py` sections 4b and 4c, not here;
  - larger clock skews than ±0.5 s, more than three miners, long histories, forks at or beyond the retention floor
    (NPR-06), and the Android and Windows clients.

## 6. Distinctions the study draws

| State | How it is told apart here |
|---|---|
| Data not yet delivered | A needed tip not stored within the 60 s bound; the case is then "inconclusive", not convergence or failure. It did not occur. |
| Not validated | Only imported (validated) blocks count as stored (`eth_getBlockByHash`, §2). |
| Allowed tie | Equal totalWork and every node holding both tips: the choices are recorded, not required to agree. |
| Failure | A node on a lighter tip after storing the heavier one, past the 60 s bound. It did not occur. |

## 7. Issue #141's closing conditions (none ticked here; the owner decides)

| Condition | State after this study |
|---|---|
| 1. Reproduce equal and near-equal work after a partition on an isolated network, varying delivery order and clocks; record ancestor, verified work, hashes, state roots and receipt roots across restart and reconnection | Evidence provided: 14 ties and 27 near-equal splits, observer order in both directions for ties (lighter-first only for near-equal), ±0.5 s skew; every value per node and step in the tie, diff and skew trials, fewer in the order and resume trials (§3). Exact ties only at depths 1 and 2; out-of-order delivery and larger skews not covered (§5). |
| 2. Distinguish a stationary tie from failure to converge after one branch gains work, across peers and replay, without oscillation or lock-in | Evidence provided: the tie held and the gained work always won; restarts and replays after it in 23 trials, reconnection cycles in 19 (none after an overtake); no oscillation. The tie itself is a lock-in until the next block, as specified. |
| 3. Document expected behaviour while mining is paused, and the owner's decision on a protocol change | Behaviour documented (§2, §5, §8); owner decision pending. |
| 4. Reproducible tests and independent review evidence | The harness, plan and per-trial records are here; independent review is still required. |

## 8. Keep the current behaviour, or study a unified head during a tie (no decision made here)

| | Keep the current local tie-break | Study a network-wide tie-break (e.g. lowest hash) |
|---|---|---|
| What it changes | Nothing | The fork choice for equal work, consensus-visible in the sense that honest nodes must agree to gain anything; it needs a specification, a new sequential fork version (D3) and activation approval |
| Old nodes | — | Mixed versions choose differently during ties: no validity split, but no unified head until every node upgrades |
| Stability | A node's choice is fixed per §9 and survives restart; ties end with the next block (in every trial here, resumed mining reached the #143 fixed height H with every node agreeing; the time to the first resolving block is not measured) | A global rule may invite hash grinding (why §9 prefers import order, which "cannot be ground") and weakens the timely/signed penalty against withheld blocks |
| Users | While a tie lasts and nothing is mined, two nodes can show different heads, so balances that differ in the last blocks and mining rewards credited on the branch that loses | A single head during a tie; but a tie only lasts while nothing is mined |
| Missing evidence | Deeper partition ties, delayed and tip-first delivery, larger skews, real networks and clients | A grinding and incentive analysis, a mixed-version test, a compatibility and activation plan, independent review |

## 9. Reproduce

```bash
cd prototypes/pocold
cargo +1.99.1 build --locked --release --bins
python3 -B scripts/convergence_study.py --self-test
export POCOLD=target/release/pocold   # skew also needs libfaketime (/usr/lib/x86_64-linux-gnu/faketime)
run() { python3 -B scripts/convergence_study.py /tmp/study "$@"; }
# the 43 trials, in the order they ran (main matrix, then the registered extension)
run ref --depths 0 --seeds 1,2
run tie --depths 1,2,5 --seeds 1,2,3
run diff --depths 1,2 --seeds 1,2
run order --depths 1,2 --seeds 1,2
run skew --depths 2 --seeds 1,2
run resume --depths 2 --seeds 1,2
run skew --depths 1 --seeds 3,4,5,6
run order --depths 1 --seeds 3,4,5,6
run tie --depths 2,5 --seeds 4,5,6,7,8,9
python3 -B scripts/convergence_study_summary.py /tmp/study
```

The harness uses loopback ports 9640+ (RPC) and 31400+ (P2P), so it can run beside `e2e_devnet.py`. Its output
directory holds node data and disposable keys: keep it out of the repository.
