# Issue #141 study, round 2: harness versions

Test tooling only. No node, rule or parameter change in any version. The node is main
`d4dd6e53`, built unmodified (sha256 `0deda53e29bd95338ad799055e013d7a4208fc928849aba220b247e1ac6d26a8`).
Results of different versions are never pooled. Each void batch is kept apart, outside the repository.

| Version | Commit | Status | Formal records | Why it was stopped |
|---|---|---|---:|---|
| v1 | `e3149651` | void | 3 of main43 (plus 1 extension record) | An independent review found two defects. A closed relay kept its port listening, and the tool-error path raised by itself. |
| v2 | none | - | 0 | No commit carries this label. `d769e5b5`'s commit title calls itself v3, and its plan text called it the second frozen version. No formal record carries any commit other than `e3149651` and `d769e5b5`. |
| v3 | `d769e5b5` | void | 7 of main43 | Stopped by the operator at 10:35:43Z during trial 8 (`tie-d2-s3`). An independent review found S1-S9 below. An earlier v3 attempt stopped after 4 records when its run was interrupted; its records are kept apart too. |
| v4 | the commit that adds this file | pinned for the formal run | - | - |

The v3 records were ref-d0-s1, ref-d0-s2, tie-d1-s1, tie-d1-s2, tie-d1-s3, tie-d2-s1 and tie-d2-s2. Every check in them
read pass, tie-held, same-head or converged, and none had an error. They are void because of the defects below, not
because of their results. The formal set (main43, then the extension) reruns in full on v4.

## v4: the third review round (findings on `d769e5b5`)

The findings are in the review's file `findings-study.json`. Every verifier verdict was "confirmed", except S8, which
was "uncertain" (a matter of reading the requirement). S8 is fixed with the stricter reading. No finding was refuted.

Commits, in order:

1. `fbade68f`: self-test cases for S1-S9 and N1, failing. Self-test: 51 of 79 cases pass. The 50 cases that existed
   before still pass. Of the 29 new cases, 28 fail. The one that passes is a guard, not a reproduction: it scans the
   runner's source for verdict literals and requires each to have a class, and the old `outcome_class` never said
   "unknown". The commit also adds behaviour-neutral test seams to `Net` and `FakeNet`, a
   synthetic network with no process, no socket and no port.
2. `06698d74`: fixes for S1-S8 and N1. Self-test: 78 of 79 (S9's case checks the plan, regenerated next).
3. `5b052896`: the plan regenerated (S9). Self-test: 79 of 79.
4. `79a28398`: a self-test case for N2 (below), failing. Self-test: 79 of 80.
5. `433a6e61`: the fix for N2. Self-test: 80 of 80.
6. `8542f023`: the plan text for N2 regenerated. Trial lists, bounds and the outcome table are unchanged.
7. The commit that adds this file: this report. The tools and the plan are unchanged in it.

Before and after, measured on the same synthetic inputs. "Before" is the code at `fbade68f`, which has d769e5b5's
verdict logic.

| Finding | Input | Before | After |
|---|---|---|---|
| S1 | reference, growth wait never met | raises TypeError (N1); with N1 patched alone: `pass` | `unresolved-not-grown` |
| S1 | reference, node c on a lighter tip for the whole one-totalWork bound | raises TypeError (N1); with N1 patched alone: `pass` | `fail-work` |
| S2 | summary of a reference check with verdict `fail` | concern [], unresolved [], no problem, exit 0 | problem `unknown_verdicts` = [ref-d0-s1, ref-d0-s1#1], exit 1 |
| S3 | overtake, one more block made between the tip read and SIGTERM | `lighter-kept-confirmed` (a false concern) | `converged`, target = the persisted child |
| S3 | overtake, persisted head on another branch | `lighter-kept-confirmed` | `overtake-target-moved` (unresolved) |
| S5 | resolution, one valid read at t0, then 999 failed reads over 100 s | `not-delivered` | `insufficient-coverage` |
| S5 | resolution, valid reads over 10 s of the 60 s delivery bound | `not-delivered` | `insufficient-coverage` |
| S5 | tie, storage wait with 300 of 300 attempts failed | `not-delivered` | `insufficient-coverage` |
| S7 | node on the heavier tip at its first read | `converged`, same_sample, latency_bound_s 0.0 | `already-on-heavier`, no bound |

### N1 (new, found while writing S1's case)

- Defect: `wait()` logged its record with `self.ev("wait not met", **self.last_wait)`. The record's key `what` collided
  with `ev(self, what, ...)`. So any wait that was not met, or was met after errors, raised TypeError. The trial then
  became a tool-error. No recorded v3 trial hit it, because no wait in them was unmet or had an error.
- Test: `N1 wait: an unmet wait and a wait met after errors are logged with their name, without raising`.
- Fix: `ev()`'s first parameter is now `event`.

### N2 (new, found in the first v4 development run)

- Defect: the first S7 fix marked every node that was on the heavier tip at its first valid read as
  `already-on-heavier`, with no bound. In tie-d1-s1's overtake, the first resolution read came 0.41 s after t0. By
  then the two other nodes had taken the new block, although they did not hold it before t0
  (`held_by_others_before_reconnect`: false). Their switch after t0 was reported as no switch, and its 0.41 s bound
  was lost. That development run was stopped after 2 trials; it is not evidence.
- Test: `S7 resolution: a node on another head before t0 and on the heavier tip at its first read switched after t0
  ...`. It also runs the overtake on FakeNet and requires only the miner to be `already-on-heavier`.
- Fix: `judge_resolution` takes `before`, each node's head read just before t0. A node is `already-on-heavier` only
  when that head was the heavier tip, or could not be read. Otherwise it is `converged` with the same-sample bound
  counted from t0. The heal, the overtake, the order trial and the delivery trial pass these heads. Each per-node
  entry records `head_before_t0`.

### S1: the reference check ignored its waits

- Defect: `trial_ref` dropped both wait results. Its verdict only compared heights 1..lca (equal by construction) and
  each head with its own W, so it read `pass` when the nodes never grew or never reached one totalWork.
- Tests: `S1 reference: mining never reached base + 15 ...`, `S1 reference: node c stays on a lighter tip ...`,
  `S1 reference: judged on the snapshot that met the one-totalWork wait ...`, `S1 criterion: a one-totalWork wait whose
  every read failed ...`. The first three run the real `trial_ref` on FakeNet.
- Fix: `trial_ref` keeps both wait records, judges W on the snapshot that met the one-totalWork wait, and records the
  snapshot heads. The verdict comes from `judge_criterion`, which the resume check now uses too. Unmet growth gives
  `unresolved-not-grown`. An unmet one-totalWork wait gives `fail-work`, or `insufficient-coverage` when the wait could
  not see. The verdict `fail` no longer exists.
- Intended change: a growth wait that could not see (every attempt failed, or coverage too low) now gives
  `insufficient-coverage` instead of `unresolved-not-grown`, in the resume check as well. Both are unresolved.

### S2: the summary left `fail` in no list

- Tests: `S2 summary: a verdict outside the shared table ('fail') is a problem ...`, `S2 summary and runner classify
  through one table ...`, `S2 summary: a failed reference (fail-work) is a concern check ...`.
- Fix: one table in the runner (`PROTOCOL`, `CONCERN`, `UNRESOLVED`), with every verdict a check, a trial or a per-node
  entry can carry, each in one class. `outcome_class()` returns `unknown` for anything else. The summary imports it.
  Each check row has a `class` column, and the totals have `checks_by_class`. An unknown verdict, in a check or a
  trial, is the problem `unknown_verdicts` and sets exit status 1. A self-test case reads the runner's source and
  checks that every verdict literal it can emit has a class.

### S3: the overtake target could move before SIGTERM

- Tests: `S3 overtake: a second block before SIGTERM ...`, `S3 overtake: a persisted head off the recorded tip's
  branch ...`, `S3 overtake: no second block ...`. They run the real `overtake` on FakeNet.
- Fix: after the miner stops, it restarts once with no mining and no peer, and its persisted head is read. That head
  must equal the recorded tip or descend from it, and must be on the chosen branch. Otherwise the result is
  `overtake-target-moved` (unresolved). Its W is recomputed from the committed targets. If W differs from the node's
  totalWork, the result is `fail-work`. The check records `new_tip`, `target`, `target_moved_past_recorded`,
  `target_descends_from_new_tip`, `target_on_chosen_branch`, `target_work_independent` and `target_W_ok`.
- Cost: one more restart of the miner per overtake (two more process events).

### S4: an ignored, uncommitted plan passed the commit check

- Tests: `S4 identity: an ignored copy of the plan is not tracked ...` (runs git in a throwaway repository), `S4
  check_plan: a formal plan or tool file that git does not track ...`, `S4 record: every trial record carries ...`.
- Fix: `git_files_state()` checks every identity file (runner, summary, plan, devnet.py, e2e_devnet.py) with
  `git ls-files --error-unmatch` and compares its SHA-256 with that of `git show HEAD:<path>`. `check_plan` refuses a
  formal plan when any file is untracked or differs, and names it. Each record carries `paths`, `tracked` and
  `head_equal`, and `head_equal_after` after the trial.
- Residual: a development plan outside the repository makes `tool_files_dirty` true in every development record. This
  is intended: development runs are not evidence.

### S5: not-delivered and no-block-produced without coverage

- Tests: `S5 resolution: one valid read at t0 then a total outage ...`, `S5 resolution: valid reads over only 10 s ...`,
  `S5 tie: a storage wait whose every read failed ...`, `S5 overtake: a growth wait whose every read failed ...`, `S5
  wait: an unmet wait with coverage below the minimum ...`.
- Fix: `not-delivered` needs coverage of at least 0.8 over [t0, t0 + 60 s] and no gap over 3 s. Otherwise the result is
  `insufficient-coverage`. Each wait record now carries failed and valid attempts, its coverage and its largest gap (at
  one expected read per 1 s). `wait_unresolved()` says when an unmet wait could not see: every attempt failed,
  coverage below 0.8, or a gap over 3 s. `judge_tie` (heal, order, delivery) and `judge_overtake` take the wait records
  and give `insufficient-coverage` in that case.
- Changed existing case: `resolution: never stored: not-delivered` had 10 s of reads. Under S5 that no longer shows
  non-delivery over 60 s. Its data now covers 61 s, and the new case above checks the 10 s input.
- Residual: waits poll every 0.2 s, so coverage is usually capped at 1.0. The 3 s gap rule is the one that decides.

### S6: counter segments carried the stop phase

- Tests: `S6 segment: labelled with the phase its process started in ...`, `S6 summary: reorgs of a process started in
  bootstrap are not counted after bootstrap`, `S6 grow_sides: a --stop-at miner that exits by itself ...`.
- Fix: each segment has `start_phase`, `start_t` and `stop_phase`, and no longer has `phase`. The summary filters on the
  start phase; older records fall back to `phase`. A --stop-at miner that exits by itself gets the same "exited,
  counters not readable" segment and an `exited` event (`Net.reap`). Trial rows count unreadable segments.
- Residual: a process's counters are attributed to the phase it started in. In an order trial, observer d starts
  isolated while the phase label is still bootstrap and runs through the split with no peer, so its (zero) reorgs
  there count as bootstrap.

### S7: per-node accounting

- Tests: `S7 resolution: every node entry carries its reads ...`, `S7 resolution: a node already on the heavier tip
  ...`, `S7 wait: per-node attempts ...` (runs the real `wait` on FakeNet).
- Fix: every per-node resolution entry has `reads` (node_coverage from t0 to its last sample: attempts, valid, failed,
  error kinds, first and last valid read, largest gap). A node on the heavier tip at its first valid read is
  `already-on-heavier`, with `on_s` and no latency or bound, unless its head just before t0 was another head (N2). The
  aggregate counts it as converged. Each wait record has `per_node` reads made by the wait's predicate. The summary
  exports the per-node verdict and reads.
- Correction in the fix commit: the failing commit's S7 case expected the last valid read at 19.9 s. Read 199 is one of
  the synthetic failed reads, so the right value is 19.8 s. The case was corrected in `06698d74`.
- Residual: `per_node` counts only reads made by the waiting thread. The background sampler of delivery trials is not
  in it (it is in `rpc_accounting`).

### S8: process restarts as events

- Tests: `S8 events: every process start and stop is its own event ...`, `S8 summary: events-<batch>.csv ...`.
- Fix: every process start, stop and exit is its own event with the id `<trial>@<k>`, node, pid and phase. A stop of
  several nodes is now one event per node. The summary writes `events-<batch>.csv` from the same records, adds
  `process_starts`, `process_stops` and `process_exits` to each trial row, and reports a duplicated event id as a
  problem.
- Residual: layout, wait and base events have no id; only process events do.

### S9: the pinned plan's text did not match the code

- Test: `S9 plan: outcome_rules lists every verdict with its class ...` (reads the committed PLAN.json).
- Fix: `outcomes` in the plan is the runner's table. `outcome_rules` names every verdict with its class and meaning.
  `timing` says the same-sample bound is the time since that node's previous valid read, or since t0. New entries:
  `classes`, `accounting`, and in `method_notes`, `overtake_target` and `version`. The trial lists, seeds, order,
  bounds, observation rule and node binary are unchanged (checked field by field against `d769e5b5`).

## Development batch on v4

Plan `PLAN-dev.json` (`formal: false`, batch `dev`, 8 trials: ref-d0-s1 plus the 7 earlier development trials),
harness `8542f023`, the same node binary, study ports 9640-9643, 31400-31403 and 31500-31515. The batch took 1085 s
of trial time (18 min). Two earlier v4 development runs were stopped and are kept apart, not evidence: the first after
20 s, to add ref-d0-s1 to the development plan; the second after 2 trials, for N2.

Summary (`convergence_study_summary.py ... --batch dev`): exit status 0, no problem of any kind, 8 trials, 30 check
events, 362 process events (181 starts, 167 stops, 14 exits by --stop-at), every process event with an id. No
tool-error, no RPC failure (0 failed reads in `rpc_accounting`), no unmet wait and no wait with errors. The summary
regenerated from the shareable copy is byte-identical (summary JSON and the three CSV files).

| Check type | Events | Verdicts |
|---|---:|---|
| reference | 1 | pass 1 |
| tie-window | 3 | tie-held 3 |
| resolution | 3 | converged 3 |
| overtake | 1 | converged 1 |
| order | 2 | tie-held 2 |
| delivery | 6 | tie-held 6 |
| live-disconnect | 4 | same-head 4 |
| restart | 3 | same-head 3 |
| resume | 7 | pass 7 |

All 30 events are in the protocol class. Concern: 0. Unresolved: 0. Splits: 4 ties, 3 near-equal (diff).

New fields, as recorded:

- Reference (ref-d0-s1): growth wait met after 112 attempts (0 failed, largest gap 0.216 s); one-totalWork wait met at
  its first attempt on one snapshot. All three heads are at height 27 with one totalWork, but on two blocks (a and
  b on one, c on another): an equal-work tie at the top, left when the miners stop together. The nodes agree on
  1..26 (`shared` 26). The check's rule asks for one totalWork and agreement up to the shared height, so this is a
  pass; the tie at the top is recorded in `heads`.
- Overtake (tie-d1-s1): miner b. The persisted head equals the recorded tip (`target_moved_past_recorded` 0),
  `target_W_ok` true, 43239 more work than the old tips. b is already-on-heavier. a and c did not hold the block
  before t0; each was stored and on it at its first read, with bounds of 0.411 s and 0.419 s from t0 (N2).
- Resolutions (heals of diff-d1-s5-delay, resume-d2-s1, tie-d5-s10-deep): the heavier side's nodes are
  already-on-heavier; each lighter-side node was stored and on the heavier tip in one read, with bounds of 0.105 s to
  0.109 s since its previous valid read. Every per-node entry carries its reads (0 failed, largest gap 0.004 s to
  0.115 s).
- Counter segments carry start and stop phases. Each split trial has 2 "exited, counters not readable" segments, one
  per --stop-at miner.

These are development runs. They show that the harness runs end to end on the real binary; they are not study
results.

## Reproduce

    cd prototypes/pocold/scripts
    python3 -B convergence_study.py --self-test
    POCOLD=<pocold from main d4dd6e53> python3 -B -u convergence_study.py OUT --plan PLAN-dev.json --batch dev
    python3 -B convergence_study_summary.py OUT/results.jsonl --plan PLAN-dev.json --batch dev --out SUM --share SUM/share/results.json

The formal plan is `PLAN.json` in this folder. The plan generator and the development plan (`formal: false`) are
kept outside the repository; the development plan is not evidence.

## v4, the verifier's four residuals (fixed before v4 was pinned)

The independent verifier of the v4 fixes found four minor residuals. Each got a failing case in `e2f7caba` (80 of 84 cases
passed), then a fix. No formal trial ran on any v4 commit before these fixes.

| Id | Residual | Fix |
|---|---|---|
| R4a | A head read before t0 that failed counted as "not on another head", so a node on the heavier tip at its first read was marked already-on-heavier: no latency bound, and the eligibility check skipped. | already-on-heavier needs a head read on the heavier tip at or before t0. A failed read (None) is judged as a switch after t0, with its same-sample bound counted from t0. |
| R4b | `stop()` logged a `stop` event for a process that had already exited, so exits were undercounted and stops overcounted on error paths. | That process now gets an `exited` event with the return code it exited with. |
| R4c | W was recomputed by height on the live chain, not on the snapshot's head. A head that moved to an equal-work chain in between would give a false fail-work. | `pywork(..., expect=hash)` checks the canonical block at the snapshot height before and after the computation. A mismatch gives `head-moved`, a new unresolved verdict, after the disagreement check. The reference and resume records carry `moved`. |
| R4d | The reference check passed an equal-work tie at the top without showing it (seen in the dev run: c on another block at height 27, same work). | The check records `one_head`. The verdict rule (#143's criterion) is unchanged: this is shown, not judged. Whether it should be judged is left to the owner. |

The plan generator now lives in the repository (`make_plan.py` in this directory; it writes `PLAN.json` here and, with a
second argument, a development plan elsewhere), so the plan can be rebuilt from the repository alone.
