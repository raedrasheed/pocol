"""Writes PLAN.json (this directory) for the issue-141 round-2 study from the runner's own tables, and a development
plan (not evidence) to the path given as the second argument. Usage, from the repository root or anywhere:
    python3 -B development/reports/evidence-2027-01-02-issue-141-study-r2/make_plan.py <node binary sha256> [dev plan path]"""
import json, os, sys
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "..", "..", "prototypes", "pocold", "scripts"))
import convergence_study as C
def T(kind, depth, seed, tag="", **opt):
    i = f"{kind}-d{depth}-s{seed}" + (f"-{tag}" if tag else "")
    return {"id": i, "kind": kind, "depth": depth, "seed": seed, **({"options": opt} if opt else {})}
main43 = []
for kind, depths, seeds in [("ref", [0], [1, 2]), ("tie", [1, 2, 5], [1, 2, 3]), ("diff", [1, 2], [1, 2]), ("order", [1, 2], [1, 2]),
                            ("skew", [2], [1, 2]), ("resume", [2], [1, 2]), ("skew", [1], [3, 4, 5, 6]), ("order", [1], [3, 4, 5, 6]),
                            ("tie", [2, 5], [4, 5, 6, 7, 8, 9])]:
    for d in depths:
        for s in seeds: main43.append(T(kind, d, s))
assert len(main43) == 43 and len({t["id"] for t in main43}) == 43
ext = []
ext += [T("deliver", 2, s, orders=C.DELIVERY_ORDERS) for s in range(1, 7)]                       # X1 controlled delivery order
ext += [T("tie", 2, s, "swap", swap=True) for s in range(1, 5)] + [T("diff", 1, s, "swap", swap=True) for s in range(1, 5)]  # X2 role swap
ext += [T("diff", 1, s, "delay", delay_s=1.0) for s in range(5, 9)]                               # X3 slow links on the heavier side
ext += [T("skew", 1, s, "reverse", reverse=True, skew_s=0.5) for s in range(3, 7)]                # X4 clock skew the other way
ext += [T("order", 1, 2, f"rep{k}") for k in (1, 2)] + [T("order", 1, 2, f"swapfirst{k}", swap_first=True) for k in (1, 2)]  # X5 order-d1-s2
ext += [T("tie", 1, s, "deep", lite=True) for s in range(10, 14)] + [T("tie", 2, s, "deep", lite=True) for s in range(10, 22)] + [T("tie", 5, s, "deep", lite=True) for s in range(10, 22)]  # X6 tie budget
assert len({t["id"] for t in ext}) == len(ext)
V = C.OUTCOMES
common = {"bounds_s": C.BOUNDS, "observation": C.OBS, "outcomes": C.OUTCOMES, "delivery_orders": C.DELIVERY_ORDERS, "net_args": C.NET_ARGS}
plan = {
 "study": "Issue #141 / NPR-04 convergence study, round 2 (owner assignment 2027-01-02, section 3)",
 "formal": True,
 "registration": "Committed and pushed to claude/issue-141-convergence-study together with the tested harness BEFORE any formal run. Every formal record carries the harness commit, the SHA-256 of the runner, the summary tool, this plan, devnet.py, e2e_devnet.py (the test peer) and the node binary, and for each of those five files its path, whether git tracks it and whether it equals HEAD's blob. The runner refuses a formal plan when any of those files is not tracked by git (git ls-files --error-unmatch) or differs from HEAD's blob (SHA-256 of git show HEAD:path), and stops when a hash changes during the run.",
 "node_binary": {"source": "main d4dd6e53543a988732deafd141b5f24baf2d9a5f (unmodified)", "build": "cargo +1.99.1 build --locked --release --bins (prototypes/pocold)", "sha256": sys.argv[1]},
 **common,
 "outcome_rules": {
   "classes": "every verdict a check, a trial or a per-node resolution entry can carry is in exactly one class of `outcomes` (the runner's one table; the summary classifies through it and reports any other verdict as a problem with a non-zero exit status)",
   "protocol": "consistent with the specified behaviour: " + ", ".join(V["protocol"]) + ". converged: every node on the heavier tip within the convergence bound from its own first storage evidence, then a stable window whose first and last heads are that tip. tie-held: equal work, both tips stored everywhere, stable window. pass: reference and resume checks, #143's criterion met (growth, agreement on 1..H, one totalWork on the snapshot that met the wait, every head equal to W computed here). same-head: restart and live disconnection, no head moved. already-on-heavier: per-node resolution entry only, the node was on the heavier tip at its first valid read and is not known to have been on another head at t0 (its head is read just before t0; no switch seen, so no latency and no bound)",
   "concern": "would be evidence of a protocol problem: " + ", ".join(V["concern"]) + ". oscillation: a head change in a stability window after convergence or during a tie window, or a window that does not start and end on the heavier tip. lighter-kept-confirmed: an eligible heavier tip stored at a node, which stays on another head for the whole convergence bound with sufficient coverage. head-changed: a head moved across a restart or a live disconnection. fail-disagreement / fail-work: reference, resume (and, for fail-work, overtake) checks with valid reads where #143's criterion is not met, or a head's totalWork differs from W computed here",
   "unresolved": ", ".join(V["unresolved"]) + ": reported, never counted as a protocol success or failure. no-block-produced: the overtake miner did not grow. overtake-not-heavier: the new tip is not on the chosen branch or not heavier. overtake-target-moved: the head the overtake miner persisted is neither the recorded tip nor a descendant of it on the chosen branch. not-delivered: a tip not stored within the delivery bound, with sufficient coverage over the whole bound. eligibility-unproven: stored but not shown heavier than the lighter tip. insufficient-coverage: too few valid reads (a window, a resolution, or an unmet wait whose every attempt failed or whose coverage was below min_coverage or gap above max_gap_s). tool-error: the harness raised, or nodes reported different work for one block. inconclusive: none of the above applies. no-split: the partition produced one tip. not-connected-before, disconnect-not-observed, reconnect-not-observed, process-restarted: a live disconnection's precondition or step was not seen. unresolved-not-grown: mining did not reach the height a reference or resume check needs. head-moved: a snapshot head was no longer the node's canonical block at its height when W was computed, so W was not judged on the snapshot's chain",
   "coverage": "a window is judged only if, per node, at least min_coverage of the expected samples (one per step_s) are valid and no gap exceeds max_gap_s",
   "eligibility": "the node returns the heavier tip from eth_getBlockByHash (chain-held, validated) with totalDifficulty above the lighter tip's total work",
   "timing": "per node: first storage evidence and first observation on the heavier tip; when both are first seen in one sample no latency is measured, and the report gives latency_bound_s = the time since that node's previous valid read (or since t0 when there was none), which after an RPC gap can be much longer than the sampling step. A node on the heavier tip at its first valid read is already-on-heavier, with no latency and no bound, only when its head read just before t0 was the heavier tip; when that read showed another head, or failed, the node is judged as switching after t0, and its same-sample bound counts from t0",
   "accounting": "every resolution entry carries the node's reads (attempts, valid, failed, error kinds, first and last valid read, largest gap); every wait record carries its attempts, failed and valid attempts, error kinds, coverage, largest gap and per-node reads; every process start, stop and exit is its own event <trial>@<k>; reorg-counter segments are labelled with the phase their process started in"},
 "method_notes": {"heal": "every split heals with the processes running: the nodes start peered through cut relays (apart), then every relay is restored at t0; the time to delivery includes the nodes' own redial backoff",
                  "live_disconnection": "two per split trial (tie, diff): every relay cut while the processes run, 10 s, restored, then a 30 s window",
                  "restart": "a restart of every process, then a 30 s window",
                  "overtake": "the chosen node mines isolated (no peer) until it grows, stops, and restarts without mining peered through relays (t0)",
                  "overtake_target": "the target is the head the miner persisted, read after a restart with no mining and no peer; it must be the tip read while mining or a descendant of it on the chosen branch, and its work is recomputed from the committed targets",
                  "version": "fourth frozen version (the commit that adds this text; its verifier's four residuals R4a-R4d were fixed before it was pinned, so no formal trial ran on an earlier v4 commit). v1 (e3149651) was stopped after an independent review found that a closed relay kept its port listening and that the tool-error path itself raised. v2 has no commit of its own: d769e5b5's commit title calls it v3, and its plan text called it the second frozen version; no formal record carries any other commit. v3 (d769e5b5) was stopped after 7 formal trials when an independent review found defects S1-S9 (the reference check ignored its waits; the summary left 'fail' unclassed; the overtake target could move before SIGTERM; an ignored, uncommitted plan passed the commit check; not-delivered without coverage; segment phases; per-node accounting; process events; this text), and N1 (a wait that was not met or had errors raised TypeError). Each earlier batch is kept apart and never pooled; the formal set reruns in full on this version"},
 "reference_one_head": "the reference check records one_head (whether the one-totalWork snapshot is a single block); an equal-work tie at the top still meets #143's criterion and is shown, not judged",
 "counting": "A split trial counts for the tie case only if the frozen sides carried equal totalWork (classify_split); otherwise under the split it produced. No trial is replaced by another when it does not produce the wanted split. Trials and check events are counted apart (every restart, live disconnection, resolution, tie window, overtake, order, delivery and resume check is its own event).",
 "order_expectations": "order trials record two expectations separately: the round-1 pre-registered one (the first imported child is kept) and the flag-aware rule (the first imported child is kept only when the fork children share signed flag and attempt; otherwise the choice is recorded, not predicted). Sending order is not import order; timely and importSeq are not exposed over RPC, so explanations based on them are inferences.",
 "stop_rules": ["a tool defect that needs a harness or rule change: stop, keep the batch as it is, commit a new version and rerun the whole formal set on it; results of different versions are never pooled",
                "a changed hash during the run stops it (the runner exits 2)",
                "environment failures (ports busy, node binary missing) stop before the first trial"],
 "batches": {"main43": main43, "extension": ext},
 "extension_budget": {"X1 controlled delivery order (heavier-first, lighter-first, tip-first both ways, shuffled, lighter first then the heavier delayed)": "deliver d2 seeds 1-6, 6 orders each on a fresh copy of the observer's base store",
                      "X2 role swap": "tie d2 seeds 1-4 and diff d1 seeds 1-4 with swapped roles",
                      "X3 delivery delay": "diff d1 seeds 5-8, every relayed link between the sides holds the data coming from the heavier side 1.0 s (that direction only, each chunk by its own time)",
                      "X4 clock skew the other way": "skew d1 seeds 3-6 with signs reversed (lone -0.5 s, pair +0.5 s, 0)",
                      "X5 order-d1-s2": "order d1 seed 2 twice as in round 1 and twice with the first side swapped",
                      "X6 equal-work ties at depth 1, 2, 5": "tie d1 seeds 10-13, d2 seeds 10-21, d5 seeds 10-21, lite (a trial that produced no tie runs only the heal and the resume check; a tie runs every step); a depth not reached is reported with the attempts, the depths and the work differences, as a coverage gap",
                      "not available": "tip-before-ancestors and out-of-order delivery are run through the observer and the test peer of e2e_devnet.py (X1); the devnet has no tool to reorder blocks inside a node-to-node session"},
 "round1_for_comparison": {"ties": 14, "near_equal": 27, "overtakes": 8, "note": "counts to compare, not to reproduce"},
 "recommendation_in_force": "keep the protocol unchanged; this study decides nothing for the owner"}
json.dump(plan, open(os.path.join(HERE, "PLAN.json"), "w"), indent=1)
dev = dict(plan, formal=False, study=plan["study"] + " — development runs, not evidence",
           batches={"dev": [T("ref", 0, 1), T("tie", 1, 1), T("diff", 1, 5, "delay", delay_s=1.0), T("order", 1, 2), T("order", 1, 1), T("deliver", 2, 1, orders=C.DELIVERY_ORDERS), T("resume", 2, 1), T("tie", 5, 10, "deep", lite=True)]})
if len(sys.argv) > 2: json.dump(dev, open(sys.argv[2], "w"), indent=1)
print(len(main43), len(ext))
