# The frozen-tips proposal (`claude/frozen-tips-proposal`, `62a79156`) — technical explanation (2026-12-13)

The proposal is not implemented, merged or part of PR #139. This note explains what it is, so the owner can decide on it.

## 1. What it changes

**One commit, `62a7915655047c65d5cb26353ad6fdbf029bc107`, one file: `prototypes/pocold/tests/e2e_devnet.py`** (+37 / −5). It changes only the "frozen tips" part of the end-to-end test (section 5 of the test, after the partition-and-heal phases).

- **No production source changes.**
  - Unchanged: `node.rs`, `chain.rs`, fork choice (`Chain::better` / `Chain::key`), validity, the wire, genesis, identity.
  - Also unchanged: the consensus lock, `Cargo.toml`, `Cargo.lock`, `lp1-node` and `lp4-execution`.
- **The branch's base is `ab28fa4e`, an earlier PR #139 head.**
  - Below the proposal commit, the branch therefore carries PR #139's first two commits, including the orphan-release pin in `node.rs`.
  - The proposal commit itself applies cleanly on its own to `main` (`adc74c60`) and to PR #139's current head (`c644988e`), checked with `git merge-tree`.
  - Applied on its own, it would bring no production change. Merging the branch as it stands would also bring those two PR #139 commits.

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

- Run locally against a kept run whose frozen tips split five blocks deep: shared prefix to height 101, heads at 106. All 47 checks of `e2e_devnet.py` passed, convergence after mining included.
- Not yet run in GitHub CI.

## 9. Decision needed

Whether to adopt the replacement assertion: as a separate PR, or folded into PR #138 or PR #139.
- **If adopted:** it needs one CI round.
- **If not:** the current one-block-tolerance assertion stays, and it can still fail on legitimate equal-work splits.
