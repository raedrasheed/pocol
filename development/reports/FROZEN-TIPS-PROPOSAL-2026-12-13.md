# The frozen-tips replacement assertion (proposed 2026-12-13, approved 2026-12-18)

Branch `claude/frozen-tips-convergence`. It was written on main `adc74c60`. Main `21ad7cec` (PR #139) was merged into it on 2026-12-18 without conflicts, and the diff against that main is the three proposal commits, two robustness fixes found in review (§8.1), this update, `POST-MERGE-CI-2026-12-18.md` and the sanitized evidence directory.

**Status.** The owner approved implementing it on 2026-12-18 (§9), after post-merge CI on main failed on the assertion it replaces (`POST-MERGE-CI-2026-12-18.md`). That includes removing the one-block tolerance. It is not merged.

**Scope.** It changes no production source, fork choice or consensus rule. The underlying equal-work convergence behaviour stays **open** under P0, Issue #141 (§7).

## 1. What it changes

**Test, CI and reports only.**
- `prototypes/pocold/tests/e2e_devnet.py`.
- One CI step in `.github/workflows/public-mainnet-e2e.yml`.
- This note, `POST-MERGE-CI-2026-12-18.md` and the sanitized evidence of the reproduction on main (`evidence-2026-12-18-frozen-split-main/`).

**Commit 1: the proposal as reviewed earlier.** `62a79156`, cherry-picked onto main unchanged as `15fee7e1`. It replaces the frozen-tips one-block tolerance with:
- a tie check;
- convergence at every height to a fixed H after mining resumes;
- a work re-check.

**Commits 2 and 3: the 2026-12-13 review's additions** (`501ed10c`, `7a67c779`).
- **Pure verdict functions.** The frozen-state verdicts (`frozen_verdicts`) and the convergence check (`first_disagreement`) are now pure functions of the nodes' answers. The live test calls them, so what runs on the devnet is what the self-test checks.
- **The divergence depth is measured and kept.** It is printed as a `FROZEN SPLIT` line (lowest head, highest head, last shared height, depth, siblings or not) and included in the result line (`frozenSplit`).
- **`e2e_devnet.py --self-test`, deterministic on synthetic chains, run in CI before the e2e.**
  - **10 checks: 3 positive and 7 negative controls.** Each negative control must fail exactly its own verdict while every other verdict passes, so it cannot pass for another reason.
  - Positive:
    - a legitimate equal-work tie 5 blocks deep passes every frozen verdict;
    - the replaced one-block tolerance rejected that tie;
    - a converged chain passes.
  - Negative controls:
    1. a node missing another's head fails the tie verdict;
    2. a head whose work is not the W computed here fails the work verdict;
    3. a block whose difficulty differs from its committed target fails the work verdict;
    4. unequal frozen work fails the same-work verdict;
    5. a shared height with another stateRoot fails the prefix verdict;
    6. a disagreement that persists after mining resumes fails convergence;
    7. a node that does not reach H fails convergence.
  - **Count correction.** An earlier progress note said "nine" negative controls. Seven is correct; the other three checks are positive.
  - **Every control is executed and sensitive (mutation check).** Each verdict was disabled in turn in a copy of the script, and the self-test then failed on exactly the expected controls:
    - tie disabled → 1;
    - work disabled → 2 and 3;
    - same-work disabled → 4;
    - prefix disabled → 5;
    - convergence disabled → 6 and 7.

**Unchanged by any commit.**
- `node.rs`, `chain.rs` and fork choice (`Chain::better` / `Chain::key`).
- Validity, the wire, genesis and identity.
- The consensus lock, `Cargo.toml`, `Cargo.lock`, `lp1-node` and `lp4-execution`.
- Every other check of `e2e_devnet.py`.

## 2. The problem it addresses

**What the test does.** After the partition-and-heal phases, the miners stop. Nodes a, b and c restart connected and without miners, so no tip can move. The test then checks the frozen state.

**What the current assertion requires.**
- One totalWork on all three tips (kept by the proposal).
- Identical canonical (hash, stateRoot, receiptsRoot) at every height all three share, **with the shared prefix at most one block below the lowest head**.

**What the protocol does not promise.**
- Fork choice ranks by work. An **equal-work** tie is broken locally (consensus.md §9, D133: timely, signed, import order, hash at the first divergence).
- So two nodes may hold different tips of equal work for as long as no block extends either.
- Reconnecting does not change that: each node already stores the other's tip, so no sync session starts (B4 trials, investigation report §5).
- A frozen split two blocks deep is therefore valid protocol behaviour. It was observed: run 3 of 2026-12-09, and CI on PR #138, which failed on this assertion.
- **The one-block tolerance is not a property the protocol has.** The assertion fails on legitimate states and is not guaranteed to pass on any run.

## 3. What the proposal checks instead

**At the frozen state.**
1. One totalWork on the three tips, and each head's work equal to the W the test computes itself from the committed targets of its canonical chain (`pywork`). Kept.
2. Identical canonical (hash, stateRoot, receiptsRoot) at **every** height all three share. Kept, without the depth condition.
3. **New:** every node stores every other node's head. A split must be an equal-work **tie**, never a missing branch. A node that lacks another's tip fails. The verdict is read after a bounded wait (60 s) for the stores to hold every head, because a sibling cut off by the stop reaches the others only through the restart's asynchronous sync session.

**After mining resumes (new).**
4. One target height is fixed once: H = highest frozen head + kSafe (the nodes' own local confirmation depth, consensus.md §12; not finality). It is never moved.
5. The miners restart. Within a bounded wait:
   - 240 s for every node to be kSafe blocks above H;
   - then 120 s for agreement.
   Every node must report the same (hash, stateRoot, receiptsRoot) at **every height 1..H**, the heights where the frozen tips differed included.
6. Each head's totalWork is again the independently computed W. This is checked after the miners stop again. One totalWork is required first: an enforcing wait (60 s) fails the run on timeout, reporting the three totalWork values, so the per-head check never runs on unequal work. The per-head check judges the very snapshot that met that wait, so a passing verdict never holds unequal totalWork. The chain then cannot move while the re-check walks it block by block (PR #143 reviews, 2026-12-19; `resumed_work`).

**Then the existing checks.** With the miners stopped, the existing restart and deterministic-replay checks run unchanged.

## 4. Is it weaker or stronger?

**Removed.** The requirement that the frozen shared prefix reach at most one block below the lowest head (the one-block tolerance).
- A frozen equal-work split deeper than one block, with every head stored on every node, now passes the frozen-state checks.
- This is a relaxation of that one condition, and it is stated as such.

**Added.**
- The tie check (3).
- Convergence at every height up to H after mining resumes (5), which covers the frozen split's heights. It is bounded and fixed-height, so a split that never resolves fails.
- The work re-check (6).

**Net effect.**
- A node that loses a branch fails (3).
- A network that does not converge once blocks are mined fails (5).
- A difference in work or in the shared prefix fails (1, 2).
- The only state the proposal accepts that the current assertion rejects is a deeper, temporary equal-work tie, which the protocol permits.

## 5. Security implications

**Production and network: none.** No node code, rule, message or limit changes. The test runs only in CI on throwaway devnets.

**What the test would stop catching.**
- It would no longer catch, *at the frozen moment*, a bug that leaves nodes on equal-work tips more than one block apart.
- Such a state must still be a tie (every head stored, equal work) and must resolve once blocks are mined, or the test fails.
- A bug that keeps nodes apart after mining resumes is caught.
- A bug that makes a node discard or never fetch a branch is caught.

**Residual risk: the slower mode is not caught.** Splits that resolve only after many blocks, within the wait, would pass. Bound: kSafe blocks above H, then 120 s. The wait is the test's convergence budget.

## 6. Compatibility with the existing Mainnet

**Full: the proposal is a test change only.**
- Nodes, binaries and consensus identity are unchanged: the consensus guard's sources are untouched.
- Unchanged too: balances, wallets, keys, rewards, network identity and transaction compatibility.
- Deploying a build with or without it produces byte-identical node binaries for the same sources (only `tests/` differs).

## 7. What it does not do

- **It does not make equal-work tips converge without new blocks.** That would need a deterministic, network-wide tie-break, which is a consensus change and outside what was authorised.
- **The network behaviour is unchanged.** Equal-work tips stay apart until a block extends one. The proposal only makes the test assert what the protocol actually guarantees.

## 8. Validation so far

- **Self-test:** PASS, all 10 checks (7 negative controls), and every control caught its mutant.
- **Earlier round (2026-12-10, branch `claude/frozen-tips-proposal`):** a live run froze a five-block equal-work split (shared prefix to height 101, heads at 106) and passed all 47 checks of `e2e_devnet.py`, convergence after mining included.
- **This branch, full live run:** PASS, all 47 checks, in 311 s, on PR #139's node build.
  - The run froze a real equal-work split: `FROZEN SPLIT {"lowestHead": 106, "highestHead": 106, "shared": 105, "depth": 1, "siblings": true}`. Heads `0x481d…` (a, c) and `0xd4a3…` (b) had equal work.
  - Every node stored both heads.
  - After mining resumed, all three agreed at every height 1..112 (heads at 118), with the work re-check passing.
- **CI evidence of the problem.** PR #139's Mainnet E2E at `fc25fdfc` (job 151085166484) failed on the current assertion with a legitimate equal-work split two blocks deep: "identical canonical hash/stateRoot/receiptsRoot at heights 1..104, at most one block below the lowest head — lowest head h=106; heads equal-work siblings". PR #138's run failed the same way.
- **Base note (historical).** Before PR #139, on main's node, `e2e_devnet.py` section 4c could fail on the orphan-release defect that PR #139 fixed. Main now contains that fix.

### 8.1 On main `21ad7cec` (2026-12-18)

- **Post-merge CI.** The Mainnet E2E on main (run 50141061928, job 154613313239) failed on the replaced assertion with equal-work siblings.
- **Reproduced on unmodified main.**
  - 1 of 8 local runs failed exactly so: heads at 106, a `0x4f426b…` against b and c `0xd064c5…`, equal work `0x10fce0`, shared prefix to 104 (depth 2).
  - 5 of the 8 froze on equal-work siblings (4 one block deep, run 6 two blocks deep); the other 3 froze on identical heads.
  - Its sanitized logs are in `evidence-2026-12-18-frozen-split-main/`.
- **That split, resumed** (`scripts/split_resume.py`, 3 trials):
  - Reconnected without miners, it persisted in every trial, with every node storing every other node's blocks at 105 and 106 (a tie).
  - Once mining resumed, all three nodes agreed at 105 and 106 from the first sample, and down to the lowest head − kSafe. a's branch won twice and b and c's once.
- **This branch after merging main.**
  - Self-test: 10/10.
  - Live runs: 12, all PASS with 47 checks. 4 froze two or more blocks deep (depths 5, 3, 2, 2), and all converged at every height 1..112 once mining resumed. The table is in `POST-MERGE-CI-2026-12-18.md` §8.
- **Review fixes (2026-12-18).** An independent review of this branch found two robustness gaps in the new checks, fixed without changing any assertion:
  - the work re-check after resuming ran while the miners were still mining, so a reorganization during its block-by-block walk could fail it on a legitimate chain; it now runs once the miners have stopped again (item 6);
  - the tie verdict was read without a wait, while a sibling head may still be arriving through the restart's sync session; it now follows a bounded wait (item 3).
  - The module docstring now describes the replacement instead of the removed clause.
- **PR #143 review correction (2026-12-19).** The wait for one totalWork before the work re-check discarded its result, so on a timeout the per-head check could pass for unequal work. It is now enforced (item 6), with 6 new self-test cases (16 in all) and 9 further live runs, all PASS (`POST-MERGE-CI-2026-12-18.md` §8.5).
- **Second PR #143 review correction (2026-12-19).** The per-head check read a fresh snapshot after the wait, so heads changing between the two reads could pass over unequal totalWork. It now judges the snapshot that met the wait, with self-test case G (17 cases in all) and 4 further live runs (`POST-MERGE-CI-2026-12-18.md` §8.6).

## 9. Decision

**2026-12-18: the owner approved implementing the replacement**, with the one-block tolerance removed, together with the Windows test fix W1 (`POST-MERGE-CI-2026-12-18.md` §5).
- It needs one CI round, and merging remains the owner's decision.
- Issue #141 stays open. This change makes CI assert what the protocol guarantees, and it records the frozen depth of every run (`frozenSplit`) as evidence for #141. It does not resolve the behaviour.
