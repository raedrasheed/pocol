# The frozen-tips proposal — draft PR for independent review (2026-12-13)

Branch `claude/frozen-tips-convergence`, based on main `adc74c60`. It holds no PR #139 commit.

**Not merged.** It changes no production source, fork choice or consensus rule. The underlying equal-work convergence risk stays **open** (§7).

## 1. What it changes

**Two commits, test and CI only.**
- `prototypes/pocold/tests/e2e_devnet.py`.
- One CI step in `.github/workflows/public-mainnet-e2e.yml`.
- This note.

**Commit 1: the proposal as reviewed earlier.** `62a79156`, cherry-picked onto main unchanged as `15fee7e1`. It replaces the frozen-tips one-block tolerance with:
- a tie check;
- convergence at every height to a fixed H after mining resumes;
- a work re-check.

**Commit 2: this review's additions.**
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

**Unchanged by either commit.**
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
3. **New:** every node stores every other node's head. A split must be an equal-work **tie**, never a missing branch. A node that lacks another's tip fails.

**After mining resumes (new).**
4. One target height is fixed once: H = highest frozen head + kSafe (the nodes' own local confirmation depth, consensus.md §12; not finality). It is never moved.
5. The miners restart. Within a bounded wait:
   - 240 s for every node to be kSafe blocks above H;
   - then 120 s for agreement.
   Every node must report the same (hash, stateRoot, receiptsRoot) at **every height 1..H**, the heights where the frozen tips differed included.
6. Each head's totalWork is again the independently computed W.

**Then the existing checks.** The miners stop again, and the existing restart and deterministic-replay checks run unchanged.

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
- **Earlier round:** run against a kept run whose frozen tips split five blocks deep (shared prefix to height 101, heads at 106). All 47 checks of `e2e_devnet.py` passed, convergence after mining included.
- **This branch, full live run:** PASS, all 47 checks, in 311 s, on PR #139's node build.
  - The run froze a real equal-work split: `FROZEN SPLIT {"lowestHead": 106, "highestHead": 106, "shared": 105, "depth": 1, "siblings": true}`. Heads `0x481d…` (a, c) and `0xd4a3…` (b) had equal work.
  - Every node stored both heads.
  - After mining resumed, all three agreed at every height 1..112 (heads at 118), with the work re-check passing.
- **CI evidence of the problem.** PR #139's Mainnet E2E at `fc25fdfc` (job 151085166484) failed on the current assertion with a legitimate equal-work split two blocks deep: "identical canonical hash/stateRoot/receiptsRoot at heights 1..104, at most one block below the lowest head — lowest head h=106; heads equal-work siblings". PR #138's run failed the same way.
- **Base note.** On main's node, `e2e_devnet.py` section 4c can fail on the orphan-release defect that PR #139 fixes. Such a failure is not this proposal's, and its self-test is independent of the node.

## 9. Decision needed

Whether to adopt the replacement assertion. It is prepared as this separate draft PR, independent of PR #138 and PR #139.
- **If adopted:** it needs one CI round.
- **If not:** the current one-block-tolerance assertion stays, and it can still fail on legitimate equal-work splits.
