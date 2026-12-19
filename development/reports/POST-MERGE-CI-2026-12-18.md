# Post-merge CI on main 21ad7cec: analysis of two failed workflows

| | |
|---|---|
| Date | 2026-12-18 |
| Base | `main` 21ad7cec (PR #139 merge) on top of 52305753 (PR #140 merge) |
| Scope | Analysis first, then the two approved fixes. On 2026-12-18 the owner approved W1 and F1 (§5). W1 is on branch `claude/windows-presence-backoff-clock` and F1 on `claude/frozen-tips-convergence`. Neither is merged. |
| CI logs | Not readable from the environment where this analysis was done (no GitHub API access to raedrasheed/pocol there). Where a conclusion depends on log text, it is marked **inferred**. |

## 1. Summary

| Workflow (run / job) | Failing check | Classification | Confidence |
|---|---|---|---|
| Native Windows release package: PoCol Mainnet native release packages (`five-device-build.yml`), windows-2022 leg (50141061789 / 154613313348) | `ScheduleBoundsRetriesAcrossRestarts`: `wait 12 h` | **Test defect.** The test's simulated clock moves 13 h, but the code may correctly set a wait of up to 13.2 h. Production is correct. | High. Reproduced 21/120 runs (expected 1/6); 0/300 after the one-line fix. |
| Mainnet E2E (50141061928 / 154613313239) | `frozen tips: identical canonical … at most one block below the lowest head` (equal-work siblings) | **The assertion is stricter than the protocol guarantees.** A frozen equal-work split deeper than one block is valid under D133 (consensus.md §9). It is the open P0 behaviour in Issue #141, not a regression from PR #139. | High. Reproduced on unmodified main (1 in 8 runs, depth 2), and that split converged in 3/3 trials once mining resumed. **Inferred** for the CI run's own depth, because its log is not readable here. |

Neither failure is a production defect introduced by the merge. Neither one needs a consensus, fork-choice or production-code change.

## 2. Windows: presence downloader "wait 12 h"

### 2.1 Mechanism

`prototypes/pocol-windows/PresenceDownloaderTests.cs:149-154`:

```csharp
double[] want={2,4,8,12,12};
for(int k=0;k<want.Length;k++){
 w.Clock.WallOffset+=13*3600;w.New();w.Snap(Open(U1));w.Done();now=w.Clock.WallSeconds();
 sc=PresenceSchedule.Load(...);
 Check(sc.Next>=now+want[k]*3600&&sc.Next<=now+want[k]*3600*1.1+5,"wait "+want[k]+" h: "+w.Schedule());
}
```

- The downloader's D3 backoff (`PresenceDownloader.cs:480`) is `h·3600·(1 + 0.1·r)`, with `r` uniform in [0, 1). For 12 h this gives a wait of 12 h to 13.2 h, which matches the specification.
- On iteration k=3, the first 12 h pass, the saved `next` exceeds 13 h whenever `r > 0.8333`. That happens with probability 1/6.
- On iteration k=4, the test advances only 13 h. That is still before `next`, so the downloader correctly skips the pass (`now < s.Next`, `PresenceDownloader.cs`, in `Run`): the schedule must be honoured across restarts.
- The schedule therefore still holds the old `next`, now only about 0.2 h ahead, and `Check(sc.Next >= now + 12 h)` fails with the message `wait 12 h: {…"failures":5}`.

The Android twin of this test (`PresenceHostTest.java:243`) advances **14 h** and says why: "Past the longest wait the last pass can have set (12 h plus up to 10% jitter = 13.2 h)". The Windows test (C1, 145a4c13) predates that reasoning, and it was never applied back to Windows.

### 2.2 Evidence (Mono 6 on Linux, the same C# sources, this test only, invoked by reflection)

| Build | Runs | Failures | Messages |
|---|---|---|---|
| main as is (13 h) | 120 | **21** (17.5%; 1/6 = 16.7%) | all `wait 12 h: {"version":1,"next":…,"failures":5}`, the CI message |
| `13*3600` → `14*3600` (the only change) | 300 | **0** | none. Under the old rate, 0/300 has a probability of about 10⁻²⁴ |
| 14 h with production mutated: jitter 20% | 20 (two rounds of 10) | 19 (10, then 9) | `1 h after the first failure`, or a later wait over its bound; a 20% jitter stays within the 10% bound on every check with small probability |
| 14 h with production mutated: restart ignores the schedule | 10 | 10 | `a restart bypassed the wait` |
| 14 h with production mutated: backoff table 1,2,4,8,**8** | 10 | 10 | `wait 12 h` |

The full suite also passes under Mono (10 checks). Its Windows-only ACL and SChannel parts are reported as not run off Windows, as designed.

- Each run of `deploy/standalone/build-windows-wallet.ps1` runs this test.
- Three workflows call that script, all path-filtered: `five-device-build.yml` (pushes to main and PRs), `windows-wallet-ui.yml` and `codeql-built-context.yml` (PRs touching the Windows client). A push to main runs the test once. A PR touching the Windows client can run it up to three times, so it can draw the 1/6 failure more than once.
- PR #139 changed no Windows file. Its pre-merge pass and the post-merge failure are both consistent with a 1/6 rate.

A secondary check found nothing to fix:
- The lower bound compares against the test's `now`, read after the pass, while the code saved `now_pass + ceil(wait)`.
- Because of the `ceil` and the whole-second clock, this can fail only if the pass takes at least 2 s **and** the jitter is at most 1/(h·360). That probability is below 0.2%, and the pass here takes about 0.1 s.
- No change is proposed for it.

### 2.3 The change (W1, approved 2026-12-18)

`prototypes/pocol-windows/PresenceDownloaderTests.cs:151`: change `w.Clock.WallOffset+=13*3600;` to `w.Clock.WallOffset+=14*3600;`, with the comment from the Android test.

- **What it changes:** test setup only. Every assertion and bound stays as it is.
- **What it keeps:** the restart-before-the-wait check, which is still asserted separately just above this loop.
- **Optional, stronger:** also assert that a pass at `next − 1` fetches nothing and a pass at `next` fetches once. That tests the exact boundary rather than "some time after it".

## 3. Mainnet E2E: frozen tips with equal-work siblings

### 3.1 What the check asserts, and what the protocol guarantees

`prototypes/pocold/tests/e2e_devnet.py:499-518` (unchanged by PR #139):
- The three miners stop together (`stop_nodes(L)`), and a, b and c restart connected without miners, so no tip can move.
- The check requires one totalWork and the computed W, which hold in every run.
- It also requires the canonical chains to agree up to `shared >= low - 1`, that is, a split at most one block deep.

Under consensus.md §9 and D133, equal-work siblings are broken **locally**. While nothing is mined, no rule makes two nodes holding equal-work tips converge, whatever the depth. A depth of ≤ 1 is therefore a property of how the run happened to stop, not a protocol guarantee. That is the behaviour Issue #141 keeps open under P0.

### 3.2 Evidence

| Source | Frozen heads | Shared prefix | Depth | Result |
|---|---|---|---|---|
| Local, 2026-12-09, runs 1, 2, 4 (investigation report) | 106 siblings | 105 | 1 | PASS |
| Local, 2026-12-09, run 3 (S3; committed evidence) | 106 siblings | 104 | 2 | **FAIL** |
| PR #138 CI, run 48558253593 (PR #138's code contains no PR #139 change) | 106 ×3, equal work | 104 | 2 | **FAIL** |
| PR #139 CI at fc25fdfc | lowest 106 | 104 | 2 | **FAIL** |
| Proposal validation, 2026-12-10 (`claude/frozen-tips-proposal`; investigation report §5.3) | 106 ×3, equal work | 101 | 5 | would fail the old check; converged after mining resumed |
| main 21ad7cec, today, run 6 of 8 (§3.4) | 106 siblings, equal work | 104 | 2 | **FAIL**, reproduced; converged in 3/3 trials once mining resumed |
| main + proposal, today | 106 siblings | 105 | 1 | PASS, 47 checks; converged at every height 1..112 after resume |
| main 21ad7cec CI, run 50141061928 | **inferred**: equal-work siblings | **inferred**: ≤ low − 2 | ≥ 2 | **FAIL** |

The owner's description of the failure matches the check's detail string (`heads equal-work siblings`). The depth and heights for run 50141061928 cannot be read here.

PR #139 added the sanitized failure-evidence upload to this workflow. If that step ran, the run should have an artifact `public-mainnet-e2e-evidence-<commit>-1`, holding node logs, the kept manifest and each node's head, peers and stats. Downloading it would confirm the depth and that every node stored every head. The local reproduction in §3.4 shows the same state.

### 3.3 Why PR #139 did not cause it

- **PR #139's changes to `e2e_devnet.py`:** only evidence capture (`BaseException`, an interrupted-run keep and a status snapshot); PR #139 also set `POCOL_E2E_KEEP` in the workflow. The assertion is byte-identical.
- **Its only production change, `node.rs`:** a single orphan "pin", which keeps one side-branch state from being pruned while that orphan's children are released. It touches no fork choice, tie-break or chain file. The consensus-pinned files are unchanged.
- **Timing:** the same failure occurred on PR #138 (Android emulator Wi-Fi only) and locally on 2026-12-09, before the pin existed in any merged code.

### 3.4 Reproduction on main today (8 runs of unmodified main, then one of main plus the proposal)

Setup:
- Release binaries were built from 21ad7cec with `cargo +1.99.1 build --locked --release --bins`.
- `e2e_devnet.py` was run unmodified, with `POCOL_E2E_KEEP`, one run at a time, because the runs share fixed loopback ports.

| Run | Frozen heads | Shared prefix | Depth | Result |
|---|---|---|---|---|
| 1 | 106 siblings | 105 | 1 | PASS (44) |
| 2 | 106 identical | 106 | 0 | PASS |
| 3 | 106 siblings | 105 | 1 | PASS |
| 4 | 106 identical | 106 | 0 | PASS |
| 5 | 106 siblings | 105 | 1 | PASS |
| **6** | **106: a `0x4f426b…`, b and c `0xd064c5…`, equal work `0x10fce0`** | **104** | **2** | **FAIL: the CI failure, reproduced** |
| 7 | 107 identical | 107 | 0 | PASS |
| 8 | lowest 107, siblings | 106 | 1 | PASS |
| main + proposal | 106 siblings | 105 | 1 | PASS (47); converged at every height 1..112 after resuming |

What this shows:
- **Run 6 failed exactly as CI did.** It passed every check before the frozen-prefix check (37, including the totalWork and computed-W checks) and stopped there. The other 7 runs passed all 44.
- **How often:** 5 of 8 runs froze on equal-work siblings, and 1 of 8 was deeper than the one-block tolerance. Together with 2026-12-09, that is 2 failures in 12 local runs.

Run 6's kept store was then resumed with `scripts/split_resume.py`, the B4 tool, for 3 trials. It uses copies, so the kept run is not modified.

| Trial | Reconnected, no miner, 60 s | Mining resumed |
|---|---|---|
| 0 | Split persists; every node stores the others' blocks at 105 and 106 | All agree at 105 and 106 from the first sample (a's branch won); agree down to low − kSafe; heads 121/123/123 |
| 1 | Same | Agree (a's branch); heads 125 ×3 |
| 2 | Same | Agree (b and c's branch); heads 127 ×3 |

So the failing state is exactly the one the protocol allows:
- **A tie:** each node has every head.
- **Kept apart while frozen:** the local tie-break, D133.
- **Resolved by the first block mined after resuming:** whichever branch receives the next block wins, and the winner varies by trial.

This is the behaviour Issue #141 tracks. Under the current rules it is not a defect in the merged code.

The kept run holds journals and test keys, so it is not committed. Its sanitized logs and manifest are in `evidence-2026-12-18-frozen-split-main/`, produced by `scripts/e2e_evidence.py`, which excluded 40 files: keys, journals, data stores, `pids.json` and the network's `alloc.json`, `genesis.spec.hex` and `profile.json` (`net/devnet.json` is included). The `[REDACTED-IP]` markers in these logs are false positives of the collector's IPv6 matcher on Rust `::` paths: the run used only 127.0.0.1. That is a pre-existing collector quirk (from PR #139); the files are not edited by hand, so the INDEX sha256 values stay valid.

### 3.5 The proposal (written at 7a67c779; on main with the review fixes of §8.2)

- It changes test and CI only: `e2e_devnet.py`, one CI step in `public-mainnet-e2e.yml` (+3 lines, `--self-test`) and its explanation document.
- It merges cleanly onto 21ad7cec (`git merge-tree`, no conflicts).
- **Self-test on main plus the proposal:** 10/10 pass. That is 3 positive controls and 7 negative controls, each failing only its own verdict.
- **Live run on main plus the proposal:** PASS, 47 checks, with `frozenSplit` depth 1 recorded. After mining resumed, all three nodes agreed at every height 1..112, which includes the height where the frozen heads differed.

What it asserts:

| While frozen | After mining resumes |
|---|---|
| One totalWork, equal to the independently computed W (kept) | One target height H = highest frozen head + kSafe (6) is fixed when mining resumes |
| Identical hash, stateRoot and receiptsRoot at every shared height (kept) | Every node must agree at **every** height 1..H, within 240 s + 120 s |
| **New:** every node stores every other node's head, so this is a tie and not a missing branch | Work is re-checked, after the miners stop again (bounded wait for one totalWork; review fix, §8.2) |
| The divergence depth is measured, printed as `FROZEN SPLIT` and returned as `frozenSplit` | |

**What it removes, stated plainly:** the clause "at most one block below the lowest head" while frozen. That is a relaxation of one clause. The instruction for this stage is not to weaken assertions, so applying the proposal needed the owner's explicit decision, which was given on 2026-12-18.

The replacement checks are stronger in what they prove. Convergence is required at every height, including the formerly split ones, once blocks can be produced again, and that is the property the protocol actually provides.

**What it does not do:** it does not resolve Issue #141. A frozen network still keeps equal-work siblings apart. The proposal only stops CI from treating a documented, open protocol behaviour as a regression, and it reports the depth each run so #141 gets data. If the split persisted after mining resumed, the run would still fail.

### 3.6 Options considered (the owner chose A on 2026-12-18)

| Option | Effect | Recommendation |
|---|---|---|
| **A. Apply 7a67c779 on top of main** (merged; assertions unchanged; two review robustness fixes, §8.2). **Chosen** | CI tests the guaranteed property: frozen tie, then convergence. The frozen depth is recorded for #141. | **Chosen** by the owner on 2026-12-18, including removing the ≤ 1 clause |
| A+. A plus an explicit bound, frozen depth ≤ kSafe (6) | Fails if nodes disagree below their own `safe` height. That is a wallet-confidence symptom relevant to #141, not guaranteed by the protocol, and not observed so far (maximum 5). | Not adopted. It remains an owner decision under #141, because it would make CI red for a protocol condition, not a test defect |
| B. Keep the ≤ 1 clause, add the proposal's checks too | Intermittent red stays (2 of 12 local runs; 3 known CI runs) | Not recommended: it keeps CI red for a documented, accepted behaviour |
| C. Change the setup so the miners stop one at a time (as step 2 already does for a/b) | The ≤ 1 clause would pass almost always, but by avoiding the scenario that exposes #141 | Not recommended: it hides the P0 evidence |
| D. Any fork-choice or tie-break change | Out of scope (consensus) | Excluded by the owner's instructions; belongs to #141 and P0 |

## 4. Relationship between the failures, PR #138, PR #139 and Issue #141

- **Windows:** independent of all three. It is a latent 1/6 test-timing defect present since C1 (145a4c13, 2026-12-07) that surfaced on this push by chance.
- **Frozen tips and PR #138:** PR #138 failed on the same check (run 48558253593, depth 2) although its change (API 26 emulator Wi-Fi control) touches no node code. That failure is not PR #138's. PR #138 has not been modified.
- **Frozen tips and PR #139:** not caused by it (§3.3). PR #139 added the evidence capture that should let this run's split be examined. Its merge-readiness report already listed the frozen split as outside its accepted scope.
- **Frozen tips and Issue #141:** this is the CI-visible symptom of #141. Applying the proposal changes what CI asserts, not the protocol. #141 stays open; nothing here closes it or assumes convergence is resolved.

## 5. Changes and affected files (W1 and F1 approved and implemented 2026-12-18; F2 not adopted)

| # | File | Change | Consensus / production impact |
|---|---|---|---|
| W1 | `prototypes/pocol-windows/PresenceDownloaderTests.cs:151` | `13*3600` → `14*3600`, plus the explanatory comment | None (test only) |
| W2 (optional, not adopted) | same file | Boundary checks: no fetch at `next − 1`, one fetch at `next` | None (test only) |
| F1 | `prototypes/pocold/tests/e2e_devnet.py`, `.github/workflows/public-mainnet-e2e.yml` (one step, +3 lines), `development/reports/FROZEN-TIPS-PROPOSAL-2026-12-13.md`, this report and `evidence-2026-12-18-frozen-split-main/` | 7a67c779's three commits, with main merged in, plus the review robustness fixes (§8.2) and the reports | None: test, CI and reports only; no pinned file |
| F2 (if A+; not adopted) | `e2e_devnet.py` | Assert frozen depth ≤ kSafe as a #141 tripwire | None |

Not touched: consensus-pinned files, `node.rs`, the fork choice, PR #138, Stage 4 C3, Stage 5 and Stage 6, servers, releases, Mainnet identity, balances, wallets and keys.

## 6. Risks

- **W1 is very low risk.** The only risk is that a future production change makes waits longer than 14 h without updating the test. That would fail loudly, as the k=4 iteration does now.
- **F1:**
  - **Longer runtime.** The run waits up to 360 s after resuming. Measured: 8–18 s, about +20 s per run overall (9 runs before the review fixes).
  - **A failure is a real P0 signal.** If convergence after resuming fails in CI, that is a real #141-class signal, not noise, and should be reported to P0 rather than retried.
  - **The removed ≤ 1 clause.** A regression that makes frozen splits deeper while converging later would no longer fail. It would appear only as a larger `frozenSplit` depth. A+ would bound this; it was not adopted.
- **Evidence limits.** CI logs are not readable here. The CI run's depth is inferred from the owner's description and the check's detail string.

## 7. Verification plan (the results are in §8)

1. **W1:**
   - Run the Mono reflection loop: 300 runs of the test with 0 failures expected, plus the restart and flat-table mutants failing 10/10 and the jitter-20% mutant failing almost every run (19/20 observed).
   - Run the full PresenceDownloaderTests under Mono.
   - On CI, check that windows-2022 passes all three workflows that run the script.
2. **F1:**
   - Apply the commits onto current main and run `e2e_devnet.py --self-test` (10/10).
   - Do live local runs until at least one shows depth ≥ 2, or report the number of runs if none does. A kept depth-2 store can also be resumed with `scripts/split_resume.py`. B4 did that 3 times on 2026-12-09, all converging, and §3.4 did it on today's run 6.
   - Run the Mainnet E2E workflow and record `frozenSplit` in the PR.
3. **Both:**
   - Confirm `git diff --stat` touches only the files listed in §5.
   - Confirm the consensus-pinned files and `consensus-sources.lock` are unchanged.
   - Run the 14 pre-merge workflows on the PR.
4. Each fix is its own branch and PR, and nothing is merged without the owner's approval.

## 8. Results of the implementation (2026-12-18)

Two branches, neither merged:

| Fix | Branch | Commits on main `21ad7cec` |
|---|---|---|
| W1 | `claude/windows-presence-backoff-clock` | `cf504093` (one test file, +4/−2) |
| F1 | `claude/frozen-tips-convergence` | the three proposal commits (already pushed), the merge of main and the implementation commit (test robustness fixes, reports, evidence) |

### 8.1 W1

- **Under Mono, on the committed file:**
  - the full suite passes (10 checks; the Windows-only parts are not run off Windows);
  - this test alone fails 0 times in 300 runs;
  - mutants fail 10/10 (restart ignores the schedule), 10/10 (1,2,4,8,8 table) and 9/10 (20% jitter).
- **Not verifiable here:** the windows-2022 CI legs. They run on the PR.

### 8.2 F1

- **Merge of main:** no conflicts. The CI self-test step sits before the e2e step, and `exec` is unaffected.
- **Self-test:** 10/10.
- **Independent review** (four reviewers, each with a verifier):
  - **Fixed in the test, no assertion changed:**
    - the work re-check after resuming ran while the miners were mining, so it now runs after they stop again;
    - the tie verdict had no wait, so it now has a bounded one;
    - the module docstring still described the removed clause.
  - **Fixed in the reports:** ten factual corrections.
  - **Fixed in git:** the unpushed merge commit's attribution.
  - **Rejected on verification:** two findings.
  - **W1:** no findings.

Live runs of this branch on the binaries built from `21ad7cec` (the node sources are unchanged):

| Run | Code | Frozen depth (shared prefix) | Old assertion | After mining resumed | Result |
|---|---|---|---|---|---|
| 1 | before the review fixes | 0 (106) | pass | all agree 1..112 | PASS, 47 checks |
| 2 | before the review fixes | **5** (101) | **would fail** | all agree 1..112 | PASS |
| 3 | before the review fixes | 0 (106) | pass | all agree 1..112 | PASS |
| 4 | before the review fixes | 0 (106) | pass | all agree 1..112 | PASS |
| 5 | before the review fixes | **3** (103) | **would fail** | all agree 1..112 | PASS |
| 6 | before the review fixes | 1 (105) | pass | all agree 1..112 | PASS |
| 7 | before the review fixes | **2** (104) | **would fail** | all agree 1..112 | PASS |
| 8 | before the review fixes | 0 (106) | pass | all agree 1..112 | PASS |
| 9 | final | 1 (105) | pass | all agree 1..112 | PASS |
| 10 | final | 0 (106) | pass | all agree 1..112 | PASS |
| 11 | final | **2** (104) | **would fail** | all agree 1..112 | PASS |
| 12 | final | 0 (106) | pass | all agree 1..112 | PASS |

- All 12 passed, with 47 checks each. Every frozen head was stored by every node: the tie verdict passed in all 12.
- 4 of the 12 froze on a split that the removed one-block clause would have failed (depths 5, 3, 2 and 2).
- In every run, all three nodes agreed at every height 1..112 once mining resumed, including the heights where the frozen heads differed. The work re-check passed in all 12.
- In the 4 final runs, both new waits were met after 0.0 s.
- Elapsed time: 295–326 s per run.

### 8.3 Scope

- Unchanged on both branches: every consensus-pinned file, `consensus-sources.lock`, `prototypes/pocold/src`, `lp1-node`, `lp4-execution`, `Cargo.toml` and `Cargo.lock`.
- Also untouched: PR #138, Stage 4 C3, Stage 5, Stage 6, servers, releases, Mainnet identity, balances, wallets and keys.
- Issue #141 stays open.

### 8.4 Not done here

- **Opening the PRs.** GitHub API access to raedrasheed/pocol is not available in this environment, so the owner opens them from the pushed branches.
- **Merging.** That is the owner's decision.

### 8.5 PR #143 review correction (2026-12-19): the equal-work wait is enforced

**Finding** (Codex, at `9db1ab82`, line 627; reproduced with synthetic unequal-work nodes):
- After mining resumed and stopped again, the bounded wait `waited(... one totalWork ..., 60, ...)` discarded its result.
- On a timeout, the per-head check still ran. It compares each node only with the W of its own chain, so nodes with unequal but internally consistent totalWork passed it: `NOT met after 60.0s`, then `individual check: True`.
- **Confirmed:** `waited()` returns a boolean and never raises; `wait()` raises `AssertionError` on timeout.
- **Audit of the file's other discarded `waited()` results:** each is followed by a check that re-asserts the same condition. Line 331 re-asserts identical receipts, line 351 one new reject entry, and line 595 the tie verdict. This was the only one that did not.

**Change** (`prototypes/pocold/tests/e2e_devnet.py` only, test code):
- The re-check is now `resumed_work(tips, work_of, clock, sleep)`, which the live run calls.
- It requires one totalWork through the enforcing `wait()`, with the same 60 s bound (`RESUMED_WORK_WAIT`).
- On a timeout it raises with the three totalWork values (`timeout waiting for one totalWork once mining has stopped again; totalWork a/b/c at the timeout: [...]`), so the per-head check cannot run.
- After the wait it runs the per-head check unchanged.
- `waited()`/`wait()` gained optional `clock`/`sleep` parameters, defaulting to the real ones, so that every existing caller behaves as before.
- The live check's name and condition are unchanged: 47 checks, the same names as before the correction.

**New self-test cases** (controlled clock, no real waiting; the self-test takes about 0.1 s). There are 6, so the self-test now has 16 cases: the 10 earlier ones unchanged, plus these.

| Case | Input | Required outcome |
|---|---|---|
| A | persistently unequal totalWork | fails at the 60 s bound, with the totalWork values and `NOT met after 60.0s`, before any per-head check |
| B | unequal until 20 s, then equal | passes at 20 s, with each node checked at its own height |
| C | equal at once | passes, with no waiting |
| D | unequal with the odd node a, b or c, each node's own work internally consistent | fails every time, before any per-head check |
| E | equal totalWork, but one node (a, b or c) has a block off its target or a W unequal to its totalWork | the per-head check fails |
| F | main's parsed code | calls `resumed_work` once, unguarded, and no longer holds the replaced inline wait |

**Reverting the correction fails the tests.** All 17 mutants were caught:
- the correction reverted to an ignored `waited()` (A, D fail);
- the live path restored to `9db1ab82`'s inline code (F);
- the timeout cut to 30 s (A);
- the per-head check dropped (E);
- wait predicates covering only two nodes (D);
- the per-head check without the W equality, or skipping a node (E);
- the wrong height passed to `work_of` (B, C);
- `work_of` called before the wait (A–D);
- the diagnostics dropped (A);
- the call commented out or behind `if False:` with the old code restored (F);
- `wait()` not raising (A, D).
- An independent review raised four test gaps. Three were confirmed minor and one was rejected as fail-safe. All four were covered before the final runs.

**Live runs on the corrected code** (the binaries built from `21ad7cec`; main `1a6d30b9` has the same node sources). Runs 13–17 used the correction before the self-test was strengthened; runs 18–21 used the final file. The live path is identical in both.

| Run | Frozen depth (shared) | Tie | Frozen W and roots | Converged 1..H after resuming | One totalWork, then each W | Receipts | Replay | Result |
|---|---|---|---|---|---|---|---|---|
| 13 | 0 (106) | pass | pass | 1..112 | met 0.0 s; pass | identical | 6/6 | PASS, 47 |
| 14 | 1 (105) | pass | pass | 1..112 | met 0.0 s; pass | identical | 6/6 | PASS, 47 |
| 15 | 0 (113) | pass | pass | 1..119 | met 0.0 s; pass | identical | 6/6 | PASS, 47 |
| 16 | 1 (105) | pass | pass | 1..112 | met 0.0 s; pass | identical | 6/6 | PASS, 47 |
| 17 | 0 (107) | pass | pass | 1..113 | met 0.0 s; pass | identical | 6/6 | PASS, 47 |
| 18 | 0 (106) | pass | pass | 1..112 | met 0.0 s; pass | identical | 6/6 | PASS, 47 |
| 19 | 0 (106) | pass | pass | 1..112 | met 0.0 s; pass | identical | 6/6 | PASS, 47 |
| 20 | 1 (105) | pass | pass | 1..112 | met 0.0 s; pass | identical | 6/6 | PASS, 47 |
| 21 | **2** (104) | pass | pass | 1..112 | met 0.0 s; pass | identical | 6/6 | PASS, 47 |

- "Roots" means the identical canonical hash, stateRoot and receiptsRoot at every shared frozen height, and at every height 1..H after resuming.
- "Replay" covers the restart and deterministic replay of a, b and c, plus two independent replays of each.
- Run 21 froze a split that the removed one-block clause would have failed.
- No genuine convergence failure occurred. Together with §8.2 there are 21 live runs of this branch, all passing.
- GitHub CI on the pushed commit cannot be read from the environment where this was prepared; the PR shows it.

### 8.6 Second PR #143 review correction (2026-12-19): the per-head check judges the snapshot that met the wait

**Finding** (Codex, at `1bec1827`; GitHub CI on that commit was green, 11 of 11 workflows):
- `resumed_work` waited for one totalWork on one `tips()` snapshot, then read a fresh snapshot for the per-head check without enforcing equality on it.
- If the heads changed between the two reads (first [1180, 1180, 1180], then [1180, 1180, 1190]), each node's work was still its own W, and the verdict was True over unequal totals.
- **Reproduced at `1bec1827`** with the odd node a, b or c: `verdict True, per-head totals [1190, 1180, 1180]`, `[1180, 1190, 1180]`, `[1180, 1180, 1190]`.

**Change** (`prototypes/pocold/tests/e2e_devnet.py` only, test code):
- The wait's predicate records each snapshot it judges, and the per-head check runs on the last one: the snapshot that met the wait.
- A successful verdict therefore always holds equal totalWork.
- The 60 s bound, the timeout diagnostics and the independent per-head check are unchanged.
- **After the change:** the same input gives `verdict True, per-head totals [1180, 1180, 1180]` for every position. That is the snapshot that met the wait, checked node by node against its own W.

**New self-test case G** (17 cases in all; the 16 earlier ones are unchanged). The heads change between reads, with the odd node a, b or c, and each node's own chain is consistent (W = 10 × height). Two sequences:
- **G1:** equal, then one node higher (Codex's case).
- **G2:** unequal, then equal one block higher, then one node higher again. This checks that the retained snapshot is the one that met the wait.
- The verdict must be True on exactly the equal snapshot, at the expected controlled time.

**Mutation controls:** all 19 were caught.
- Reverting this correction (a fresh `tips()` read after the wait, as at `1bec1827`) fails only G.
- Keeping the first snapshot instead of the one that met the wait fails B and G.
- The other 17 are the controls of §8.5, adapted to the new code.
- An independent review found no defects. It probed exceptions inside `tips()`, a poll that records a snapshot and then raises, both timeout edges, and six further mutants of its own; all were caught.

**Live runs on the final file** (the same binaries; the node sources are unchanged):

| Run | Frozen depth (shared) | Tie | Frozen W and roots | Converged 1..H after resuming | One totalWork, then each W | Receipts | Replay | Result |
|---|---|---|---|---|---|---|---|---|
| 22 | 0 (106) | pass | pass | 1..112 | met 0.0 s; pass | identical | 6/6 | PASS, 47 |
| 23 | 0 (106) | pass | pass | 1..112 | met 0.0 s; pass | identical | 6/6 | PASS, 47 |
| 24 | 1 (105) | pass | pass | 1..112 | met 0.0 s; pass | identical | 6/6 | PASS, 47 |
| 25 | 0 (106) | pass | pass | 1..112 | met 0.0 s; pass | identical | 6/6 | PASS, 47 |

- The 47 check names are the same as before both corrections.
- No genuine convergence failure occurred. There are 25 live runs of this branch, all passing.
- GitHub CI on the pushed commit is shown on the PR.
