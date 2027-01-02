# Issue #141 (P0, NPR-04): equal-work convergence study on an isolated devnet

| | |
|---|---|
| Date | 2027-01-01 |
| Scope | Test tooling and documentation only. The node binary is unmodified; no consensus, fork-choice, tie-break, work, validation, finality, mining or reward rule changed. Issue #141 stays open. |
| Binary | `pocold` built from `21ad7cec`; its node sources are identical to main `d4dd6e53` (`git diff --quiet 21ad7cec d4dd6e53 -- prototypes/pocold/src prototypes/lp1-node prototypes/lp4-execution …`). SHA-256 `efd8dc170c3d17abf968527c6e3667f55562d1a99f066627027630618bd66cd8`, recorded in every trial. |
| Harness | `prototypes/pocold/scripts/convergence_study.py` (self-test 8/8) and `convergence_study_summary.py`, this branch. 27 of the 43 records came from earlier in-session versions of the harness file (§3, Pre-registration and harness versions); its known limitations are in §10. |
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
- **Order trials' topology.** d is attached to the first side, then to the second, and the first side stays peered
  with d. So from the second attach d relays between the sides: the lighter side converges through d during the order
  phase, and the later reconnection step of those trials measures nothing new. d's own choice, the quantity the case
  tests, is unaffected.
- **Reconnection cycles.** Each cycle restarts every node isolated (no peers, no listener) and then at once restarts
  them with their peers back, with no wait and no miner in between. So each is in effect two more restarts rather than a
  period spent partitioned.
- **Pre-registration and harness versions.** `PLAN.json` fixes the matrix, seeds, bounds and the counting rule: a trial
  counts for the tie case only if the frozen sides carried equal totalWork and every node stored both tips; otherwise
  it is reported under the split it produced. After the main matrix, an extension (same bounds and counting rule) was
  registered in `PLAN.json` because ties are probabilistic: more seeds for `skew` and `order` at depth 1 and for `tie`
  at depths 2 and 5. What the artifacts can and cannot show:
  - By the session's own account the plan was written before the main matrix ran; no artifact shows it, because the
    only copy kept is the one rewritten when
    the extension was registered (11:29:42 UTC, after the main matrix had run from 10:58:50), and it says
    `registered_before_runs: true`. The committed copy's `binary` field was edited afterwards, to replace a local path
    with the build's commit and hash.
  - The `order` expectation changed during the study, although `PLAN.json` says the extension kept the same rules. The
    main-matrix order trials (`order-d1-s1`, `-s2`, `order-d2-s1`, `-s2`) ran a version that expected "the first
    imported child is kept" and did not record the fork children; `order-d1-s2` failed that pre-registered expectation
    (`UNEXPECTED` in summary.json, kept as it was). The extension's order trials (`order-d1-s3` to `-s6`) ran a
    flag-aware expectation and record the fork children (§4, Delivery order).
  - The harness file was last edited at 11:30:48 UTC, after the whole main matrix (10:58:50 to 11:25:06) and a minute
    after the extension's first trial (`skew-d1-s3`, 11:29:43) started. So 27 of the 43 records ran an earlier
    in-session version of the file: all 23 main-matrix trials and the 4 `skew-d1` extension trials. Only the 16 later
    extension records (`order-d1-s3` to `-s6`, `tie` at depths 2 and 5 with seeds 4 to 9) ran the committed one. What
    the earlier versions differed in, beyond the `order` expectation, is not recoverable, and no record stores a
    harness hash. The committed harness reproduces the method and the matrix (§9), not those records byte for byte.

## 4. Results (43 trials, 54 minutes, no harness error)

| Case | Trials | Split produced | Outcome |
|---|---|---|---|
| Reference | 2 | none | identical hash, stateRoot and receiptsRoot at every shared height (24, 22); independent W on every node; peers 2 each |
| Equal-work tie | 14 (tie 4, order 6, skew 4) | depth 1: 13, depth 2: 1 | every node stored both tips; no head change in 30 s; each node's choice is consistent with §9's key (table below; the timely flag is inferred, not observed); in the 8 tie and skew trials, restart and two disconnect/reconnect cycles: same heads (the 6 order trials had neither) |
| Near-equal work (one branch heavier) | 27 (tie 17, diff 4, order 2, skew 2, resume 2) | equal height with a small work difference, or one block deeper; difference 2,232 to 43,093 work units (median 4,579) | every node already on the heavier tip at the first check once every node stored it (the timer, ≤ 0.01 s, starts there; from the end of the reconnection step, 0.03–0.05 s by the events; the bound was 60 s); restart: same heads in the 23 trials that had one (not in the order-d2 and resume trials) |
| Tie broken by new work (overtake) | 8 | one block in 7 trials, two in `tie-d1-s3` (the miner made a second block before it was stopped) | every node already on the new heavier tip at the first check after the miner's restart (≤ 0.01 s; 0.02–0.03 s from the overtake block event); reorganization depth 1 (7 trials) or 2 (1) |
| Resumed mining (#143 criterion) | 43 checks in 41 trials (all but the 2 references; each `resume` trial checks after one side resumes and again after all do) | — | 43/43: every node identical at every height 1..H, one totalWork on one snapshot, W equal for every head |
| Restart | 39 checks in 31 trials | — | 39/39 the same head before and after: 27 after the reconnection step (19 once the nodes had converged on the heavier tip, 8 while an equal-work tie held, in `tie-d1-s1` to `-s3`, `tie-d2-s1`, `skew-d1-s3` to `-s6`) and 12 later (8 after the overtake in those same 8 ties, 4 in the `diff` trials after convergence). summary.csv and summary.json carry only the first restart of a trial, so they count 31 |

No trial ended with a node on a lighter tip after storing the heavier one (0 of 35 that had one), and no tie showed a
head change during its 30 s observation window. The 27 near-equal trials had no observation window after converging:
23 of them had a restart and 19 reconnection cycles, and the 4 `order-d2` and `resume` trials had neither. A scan of
the local node logs found no node returning to a head it had left, across the 3,244 head changes in all 137 node logs
(nearly all of them ordinary extensions; 0 oscillations). The deepest reorganization recorded was 5 blocks (a depth-5
near-equal split resolving on reconnection), but the nodes' reorg counters reset at every restart and the harness
restarts nodes at every step, so that figure covers only the reconnection and overtake windows. The same log scan found
57 same-height head replacements in 29 trials: 28 at or below the split tip in the tie, diff and skew trials (the
reconnection windows, which the counters cover), and 29 in the order phase, in the resume trials and above the split
tip during resumed mining (which they do not cover, and which the #143 criterion allows before mining stops).

**Which branch each node kept in a tie.** `signed` is read from each node's own `head … signed=` and `lock … FB` log
lines for the fork point's children (for the depth-2 tie `tie-d2-s1`, the blocks at h=11, both fallbacks; the
`frozen_tip_signed` column of summary.csv holds the frozen tips' flags, which are the children only at depth 1). The
node logs are kept local, so of the delivered per-trial records only the 4 extension order trials carry the flags
(`fork_children`); regenerating summary.csv from results.jsonl alone leaves `frozen_tip_signed` empty. The timely flag
and `importSeq` are not exposed over RPC, so the explanations in this table are inferred, not observed: in 13 of the 14
ties plain first-import order would give the same choices, and only `order-d1-s2` (below) tells the two apart.

| Fork children | Trials | Choices |
|---|---|---|
| one signed, one fallback (attempt 0) | 8 | each side kept its own tip. Consistent with §9: at the side that produced the signed block it was presumably timely, so it precedes the fallback; at the other side it arrived late (the sides were partitioned when it was made), so it would be untimely there and the local fallback, still timely, precedes it. Inferred: the flag is not exposed |
| both fallback, attempt 0 | 6 | each side kept its own tip: same flags, so the first imported child (its own) wins |

**Delivery order (observer d).**
- In the 4 ties whose two children were both fallbacks (`order-d1-s3` to `-s6`), d kept the branch it received first,
  whichever side that was (cb, a, ab, c in turn).
- In the 2 ties with a signed and a fallback child, d ended on the fallback both times. In `order-d1-s1` it received the
  fallback first and kept it. In `order-d1-s2` it received a's **signed** tip first, then the pair's **fallback** tip,
  and switched to the fallback on importing it. The harness's verdict was "UNEXPECTED": this trial failed the
  pre-registered expectation, "the first imported child is kept", which did not look at the flags, and summary.json
  keeps that verdict. The explanation, consistent with §9 but inferred rather than observed: both blocks reached d late,
  because d was isolated while they were made (d's log shows its own `lock h=10 a=0 FB` before the signed block
  arrived), so the signed one would be untimely at d and the fallback timely, and the fallback wins by §9's first key
  component. It is the one observation here that plain import order does not explain. The expectation was then refined
  for the extension's `order` trials, which record the fork children's flags and expect import order only when the
  flags agree; it was not the pre-registered one.
- In both near-equal order trials d received the lighter tip first and switched to the heavier one, received second (`order-d2-s1`, `order-d2-s2`). Heavier-first delivery was not run.

**Clock skew (±0.5 s).** 4 ties and 2 near-equal splits: the same outcomes as without skew; every check passed.

## 5. Answer

- **No evidence that a node stays on a lighter branch once it holds the heavier one.** In every one of the 35 trials
  where one branch carried more work (27 near-equal splits, as little as 2,232 units apart, and 8 overtakes after a
  tie), every node was on the heavier tip at the first check after it stored it, and a review of the node logs found
  no node returning to a head it had left. Restarts (in 31 of those 35 trials: the 23 near-equal trials that had one
  and all 8 overtakes; 39 checks in all trials) and reconnection cycles (19, all before any overtake, each in effect two
  more restarts) did not change the heads. The time from storing a block to switching is not measured separately; both fall
  within 0.05 s of the reconnection step.
- **Disagreement persisted only in exact equal-work ties**, as the key orders it. It stayed put for the whole
  observation, through restarts and reconnection cycles, and ended with the next block on either branch. This is the
  specified local tie-break (D133, §9), not a failure to converge after work differs.
- **Not settled by these runs:**
  - an exact tie deeper than 2 blocks through a partition. None occurred in 9 attempts at depth 5, and 8 of the 9
    `tie` trials at depth 2 came out unequal (of the 15 trials aimed at an equal depth-2 split, the 2 `diff` trials
    excluded, 14). A likely cause, not measured here: the side that holds the slot's proposer produces a signed block
    with a wall-clock timestamp while the other side produces a fallback at a fixed one, so their targets (and work)
    diverge. The one equal depth-2 tie (`tie-d2-s1`) is a partial counterexample: its frozen tips were one signed and
    one fallback (`frozen_tip_signed` in summary.csv), and the work was still equal. Deeper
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
| 2. Distinguish a stationary tie from failure to converge after one branch gains work, across peers and replay, without oscillation or lock-in | Evidence provided: the tie held and the gained work always won; restarts and replays after it in 31 of the 35 trials (39 checks in all trials), reconnection cycles in 19 (none after an overtake); no oscillation. The tie itself is a lock-in until the next block, as specified. |
| 3. Document expected behaviour while mining is paused, and the owner's decision on a protocol change | Behaviour documented (§2, §5, §8); owner decision pending. |
| 4. Reproducible tests and independent review evidence | The harness, plan and per-trial records are here. An independent review (2027-01-01) re-ran the evidence; its corrections are applied in this report and the harness limitations it found are listed in §10. The owner's own independent review is still required. |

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
out=$(mktemp -d)
run() { python3 -B scripts/convergence_study.py "$out" "$@"; }
# the 43 trials, in the order they ran (main matrix, then the registered extension), with the committed harness;
# some of the original records came from earlier in-session versions (§3)
run ref --depths 0 --seeds 1,2
run tie --depths 1,2,5 --seeds 1,2,3
run diff --depths 1,2 --seeds 1,2
run order --depths 1,2 --seeds 1,2
run skew --depths 2 --seeds 1,2
run resume --depths 2 --seeds 1,2
run skew --depths 1 --seeds 3,4,5,6
run order --depths 1 --seeds 3,4,5,6
run tie --depths 2,5 --seeds 4,5,6,7,8,9
python3 -B scripts/convergence_study_summary.py "$out"
```

The harness uses loopback ports 9640+ (RPC) and 31400+ (P2P), so it can run beside `e2e_devnet.py`. Its output
directory holds node data and disposable keys: keep it out of the repository.

## 10. Known limitations of the harness (independent review, 2027-01-01)

None of these changed a verdict in this data: every overtake grew, no trial aborted with an error, and every
convergence, restart and resume check passed (the one expectation that failed, `order-d1-s2`'s, is discussed in §4).
RPC errors inside `observe()` and `wait_for()` are swallowed and not counted, so "no RPC error" cannot be claimed.
These are follow-ups, not fixed on this branch, so the committed harness stays the version that produced the last 16
records (§3).

- `overtake()` does not check that every node stored the new tip, nor use whether the miner grew: a delivery timeout
  or a miner that never produced a block would be labelled "lighter kept after heavier stored", a false failure, never
  a false success.
- `observe()` ignores RPC errors and does not record how many samples it took, so a window with failed samples could
  still read "tie held".
- The self-test (8/8) covers the pure helpers (`classify_split`, `changes`, `first_disagreement`), not the verdict
  functions.
- The reorg counters are read after restarts only (§4), no trial records a harness hash (§3), the summary counts one
  restart per trial (§4), and the signed flags of the fork children come from the local node logs, not the records
  (§4).
