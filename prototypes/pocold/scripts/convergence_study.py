#!/usr/bin/env python3
"""Issue #141 / NPR-04 convergence study, round 2: equal or near-equal work, delivery order, clocks, restarts, live
disconnections and resumed mining on an isolated loopback devnet, with the UNMODIFIED pocold binary (test tooling
only; no node, rule or parameter change). P0 partition document §5 (NPR-04): "Document tie behavior and test
convergence once work differs; no oscillation or hidden permanent lock-in." Fork choice under test: consensus.md §9
(W first; equal W: key(child of the LCA) = (untimely, unsigned, importSeq, hash), local import order, D133),
chain.rs Chain::better / Chain::key.

    POCOLD=<pocold> convergence_study.py OUT_DIR --plan PLAN.json --batch NAME [--only ID[,ID...]]
    convergence_study.py --self-test

The plan fixes every trial (kind, depth, seed, options) and its order, the bounds, the observation rule and the
outcome classes; this script refuses to run a batch whose trial list, bounds or observation rule differ from the
ones compiled in below (so a plan edit cannot change what a run measures without a new committed version).
OUT_DIR receives results.jsonl (one record per trial, each holding its check events), and per trial a work directory
(node data, logs, keys: throwaway, never commit). Ports: RPC 9640+i, P2P 31400+i, relays 31500+ (i = a, b, c, d),
so it can run next to e2e_devnet.py (8540+, 30300+). All nodes run with --no-discovery.

Measurement rules (round 2, after the round-1 reviews):
- No RPC error is swallowed: every read is counted per node (attempts, valid and failed samples, error kinds), and
  every wait reports its attempts and errors. Durations use a monotonic clock.
- A window (observation, convergence) is judged only with enough samples: per node at least OBS["min_coverage"] of
  the expected samples and no gap over OBS["max_gap_s"]; otherwise it is "insufficient-coverage", never "stable".
- Outcomes are classed (OUTCOMES): protocol-relevant (converged, tie-held, oscillation, lighter-kept-confirmed) and
  unresolved (no-block-produced, not-delivered, eligibility-unproven, insufficient-coverage, tool-error,
  inconclusive). Unresolved outcomes are neither a protocol success nor a failure.
- The delivery bound (every node stores what the case needs) is separate from the convergence bound (each node on
  the heavier tip, counted from that node's own first storage evidence).
- Eligibility of the heavier tip at a node: the node returns it from eth_getBlockByHash (chain-held, so validated;
  rpc.rs view_by_hash) with a totalDifficulty above the lighter tip's totalDifficulty at that node.
- Reorg counters reset when a node restarts, so each node's counters are read before every stop (segments).
- Restarts and live disconnections are different steps: a live disconnection cuts the TCP relays the nodes peer
  through while every process keeps running; a restart stops and starts the processes.
- Every restart, live disconnection, resolution, observation, delivery and resume check is its own check event,
  with an id `<trial>#<k>`, inside the trial record."""
import hashlib, json, os, platform, random, shutil, signal, socket, subprocess, sys, threading, time

HERE = os.path.dirname(os.path.abspath(__file__)); sys.path.insert(0, HERE)
ROOT = os.path.dirname(HERE)
import devnet as dn

RPC0, P2P0, RELAY0 = 9640, 31400, 31500
L = ["a", "b", "c", "d"]; IDX = {l: i for i, l in enumerate(L)}; MINERS = ["a", "b", "c"]
NET_ARGS = ["--t-blk", "2", "--tau", "20", "--c", "8", "--d-att", "41", "--fb-wait", "3", "--work-bits", "15"]  # as e2e_devnet.py
FAKETIME_LIB = "/usr/lib/x86_64-linux-gnu/faketime/libfaketime.so.1"
BOUNDS = {  # seconds, fixed before any run (round 1's values, plus the round-2 steps)
    "bootstrap": 180, "sync": 60, "side_depth": 240, "side_agree": 30, "deliver": 60, "observe": 30,
    "converge": 60, "grown": 240, "agree_to_H": 120, "one_work": 60, "extra_block": 90,
    "post_observe": 30, "cut": 10, "disconnect": 15, "reconnect_live": 90, "after_cycle": 30, "heal_isolated": 30,
}
OBS = {"step_s": 1.0, "resolution_step_s": 0.1, "min_coverage": 0.8, "max_gap_s": 3.0}
# The one verdict table: every verdict a check, a trial or a per-node resolution entry can carry, in exactly one
# class. The summary classifies through outcome_class() (it imports this module); a verdict outside the table is
# "unknown", which the summary reports as a problem.
PROTOCOL = {"converged", "tie-held",                     # consistent with the specified behaviour
            "pass",                                      # reference / resume: #143's criterion met
            "same-head",                                 # restart / live disconnection: no head moved
            "already-on-heavier"}                        # per-node resolution entry only: on the heavier tip at its first read
CONCERN = {"oscillation", "lighter-kept-confirmed",      # would be evidence of a protocol problem
           "head-changed",                               # restart / live disconnection: a head moved
           "fail-disagreement", "fail-work"}             # reference / resume / overtake: valid reads, criterion not met
UNRESOLVED = {"no-block-produced", "overtake-not-heavier", "overtake-target-moved", "not-delivered", "eligibility-unproven",
              "insufficient-coverage", "tool-error", "inconclusive", "no-split", "not-connected-before",
              "unresolved-not-grown", "disconnect-not-observed", "reconnect-not-observed", "process-restarted",
              "head-moved"}                                # reference / resume: a head moved between the snapshot and the W check
assert not (PROTOCOL & CONCERN or PROTOCOL & UNRESOLVED or CONCERN & UNRESOLVED)
OUTCOMES = {"protocol": sorted(PROTOCOL), "concern": sorted(CONCERN), "unresolved": sorted(UNRESOLVED)}
DELIVERY_ORDERS = ["heavier-first", "lighter-first", "heavier-tip-first", "lighter-tip-first", "interleaved-shuffled",
                   "lighter-first-heavier-delayed"]

def mono(): return time.monotonic()

# ---------------------------------------------------------------------------------------------------------------
# Pure helpers and verdicts (exercised by --self-test with synthetic data)
def classify_split(side_tips):
    """side_tips: {side: {"hash","number","work"}} for two frozen, partitioned sides. Returns the case: "tie" when
    the two tips carry equal total work (and differ), "diff" when they differ in work, "same" when they are one block."""
    (sa, ta), (sb, tb) = sorted(side_tips.items())
    if ta["hash"] == tb["hash"]: return {"case": "same"}
    if ta["work"] == tb["work"]: return {"case": "tie", "work": ta["work"]}
    heavy = sa if ta["work"] > tb["work"] else sb
    return {"case": "diff", "heavier": heavy, "delta": abs(ta["work"] - tb["work"])}

def changes(samples):
    """Head changes per node over a series of {node: hash} samples (oscillation count)."""
    out = {}
    for s0, s1 in zip(samples, samples[1:]):
        for k in s1:
            if k in s0 and s0[k] != s1[k]: out[k] = out.get(k, 0) + 1
    return out

def first_disagreement(n_max, triple_at, nodes):
    for k in range(1, n_max + 1):
        ts = [triple_at(i, k) for i in nodes]
        if ts[0] is None or len(set(ts)) != 1: return k
    return None

def err_kind(e):
    """A sanitized error kind: the exception class and, for a JSON-RPC error, its code (no message, no path)."""
    if isinstance(e, RuntimeError) and e.args and isinstance(e.args[0], dict): return f"rpc-error:{e.args[0].get('code')}"
    return type(e).__name__

def node_coverage(samples, node, t_start, t_end, step):
    """Samples are {"t", "node", "ok", ...}. For one node over [t_start, t_end]: attempts, valid, failed, error
    kinds, the share of the expected samples that were valid and the largest gap with no valid sample (the window's
    edges count as gap ends)."""
    mine = [s for s in samples if s["node"] == node and t_start <= s["t"] <= t_end]
    good = sorted(s["t"] for s in mine if s["ok"])
    expected = max(1, int(round((t_end - t_start) / step)))
    edges = [t_start] + good + [t_end]
    gap = max(b - a for a, b in zip(edges, edges[1:])) if edges else t_end - t_start
    errs = {}
    for s in mine:
        if not s["ok"]: errs[s.get("err", "?")] = errs.get(s.get("err", "?"), 0) + 1
    return {"attempts": len(mine), "valid": len(good), "failed": len(mine) - len(good), "errors": errs,
            "coverage": round(min(1.0, len(good) / expected), 3), "max_gap_s": round(gap, 3),
            "first_valid_s": good[0] if good else None, "last_valid_s": good[-1] if good else None}

def judge_window(samples, nodes, t_start, t_end, step=None, obs=OBS):
    """A stability window: "changed" if any node's valid head series changes (a return to a head it had left is
    flagged) or its reorg counter moves between its first and last valid sample (a switch and back between two
    samples), "insufficient-coverage" if any node lacks valid samples, else "stable". Per node: the first and last
    head, so a caller can require them to be a given tip."""
    step = step or obs["step_s"]; per = {}; verdict = "stable"
    for l in nodes:
        cov = node_coverage(samples, l, t_start, t_end, step)
        mine = [s for s in sorted(samples, key=lambda s: s["t"]) if s["node"] == l and s["ok"] and t_start <= s["t"] <= t_end]
        heads = [s["head"] for s in mine]
        ch = sum(1 for x, y in zip(heads, heads[1:]) if x != y)
        left, back = set(), False
        for x, y in zip(heads, heads[1:]):
            if x != y:
                if y in left: back = True
                left.add(x)
        ro = [s["reorgs"] for s in mine if s.get("reorgs") is not None]
        cov.update({"changes": ch, "returned_to_left_head": back, "first_head": heads[0] if heads else None,
                    "last_head": heads[-1] if heads else None, "reorg_delta": (ro[-1] - ro[0]) if ro else None})
        per[l] = cov
    if any(p["changes"] or (p["reorg_delta"] or 0) > 0 for p in per.values()): verdict = "changed"
    elif any(p["coverage"] < obs["min_coverage"] or p["max_gap_s"] > obs["max_gap_s"] for p in per.values()): verdict = "insufficient-coverage"
    return {"verdict": verdict, "nodes": per, "window_s": round(t_end - t_start, 3), "step_s": step}


def judge_resolution(samples, nodes, heavy, light_works, t0, bounds=BOUNDS, obs=OBS, before=None):
    """Samples {"t", "node", "ok", "head", "stored", "stored_td"} taken from t0 (the moment the heavier branch could
    start to arrive). light_works: {node: the lighter tip's total work}. Per node, always: `reads` (node_coverage from
    t0 to the node's last sample: attempts, valid, failed, error kinds, first and last valid read, largest gap), and a
    verdict: insufficient-coverage (no valid sample within the delivery bound), already-on-heavier (on the heavier tip
    at its first valid read, and read on the heavier tip at or before t0: no switch was seen, so no latency or
    bound is given; before = {node: its head read at or before t0}; a node read on another head then, or whose read
    then failed (None), is judged as below, its switch bounded from t0), not-delivered (heavier tip not
    stored within the delivery bound, with sufficient coverage over [t0, t0 + deliver]; without it,
    insufficient-coverage), eligibility-unproven (stored, but not shown to carry more work than the lighter tip), converged (on the heavier
    tip within the convergence bound counted from its own first storage evidence; `latency_s` when the switch was seen
    after the storage sample, else `same_sample` with `latency_bound_s` = the time since that node's previous valid
    sample, or since t0 when there was none), lighter-kept-confirmed (eligible heavier tip stored, and at every valid
    sample up to the bound still on another head, with sufficient coverage), insufficient-coverage, or inconclusive.
    The overall verdict: any lighter-kept-confirmed wins, then all converged or already-on-heavier (converged), else
    the first unresolved class."""
    enough = lambda cv: cv["coverage"] >= obs["min_coverage"] and cv["max_gap_s"] <= obs["max_gap_s"]
    per = {}
    for l in nodes:
        mine = sorted((s for s in samples if s["node"] == l), key=lambda s: s["t"])
        good = [s for s in mine if s["ok"]]
        r = {"valid": len(good), "failed": len(mine) - len(good),
             "reads": node_coverage(samples, l, t0, max([t0] + [s["t"] for s in mine]), obs["step_s"])}
        if not any(s["t"] - t0 <= bounds["deliver"] for s in good): r["verdict"] = "insufficient-coverage"; per[l] = r; continue
        hb = (before or {}).get(l)
        if before is not None: r["head_before_t0"] = hb
        if good[0]["head"] == heavy and (hb == heavy if before is not None else True):
            r["verdict"] = "already-on-heavier"; r["on_s"] = round(good[0]["t"] - t0, 3); per[l] = r; continue
        st = next((s for s in good if s["stored"]), None)
        if st is None or st["t"] - t0 > bounds["deliver"]:
            cv = node_coverage(samples, l, t0, t0 + bounds["deliver"], obs["step_s"]); r["delivery_coverage"] = cv
            r["verdict"] = "not-delivered" if enough(cv) else "insufficient-coverage"; per[l] = r; continue
        r["stored_s"] = round(st["t"] - t0, 3)
        prev = [s["t"] for s in good if s["t"] < st["t"]]
        r["previous_valid_s"] = round(prev[-1] - t0, 3) if prev else None
        lw = light_works.get(l)
        if st.get("stored_td") is None or lw is None or not st["stored_td"] > lw:
            r["verdict"] = "eligibility-unproven"; per[l] = r; continue
        on = next((s for s in good if s["head"] == heavy and s["t"] >= st["t"]), None)
        if on is not None and on["t"] - st["t"] <= bounds["converge"]:
            r["verdict"] = "converged"; r["on_s"] = round(on["t"] - t0, 3)
            if on["t"] <= st["t"]:
                r["same_sample"] = True; r["latency_bound_s"] = round(st["t"] - (prev[-1] if prev else t0), 3)
            else: r["latency_s"] = round(on["t"] - st["t"], 3)
        else:
            cov = node_coverage(samples, l, st["t"], st["t"] + bounds["converge"], obs["step_s"])
            kept = all(s["head"] != heavy for s in good if st["t"] <= s["t"] <= st["t"] + bounds["converge"])
            if kept and enough(cov):
                r["verdict"] = "lighter-kept-confirmed"; r["coverage"] = cov
            elif kept: r["verdict"] = "insufficient-coverage"; r["coverage"] = cov
            else: r["verdict"] = "inconclusive"
        per[l] = r
    vs = [p["verdict"] for p in per.values()]
    if "lighter-kept-confirmed" in vs: v = "lighter-kept-confirmed"
    elif vs and all(x in ("converged", "already-on-heavier") for x in vs): v = "converged"
    else: v = next((x for x in ["insufficient-coverage", "not-delivered", "eligibility-unproven", "inconclusive"] if x in vs), "inconclusive")
    return {"verdict": v, "nodes": per}


def judge_tie(stored_both, window, stored_waits=None, obs=OBS):
    """A reconnected equal-work split: tie-held only if every node stored both tips and the window is stable.
    stored_waits: the storage wait record(s); when storage was not shown and a wait could not see (wait_unresolved),
    the outcome is insufficient-coverage, not not-delivered."""
    if not stored_both:
        ws = stored_waits if isinstance(stored_waits, list) else [stored_waits]
        return "insufficient-coverage" if any(wait_unresolved(w, obs) for w in ws) else "not-delivered"
    return {"stable": "tie-held", "changed": "oscillation"}.get(window["verdict"], "insufficient-coverage")

def judge_overtake(grew, branch_ok, new_work, old_max_work, resolution, grow_wait=None, target_moved=False, work_ok=True, obs=OBS):
    """grew: the growth wait was met (grow_wait: its record; unmet and unable to see is insufficient-coverage, not
    no-block-produced); target_moved: the head the miner persisted is not the recorded tip or a descendant of it on the
    chosen branch (overtake-target-moved); work_ok: the target's totalWork equals W computed here (else fail-work);
    then the branch and new_work > old_max_work (else overtake-not-heavier); then the resolution's verdict."""
    if not grew: return "insufficient-coverage" if wait_unresolved(grow_wait, obs) else "no-block-produced"
    if target_moved: return "overtake-target-moved"
    if work_ok is False: return "fail-work"
    if not branch_ok or new_work is None or old_max_work is None or new_work <= old_max_work: return "overtake-not-heavier"
    return resolution["verdict"]

def after_window(resolution_verdict, window, heavy=None):
    """A resolution followed by its stability window: a change after convergence, or a node whose first or last head
    in the window is not the heavier tip (it went back before the window), is oscillation; a window without enough
    samples leaves the outcome unresolved."""
    if resolution_verdict != "converged": return resolution_verdict
    if window["verdict"] == "changed": return "oscillation"
    if heavy is not None and any(p["first_head"] not in (None, heavy) or p["last_head"] not in (None, heavy) for p in window["nodes"].values()):
        return "oscillation"
    return "converged" if window["verdict"] == "stable" else "insufficient-coverage"


def outcome_class(v):
    """The class of a verdict from the one table; "unknown" for anything outside it (never silently unresolved)."""
    return "protocol" if v in PROTOCOL else "concern" if v in CONCERN else "unresolved" if v in UNRESOLVED else "unknown"

def wait_unresolved(w, obs=OBS):
    """An unmet wait that cannot tell "not there" from "not seen": every attempt raised, or (when the wait recorded
    them) the valid attempts covered less than min_coverage of the wait at one per step_s, or left a gap over
    max_gap_s. A met wait is never unresolved."""
    if w is None or w.get("met"): return False
    failed = w.get("failed_attempts", sum((w.get("errors") or {}).values()))
    if w.get("attempts") and failed >= w["attempts"]: return True
    return (w.get("coverage") is not None and w["coverage"] < obs["min_coverage"]) or (w.get("max_gap_s") is not None and w["max_gap_s"] > obs["max_gap_s"])

def judge_criterion(waits, agree_ok, equal, w_ok, obs=OBS, moved=False):
    """#143's criterion (reference and resume checks): waits = {"grown", ["agree"], "one_work"} as wait records.
    Growth not reached: unresolved-not-grown (insufficient-coverage when that wait could not see); any other wait
    unresolved by coverage: insufficient-coverage; disagreement on 1..H: fail-disagreement; no one totalWork on one
    snapshot, or a head whose totalWork differs from W computed here: fail-work; else pass. moved: a snapshot head was
    no longer the node's canonical block at its height when W was computed (head-moved, unresolved: W was not judged
    on the snapshot's chain); it is checked after the disagreement, which does not depend on it."""
    g = waits.get("grown")
    if g is not None and not g["met"]: return "insufficient-coverage" if wait_unresolved(g, obs) else "unresolved-not-grown"
    if any(wait_unresolved(w, obs) for w in waits.values()): return "insufficient-coverage"
    if not agree_ok: return "fail-disagreement"
    if moved: return "head-moved"
    if not (equal and w_ok): return "fail-work"
    return "pass"

def self_test():
    c = {}
    t = lambda h, n, w: {"hash": h, "number": n, "work": w}
    c["equal work, different tips: tie"] = classify_split({"A": t("0x1", 10, 100), "B": t("0x2", 10, 100)})["case"] == "tie"
    c["equal work at different heights: still a tie (work, not height)"] = classify_split({"A": t("0x1", 10, 100), "B": t("0x2", 11, 100)})["case"] == "tie"
    r = classify_split({"A": t("0x1", 12, 100), "B": t("0x2", 11, 101)})
    c["the higher but lighter side is not the heavier one"] = r["case"] == "diff" and r["heavier"] == "B" and r["delta"] == 1
    c["one tip: no split"] = classify_split({"A": t("0x1", 10, 100), "B": t("0x1", 10, 100)})["case"] == "same"
    c["a head flip and back counts two changes"] = changes([{"a": "x"}, {"a": "y"}, {"a": "x"}]) == {"a": 2}
    c["a stable head counts none"] = changes([{"a": "x", "b": "y"}] * 3) == {}
    tri = lambda i, k: (f"h{k}", "s", "r") if (i != 2 or k < 5) else (f"h{k}'", "s", "r")
    c["first disagreement found at the split height"] = first_disagreement(9, tri, [0, 1, 2]) == 5
    c["no disagreement when every node agrees"] = first_disagreement(9, lambda i, k: (f"h{k}", "s", "r"), [0, 1, 2]) is None
    # windows: synthetic samples, one per second over 30 s
    W = lambda node, heads, ok=None: [{"t": float(i), "node": node, "ok": (ok[i] if ok else True), "head": h, "err": "URLError"} for i, h in enumerate(heads)]
    stable = W("a", ["x"] * 31) + W("b", ["y"] * 31)
    c["window: every node sampled, no change: stable"] = judge_window(stable, ["a", "b"], 0, 30)["verdict"] == "stable"
    c["window: no samples at all is never stable"] = judge_window([], ["a"], 0, 30)["verdict"] == "insufficient-coverage"
    part = W("a", ["x"] * 31, ok=[i % 5 != 0 for i in range(31)])
    c["window: a partial RPC outage (4 of 5 valid, gaps of 2 s) is still judged"] = judge_window(part, ["a"], 0, 30)["verdict"] == "stable"
    total = W("a", ["x"] * 31, ok=[i < 3 for i in range(31)])
    j = judge_window(total, ["a"], 0, 30)
    c["window: a total RPC outage after 3 s is insufficient coverage, with the failures and their kind counted"] = (
        j["verdict"] == "insufficient-coverage" and j["nodes"]["a"]["failed"] == 28 and j["nodes"]["a"]["errors"] == {"URLError": 28})
    flip = W("a", ["x"] * 10 + ["y"] * 10 + ["x"] * 11)
    jf = judge_window(flip, ["a"], 0, 30)
    c["window: a change and a return to a left head are seen"] = jf["verdict"] == "changed" and jf["nodes"]["a"]["returned_to_left_head"]
    # resolutions: 0.1 s samples
    def R(node, rows):  # rows: (t, ok, head, stored, stored_td)
        return [{"t": t0, "node": node, "ok": ok, "head": h, "stored": s, "stored_td": td, "err": "TimeoutError"} for t0, ok, h, s, td in rows]
    conv = R("a", [(0.1 * i, True, "L" if i < 12 else "H", i >= 10, 20 if i >= 10 else None) for i in range(200)])
    jr = judge_resolution(conv, ["a"], "H", {"a": 10}, 0.0)
    c["resolution: stored at 1.0 s, on the heavier tip at 1.2 s: converged, latency 0.2 s"] = (
        jr["verdict"] == "converged" and abs(jr["nodes"]["a"]["latency_s"] - 0.2) < 1e-6)
    same = R("a", [(0.1 * i, True, "L" if i < 10 else "H", i >= 10, 20 if i >= 10 else None) for i in range(50)])
    js = judge_resolution(same, ["a"], "H", {"a": 10}, 0.0)
    c["resolution: storage and the switch in one sample are reported as a bound, not a latency"] = (
        js["verdict"] == "converged" and js["nodes"]["a"].get("same_sample") and "latency_s" not in js["nodes"]["a"])
    late = R("a", [(0.1 * i, True, "L", i >= 700, 20 if i >= 700 else None) for i in range(800)])
    c["resolution: heavier tip stored only after the delivery bound: not-delivered, not a failure"] = judge_resolution(late, ["a"], "H", {"a": 10}, 0.0)["verdict"] == "not-delivered"
    never = R("a", [(0.1 * i, True, "L", False, None) for i in range(610)])  # 61 s: the whole delivery bound (S5; was 10 s)
    c["resolution: never stored: not-delivered"] = judge_resolution(never, ["a"], "H", {"a": 10}, 0.0)["verdict"] == "not-delivered"
    kept = R("a", [(0.1 * i, True, "L", i >= 10, 20 if i >= 10 else None) for i in range(700)])
    c["resolution: eligible heavier tip stored, still on the lighter one for the whole bound: lighter-kept-confirmed"] = (
        judge_resolution(kept, ["a"], "H", {"a": 10}, 0.0)["verdict"] == "lighter-kept-confirmed")
    blind = R("a", [(0.1 * i, i < 20, "L", i >= 10, 20 if i >= 10 else None) for i in range(700)])
    c["resolution: still on the lighter tip but the RPC failed after 2 s: insufficient coverage, not a failure"] = (
        judge_resolution(blind, ["a"], "H", {"a": 10}, 0.0)["verdict"] == "insufficient-coverage")
    nodata = R("a", [(0.1 * i, False, None, None, None) for i in range(100)])
    c["resolution: every read failed: insufficient coverage"] = judge_resolution(nodata, ["a"], "H", {"a": 10}, 0.0)["verdict"] == "insufficient-coverage"
    unproven = R("a", [(0.1 * i, True, "L", i >= 10, 5 if i >= 10 else None) for i in range(700)])
    c["resolution: stored but not shown heavier than the lighter tip there: eligibility-unproven"] = (
        judge_resolution(unproven, ["a"], "H", {"a": 10}, 0.0)["verdict"] == "eligibility-unproven")
    mixed = conv + kept[:0] + R("b", [(0.1 * i, True, "L", i >= 10, 20 if i >= 10 else None) for i in range(700)])
    c["resolution: one node converged, one kept the lighter tip: lighter-kept-confirmed overall"] = (
        judge_resolution(mixed, ["a", "b"], "H", {"a": 10, "b": 10}, 0.0)["verdict"] == "lighter-kept-confirmed")
    # ties, overtakes, stability after convergence
    c["tie: both tips stored everywhere and a stable window: tie-held"] = judge_tie(True, {"verdict": "stable"}) == "tie-held"
    c["tie: a change in the window is oscillation"] = judge_tie(True, {"verdict": "changed"}) == "oscillation"
    c["tie: a tip missing somewhere: not-delivered"] = judge_tie(False, {"verdict": "stable"}) == "not-delivered"
    c["tie: a window without enough samples: unresolved"] = judge_tie(True, {"verdict": "insufficient-coverage"}) == "insufficient-coverage"
    c["overtake: the miner never grew: no-block-produced"] = judge_overtake(False, True, 5, 4, {"verdict": "converged"}) == "no-block-produced"
    c["overtake: a new block that is not heavier: overtake-not-heavier"] = judge_overtake(True, True, 4, 4, {"verdict": "converged"}) == "overtake-not-heavier"
    c["overtake: on the wrong branch: overtake-not-heavier"] = judge_overtake(True, False, 5, 4, {"verdict": "converged"}) == "overtake-not-heavier"
    c["overtake: grew, heavier, converged: converged"] = judge_overtake(True, True, 5, 4, {"verdict": "converged"}) == "converged"
    c["after convergence: a change in the window is oscillation"] = after_window("converged", {"verdict": "changed"}) == "oscillation"
    c["after convergence: too few samples leaves it unresolved"] = after_window("converged", {"verdict": "insufficient-coverage"}) == "insufficient-coverage"
    c["classes: unresolved outcomes are neither protocol success nor failure"] = all(outcome_class(v) == "unresolved" for v in UNRESOLVED) and outcome_class("converged") == "protocol" and outcome_class("lighter-kept-confirmed") == "concern"
    c["error kinds carry no message text"] = err_kind(RuntimeError({"code": -32000, "message": "/home/x secret"})) == "rpc-error:-32000" and err_kind(TimeoutError("/tmp/x")) == "TimeoutError"
    # second review (2027-01-02): the same-sample bound, the delivery bound without valid reads, a return to the
    # lighter tip before the window
    gap = R("a", [(0.1 * i, True, "L", False, None) for i in range(10)] + [(1.0 + 0.1 * i, False, None, None, None) for i in range(80)]
              + [(9.0, True, "H", True, 20)])
    jg = judge_resolution(gap, ["a"], "H", {"a": 10}, 0.0)["nodes"]["a"]
    c["resolution: after an 8 s RPC outage the same-sample bound is the time since the last valid read, not the step"] = (
        jg.get("same_sample") and abs(jg["latency_bound_s"] - 8.1) < 1e-6)
    blind0 = R("a", [(0.1 * i, False, None, None, None) for i in range(700)] + [(70.0, True, "H", True, 20)])
    c["resolution: no valid read within the delivery bound is insufficient coverage, not not-delivered"] = (
        judge_resolution(blind0, ["a"], "H", {"a": 10}, 0.0)["verdict"] == "insufficient-coverage")
    back = {"verdict": "stable", "nodes": {"a": {"first_head": "L", "last_head": "L"}}}
    c["after convergence: a window that starts and stays on the lighter tip is oscillation"] = after_window("converged", back, "H") == "oscillation"
    c["after convergence: a window on the heavier tip stays converged"] = after_window("converged", {"verdict": "stable", "nodes": {"a": {"first_head": "H", "last_head": "H"}}}, "H") == "converged"
    rw = W("a", ["x"] * 31); rw = [dict(s, reorgs=(0 if s["t"] < 15 else 1)) for s in rw]
    c["window: a reorg counter that moves between samples is a change, even with the same head at every sample"] = judge_window(rw, ["a"], 0, 30)["verdict"] == "changed"
    # the relay: forwarding, a cut while running, restore, a one-way delay, and its port free again once closed
    echo = socket.socket(); echo.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); echo.bind(("127.0.0.1", 0)); echo.listen(8)
    def serve():
        while True:
            try: cs, _ = echo.accept()
            except OSError: return
            def one(cs=cs):
                try:
                    while True:
                        d = cs.recv(4096)
                        if not d: break
                        cs.sendall(d)
                except OSError: pass
                cs.close()
            threading.Thread(target=one, daemon=True).start()
    threading.Thread(target=serve, daemon=True).start()
    rl = Relay(0, echo.getsockname()[1]); port = rl.port
    def roundtrip():
        s = socket.create_connection(("127.0.0.1", port), timeout=3); s.sendall(b"ping"); t1 = mono()
        try: d = s.recv(16)
        except OSError: d = b""
        s.close(); return d, mono() - t1
    c["relay: forwards both ways"] = roundtrip()[0] == b"ping"
    held = socket.create_connection(("127.0.0.1", port), timeout=3); held.sendall(b"x"); held.recv(4)
    rl.cut()
    try: held.settimeout(2); cut_seen = held.recv(4) == b""
    except OSError: cut_seen = True
    c["relay: a cut drops a live connection and turns new ones away"] = cut_seen and roundtrip()[0] == b""
    rl.restore(); rl.delay_down = 0.3
    d, dt = roundtrip()
    c["relay: restored, and a one-way delay holds the reply by its time"] = d == b"ping" and 0.25 <= dt < 1.5
    rl.close()
    not_listening = not port_open(port)
    try: Relay(port, echo.getsockname()[1]).close(); rebound = True
    except OSError: rebound = False
    c["relay: once closed its port no longer listens and a new relay binds it at once (the next trial's)"] = not_listening and rebound
    echo.close()
    # the tool-error path writes a record and a check instead of losing the trial
    import tempfile
    TRIALS["_selftest_raise"] = lambda n, s, d, o: (_ for _ in ()).throw(ValueError("synthetic"))
    import contextlib, io
    nt = Net(tempfile.mkdtemp(prefix="cs-selftest-"), 1, "x-d0-s1")
    with contextlib.redirect_stdout(io.StringIO()): rt = run_trial(nt, {"kind": "_selftest_raise", "seed": 1, "depth": 0})
    del TRIALS["_selftest_raise"]
    c["a trial that raises keeps its record: error kind and one tool-error check"] = (
        rt.get("error") == "ValueError" and [x["type"] for x in nt.checks] == ["tool-error"] and nt.checks[0]["error_kind"] == "ValueError")
    # the summary, on synthetic records
    import convergence_study_summary as S
    plan = {"batches": {"b": [{"id": "tie-d1-s1", "kind": "tie", "depth": 1, "seed": 1}, {"id": "diff-d1-s1", "kind": "diff", "depth": 1, "seed": 1}]}}
    recs = [{"id": "tie-d1-s1", "batch": "b", "kind": "tie", "seed": 1, "depth_target": 1, "harness_commit": "x", "hashes": {"runner": "h"}, "split": {"case": "tie"},
             "checks": [{"id": "tie-d1-s1#1", "trial": "tie-d1-s1", "type": "restart", "verdict": "same-head"}, {"id": "tie-d1-s1#2", "trial": "tie-d1-s1", "type": "restart", "verdict": "same-head"},
                        {"id": "tie-d1-s1#3", "trial": "tie-d1-s1", "type": "resume", "verdict": "pass"}]}]
    sm = S.summarize(recs, plan, "b")
    c["summary: trials and check events are counted apart (1 trial, 2 restarts, 1 resume)"] = (
        sm["totals"]["trials"] == 1 and sm["totals"]["checks_by_type"] == {"restart": 2, "resume": 1})
    c["summary: a planned trial with no record is reported missing"] = sm["problems"]["missing"] == ["diff-d1-s1"]
    sm2 = S.summarize(recs + recs, plan, "b")
    c["summary: a duplicated record is reported"] = sm2["problems"]["duplicates"] == ["tie-d1-s1"]
    sm3 = S.summarize(recs + [dict(recs[0], id="diff-d1-s1", kind="diff", hashes={"runner": "other"}, checks=[])], plan, "b")
    c["summary: records from two harness versions are reported, not mixed silently"] = sm3["problems"]["mixed_versions"] is True
    orec = {"id": "order-d1-s1", "batch": "o", "kind": "order", "seed": 1, "depth_target": 1, "harness_commit": "x", "hashes": {"runner": "h"},
            "split": {"case": "diff", "heavier": "a"}, "depths": {"a": 1, "bc": 1},
            "checks": [{"id": "order-d1-s1#1", "trial": "order-d1-s1", "type": "order", "verdict": "lighter-kept-confirmed"},
                       {"id": "order-d1-s1#2", "trial": "order-d1-s1", "type": "resolution", "verdict": "converged"}]}
    nrec = {"id": "tie-d1-s9", "batch": "o", "kind": "tie", "seed": 9, "depth_target": 1, "harness_commit": "x", "hashes": {"runner": "h"},
            "split": {"case": "same"}, "verdict": "no-split", "checks": []}
    erec = {"id": "tie-d1-s8", "batch": "o", "kind": "tie", "seed": 8, "depth_target": 1, "harness_commit": "x", "hashes": {"runner": "h"},
            "error": "OSError", "checks": [{"id": "tie-d1-s8#1", "trial": "tie-d1-s8", "type": "tool-error", "verdict": "tool-error"}]}
    so = S.summarize([orec, nrec, erec], {"batches": {"o": [{"id": x} for x in ("order-d1-s1", "tie-d1-s9", "tie-d1-s8")]}}, "o")
    c["summary: an order trial's row carries the order verdict, and a concern there is listed"] = (
        so["rows"][0]["main_verdict"] == "lighter-kept-confirmed" and "order-d1-s1#1" in so["totals"]["concern_checks"])
    c["summary: a trial-level no-split and a tool error are unresolved, and a trial with no split is not counted as a tie"] = (
        "tie-d1-s9" in so["totals"]["unresolved_trials"] and "tie-d1-s8#1" in so["totals"]["unresolved_checks"]
        and so["totals"]["by_case"].get("tie") is None and so["totals"]["by_case"].get("none") == 2)
    c_err = self_test_r3(c, S, R, W)
    ok = all(c.values())
    print(json.dumps({"result": "PASS" if ok else "FAIL", "scope": "convergence_study --self-test", "checks": c,
                      **({"case_errors": c_err} if c_err else {})}))
    return 0 if ok else 1


def self_test_r3(c, S, R, W):
    """Third review of round 2 (2027-01-02, findings S1-S9 on d769e5b5): each case was committed failing, before its
    fix. The network cases run on FakeNet (no process, no socket) with short bounds, restored afterwards."""
    import ast, contextlib, csv, io, re, tempfile
    errs = {}
    def case(name, fn):
        try:
            with contextlib.redirect_stdout(io.StringIO()): c[name] = bool(fn())
        except Exception as e: c[name] = False; errs[name] = err_kind(e)
    @contextlib.contextmanager
    def quick(**b):
        old = dict(BOUNDS); BOUNDS.update(b)
        try: yield
        finally: BOUNDS.clear(); BOUNDS.update(old)
    @contextlib.contextmanager
    def patched(name, fn):
        g = globals(); old = g[name]; g[name] = fn
        try: yield
        finally: g[name] = old
    blind = {"met": False, "attempts": 300, "errors": {"URLError": 300}, "s": 60.0, "bound_s": 60}
    met = {"met": True, "attempts": 3, "errors": {}, "s": 0.6}
    # N1 (found while writing S1's case): a wait that is not met, or met after errors, must be logged, not raise
    def n1():
        f = FakeNet("tie-d1-s1"); f.run("a"); n_ok = [0]
        def flaky():
            n_ok[0] += 1
            if n_ok[0] < 3: raise ConnectionRefusedError()
            return True
        unmet = f.wait("never", lambda: False, 0.2, step=0.05) is False and f.last_wait["met"] is False
        after = f.wait("after errors", flaky, 1.0, step=0.05) is True and f.last_wait["errors"] == {"ConnectionRefusedError": 2}
        logged = [e["event"] for e in f.events if e["event"].startswith("wait")] == ["wait not met", "wait met after errors"]
        return unmet and after and logged and [e["what"] for e in f.events if e["event"].startswith("wait")] == ["never", "after errors"]
    case("N1 wait: an unmet wait and a wait met after errors are logged with their name, without raising", n1)
    # S1: the reference check keeps its waits
    def ref_case(grow, c_same=False):
        f = FakeNet("ref-d0-s1"); f.sync = False; prev = "G"
        for k in range(1, 6): prev = f.add(f"g{k}", prev)
        f.add("A", "g5", 1); f.add("B", "g5", 2)
        for l in MINERS: f.give(l, "g5")
        f.give("a", "B"); f.give("b", "B"); f.give("c", "B" if c_same else "A")
        base = {"hash": "g5", "number": 5 - (30 if grow else 0), "work": 5}
        with quick(bootstrap=0.3, sync=0.3), patched("bootstrap", lambda n, **k: base): rec = trial_ref(f, 1, 0, {})
        return rec, f.checks[-1]
    def s1a():
        rec, ck = ref_case(False)
        return rec["verdict"] == ck["verdict"] == "unresolved-not-grown" and ck["waits"]["grown"]["met"] is False
    case("S1 reference: mining never reached base + 15: unresolved-not-grown, not pass", s1a)
    def s1b():
        rec, ck = ref_case(True)
        return rec["verdict"] == ck["verdict"] == "fail-work" and ck["waits"]["one_work"]["met"] is False
    case("S1 reference: node c stays on a lighter tip for the whole one-totalWork bound: fail-work, not pass", s1b)
    def s1c():
        rec, ck = ref_case(True, c_same=True)
        return ck["verdict"] == "pass" and {l: h.split(":")[1] for l, h in ck["heads"].items()} == {l: "B" for l in MINERS}
    case("S1 reference: judged on the snapshot that met the one-totalWork wait, whose heads are recorded", s1c)
    case("S1 criterion: a one-totalWork wait whose every read failed is insufficient coverage, not fail-work",
         lambda: judge_criterion({"grown": met, "one_work": blind}, True, False, False) == "insufficient-coverage"
         and judge_criterion({"grown": met, "one_work": met}, True, True, True) == "pass")
    # S2: one verdict table for the runner and the summary
    fr = {"id": "ref-d0-s1", "batch": "f", "kind": "ref", "seed": 1, "depth_target": 0, "harness_commit": "x", "hashes": {"runner": "h"},
          "verdict": "fail", "checks": [{"id": "ref-d0-s1#1", "trial": "ref-d0-s1", "type": "reference", "verdict": "fail"}]}
    fplan = {"batches": {"f": [{"id": "ref-d0-s1"}]}}
    def s2a():
        sm = S.summarize([fr], fplan, "f")
        return sm["problems"]["unknown_verdicts"] == ["ref-d0-s1", "ref-d0-s1#1"] and S.exit_status(sm) == 1
    case("S2 summary: a verdict outside the shared table ('fail') is a problem and sets a non-zero exit status", s2a)
    def s2b():
        vs = [v for vs in OUTCOMES.values() for v in vs]
        return len(vs) == len(set(vs)) and all(S.verdict_class(v) == outcome_class(v) != "unknown" for v in vs) and outcome_class("fail") == "unknown"
    case("S2 summary and runner classify through one table, each verdict in one class; 'fail' is in none", s2b)
    def s2c():
        r = dict(fr, verdict="fail-work", checks=[dict(fr["checks"][0], verdict="fail-work")])
        sm = S.summarize([r], fplan, "f")
        return sm["totals"]["concern_checks"] == ["ref-d0-s1#1"] and sm["totals"]["checks_by_class"] == {"concern": 1} and S.exit_status(sm) == 0
    case("S2 summary: a failed reference (fail-work) is a concern check, counted by class", s2c)
    # S3: the overtake target is the head the miner persisted
    def ot_case(variant):
        f = FakeNet("tie-d1-s1"); f.sync = False; prev = "G"
        for k in range(1, 4): prev = f.add(f"g{k}", prev)
        f.add("A", "g3"); f.add("B", "g3")
        for l in MINERS: f.run(l)
        for l in MINERS: f.give(l, "A" if l == "a" else "B"); f.give(l, "B" if l == "a" else "A")
        f.sync = True
        tips = {"a": {"hash": "A", "number": 4, "work": 4}, "bc": {"hash": "B", "number": 4, "work": 4}}
        def on_run(net, l, miner, stop_at, peers):
            if miner and l == "a": net.give("a", net.add("H", net.head["a"]))
        def on_term(net, l, p):  # a second block made between the tip read and SIGTERM
            if l == "a" and net.mining.get("a") and "H" in net.blocks and "C" not in net.blocks:
                if variant == "child": net.give("a", net.add("C", "H"))
                elif variant == "other": net.give("a", net.add("C", "B", 3))
        f.on_run, f.on_terminate = on_run, on_term
        with quick(deliver=1.0, converge=1.0, post_observe=0.5, extra_block=2.0): return overtake(f, tips, "a")
    def s3a():
        ck = ot_case("child")
        return ck["verdict"] == "converged" and ck["target"].startswith("6:C") and ck["target_moved_past_recorded"] == 1
    case("S3 overtake: a second block before SIGTERM: the persisted child is the target, converged, not lighter-kept-confirmed", s3a)
    case("S3 overtake: a persisted head off the recorded tip's branch: overtake-target-moved, unresolved",
         lambda: ot_case("other")["verdict"] == "overtake-target-moved")
    case("S3 overtake: no second block: the recorded tip is the target, converged",
         lambda: (lambda ck: ck["verdict"] == "converged" and ck["target"].startswith("5:H") and ck["target_moved_past_recorded"] == 0)(ot_case("none")))
    # S5: not-delivered and no-block-produced only with coverage
    out = R("a", [(0.0, True, "L", False, None)] + [(0.1 * i, False, None, None, None) for i in range(1, 1000)])
    case("S5 resolution: one valid read at t0 then a total outage is insufficient coverage, not not-delivered",
         lambda: judge_resolution(out, ["a"], "H", {"a": 10}, 0.0)["verdict"] == "insufficient-coverage")
    short10 = R("a", [(0.1 * i, True, "L", False, None) for i in range(100)])
    case("S5 resolution: valid reads over only 10 s of the 60 s delivery bound do not show non-delivery",
         lambda: judge_resolution(short10, ["a"], "H", {"a": 10}, 0.0)["verdict"] == "insufficient-coverage")
    case("S5 tie: a storage wait whose every read failed is insufficient coverage, not not-delivered",
         lambda: judge_tie(False, {"verdict": "stable"}, blind) == "insufficient-coverage"
         and judge_tie(False, {"verdict": "stable"}, {"met": False, "attempts": 300, "errors": {}, "s": 60.0}) == "not-delivered")
    case("S5 overtake: a growth wait whose every read failed is insufficient coverage, not no-block-produced",
         lambda: judge_overtake(False, True, 5, 4, {"verdict": "converged"}, grow_wait=blind) == "insufficient-coverage"
         and judge_overtake(False, True, 5, 4, {"verdict": "converged"}, grow_wait=dict(blind, errors={})) == "no-block-produced")
    poor = {"met": False, "attempts": 300, "errors": {"TimeoutError": 100}, "s": 60.0, "bound_s": 60, "coverage": 0.5, "max_gap_s": 10.0}
    case("S5 wait: an unmet wait with coverage below the minimum or a gap above the maximum is unresolved",
         lambda: wait_unresolved(poor) and wait_unresolved(dict(poor, coverage=1.0)) and not wait_unresolved(dict(poor, coverage=1.0, max_gap_s=0.5, errors={}))
         and not wait_unresolved(met) and wait_unresolved(blind))
    # S6: counter segments carry their start phase
    def s6a():
        f = FakeNet("tie-d1-s1"); f.phase = "bootstrap"; f.run("a"); f.reorg_n["a"] = 1; f.phase = "split"; f.stop(["a"])
        sg = f.segments[-1]
        return sg["start_phase"] == "bootstrap" and sg["stop_phase"] == "split" and "start_t" in sg and sg["reorgs"] == 1 and "phase" not in sg
    case("S6 segment: labelled with the phase its process started in (and the phase it stopped in)", s6a)
    def s6b():
        rec = {"id": "tie-d1-s1", "kind": "tie", "seed": 1, "depth_target": 1, "counter_segments": [
            {"node": "a", "start_phase": "bootstrap", "stop_phase": "split", "reorgs": 1, "maxReorgDepth": 1},
            {"node": "a", "start_phase": "heal", "stop_phase": "heal", "reorgs": 2, "maxReorgDepth": 3}]}
        row = S.trial_row(rec); return row["reorgs_after_bootstrap"] == 2 and row["max_reorg_depth_after_bootstrap"] == 3
    case("S6 summary: reorgs of a process started in bootstrap are not counted after bootstrap", s6b)
    def s6c():
        f = FakeNet("tie-d1-s1"); f.sync = False; prev = "G"
        for k in range(1, 6): prev = f.add(f"g{k}", prev)
        for l in MINERS: f.run(l); f.give(l, "g5")
        f.sync = True
        def on_run(net, l, miner, stop_at, peers):
            if stop_at is not None:
                h = net.head[l]
                while net.blocks[h][0] < stop_at: h = net.add(f"{l}{net.blocks[h][0] + 1}", h)
                net.give(l, h); net.procs[l].returncode = 0
        f.on_run = on_run
        with quick(side_agree=1.0): grow_sides(f, [["a"], ["b", "c"]], 5, [1, 1])
        ex = [s for s in f.segments if s.get("exited") == 0]
        evs = [e for e in f.events if e["event"] == "exited"]
        return (sorted(s["node"] for s in ex) == ["a", "b"] and all(s["start_phase"] == "split" and "counters not readable" in s["note"] for s in ex)
                and sorted(e["node"] for e in evs) == ["a", "b"] and all(e.get("id") for e in evs))
    case("S6 grow_sides: a --stop-at miner that exits by itself leaves an 'exited, counters not readable' segment and event", s6c)
    # S7: per-node read accounting
    mixf = R("a", [(0.1 * i, i % 7 != 3, "L" if i < 12 else "H", i >= 10, 20 if i >= 10 else None) for i in range(200)])
    def s7a():
        r = judge_resolution(mixf, ["a"], "H", {"a": 10}, 0.0)["nodes"]["a"]; rd = r["reads"]
        return (r["verdict"] == "converged" and rd["attempts"] == r["valid"] + r["failed"] == 200 and rd["errors"] == {"TimeoutError": r["failed"]}
                and r["failed"] == 29 and rd["first_valid_s"] == 0.0 and abs(rd["last_valid_s"] - 19.8) < 1e-6 and rd["max_gap_s"] == 0.2)  # read 199 failed
    case("S7 resolution: every node entry carries its reads (attempts, valid, failed, error kinds, first and last valid read, largest gap)", s7a)
    def s7b():
        al = R("a", [(0.1 * i, True, "H", True, 20) for i in range(5)]) + R("b", [(0.1 * i, True, "L" if i < 12 else "H", i >= 10, 20 if i >= 10 else None) for i in range(50)])
        j = judge_resolution(al, ["a", "b"], "H", {"a": 10, "b": 10}, 0.0); a = j["nodes"]["a"]
        return (j["verdict"] == "converged" and a["verdict"] == "already-on-heavier" and "latency_bound_s" not in a and "same_sample" not in a
                and "latency_s" not in a and j["nodes"]["b"]["verdict"] == "converged")
    case("S7 resolution: a node already on the heavier tip at its first valid read is already-on-heavier, with no latency bound", s7b)
    def s7d():  # found in the v4 development run: the others had switched before the first read, 0.4 s after t0
        sw = R("b", [(0.4 + 0.1 * i, True, "H", True, 20) for i in range(5)])
        jb = judge_resolution(sw, ["b"], "H", {"b": 10}, 0.0, before={"b": "L"})["nodes"]["b"]
        ja = judge_resolution(sw, ["b"], "H", {"b": 10}, 0.0, before={"b": "H"})["nodes"]["b"]
        ck = ot_case("child"); nodes = ck["resolution"]["nodes"]
        return (jb["verdict"] == "converged" and jb.get("same_sample") and abs(jb["latency_bound_s"] - 0.4) < 1e-6 and ja["verdict"] == "already-on-heavier"
                and nodes["a"]["verdict"] == "already-on-heavier" and nodes["b"]["verdict"] == nodes["c"]["verdict"] == "converged"
                and nodes["b"].get("same_sample") and nodes["b"]["latency_bound_s"] >= 0)
    case("S7 resolution: a node on another head before t0 and on the heavier tip at its first read switched after t0: converged with a bound, not already-on-heavier", s7d)
    def s7c():
        f = FakeNet("tie-d1-s1")
        for l in ("a", "b"): f.run(l)
        f.fail = {"b"}
        f.wait("both answer", lambda: all(f.tip(l)["number"] >= 0 for l in ("a", "b")), 0.3, step=0.05)
        w = f.last_wait; pn = w.get("per_node") or {}
        return (pn["a"]["valid"] > 0 and pn["b"]["failed"] > 0 and pn["b"]["valid"] == 0 and pn["b"]["errors"] == {"ConnectionRefusedError": pn["b"]["failed"]}
                and w["coverage"] == 0.0 and w["valid_attempts"] == 0 and wait_unresolved(w))
    case("S7 wait: per-node attempts, valid and failed reads and error kinds, and the wait's own coverage", s7c)
    # S8: process events with ids, exported by the summary
    def s8a():
        f = FakeNet("tie-d1-s1"); f.run("a"); f.run("b", peers=["a"]); f.stop(["a", "b"]); f.run("a")
        pe = [e for e in f.events if e["event"] in ("start", "stop", "exited")]
        return [e.get("id") for e in pe] == [f"tie-d1-s1@{k}" for k in range(1, 6)] and [e.get("node") for e in pe] == ["a", "b", "a", "b", "a"]
    case("S8 events: every process start and stop is its own event, with an id <trial>@<k> and its node", s8a)
    def s8b():
        f = FakeNet("tie-d1-s1"); f.run("a"); f.stop(["a"])
        rec = {"id": "tie-d1-s1", "batch": "e", "kind": "tie", "seed": 1, "depth_target": 1, "harness_commit": "x", "hashes": {"runner": "h"}, "checks": [], "events": f.events}
        sm = S.summarize([rec], {"batches": {"e": [{"id": "tie-d1-s1"}]}}, "e")
        d = tempfile.mkdtemp(prefix="cs-selftest-sum-"); S.write(sm, d)
        rows = list(csv.DictReader(open(os.path.join(d, "events-e.csv"))))
        return ([r["id"] for r in rows] == ["tie-d1-s1@1", "tie-d1-s1@2"] and rows[0]["trial"] == "tie-d1-s1" and rows[1]["event"] == "stop"
                and sm["rows"][0]["process_starts"] == 1 and sm["rows"][0]["process_stops"] == 1
                and sm["totals"]["process_events_by_type"] == {"start": 1, "stop": 1} and sm["problems"]["duplicate_event_ids"] == [])
    case("S8 summary: events-<batch>.csv from the same records, with per-trial process start and stop counts", s8b)
    # fourth review round (the v4 verifier): four residuals, each with its case
    def r4a():  # an unreadable head before t0 proves no head before t0: the switch is bounded from t0
        sw = R("b", [(0.4 + 0.1 * i, True, "H", True, 20) for i in range(5)])
        jb = judge_resolution(sw, ["b"], "H", {"b": 10}, 0.0, before={"b": None})["nodes"]["b"]
        return jb["verdict"] == "converged" and jb.get("same_sample") and abs(jb["latency_bound_s"] - 0.4) < 1e-6
    case("R4a resolution: a head read before t0 that failed is no evidence of the heavier tip: converged with a bound, not already-on-heavier", r4a)
    def r4b():  # a process that had already exited is logged as an exit, not as a stop
        f = FakeNet("tie-d1-s1"); f.run("a"); f.run("b"); f.procs["a"].returncode = 0; f.stop(["a", "b"])
        pe = [(e["event"], e.get("node")) for e in f.events if e["event"] in ("stop", "exited")]
        return pe == [("exited", "a"), ("stop", "b")]
    case("R4b stop(): a process that had already exited gets an 'exited' event, not a 'stop' one", r4b)
    def r4c():  # W is computed on the snapshot's own chain: a head that moved is unresolved, never fail-work
        f = FakeNet("ref-d0-s1"); f.sync = False; prev = "G"
        for k in range(1, 4): prev = f.add(f"g{k}", prev)
        f.give("a", "g3"); w, bad = f.pywork("a", 3, expect="g3"); w2, bad2 = f.pywork("a", 3, expect="other")
        return (bad is None and bad2 == "moved" and w2 is None
                and judge_criterion({"grown": met, "one_work": met}, True, True, False, moved=True) == "head-moved"
                and judge_criterion({"grown": met, "one_work": met}, False, True, False, moved=True) == "fail-disagreement"
                and outcome_class("head-moved") == "unresolved")
    case("R4c criterion: a head that moved between the snapshot and the W computation is head-moved (unresolved), not fail-work", r4c)
    def r4d():  # the reference records whether the one-totalWork snapshot is one block, without changing the verdict
        rec, ck = ref_case(True, c_same=True)
        f = FakeNet("ref-d0-s1"); f.sync = False; prev = "G"
        for k in range(1, 6): prev = f.add(f"g{k}", prev)
        f.add("B", "g5", 2); f.add("B2", "g5", 2)
        for l in MINERS: f.give(l, "g5")
        f.give("a", "B"); f.give("b", "B"); f.give("c", "B2")
        base = {"hash": "g5", "number": -25, "work": 5}
        with quick(bootstrap=0.3, sync=0.3), patched("bootstrap", lambda n, **k: base): trial_ref(f, 1, 0, {})
        tie = f.checks[-1]
        return ck["one_head"] is True and tie["one_head"] is False and tie["verdict"] == "pass"
    case("R4d reference: one_head is recorded (an equal-work tie at the top passes #143's criterion and is shown)", r4d)
    # S4: identity files tracked and equal to HEAD
    def s4a():
        d = tempfile.mkdtemp(prefix="cs-selftest-git-")
        g = lambda *a: subprocess.run(["git", "-C", d, "-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"] + list(a), capture_output=True, check=True)
        g("init", "-q"); open(os.path.join(d, ".gitignore"), "w").write("target/\n"); open(os.path.join(d, "plan.json"), "w").write("{}\n")
        g("add", ".gitignore", "plan.json"); g("commit", "-qm", "x")
        os.makedirs(os.path.join(d, "target")); open(os.path.join(d, "target", "p.json"), "w").write('{"edited": 1}\n')
        st = git_files_state(d, {"plan": os.path.join(d, "target", "p.json"), "committed": os.path.join(d, "plan.json")})
        ok1 = st["tracked"] == {"plan": False, "committed": True} and st["head_equal"] == {"plan": False, "committed": True} and st["paths"]["plan"] == "target/p.json"
        open(os.path.join(d, "plan.json"), "w").write('{"edited": 2}\n')
        st2 = git_files_state(d, {"committed": os.path.join(d, "plan.json")})
        shutil.rmtree(d, ignore_errors=True)
        return ok1 and st2["tracked"]["committed"] and not st2["head_equal"]["committed"]
    case("S4 identity: an ignored copy of the plan is not tracked, and an edited tracked file differs from HEAD's blob", s4a)
    def s4b():
        plan = {"bounds_s": BOUNDS, "observation": OBS, "outcomes": OUTCOMES, "delivery_orders": DELIVERY_ORDERS, "net_args": NET_ARGS,
                "formal": True, "node_binary": {"sha256": "n"}}
        ident = {"hashes": {"pocold": "n"}, "paths": {"plan": "prototypes/pocold/target/p.json", "runner": "r"}, "tool_files_dirty": False, "harness_commit": "x",
                 "tracked": {"plan": False, "runner": True}, "head_equal": {"plan": False, "runner": True}}
        good = dict(ident, tracked={"plan": True, "runner": True}, head_equal={"plan": True, "runner": True})
        edited = dict(good, head_equal={"plan": True, "runner": False})
        bad = check_plan(plan, ident)
        return (any("plan" in b and "tracked" in b for b in bad) and check_plan(plan, good) == []
                and any("runner" in b and "HEAD" in b for b in check_plan(plan, edited)))
    case("S4 check_plan: a formal plan or tool file that git does not track, or that differs from HEAD, is refused", s4b)
    case("S4 record: every trial record carries the identity files' paths, tracked flags and HEAD comparison",
         lambda: {"paths", "tracked", "head_equal", "hashes", "harness_commit"} <= set(IDENTITY_RECORD_KEYS))
    # S9: the pinned plan states the rules the code applies
    def s9a():
        p = os.path.join(os.path.dirname(os.path.dirname(ROOT)), "development", "reports", "evidence-2027-01-02-issue-141-study-r2", "PLAN.json")
        plan = json.load(open(p)); rules = json.dumps(plan["outcome_rules"])
        allv = [v for vs in OUTCOMES.values() for v in vs]
        missing = [v for v in allv if not re.search(r"(?<![\w-])" + re.escape(v) + r"(?![\w-])", rules)]
        if missing: errs["S9 verdicts missing from the plan's outcome_rules"] = missing
        return plan["outcomes"] == OUTCOMES and not missing and "previous valid read" in plan["outcome_rules"]["timing"]
    case("S9 plan: outcome_rules lists every verdict with its class, and the same-sample bound is the time since the previous valid read", s9a)
    def s9b():
        tree = ast.parse(open(os.path.abspath(__file__)).read()); found = set()
        def consts(e):
            if isinstance(e, ast.Constant) and isinstance(e.value, str): return {e.value}
            if isinstance(e, ast.IfExp): return consts(e.body) | consts(e.orelse)
            return set()
        for top in tree.body:
            if isinstance(top, (ast.FunctionDef, ast.ClassDef)) and (top.name.startswith("self_test") or top.name.startswith("_Fake") or top.name == "FakeNet"): continue
            for x in ast.walk(top):
                if isinstance(x, ast.keyword) and x.arg == "verdict": found |= consts(x.value)
                elif isinstance(x, ast.Assign) and any((isinstance(t, ast.Name) and t.id == "v") or (isinstance(t, ast.Subscript) and isinstance(t.slice, ast.Constant) and t.slice.value == "verdict") for t in x.targets):
                    found |= consts(x.value)
                elif isinstance(x, ast.FunctionDef) and (x.name.startswith("judge_") or x.name == "after_window"):
                    for y in ast.walk(x):
                        if isinstance(y, ast.Return): found |= consts(y.value)
                        if isinstance(y, ast.Dict): found |= {v for e in y.values for v in consts(e)}
        unknown = sorted(v for v in found if outcome_class(v) == "unknown")
        if unknown: errs["S9 verdicts the code emits with no class"] = unknown
        return len(found) >= 20 and not unknown
    case("S9 code: every verdict literal the runner can emit has a class in the table", s9b)
    return errs

# ---------------------------------------------------------------------------------------------------------------
class Relay:
    """A loopback TCP relay in front of one node's P2P port: the dialer peers with the relay, the relay forwards
    both ways. cut() drops every connection and turns new ones away (accepted, then closed) while the processes keep
    running; restore() lets them through again. delay_up / delay_down hold every chunk from the dialer to the listener
    / from the listener to the dialer by that many seconds after it was read (a slow link in one direction; chunks
    keep their order and are not queued behind each other's delay). port 0 picks a free port."""
    def __init__(self, port, target, delay_up=0.0, delay_down=0.0):
        self.target, self.delay_up, self.delay_down, self.cut_on, self.closed = target, delay_up, delay_down, False, False
        self.conns, self.lock = [], threading.Lock(); self.stats = {"accepted": 0, "turned_away": 0, "chunks": 0}
        self.srv = socket.socket(); self.srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.srv.bind(("127.0.0.1", port)); self.srv.listen(16); self.port = self.srv.getsockname()[1]
        self.th = threading.Thread(target=self._accept, daemon=True); self.th.start()
    def _accept(self):
        while not self.closed:
            try: c, _ = self.srv.accept()
            except OSError: return
            if self.cut_on or self.closed: self.stats["turned_away"] += 1; c.close(); continue
            try: u = socket.create_connection(("127.0.0.1", self.target), timeout=2); u.settimeout(None)
            except OSError: c.close(); continue
            with self.lock:
                if self.cut_on or self.closed: c.close(); u.close(); self.stats["turned_away"] += 1; continue  # cut while connecting
                self.conns += [c, u]; self.stats["accepted"] += 1
            for a, b, d in ((c, u, lambda: self.delay_up), (u, c, lambda: self.delay_down)):
                threading.Thread(target=self._pump, args=(a, b, d), daemon=True).start()
    def _pump(self, a, b, delay):
        import collections
        q, cv, done = collections.deque(), threading.Condition(), [False]
        def writer():
            try:
                while True:
                    with cv:
                        while not q and not done[0]: cv.wait()
                        if not q and done[0]: return
                        due, data = q.popleft()
                    w = due - mono()
                    if w > 0: time.sleep(w)
                    b.sendall(data); self.stats["chunks"] += 1
            except OSError: pass
        wt = threading.Thread(target=writer, daemon=True); wt.start()
        try:
            while True:
                data = a.recv(65536)
                if not data: break
                with cv: q.append((mono() + delay(), data)); cv.notify()
        except OSError: pass
        finally:
            with cv: done[0] = True; cv.notify()
            wt.join(max(5.0, self.delay_up + self.delay_down + 5))
            for s in (a, b):
                try: s.shutdown(socket.SHUT_RDWR)
                except OSError: pass
                s.close()
    def cut(self):
        with self.lock: self.cut_on = True; cs, self.conns = self.conns, []
        for s in cs:
            try: s.shutdown(socket.SHUT_RDWR)
            except OSError: pass
            s.close()
    def restore(self): self.cut_on = False
    def close(self):
        """Stops the relay and frees its port at once (shutdown wakes the accept thread; closing alone leaves the
        socket listening until one more connection arrives)."""
        self.closed = True; self.cut()
        try: self.srv.shutdown(socket.SHUT_RDWR)
        except OSError: pass
        self.srv.close(); self.th.join(5)


class Net:
    def __init__(self, work, seed, tid):
        self.work, self.seed, self.tid = work, seed, tid
        self.procs, self.events, self.checks, self.skew, self.relays, self.segments = {}, [], [], {}, {}, []
        self.phase, self.last_wait, self._wacct, self._wthread = "start", {}, None, None
        self.started, self.n_proc_events = {}, 0  # per node: the running process's start phase and time; process event count
        self.net = os.path.join(work, "net"); self.t0 = mono()
        self.acct = {l: {"attempts": 0, "valid": 0, "failed": 0, "errors": {}} for l in L}
    def t(self): return round(mono() - self.t0, 3)
    def ev(self, event, **kw):
        e = {"t": self.t(), "event": event}; e.update(kw); self.events.append(e)
        print(f"  [{e['t']:8.1f}s] {event} {json.dumps(kw, default=str)[:400] if kw else ''}", flush=True)
    def pev(self, event, **kw):
        """A process event (start, stop, exited): its own event with an id `<trial>@<k>`."""
        self.n_proc_events += 1; self.ev(event, id=f"{self.tid}@{self.n_proc_events}", **kw)
    def _seg(self, l, p, **kw):
        """A reorg-counter segment: one process's lifetime, labelled with the phase it STARTED in (its counters count
        from that start) and the phase it was stopped in."""
        st = self.started.get(l) or {}
        seg = {"node": l, "pid": p.pid, "start_phase": st.get("phase"), "start_t": st.get("t"), "stop_phase": self.phase, "t": self.t()}
        seg.update(kw); return seg
    def reap(self, l):
        """A process that exited by itself (a --stop-at miner): the same 'exited, counters not readable' segment as
        stop() writes, and an exit event."""
        p = self.procs.pop(l)
        self.segments.append(self._seg(l, p, exited=p.returncode, note="counters not readable: the process had exited"))
        self.pev("exited", node=l, pid=p.pid, returncode=p.returncode, phase=self.phase)
    def check(self, kind, **kw):
        c = {"id": f"{self.tid}#{len(self.checks) + 1}", "trial": self.tid, "type": kind, "t": self.t()}; c.update(kw)
        self.checks.append(c); self.ev(f"check {kind}", id=c["id"], verdict=kw.get("verdict")); return c

    # seams: the self-test's FakeNet replaces these four (no process, no socket); behaviour unchanged here
    def _transport(self, l, m, p, timeout): return dn.rpc(RPC0 + IDX[l], m, p, timeout)
    def _spawn(self, l, cmd, env):
        return subprocess.Popen(cmd, stdout=open(os.path.join(self.work, f"{l}.log"), "ab"), stderr=subprocess.STDOUT,
                                start_new_session=True, env=env)
    def _terminate(self, l, p):
        try: os.killpg(p.pid, signal.SIGTERM)
        except ProcessLookupError: pass
    def _await_ports_closed(self, l):
        t = mono()
        while mono() - t < 30 and (port_open(RPC0 + IDX[l]) or port_open(P2P0 + IDX[l])): time.sleep(0.1)

    # RPC, every call counted per node
    def rpc(self, l, m, p=None, timeout=10):
        accts = [self.acct[l]]
        if self._wacct is not None and threading.get_ident() == self._wthread:  # the running wait's own per-node counts
            accts.append(self._wacct.setdefault(l, {"attempts": 0, "valid": 0, "failed": 0, "errors": {}}))
        for a in accts: a["attempts"] += 1
        try: v = self._transport(l, m, p, timeout)
        except Exception as e:
            k = err_kind(e)
            for a in accts: a["failed"] += 1; a["errors"][k] = a["errors"].get(k, 0) + 1
            raise
        for a in accts: a["valid"] += 1
        return v
    def st(self, l): return self.rpc(l, "pocol_status")
    def tip(self, l):
        s = self.st(l); x = s["head"]
        return {"hash": x["hash"], "number": x["height"], "work": int(x["totalWork"], 16), "signed": x["signed"],
                "peers": len(s["peers"]), "reorgs": s["stats"]["reorgs"], "maxReorgDepth": s["retention"]["maxReorgDepth"],
                "syncSessions": s["stats"]["syncSessions"]}
    def blk(self, l, h):
        """The block if node l holds it (chain-held, so validated: rpc.rs view_by_hash), else None; an RPC failure raises."""
        return self.rpc(l, "eth_getBlockByHash", [h, False])
    def canon(self, l, n):
        b = self.rpc(l, "eth_getBlockByNumber", [hex(n), False]); return b and b["hash"]
    def triple(self, l, n):
        b = self.rpc(l, "eth_getBlockByNumber", [hex(n), False]); return b and (b["hash"], b["stateRoot"], b["receiptsRoot"])
    def target_of(self, l, n):
        hdr = self.rpc(l, "pocol_getBlockRlp", [hex(n)])["header"][2:]
        return int.from_bytes(rlp_decode(bytes.fromhex(hdr))[0][0][8], "big")  # as e2e_devnet.py target_of
    def pywork(self, l, top, expect=None):
        """W computed here from node l's committed targets over its canonical 1..top (consensus.md §5 work(t), §9 W);
        every block's difficulty and totalDifficulty must equal it. Returns (W, first height that differs or None).
        expect: the snapshot's head hash at `top`; when the canonical block there is another one (the head moved),
        returns (None, "moved") and W is not judged."""
        if expect is not None and self.rpc(l, "eth_getBlockByNumber", [hex(top), False])["hash"] != expect: return None, "moved"
        total, bad = 0, None
        for n in range(1, top + 1):
            w = 2**256 // (self.target_of(l, n) + 1); total += w; b = self.rpc(l, "eth_getBlockByNumber", [hex(n), False])
            if bad is None and (int(b["difficulty"], 16) != w or int(b["totalDifficulty"], 16) != total): bad = n
        if expect is not None and self.rpc(l, "eth_getBlockByNumber", [hex(top), False])["hash"] != expect: return None, "moved"
        return total, bad

    # waits: attempts and errors are counted and reported, never dropped
    def wait(self, what, pred, timeout, step=0.2, obs=OBS):
        """Polls pred until it holds or the bound passes. last_wait keeps the attempts, the failed and valid attempts
        (an attempt is valid when pred returned without raising), the error kinds, the wait's coverage and largest gap
        with no valid attempt (node_coverage at one per step_s; wait_unresolved uses them), and per node the reads made
        by pred (attempts, valid, failed, error kinds). It is logged when the wait had errors or was not met."""
        t = mono(); attempts = 0; kinds = {}; good = []; self._wacct, self._wthread = {}, threading.get_ident()
        def record(met):
            t_end = mono(); cov = node_coverage([{"t": x, "node": "w", "ok": True} for x in good], "w", t, t_end, obs["step_s"])
            failed = sum(kinds.values())
            self.last_wait = {"what": what, "met": met, "attempts": attempts, "failed_attempts": failed, "valid_attempts": attempts - failed,
                              "errors": kinds, "s": round(t_end - t, 2), "coverage": cov["coverage"], "max_gap_s": cov["max_gap_s"],
                              "per_node": self._wacct}
            if not met: self.last_wait["bound_s"] = timeout
            self._wacct = None
        try:
            while mono() - t < timeout:
                attempts += 1
                try:
                    ok = pred(); good.append(mono())
                    if ok:
                        record(True)
                        if kinds: self.ev("wait met after errors", **self.last_wait)
                        return True
                except Exception as e:
                    k = err_kind(e); kinds[k] = kinds.get(k, 0) + 1
                time.sleep(step)
            record(False); self.ev("wait not met", **self.last_wait); return False
        finally: self._wacct = None

    # processes
    def up(self, l):
        try: self._transport(l, "pocol_status", None, 2); return True
        except Exception: return False
    def run(self, l, miner=False, peers=(), listen=True, stop_at=None, wait_up=True, relayed=False):
        i = IDX[l]; assert l not in self.procs, l
        cmd = [dn.BIN, "run", "--network", self.net, "--data", os.path.join(self.work, "data", l), "--name", l,
               "--rpc", f"127.0.0.1:{RPC0+i}", "--log", "--no-discovery"]
        if miner: cmd += ["--miner", l]
        if stop_at is not None: cmd += ["--stop-at", str(stop_at)]  # the process exits once its head reaches it
        if listen: cmd += ["--listen", f"127.0.0.1:{P2P0+i}"]
        for p in peers: cmd += ["--peer", f"127.0.0.1:{self.relay_port(l, p) if relayed else P2P0 + IDX[p]}"]
        env = dict(os.environ)
        if self.skew.get(l):
            env["LD_PRELOAD"] = FAKETIME_LIB; env["FAKETIME"] = f"{self.skew[l]:+g}"; env["FAKETIME_DONT_FAKE_MONOTONIC"] = "1"
        p = self._spawn(l, cmd, env)
        self.procs[l] = p; self.started[l] = {"phase": self.phase, "t": self.t(), "pid": p.pid}
        self.pev("start", node=l, pid=p.pid, phase=self.phase, miner=miner, peers=list(peers), relayed=relayed, stop_at=stop_at)
        if wait_up and not self.wait(f"{l} answers RPC", lambda: self.up(l) or p.poll() is not None, 60):
            raise RuntimeError(f"{l} did not answer RPC")
    def stop(self, ls=None):
        ls = [l for l in (ls or list(self.procs))]; exited = {}
        for l in ls:  # reorg counters reset at a restart: read them first
            p = self.procs.get(l)
            if p is None: continue
            if p.poll() is not None:
                self.segments.append(self._seg(l, p, exited=p.returncode, note="counters not readable: the process had exited")); exited[l] = p.returncode; continue
            try:
                x = self.tip(l)
                self.segments.append(self._seg(l, p, reorgs=x["reorgs"], maxReorgDepth=x["maxReorgDepth"], syncSessions=x["syncSessions"], head=short(x)))
            except Exception as e: self.segments.append(self._seg(l, p, error=err_kind(e)))
        stopped = []
        for l in ls:
            p = self.procs.pop(l, None)
            if p: self._terminate(l, p); stopped.append((l, p))
        for l in ls: self._await_ports_closed(l)
        for l, p in stopped:
            if l in exited: self.pev("exited", node=l, pid=p.pid, returncode=exited[l], phase=self.phase)
            else: self.pev("stop", node=l, pid=p.pid, phase=self.phase)
    def relay_port(self, dialer, listener): return RELAY0 + 4 * IDX[dialer] + IDX[listener]
    def relay(self, dialer, listener, delay=(0.0, 0.0)):
        k = (dialer, listener)
        if k not in self.relays: self.relays[k] = Relay(self.relay_port(dialer, listener), P2P0 + IDX[listener])
        self.relays[k].delay_up, self.relays[k].delay_down = delay; return self.relays[k]
    def close_relays(self):
        for r in self.relays.values(): r.close()
        self.relays = {}
    def layout(self, sides, miners=(), isolated=(), relayed=False, delay=None, cut=False):
        """Restart every listed node with peers only inside its side (a side is a list of labels); `miners` mine.
        relayed: every link goes through a relay (delay: {(dialer, listener): (up_s, down_s)}); cut: the relays
        start cut, so the nodes run isolated until restore."""
        self.stop([l for s in sides for l in s if l in self.procs])
        for s in sides:
            for k, l in enumerate(s):
                if l in isolated: self.run(l, miner=l in miners, peers=(), listen=False); continue
                if relayed:
                    for p in s[:k]:
                        r = self.relay(l, p, (delay or {}).get((l, p), (0.0, 0.0)))
                        if cut: r.cut()
                self.run(l, miner=l in miners, peers=s[:k], listen=True, relayed=relayed)
        self.ev("layout", sides=sides, miners=list(miners), isolated=list(isolated), relayed=relayed, cut=cut)

class _FakeProc:
    seq = [1000]
    def __init__(self): _FakeProc.seq[0] += 1; self.pid = _FakeProc.seq[0]; self.returncode = None
    def poll(self): return self.returncode

class _FakeRelay:
    def __init__(self): self.delay_up = self.delay_down = 0.0; self.stats = {}
    def cut(self): pass
    def restore(self): pass
    def close(self): pass

class FakeNet(Net):
    """A synthetic network for --self-test only: no process, no socket, no port. blocks: hash -> (number, work,
    parent). Every node has a head and a set of stored blocks. When a node starts (sync on), it and its running peers
    all take the heaviest head among them, with its ancestors. Scenario hooks: on_run(net, l, miner, stop_at, peers)
    after a start, on_terminate(net, l, proc) just before a stop's SIGTERM would be sent. `fail`: nodes whose reads
    raise. A node that is not running refuses its reads, as a stopped pocold does."""
    def __init__(self, tid="fake-d0-s1"):
        super().__init__("/nonexistent-fake-net", 1, tid)
        self.blocks = {"G": (0, 0, None)}; self.head = {l: "G" for l in L}; self.stored = {l: {"G"} for l in L}
        self.fail, self.sync, self.mining, self.reorg_n = set(), True, {}, {l: 0 for l in L}
        self.on_run = self.on_terminate = None; self.peer_n = {l: 0 for l in L}
    def add(self, h, parent, dw=1):
        n0, w0, _ = self.blocks[parent]; self.blocks[h] = (n0 + 1, w0 + dw, parent); return h
    def chain(self, h):
        out = []
        while h is not None: out.append(h); h = self.blocks[h][2]
        return out
    def give(self, l, h):
        """Node l stores h and its ancestors and moves to it if it is heavier than its head."""
        self.stored[l].update(self.chain(h))
        if self.blocks[h][1] > self.blocks[self.head[l]][1]:
            if self.head[l] not in self.chain(h): self.reorg_n[l] += 1
            self.head[l] = h
    def running(self, l): return l in self.procs and self.procs[l].poll() is None
    def _b(self, x):
        num, w, par = self.blocks[x]
        return {"hash": x, "number": hex(num), "totalDifficulty": hex(w), "difficulty": hex(1), "stateRoot": "s", "receiptsRoot": "r", "parentHash": par}
    def _transport(self, l, m, p, timeout):
        if l in self.fail or not self.running(l): raise ConnectionRefusedError()
        h = self.head[l]; num, w, _ = self.blocks[h]
        if m == "pocol_status":
            return {"head": {"hash": h, "height": num, "totalWork": hex(w), "signed": False}, "peers": [{}] * self.peer_n[l],
                    "stats": {"reorgs": self.reorg_n[l], "syncSessions": 0}, "retention": {"maxReorgDepth": 0, "kSafe": 2}}
        if m == "eth_getBlockByHash": return self._b(p[0]) if p[0] in self.stored[l] else None
        if m == "eth_getBlockByNumber":
            k = int(p[0], 16); x = next((y for y in self.chain(h) if self.blocks[y][0] == k), None); return self._b(x) if x else None
        raise RuntimeError({"code": -32601})
    def pywork(self, l, top, expect=None):
        x = next(y for y in self.chain(self.head[l]) if self.blocks[y][0] == top)
        if expect is not None and x != expect: return None, "moved"
        return self.blocks[x][1], None
    def _spawn(self, l, cmd, env): return _FakeProc()
    def _terminate(self, l, p):
        if self.on_terminate: self.on_terminate(self, l, p)
        p.returncode = -15
    def _await_ports_closed(self, l): pass
    def relay(self, dialer, listener, delay=(0.0, 0.0)):
        return self.relays.setdefault((dialer, listener), _FakeRelay())
    def run(self, l, miner=False, peers=(), listen=True, stop_at=None, wait_up=True, relayed=False):
        super().run(l, miner=miner, peers=peers, listen=listen, stop_at=stop_at, wait_up=wait_up, relayed=relayed)
        self.mining[l] = miner
        group = [l] + [x for x in peers if self.running(x)]
        for x in group: self.peer_n[x] = max(self.peer_n[x], len(group) - 1)
        if self.sync:
            best = max((self.head[x] for x in group), key=lambda h: self.blocks[h][1])
            for x in group: self.give(x, best)
        if self.on_run: self.on_run(self, l, miner, stop_at, list(peers))

def port_open(p):
    with socket.socket() as s:
        s.settimeout(0.2); return s.connect_ex(("127.0.0.1", p)) == 0

def rlp_decode(b):
    def item(i):
        c = b[i]
        if c < 0x80: return b[i:i + 1], i + 1
        if c < 0xb8: n = c - 0x80; return b[i + 1:i + 1 + n], i + 1 + n
        if c < 0xc0: k = c - 0xb7; n = int.from_bytes(b[i + 1:i + 1 + k], "big"); return b[i + 1 + k:i + 1 + k + n], i + 1 + k + n
        if c < 0xf8: n = c - 0xc0; j, end = i + 1, i + 1 + n
        else: k = c - 0xf7; n = int.from_bytes(b[i + 1:i + 1 + k], "big"); j, end = i + 1 + k, i + 1 + k + n
        out = []
        while j < end: x, j = item(j); out.append(x)
        return out, end
    x, _ = item(0); return x

def short(t): return f"{t['number']}:{t['hash'][:12]}:w={t['work']:#x}"

def heads_now(n, ls):
    """Each node's head hash, or None where the read failed (unknown: judge_resolution then applies its default)."""
    out = {}
    for l in ls:
        try: out[l] = n.tip(l)["hash"]
        except Exception: out[l] = None
    return out

# ---------------------------------------------------------------------------------------------------------------
# Samplers (network side) feeding the pure verdicts
def sample_window(n, ls, secs, step=None):
    step = step or OBS["step_s"]; samples = []; t_start = n.t(); end = mono() + secs
    while True:
        for l in ls:
            try: x = n.tip(l); samples.append({"t": n.t(), "node": l, "ok": True, "head": x["hash"], "reorgs": x["reorgs"]})
            except Exception as e: samples.append({"t": n.t(), "node": l, "ok": False, "head": None, "err": err_kind(e)})
        if mono() >= end: break
        time.sleep(step)
    return judge_window(samples, ls, t_start, n.t(), step)


def sample_resolution(n, ls, heavy, light, light_work, t0=None, before=None):
    """Samples every node every OBS["resolution_step_s"] from t0 until each node is on the heavier tip or past its
    bounds; returns judge_resolution's verdict with the per-node times. light: the lighter tip's hash; light_work:
    its total work (the same block carries the same totalDifficulty everywhere; a node on the heavier side need not
    hold the lighter tip). Each node's own reading of the lighter tip is kept as `light_td_read` where it holds it.
    before: each node's head read at or before t0 (judge_resolution)."""
    step = OBS["resolution_step_s"]; t0 = n.t() if t0 is None else t0; samples = []; light_w = {}; mismatch = False
    done, first_store = set(), {}
    hard_end = t0 + BOUNDS["deliver"] + BOUNDS["converge"] + 1
    while n.t() < hard_end and len(done) < len(ls):
        for l in ls:
            if l in done: continue
            try:
                head = n.tip(l)["hash"]; b = n.blk(l, heavy)  # head first, so a head on the heavier tip reads it as stored too
                if l not in light_w:
                    lb = n.blk(l, light); light_w[l] = int(lb["totalDifficulty"], 16) if lb else None
                    if light_w[l] is not None and light_w[l] != light_work: mismatch = True
                s = {"t": n.t(), "node": l, "ok": True, "head": head, "stored": b is not None,
                     "stored_td": int(b["totalDifficulty"], 16) if b else None}
                if s["stored"] and l not in first_store: first_store[l] = s["t"]
                if head == heavy and s["stored"]: done.add(l)
                if l in first_store and s["t"] - first_store[l] > BOUNDS["converge"]: done.add(l)
                if l not in first_store and s["t"] - t0 > BOUNDS["deliver"]: done.add(l)
            except Exception as e: s = {"t": n.t(), "node": l, "ok": False, "head": None, "stored": None, "stored_td": None, "err": err_kind(e)}
            samples.append(s)
        time.sleep(step)
    j = judge_resolution(samples, ls, heavy, {l: light_work for l in ls}, t0, before=before)
    j["light_work"] = light_work; j["light_td_read"] = light_w
    if mismatch: j["verdict"] = "tool-error"; j["note"] = "a node reported another total work for the lighter tip"
    return j

# ---------------------------------------------------------------------------------------------------------------
# Trial building blocks
def bootstrap(n, with_d=False, height=8):
    n.phase = "bootstrap"; dn.init(n.work, ",".join(MINERS), NET_ARGS)
    ls = MINERS + (["d"] if with_d else [])
    n.layout([ls], miners=MINERS)
    if not n.wait("bootstrap height", lambda: min(n.tip(l)["number"] for l in ls) >= height, BOUNDS["bootstrap"]): raise RuntimeError("bootstrap: no progress")
    # One common head before the partition: stopping every miner at once can itself freeze an equal-work tie at the
    # top (seen in the first smoke run of round 1), which would blur the fork point. So the miners stop one at a time,
    # as e2e_devnet.py step 2 does: all but one stop, every node follows the last miner's next block, then it stops.
    last = MINERS[-1]
    for attempt in range(4):
        others = [l for l in ls if l != last]
        n.stop(others)
        for k, l in enumerate(others): n.run(l, peers=[last] + others[:k])
        h0 = n.tip(last)["number"]
        if n.wait("one head after the last miner's block", lambda: n.tip(last)["number"] > h0 and len({n.tip(l)["hash"] for l in ls}) == 1, BOUNDS["sync"]):
            n.stop([last]); n.run(last, peers=others)
            if n.wait("one common head", lambda: len({n.tip(l)["hash"] for l in ls}) == 1, BOUNDS["sync"]):
                base = n.tip("a"); n.ev("base", head=short(base), attempt=attempt); return base
        n.layout([ls], miners=MINERS); time.sleep(3)
    raise RuntimeError("bootstrap: no common head")

def grow_sides(n, sides, base_h, depth):
    """Partitioned mining: one miner per side (its first node) runs with --stop-at base_h + depth[side], so it mines
    exactly to that height and exits; the side's follower keeps running, and the miner restarts without mining."""
    n.phase = "split"; n.stop([l for s in sides for l in s if l in n.procs])
    for k, s in enumerate(sides):
        lone = len(s) == 1
        n.run(s[0], miner=True, peers=(), listen=not lone, stop_at=base_h + depth[k], wait_up=False)
        for j, l in enumerate(s[1:], 1): n.run(l, peers=s[:j])
    n.ev("partitioned mining", sides=sides, stop_at=[base_h + d for d in depth])
    frozen = set(); t = mono()
    while len(frozen) < len(sides) and mono() - t < BOUNDS["side_depth"]:
        for k, s in enumerate(sides):
            if k in frozen or n.procs[s[0]].poll() is None: continue
            n.reap(s[0]); n.run(s[0], peers=s[1:] if len(s) > 1 else (), listen=len(s) > 1)
            frozen.add(k); n.ev("side frozen", side=s, height=n.tip(s[0])["number"])
        time.sleep(0.1)
    if len(frozen) < len(sides): raise RuntimeError("partitioned mining did not reach the target depth")
    for s in sides:
        if not n.wait(f"side {''.join(s)} agrees inside", lambda: len({n.tip(l)["hash"] for l in s}) == 1, BOUNDS["side_agree"]):
            n.ev("side does not agree inside", side=s)
    isolation = {l: n.tip(l)["peers"] for s in sides for l in s}
    tips = {"".join(s): n.tip(s[0]) for s in sides}
    n.ev("frozen split", tips={k: short(v) for k, v in tips.items()}, peers=isolation)
    return tips, isolation

def full(n, ls, work_check=False):
    """Each node's head (height, hash, totalWork, stateRoot, receiptsRoot), its counters, and optionally whether its
    totalWork equals the W computed here from its committed targets."""
    out = {}
    for l in ls:
        t = n.tip(l); tr = n.triple(l, t["number"])
        out[l] = {"height": t["number"], "hash": t["hash"], "totalWork": hex(t["work"]), "stateRoot": tr[1], "receiptsRoot": tr[2],
                  "peers": t["peers"], "reorgs": t["reorgs"], "maxReorgDepth": t["maxReorgDepth"], "syncSessions": t["syncSessions"]}
        if work_check: w, bad = n.pywork(l, t["number"]); out[l]["W_independent_ok"] = bad is None and w == t["work"]
    return out

def lca_height(n, ls):
    low = min(n.tip(l)["number"] for l in ls)
    return next(k for k in range(low, -1, -1) if k == 0 or len({n.canon(l, k) for l in ls}) == 1)

def stored_all(n, ls, tips):
    return all(n.blk(l, t["hash"]) is not None for l in ls for t in tips)

def fork_children(n, tips, base_h, reader):
    """The children of the fork point (height base_h + 1) on each branch, as `reader` holds them: hash, signed flag,
    attempt, proposer (RPC gives these; the local timely flag and importSeq are not exposed)."""
    kids = {}
    for k in tips:
        try:
            h = n.canon(k[0], base_h + 1); b = n.blk(reader, h) or n.blk(k[0], h) or {}
            p = b.get("pocol") or {}
            kids[k] = {"hash": h, "signed": p.get("signed"), "attempt": p.get("attempt"), "timestamp": b.get("timestamp")}
        except Exception as e: kids[k] = {"error": err_kind(e)}
    return kids

def resume_and_check(n, ls, miners, label):
    """#143's criterion: H = highest head when mining resumes + kSafe; every node above H + kSafe within the bound;
    one canonical (hash, stateRoot, receiptsRoot) at every height 1..H; then the miners stop and one totalWork is
    required on one snapshot (the very reading that met the wait), whose every head must equal its independently
    computed W. One check event; each wait's record is kept. Verdicts (judge_criterion): pass; unresolved-not-grown
    (mining did not reach the height: not a protocol result); insufficient-coverage (an unmet wait that could not
    see: wait_unresolved); fail-disagreement / fail-work (valid reads, the criterion not met)."""
    n.phase = "resume"
    top = max(n.tip(l)["number"] for l in ls); k_safe = n.st("a")["retention"]["kSafe"]; H = top + k_safe
    n.layout([ls], miners=miners)
    waits = {}
    grown = n.wait("resumed mining passes H + kSafe", lambda: min(n.tip(l)["number"] for l in ls) >= H + k_safe, BOUNDS["grown"]); waits["grown"] = n.last_wait
    agree = grown and n.wait("agreement 1..H", lambda: first_disagreement(H, lambda i, k: n.triple(ls[i], k), range(len(ls))) is None, BOUNDS["agree_to_H"])
    if grown: waits["agree"] = n.last_wait
    first = first_disagreement(H, lambda i, k: n.triple(ls[i], k), range(len(ls))) if grown else None
    n.layout([ls])
    seen = {}
    def one_work():
        s = {l: n.tip(l) for l in ls}; seen["s"] = s; return len({v["work"] for v in s.values()}) == 1
    equal = n.wait("one totalWork on one snapshot", one_work, BOUNDS["one_work"]); waits["one_work"] = n.last_wait
    ws = {l: n.pywork(l, seen["s"][l]["number"], expect=seen["s"][l]["hash"]) for l in ls} if equal else {}
    moved = sorted(l for l, (w, bad) in ws.items() if bad == "moved")
    w_ok = equal and all(bad is None and w == seen["s"][l]["work"] for l, (w, bad) in ws.items())
    v = judge_criterion(waits, bool(agree and first is None), equal, w_ok, moved=bool(moved))
    return n.check("resume", label=label, miners=list(miners), H=H, kSafe=k_safe, grown=grown, agree_1_to_H=bool(agree and first is None), moved=moved,
                   first_disagreement=first, one_work_same_snapshot=equal, W_each_head_ok=w_ok, waits=waits,
                   heads={l: short(v2) for l, v2 in seen.get("s", {}).items()}, verdict=v)


def restart_check(n, ls, label):
    """A restart of every process (not a live disconnection): the same heads before and after, judged on a 30 s
    window after every node answers again."""
    n.phase = "restart"; before = {l: n.tip(l)["hash"] for l in ls}
    n.stop(ls); n.layout([ls])
    up = n.wait("every node answers after the restart", lambda: all(n.up(l) for l in ls), 60); wait_info = n.last_wait
    w = sample_window(n, ls, BOUNDS["post_observe"])
    after = {l: w["nodes"][l]["last_head"] for l in ls}
    state = full(n, ls, work_check=True)
    if not up or w["verdict"] == "insufficient-coverage": v = "insufficient-coverage"
    elif w["verdict"] == "changed": v = "head-changed"
    else: v = "same-head" if before == after and all(w["nodes"][l]["first_head"] == before[l] for l in ls) else "head-changed"
    return n.check("restart", label=label, before=before, after=after, wait=wait_info, window=w, state=state, verdict=v)


def live_cycle(n, ls, label):
    """A live disconnection: the nodes peer through relays; every relay is cut while the processes keep running,
    then restored. Checks that every node had a peer before, the peers drop and come back (the time back includes the
    nodes' own redial backoff), the processes stay the same, and no head moves (30 s window after)."""
    n.phase = "live-cycle"; pids = {l: n.procs[l].pid for l in ls}; before = {l: n.tip(l)["hash"] for l in ls}
    connected = all(n.tip(l)["peers"] >= 1 for l in ls)
    for r in n.relays.values(): r.cut()
    t_cut = n.t()
    dropped = n.wait("peers drop to 0 with the relays cut", lambda: all(n.tip(l)["peers"] == 0 for l in ls), BOUNDS["disconnect"])
    during = sample_window(n, ls, BOUNDS["cut"])
    for r in n.relays.values(): r.restore()
    t_restore = n.t()
    back = n.wait("peers back with the relays restored", lambda: all(n.tip(l)["peers"] >= 1 for l in ls), BOUNDS["reconnect_live"], step=0.5)
    t_back = n.t()
    after_w = sample_window(n, ls, BOUNDS["after_cycle"])
    after = {l: after_w["nodes"][l]["last_head"] for l in ls}
    same_procs = all(l in n.procs and n.procs[l].pid == pids[l] and n.procs[l].poll() is None for l in ls)
    if not connected: v = "not-connected-before"
    elif not dropped: v = "disconnect-not-observed"
    elif not back: v = "reconnect-not-observed"
    elif not same_procs: v = "process-restarted"
    elif "changed" in (during["verdict"], after_w["verdict"]): v = "head-changed"
    elif "insufficient-coverage" in (during["verdict"], after_w["verdict"]): v = "insufficient-coverage"
    else: v = "same-head" if before == after else "head-changed"
    return n.check("live-disconnect", label=label, before=before, after=after, connected_before=connected, peers_dropped=dropped, reconnected=back,
                   cut_s=round(t_restore - t_cut, 2), reconnect_s=round(t_back - t_restore, 2) if back else None,
                   same_processes=same_procs, relay_stats={f"{a}->{b}": dict(r.stats) for (a, b), r in n.relays.items()},
                   window_cut=during, window_after=after_w, verdict=v)


def reconnect_and_resolve(n, tips, split, label, delay=None):
    """The partition heals while every process runs: the miner-less nodes start peered through relays that are cut
    (so they stay apart), every node must answer and show no peer, then every relay is restored at t0 (the time to
    the first delivery includes the nodes' redial backoff). A tie: every node must store both tips, then a stability
    window. Near-equal work: every node must store the heavier tip and switch to it (delivery and convergence bounds
    apart), then a stability window whose first and last heads must be the heavier tip."""
    ls = MINERS; n.phase = "heal"
    n.layout([ls], relayed=True, delay=delay, cut=True)
    apart = n.wait("every node up and apart before the heal", lambda: all(n.tip(l)["peers"] == 0 for l in ls), BOUNDS["heal_isolated"])
    before = heads_now(n, ls); t0 = n.t()
    for r in n.relays.values(): r.restore()
    if split["case"] == "tie":
        known = n.wait("every node stores both tips", lambda: stored_all(n, ls, tips.values()), BOUNDS["deliver"]); sw = n.last_wait
        w = sample_window(n, ls, BOUNDS["observe"])
        heads = {l: w["nodes"][l]["last_head"] for l in ls}
        own = {l: next((k for k, t in tips.items() if t["hash"] == heads[l]), "other") for l in ls}
        return n.check("tie-window", label=label, apart_before=apart, healed_s=t0, stored_both=known, stored_wait=sw,
                       tie_choices=own, window=w, verdict=judge_tie(known, w, sw))
    heavy = tips[split["heavier"]]["hash"]; light = next(t["hash"] for k, t in tips.items() if k != split["heavier"])
    res = sample_resolution(n, ls, heavy, light, next(t["work"] for k, t in tips.items() if k != split["heavier"]), t0, before)
    w = sample_window(n, ls, BOUNDS["post_observe"]) if res["verdict"] == "converged" else None
    return n.check("resolution", label=label, apart_before=apart, healed_s=t0, heavy=heavy, light=light, resolution=res, window=w,
                   stored_lighter_too=stored_all(n, ls, tips.values()), verdict=after_window(res["verdict"], w, heavy) if w else res["verdict"])


def overtake(n, tips, winner_side):
    """From a reconnected tie: one node whose head is on `winner_side`'s branch restarts as a miner with no peer (so
    its block cannot spread while it is made), mines until its head grows, and stops. The tip read while it still
    mined (`new_tip`) can be passed by one more block before SIGTERM, so the target is the head the miner persisted:
    it restarts once without mining and with no peer (nothing can move its head), that head is read, checked to be
    `new_tip` or a descendant of it on the chosen branch (else overtake-target-moved, unresolved), and its work is
    recomputed here from the committed targets and compared with the old tips' work. Then it restarts without mining,
    peered through relays (t0: just before that start), and every node's storage and choice of the target (the
    others kept running all along) is judged, then a stability window on the target."""
    ls = MINERS; w_hash = tips[winner_side]["hash"]; w_num = tips[winner_side]["number"]; n.phase = "overtake"
    miner = next((l for l in ls if n.tip(l)["hash"] == w_hash), None)
    if miner is None: return n.check("overtake", verdict="inconclusive", note="no node on the chosen branch")
    h0 = n.tip(miner)["number"]; old_max = max(t["work"] for t in tips.values())
    others = [l for l in ls if l != miner]
    n.stop([miner]); n.run(miner, miner=True, peers=(), listen=False)
    grew = n.wait("the overtake miner grows (isolated)", lambda: n.tip(miner)["number"] > h0, BOUNDS["extra_block"], step=0.05); gw = n.last_wait
    t_prod = n.t(); new = n.tip(miner)
    branch_ok = n.canon(miner, w_num) == w_hash
    held_elsewhere = {l: n.blk(l, new["hash"]) is not None for l in others}
    n.stop([miner])
    n.run(miner, peers=(), listen=False)  # the persisted head, read with mining off and no peer
    final = n.tip(miner)
    on_new = final["hash"] == new["hash"] or (final["number"] > new["number"] and n.canon(miner, new["number"]) == new["hash"])
    branch_final = n.canon(miner, w_num) == w_hash
    w_ind, bad = n.pywork(miner, final["number"]); work_ok = bad is None and w_ind == final["work"]
    moved = bool(grew) and not (on_new and branch_final)
    n.stop([miner]); before = dict(heads_now(n, others), **{miner: final["hash"]}); t0 = n.t()
    for p in others: n.relay(miner, p)
    n.run(miner, peers=others, listen=True, relayed=True)
    loser = next(t["hash"] for k, t in tips.items() if k != winner_side)
    target = final
    if grew and not moved and work_ok: res = sample_resolution(n, ls, target["hash"], loser, old_max, t0, before)
    else: res = None
    v = judge_overtake(grew, branch_ok and branch_final, w_ind if work_ok else None, old_max, res, grow_wait=gw, target_moved=moved, work_ok=work_ok)
    w = sample_window(n, ls, BOUNDS["post_observe"]) if v == "converged" else None
    return n.check("overtake", miner=miner, winner_side=winner_side, grew=grew, grow_wait=gw, produced_s=t_prod, reconnect_start_s=t0,
                   new_tip=short(new), target=short(target), target_moved_past_recorded=final["number"] - new["number"],
                   target_descends_from_new_tip=on_new, target_on_chosen_branch=branch_final,
                   target_work_independent=hex(w_ind), target_W_ok=work_ok, new_work_over_old=final["work"] - old_max, branch_ok=branch_ok,
                   held_by_others_before_reconnect=held_elsewhere, resolution=res, window=w,
                   verdict=after_window(v, w, target["hash"]) if w else v)

# ---------------------------------------------------------------------------------------------------------------
def roles(seed, swap=False):
    r = random.Random(seed); lone = r.choice(MINERS); pair = [m for m in MINERS if m != lone]; r.shuffle(pair)
    if swap:  # role swap (extension): another node is alone, and the pair's other node mines
        lone, pair = pair[0], [pair[1], lone]
    return lone, pair, r

def trial_ref(n, seed, depth, opt):
    """No partition: every miner mines 15 blocks past the base, the miners stop, and one totalWork is required on one
    snapshot (the reading that met the wait), whose every head must equal W computed here; every node must agree on
    (hash, stateRoot, receiptsRoot) at 1..shared (the highest height their canonical chains share). Both waits are
    kept in the check and judged by judge_criterion (the resume check's rule): pass, unresolved-not-grown,
    insufficient-coverage, fail-disagreement or fail-work."""
    base = bootstrap(n); n.phase = "reference"
    n.layout([MINERS], miners=MINERS); waits = {}
    n.wait("15 blocks past the base", lambda: min(n.tip(l)["number"] for l in MINERS) >= base["number"] + 15, BOUNDS["bootstrap"]); waits["grown"] = n.last_wait
    n.layout([MINERS]); seen = {}
    def one_work():
        s = {l: n.tip(l) for l in MINERS}; seen["s"] = s; return len({v["work"] for v in s.values()}) == 1
    equal = n.wait("one totalWork on one snapshot", one_work, BOUNDS["sync"]); waits["one_work"] = n.last_wait
    ws = {l: n.pywork(l, seen["s"][l]["number"], expect=seen["s"][l]["hash"]) for l in MINERS} if equal else {}
    moved = sorted(l for l, (w, bad) in ws.items() if bad == "moved")
    w_ok = equal and all(bad is None and w == seen["s"][l]["work"] for l, (w, bad) in ws.items())
    shared = lca_height(n, MINERS); recs = full(n, MINERS, work_check=True)
    first = first_disagreement(shared, lambda i, k: n.triple(MINERS[i], k), range(3))
    v = judge_criterion(waits, first is None, equal, w_ok, moved=bool(moved))
    one_head = len({x["hash"] for x in seen["s"].values()}) == 1 if equal else None  # shown, not judged (#143's criterion)
    n.check("reference", shared=shared, identical_1_to_shared=first is None, first_disagreement=first, one_work_same_snapshot=equal,
            W_each_head_ok=w_ok, moved=moved, one_head=one_head, waits=waits, heads={l: short(x) for l, x in seen.get("s", {}).items()}, verdict=v)
    return {"base": short(base), "shared": shared, "nodes": recs, "verdict": v}

def split_then(n, seed, depth, extra_for=None, swap=False, with_d=False):
    lone, pair, r = roles(seed, swap)
    base = bootstrap(n, with_d=with_d)
    base_state = full(n, MINERS + (["d"] if with_d else []), work_check=True)
    sides = [[lone], pair]
    d = [depth + (1 if extra_for == 0 else 0), depth + (1 if extra_for == 1 else 0)]
    tips, iso = grow_sides(n, sides, base["number"], d)
    return base, base_state, sides, tips, iso, classify_split(tips)

def split_record(n, base, base_state, sides, tips, iso, split, depth):
    rec = {"base": short(base), "state_base": base_state, "sides": sides, "target_depth": depth,
           "frozen": {k: short(v) for k, v in tips.items()}, "isolation_peers": iso, "split": split,
           "lca_before_reconnect": base["number"], "depths": {k: v["number"] - base["number"] for k, v in tips.items()},
           "work_delta": split.get("delta"), "fork_children": fork_children(n, tips, base["number"], MINERS[0])}
    rec["state_frozen"] = full(n, MINERS, work_check=True)
    return rec

def trial_tie(n, seed, depth, opt):
    """A 1|2 partition by seed roles, each side `depth` blocks past the base; the heal with every process running;
    a tie window (or, for unequal work, the resolution); two live disconnections; a restart; for a tie, an overtake
    and another restart; the #143 resume check. opt: swap (role swap), lite (extension budget: when no tie was
    produced, only the heal and the resume check)."""
    base, bst, sides, tips, iso, split = split_then(n, seed, depth, swap=opt.get("swap", False))
    rec = split_record(n, base, bst, sides, tips, iso, split, depth)
    if split["case"] == "same": rec["verdict"] = "no-split"; return rec
    if split["case"] != "tie": rec["note"] = "no equal-work split produced: recorded under the near-equal (diff) case, not as a tie"
    rec["reconnect"] = reconnect_and_resolve(n, tips, split, "heal")
    rec["state_reconnected"] = full(n, MINERS, work_check=True)
    if not (opt.get("lite") and split["case"] != "tie"):
        rec["live_cycles"] = [live_cycle(n, MINERS, f"live disconnection {k + 1}") for k in range(2)]
        n.close_relays()
        rec["restart_during"] = restart_check(n, MINERS, "after the heal and the live disconnections")
    n.close_relays()
    _, _, r = roles(seed, opt.get("swap", False))
    if split["case"] == "tie":
        rec["overtake"] = overtake(n, tips, r.choice(sorted(tips)))
        rec["state_overtaken"] = full(n, MINERS, work_check=True)
        n.close_relays()
        rec["restart_after"] = restart_check(n, MINERS, "after the overtake")
    rec["resume"] = resume_and_check(n, MINERS, MINERS, "all miners")
    rec["state_final"] = full(n, MINERS, work_check=True)
    return rec


def trial_diff(n, seed, depth, opt):
    """As trial_tie, with one side a block deeper. opt delay_s (extension): every relayed link between the two sides
    holds the data coming FROM the heavier side by that many seconds (only that direction)."""
    _, _, r = roles(seed, opt.get("swap", False))
    base, bst, sides, tips, iso, split = split_then(n, seed, depth, extra_for=r.choice([0, 1]), swap=opt.get("swap", False))
    rec = split_record(n, base, bst, sides, tips, iso, split, depth)
    if split["case"] == "same": rec["verdict"] = "no-split"; return rec
    delay = None
    if opt.get("delay_s") and split["case"] == "diff":
        heavy = set(split["heavier"]); delay = {}; d = opt["delay_s"]
        for a in MINERS:          # a dials b (a relay in front of b): up = a -> b, down = b -> a
            for b in MINERS:
                if a != b and ((a in heavy) != (b in heavy)): delay[(a, b)] = (d, 0.0) if a in heavy else (0.0, d)
        rec["delay"] = {f"{a}->{b}": {"up_s": u, "down_s": dd} for (a, b), (u, dd) in delay.items()}
    rec["reconnect"] = reconnect_and_resolve(n, tips, split, "heal", delay=delay)
    rec["state_reconnected"] = full(n, MINERS, work_check=True)
    for rl in n.relays.values(): rl.delay_up = rl.delay_down = 0.0  # the live cycles run without delay
    rec["live_cycles"] = [live_cycle(n, MINERS, f"live disconnection {k + 1}") for k in range(2)]
    n.close_relays()
    rec["restart_after"] = restart_check(n, MINERS, "after the heal and the live disconnections")
    rec["resume"] = resume_and_check(n, MINERS, MINERS, "all miners")
    rec["state_final"] = full(n, MINERS, work_check=True)
    return rec


def trial_order(n, seed, depth, opt):
    """Observer d (no miner) holds the base, stays isolated during the split, then receives one side first (its only
    peer), and the other side only after it stores the first side's tip. A tie: both expectations are recorded, the
    round-1 pre-registered one ("the first imported child is kept") and the flag-aware rule (§9: untimely, unsigned,
    importSeq), the latter stated only when the children's flags were read and agree. Unequal work: d's resolution
    from the second attach (delivery and convergence bounds, eligibility), then a window on the heavier tip."""
    lone, pair, r = roles(seed)
    base = bootstrap(n, with_d=True); bst = full(n, MINERS + ["d"], work_check=True)
    n.layout([["d"]], isolated=["d"])
    sides = [[lone], pair]
    tips, iso = grow_sides(n, sides, base["number"], [depth, depth])
    split = classify_split(tips); n.phase = "order"
    rec = {"base": short(base), "state_base": bst, "sides": sides, "split": split, "frozen": {k: short(v) for k, v in tips.items()},
           "depths": {k: v["number"] - base["number"] for k, v in tips.items()}, "work_delta": split.get("delta"), "isolation_peers": iso}
    if split["case"] == "same": rec["verdict"] = "no-split"; n.check("order", verdict="no-split"); return rec
    k0 = seed % 2 if not opt.get("swap_first") else 1 - seed % 2
    first = "".join(sides[k0]); second = "".join(sides[1 - k0])
    n.stop(["d"]); n.run("d", peers=(), listen=True)
    def attach(side):
        s0 = side[0]; n.stop([s0]); n.run(s0, peers=["d"], listen=len(side) > 1); n.ev("attach to d", side=side)
    attach(sides[k0])
    got1 = n.wait("d stores the first side's tip", lambda: n.blk("d", tips[first]["hash"]) is not None, BOUNDS["deliver"]); gw1 = n.last_wait
    d1 = n.tip("d"); t_first = n.t()
    t0 = n.t(); attach(sides[1 - k0])
    if split["case"] == "diff":
        heavy_k = split["heavier"]; light_k = next(k for k in tips if k != heavy_k)
        res = sample_resolution(n, ["d"], tips[heavy_k]["hash"], tips[light_k]["hash"], tips[light_k]["work"], t0, {"d": d1["hash"]})
        got2 = n.wait("d stores the second side's tip", lambda: n.blk("d", tips[second]["hash"]) is not None, BOUNDS["deliver"]); gw2 = n.last_wait
        w = sample_window(n, ["d"], BOUNDS["post_observe"]) if res["verdict"] == "converged" else None
        v = after_window(res["verdict"], w, tips[heavy_k]["hash"]) if w else res["verdict"]
    else:
        got2 = n.wait("d stores the second side's tip", lambda: n.blk("d", tips[second]["hash"]) is not None, BOUNDS["deliver"]); gw2 = n.last_wait
        res = None; w = sample_window(n, ["d"], BOUNDS["observe"]); v = judge_tie(got1 and got2, w, [gw1, gw2])
    d2 = n.tip("d")
    kids = fork_children(n, tips, base["number"], "d")
    read = all("error" not in x for x in kids.values())
    same_flags = read and len({(x.get("signed"), x.get("attempt")) for x in kids.values()}) == 1
    if split["case"] == "tie" and same_flags: expect, rule = tips[first]["hash"], "tie, same signed flag and attempt: the first imported child is kept (importSeq)"
    elif split["case"] == "tie" and read: expect, rule = None, "tie, children differ in signed flag or attempt: timely/signed precede import order (§9); recorded, not predicted from RPC"
    elif split["case"] == "tie": expect, rule = None, "tie, the children's flags could not be read: recorded, not predicted"
    else: expect, rule = tips[split["heavier"]]["hash"], "heavier work, whatever the order"
    legacy_expect = tips[first]["hash"] if split["case"] == "tie" else None
    rec.update({"fork_children": kids, "first": first, "second": second, "swap_first": bool(opt.get("swap_first")),
                "d_after_first": short(d1), "first_stored_s": t_first, "second_attach_s": t0, "stored_first": got1, "stored_second": got2,
                "d_final": short(d2),
                "expectation_legacy": {"rule": "the first imported child is kept (round-1 pre-registered; sending order, not observed import order)",
                                       "met": (d2["hash"] == legacy_expect) if legacy_expect else None},
                "expectation_rule": {"rule": rule, "met": (d2["hash"] == expect) if expect else None},
                "d_choice": next((k for k, t in tips.items() if t["hash"] == d2["hash"]), "other")})
    n.check("order", first=first, d_final=short(d2), resolution=res, window=w, stored_waits=[gw1, gw2], legacy_met=rec["expectation_legacy"]["met"],
            rule_met=rec["expectation_rule"]["met"], verdict=v)
    rec["reconnect_all"] = reconnect_and_resolve(n, tips, split, "all nodes after the order phase")
    n.close_relays()
    rec["resume"] = resume_and_check(n, MINERS, MINERS, "all miners")
    return rec


def trial_skew(n, seed, depth, opt):
    lone, pair, r = roles(seed)
    s = opt.get("skew_s", 0.5); sign = -1 if opt.get("reverse") else 1
    n.skew = {lone: sign * s, pair[0]: -sign * s, pair[1]: 0}
    rec = trial_tie(n, seed, depth, {}); rec["skew_s"] = n.skew; return rec

def trial_resume(n, seed, depth, opt):
    """From a healed split: the miners of ONE side resume first (all of them next)."""
    base, bst, sides, tips, iso, split = split_then(n, seed, depth)
    rec = split_record(n, base, bst, sides, tips, iso, split, depth)
    if split["case"] == "same": rec["verdict"] = "no-split"; return rec
    rec["reconnect"] = reconnect_and_resolve(n, tips, split, "heal")
    n.close_relays()
    one = sides[seed % 2]
    rec["resume_one_side"] = resume_and_check(n, MINERS, one, f"one side first ({''.join(one)})")
    rec["resume_all"] = resume_and_check(n, MINERS, MINERS, "all miners")
    return rec


class BgSampler:
    """Samples one node in the background every `step` s (head, whether it holds the heavier and the lighter tip, and
    the heavier tip's totalDifficulty there), so a delivery's transitions are seen while the frames are still being
    sent, not only once they all are."""
    def __init__(self, n, l, heavy, light, step=0.05):
        self.n, self.l, self.heavy, self.light, self.step, self.samples, self.on = n, l, heavy, light, step, [], True
        self.th = threading.Thread(target=self._run, daemon=True); self.th.start()
    def _run(self):
        n, l = self.n, self.l
        while self.on:
            try:
                h = n.tip(l)["hash"]; b = n.blk(l, self.heavy); lb = n.blk(l, self.light)  # head first: on it implies stored below
                self.samples.append({"t": n.t(), "node": l, "ok": True, "head": h, "stored": b is not None, "stored_light": lb is not None,
                                     "stored_td": int(b["totalDifficulty"], 16) if b else None})
            except Exception as e: self.samples.append({"t": n.t(), "node": l, "ok": False, "head": None, "stored": None, "stored_td": None, "err": err_kind(e)})
            time.sleep(self.step)
    def stop(self): self.on = False; self.th.join(12)
    def head_series(self, names):
        """The head changes seen, as (t, branch name or hash prefix)."""
        out, last = [], None
        for s in self.samples:
            if s["ok"] and s["head"] != last:
                last = s["head"]; out.append((s["t"], names.get(last, last[:12])))
        return out

def e2e_wire():
    """The test peer of e2e_devnet.py (hello, block frames, frame reader), imported, not copied."""
    sys.path.insert(0, os.path.join(ROOT, "tests")); import e2e_devnet as e; return e

def trial_deliver(n, seed, depth, opt):
    """Extension: controlled delivery to observer d, which holds the base, from a test peer claiming genesis (so d
    starts no sync session): each order of DELIVERY_ORDERS is run on a fresh copy of d's base store. Out-of-order
    blocks wait in d's orphan pool until their parent arrives."""
    e = e2e_wire()
    lone, pair, r = roles(seed)
    base = bootstrap(n, with_d=True); bst = full(n, MINERS + ["d"], work_check=True)
    n.stop(["d"]); d_base = os.path.join(n.work, "d-base"); shutil.copytree(os.path.join(n.work, "data", "d"), d_base)
    sides = [[lone], pair]
    tips, iso = grow_sides(n, sides, base["number"], [depth, depth])
    split = classify_split(tips)
    rec = {"base": short(base), "state_base": bst, "sides": sides, "split": split, "frozen": {k: short(v) for k, v in tips.items()},
           "depths": {k: v["number"] - base["number"] for k, v in tips.items()}, "isolation_peers": iso,
           "work_delta": split.get("delta"), "fork_children": fork_children(n, tips, base["number"], MINERS[0]), "deliveries": []}
    n.phase = "deliver"
    if split["case"] == "same": rec["verdict"] = "no-split"; return rec
    branch = {k: [n.rpc(k[0], "pocol_getBlockRlp", [hex(h)]) for h in range(base["number"] + 1, tips[k]["number"] + 1)] for k in tips}
    if split["case"] == "diff": heavy_k = split["heavier"]
    else: heavy_k = sorted(tips)[0]  # a tie: "heavier" names the first side, for the order only
    light_k = next(k for k in tips if k != heavy_k)
    info = json.load(open(os.path.join(n.net, "devnet.json"))); genesis = bytes.fromhex(info["genesisHash"][2:])
    rng = random.Random(seed * 1000 + depth)
    for order in opt.get("orders", DELIVERY_ORDERS):
        shutil.rmtree(os.path.join(n.work, "data", "d"), ignore_errors=True); shutil.copytree(d_base, os.path.join(n.work, "data", "d"))
        n.run("d", peers=(), listen=True)
        H, Lb = branch[heavy_k], branch[light_k]
        plan = {"heavier-first": [(b, 0) for b in H] + [(b, 0) for b in Lb], "lighter-first": [(b, 0) for b in Lb] + [(b, 0) for b in H],
                "heavier-tip-first": [(b, 0) for b in reversed(H)] + [(b, 0) for b in reversed(Lb)],
                "lighter-tip-first": [(b, 0) for b in reversed(Lb)] + [(b, 0) for b in reversed(H)],
                "interleaved-shuffled": None, "lighter-first-heavier-delayed": [(b, 0) for b in Lb] + [(b, 1.0) for b in H]}[order]
        if plan is None:
            mixed = [(b, 0) for b in H + Lb]; rng.shuffle(mixed); plan = mixed
        s = socket.create_connection(("127.0.0.1", P2P0 + IDX["d"]))
        s.sendall(e.hello(info["chainId"], genesis, genesis, 0, 0, b"study-deliver", info))
        d_before = heads_now(n, ["d"]); bg = BgSampler(n, "d", tips[heavy_k]["hash"], tips[light_k]["hash"])
        t_first_heavy = None; t_first = n.t()
        for b, wait_s in plan:
            if wait_s: time.sleep(wait_s)
            if b in H and t_first_heavy is None: t_first_heavy = n.t()
            s.sendall(e.block_frame(b))
        t_sent = n.t()
        names = {tips[k]["hash"]: k for k in tips}
        last = {k: max(i for i, (b, _) in enumerate(plan) if b in branch[k]) for k in tips}
        complete_first = min(tips, key=lambda k: last[k])  # the branch whose frames were all sent first (it can be imported first)
        if split["case"] == "diff":
            heavy_h = tips[heavy_k]["hash"]
            n.wait("d on the heavier tip or past the bounds", lambda: any(x["ok"] and x["head"] == heavy_h and x["stored"] for x in bg.samples[-3:]),
                   BOUNDS["deliver"] + BOUNDS["converge"])
            bg.stop()
            res = judge_resolution(bg.samples, ["d"], heavy_h, {"d": tips[light_k]["work"]}, t_first_heavy, before=d_before)
            res["head_series"] = bg.head_series(names)
            w = sample_window(n, ["d"], BOUNDS["post_observe"]) if res["verdict"] == "converged" else None
            v = after_window(res["verdict"], w, heavy_h) if w else res["verdict"]
        else:
            bg.stop()
            known = n.wait("d stores both tips", lambda: stored_all(n, ["d"], tips.values()), BOUNDS["deliver"])
            res = {"head_series": bg.head_series(names), "stored_wait": n.last_wait}
            w = sample_window(n, ["d"], BOUNDS["observe"]); v = judge_tie(known, w, res["stored_wait"])
        both = stored_all(n, ["d"], tips.values()); dt = n.tip("d")
        try:
            s.settimeout(0.2); dropped = s.recv(65536) == b""
        except socket.timeout: dropped = False
        except OSError: dropped = True
        try: s.close()
        except OSError: pass
        c = n.check("delivery", order=order, blocks=len(plan), first_frame_s=t_first, first_heavier_frame_s=t_first_heavy, sent_s=t_sent,
                    light_stored_s=next((x["t"] for x in bg.samples if x["ok"] and x.get("stored_light")), None),
                    resolution=res, window=w, stored_both=both, d_final=short(dt), test_peer_dropped=dropped,
                    branch_complete_first=complete_first,
                    tie_first_complete_kept=(dt["hash"] == tips[complete_first]["hash"]) if split["case"] == "tie" else None,
                    d_choice=next((k for k, t in tips.items() if t["hash"] == dt["hash"]), "other"), verdict=v)
        rec["deliveries"].append(c["id"]); n.stop(["d"])
    return rec

def run_trial(n, spec):
    """Runs one trial; an exception becomes the record's error and a tool-error check (never a lost record)."""
    rec = {}
    try: rec.update(TRIALS[spec["kind"]](n, spec["seed"], spec["depth"], spec.get("options", {})))
    except Exception as e:
        rec["error"] = err_kind(e); rec["error_detail"] = str(e)[:300]
        n.check("tool-error", verdict="tool-error", error_kind=err_kind(e))
    finally:
        try: n.stop()
        finally: n.close_relays()
    return rec

TRIALS = {"ref": trial_ref, "tie": trial_tie, "diff": trial_diff, "order": trial_order, "skew": trial_skew,
          "resume": trial_resume, "deliver": trial_deliver}

# ---------------------------------------------------------------------------------------------------------------
def sha256_file(p):
    h = hashlib.sha256()
    with open(p, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""): h.update(chunk)
    return h.hexdigest()

def git_files_state(repo, files):
    """For each identity file: its path relative to the repository, whether git tracks it (`git ls-files
    --error-unmatch`; an ignored or untracked file is not tracked) and whether its content equals HEAD's blob (the
    SHA-256 of `git show HEAD:<path>` against the file's own SHA-256). A file outside the repository is neither."""
    rel, tracked, equal = {}, {}, {}
    for k, p in files.items():
        r = os.path.relpath(os.path.abspath(p), repo); rel[k] = r
        if r == ".." or r.startswith(".." + os.sep): tracked[k] = equal[k] = False; continue
        tracked[k] = subprocess.run(["git", "-C", repo, "ls-files", "--error-unmatch", "--", r], capture_output=True).returncode == 0
        blob = subprocess.run(["git", "-C", repo, "show", f"HEAD:{r}"], capture_output=True) if tracked[k] else None
        equal[k] = bool(blob and blob.returncode == 0 and hashlib.sha256(blob.stdout).hexdigest() == sha256_file(p))
    return {"paths": rel, "tracked": tracked, "head_equal": equal}

IDENTITY_RECORD_KEYS = ("harness_commit", "tool_files_dirty", "hashes", "paths", "tracked", "head_equal", "python", "platform",
                        "pocold_build", "env", "faketime_lib", "versions")  # copied from identity() into every trial record

def identity(plan_path):
    """What this run is: the harness commit (HEAD), the SHA-256 of the runner, the summary tool, the plan, devnet.py,
    e2e_devnet.py and the node binary, and for each of those five files its path, whether git tracks it and whether it
    equals HEAD's blob (git_files_state; tool_files_dirty = any is untracked or differs), tool versions and the
    environment settings that change behaviour."""
    repo = os.path.dirname(os.path.dirname(ROOT))
    git = lambda *a: subprocess.run(["git", "-C", repo] + list(a), capture_output=True, text=True).stdout.strip()
    files = {"runner": os.path.abspath(__file__), "summary": os.path.join(HERE, "convergence_study_summary.py"),
             "plan": os.path.abspath(plan_path), "devnet_py": os.path.join(HERE, "devnet.py"), "e2e_wire": os.path.join(ROOT, "tests", "e2e_devnet.py")}
    hashes = {k: sha256_file(p) for k, p in files.items()}; hashes["pocold"] = sha256_file(dn.BIN)
    st = git_files_state(repo, files)
    dirty = not (all(st["tracked"].values()) and all(st["head_equal"].values()))
    build = json.loads(subprocess.check_output([dn.BIN, "build-info"], text=True))
    return {"harness_commit": git("rev-parse", "HEAD"), "tool_files_dirty": dirty, "hashes": hashes, **st,
            "python": platform.python_version(), "platform": platform.platform(terse=True), "pocold_build": {k: build.get(k) for k in ("version", "protocolVersion", "commit", "sourceCommit", "consensusSourcesSha256")},
            "env": {k: os.environ.get(k) for k in ("POCOLD_RUN_ARGS", "POCOL_DISCOVERY", "POCOL_K_SAFE")}, "faketime_lib": os.path.exists(FAKETIME_LIB),
            "versions": {"git": subprocess.run(["git", "--version"], capture_output=True, text=True).stdout.strip(),
                         "libfaketime": subprocess.run(["dpkg-query", "-W", "-f=${Version}", "libfaketime"], capture_output=True, text=True).stdout.strip() or None}}

def check_plan(plan, ident=None):
    """The plan must carry exactly the bounds, the observation rule, the outcome classes (the verdict table), the
    delivery orders and the network arguments compiled here. A formal plan must also name the node binary being used
    (its SHA-256), lie inside the repository, and every identity file (runner, summary, plan, devnet.py,
    e2e_devnet.py) must be tracked by git and equal HEAD's blob: so the trial list, whose hash is in every record, is
    the committed one."""
    bad = [k for k, v in (("bounds_s", BOUNDS), ("observation", OBS), ("outcomes", OUTCOMES), ("delivery_orders", DELIVERY_ORDERS), ("net_args", NET_ARGS)) if plan.get(k) != v]
    if ident is not None and plan.get("formal"):
        if (plan.get("node_binary") or {}).get("sha256") != ident["hashes"]["pocold"]: bad.append("node_binary.sha256")
        if ident["paths"]["plan"].startswith(".."): bad.append("plan outside the repository")
        untracked = sorted(k for k, v in (ident.get("tracked") or {}).items() if not v)
        differs = sorted(k for k, v in (ident.get("head_equal") or {}).items() if not v and k not in untracked)
        if untracked: bad.append(f"not tracked by git: {', '.join(untracked)}")
        if differs: bad.append(f"differs from HEAD: {', '.join(differs)}")
        if not ident.get("tracked") or not ident.get("head_equal") or not ident["harness_commit"]: bad.append("identity files not checked against HEAD")
        elif ident["tool_files_dirty"] and not (untracked or differs): bad.append("tool files differ from the commit")
    return bad

def main():
    if sys.argv[1:] == ["--self-test"]: return self_test()
    out = sys.argv[1]; plan_path = arg("--plan"); batch = arg("--batch"); only = (arg("--only") or "").split(",") if arg("--only") else None
    plan = json.load(open(plan_path)); ident = identity(plan_path); bad = check_plan(plan, ident)
    if bad: print(json.dumps({"result": "FAIL", "error": f"plan refused: {bad}"})); return 1
    busy = [p for l in L for p in (RPC0 + IDX[l], P2P0 + IDX[l])] + [RELAY0 + k for k in range(16)]
    busy = [p for p in busy if port_open(p)]
    if busy: print(json.dumps({"result": "FAIL", "error": f"ports busy {busy}"})); return 1
    os.makedirs(out, exist_ok=True)
    trials = [t for t in plan["batches"][batch] if not only or t["id"] in only]
    for spec in trials:
        tid = spec["id"]; work = os.path.join(out, tid)
        if os.path.exists(work): shutil.rmtree(work)
        print(f"== trial {tid}", flush=True); n = Net(work, spec["seed"], tid); t = mono(); wall = time.time()
        rec = {"id": tid, "batch": batch, "kind": spec["kind"], "seed": spec["seed"], "depth_target": spec["depth"], "options": spec.get("options", {}),
               "started_unix": round(wall, 1), **{k: ident[k] for k in IDENTITY_RECORD_KEYS},
               "net_args": NET_ARGS, "bounds_s": BOUNDS, "observation": OBS, "ports": {"rpc0": RPC0, "p2p0": P2P0, "relay0": RELAY0}}
        rec.update(run_trial(n, spec))
        after = identity(plan_path)
        rec["hashes_unchanged_after"] = after["hashes"] == ident["hashes"] and after["harness_commit"] == ident["harness_commit"]
        rec["head_equal_after"] = after["head_equal"]
        rec["checks"] = n.checks; rec["events"] = n.events; rec["counter_segments"] = n.segments; rec["rpc_accounting"] = n.acct
        rec["elapsed_s"] = round(mono() - t, 1)
        with open(os.path.join(out, "results.jsonl"), "a") as f: f.write(json.dumps(rec, default=str) + "\n")
        print(f"== {tid}: {json.dumps({'split': rec.get('split'), 'error': rec.get('error'), 'checks': [(c['type'], c.get('verdict')) for c in n.checks]})}", flush=True)
        if not rec["hashes_unchanged_after"]: print("== STOP: a tool file, the plan or the binary changed during the run"); return 2
    return 0

def arg(name):
    a = sys.argv; return a[a.index(name) + 1] if name in a else None

if __name__ == "__main__": sys.exit(main())
