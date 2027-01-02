#!/usr/bin/env python3
"""Summarize a convergence_study.py run (Issue #141 / NPR-04, round 2) from ONE source: the trial records.

    convergence_study_summary.py RESULTS --plan PLAN.json --batch NAME [--out DIR] [--share FILE]

RESULTS is results.jsonl (one record per trial) or a shareable results JSON list written by --share. Writes, into
DIR (default: next to RESULTS): summary-<batch>.json (totals and every row), trials-<batch>.csv (one row per trial),
checks-<batch>.csv (one row per check event: every restart, live disconnection, resolution, tie window, overtake,
order, delivery and resume check has its own row) and events-<batch>.csv (one row per process event: every start,
stop and exit of a node process, id `<trial>@<k>`). Trials, check events and process events are counted apart.
Every verdict is classed through the runner's one table (convergence_study.outcome_class: protocol, concern,
unresolved). Problems are reported, never hidden, and set the exit status: a planned trial with no record
(missing), an unplanned record, a trial id recorded twice (duplicates), records from more than one harness version
(mixed_versions), a hash changed during the run, a verdict outside the table (unknown_verdicts), a process event id
seen twice. --share writes the shareable copy of the records: no local path, no free-text error detail; the summary
regenerated from it must equal the one from the raw records. Only what the study measured is written: no work
directory, key, journal or log is read or copied."""
import csv, json, os, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from convergence_study import outcome_class as verdict_class  # the one verdict table, shared with the runner

PROCESS_EVENTS = ("start", "stop", "exited")

def load(path):
    if path.endswith(".jsonl"): return [json.loads(l) for l in open(path) if l.strip()]
    return json.load(open(path))

def shareable(recs):
    out = []
    for r in recs:
        r = dict(r); r.pop("error_detail", None)
        r["paths_note"] = "tool files are identified by their SHA-256 in hashes"
        out.append(r)
    return out

def checks_of(r): return r.get("checks") or []

def main_check(r):
    """The check that answers the trial's question: for an order trial the order check; else the heal (tie window or
    resolution), the reference check or a tool error."""
    order = ("order", "tie-window", "resolution") if r.get("kind") == "order" else ("tie-window", "resolution", "order", "reference", "tool-error")
    for typ in order:
        c = next((c for c in checks_of(r) if c["type"] == typ), None)
        if c: return c
    return {}

def verdicts(r, typ): return [c.get("verdict") for c in checks_of(r) if c["type"] == typ]

def seg_phase(s):
    """The phase a counter segment's process started in (older records carry only the stop phase, as "phase")."""
    return s.get("start_phase", s.get("phase"))

def process_events(r): return [e for e in r.get("events") or [] if e.get("event") in PROCESS_EVENTS]

def event_row(r, e):
    return {"id": e.get("id", ""), "trial": r["id"], "t": e.get("t", ""), "event": e["event"], "node": e.get("node", ""),
            "pid": e.get("pid", ""), "phase": e.get("phase", ""), "miner": e.get("miner", ""), "relayed": e.get("relayed", ""),
            "stop_at": e.get("stop_at", ""), "returncode": e.get("returncode", "")}

def trial_row(r):
    sp = r.get("split") or {}; m = main_check(r)
    case = sp.get("case") if sp.get("case") in ("tie", "diff") else ("none" if r.get("kind") != "ref" else "ref")
    return {
        "id": r["id"], "batch": r.get("batch", ""), "kind": r["kind"], "seed": r["seed"], "depth_target": r["depth_target"],
        "options": json.dumps(r.get("options") or {}, sort_keys=True), "depths": json.dumps(r.get("depths") or {}, sort_keys=True),
        "case": case, "work_delta": sp.get("delta", ""), "heavier": sp.get("heavier", ""), "trial_verdict": r.get("verdict", ""),
        "fork_children": json.dumps({k: (v.get("signed"), v.get("attempt")) for k, v in (r.get("fork_children") or {}).items()}, sort_keys=True),
        "main_check": m.get("type", ""), "main_verdict": m.get("verdict", "") or r.get("verdict", ""),
        "main_class": verdict_class(m.get("verdict", "") or r.get("verdict", "")) if (m.get("verdict") or r.get("verdict")) else "",
        "tie_choices": json.dumps(m.get("tie_choices") or {}, sort_keys=True),
        "overtake": ";".join(map(str, verdicts(r, "overtake"))), "restarts": ";".join(map(str, verdicts(r, "restart"))),
        "live_disconnects": ";".join(map(str, verdicts(r, "live-disconnect"))), "resumes": ";".join(map(str, verdicts(r, "resume"))),
        "deliveries": ";".join(f"{c.get('order')}={c.get('verdict')}" for c in checks_of(r) if c["type"] == "delivery"),
        "order_legacy_met": r.get("expectation_legacy", {}).get("met", ""), "order_rule_met": r.get("expectation_rule", {}).get("met", ""),
        "d_choice": r.get("d_choice", ""), "skew_s": json.dumps(r.get("skew_s") or {}, sort_keys=True),
        "max_reorg_depth_after_bootstrap": max([s.get("maxReorgDepth", 0) or 0 for s in r.get("counter_segments") or [] if seg_phase(s) != "bootstrap"] or [0]),
        "reorgs_after_bootstrap": sum(s.get("reorgs", 0) or 0 for s in r.get("counter_segments") or [] if seg_phase(s) != "bootstrap"),
        "segments_not_readable": sum(1 for s in r.get("counter_segments") or [] if "exited" in s or "error" in s),
        "process_starts": sum(1 for e in process_events(r) if e["event"] == "start"),
        "process_stops": sum(1 for e in process_events(r) if e["event"] == "stop"),
        "process_exits": sum(1 for e in process_events(r) if e["event"] == "exited"),
        "rpc_failed": sum(a.get("failed", 0) for a in (r.get("rpc_accounting") or {}).values()),
        "hashes_unchanged_after": r.get("hashes_unchanged_after", ""), "error": r.get("error", ""), "elapsed_s": r.get("elapsed_s", ""),
    }

def check_row(c):
    res = c.get("resolution") or {}
    lat = {l: {**{k: v.get(k) for k in ("verdict", "stored_s", "on_s", "latency_s", "same_sample", "latency_bound_s") if v.get(k) is not None},
               **{f"reads_{k}": (v.get("reads") or {}).get(k) for k in ("attempts", "failed", "max_gap_s") if (v.get("reads") or {}).get(k) is not None}}
           for l, v in (res.get("nodes") or {}).items()}
    w = c.get("window") or c.get("window_after") or {}
    cov = [p.get("coverage") for p in (w.get("nodes") or {}).values() if p.get("coverage") is not None]
    return {"id": c["id"], "trial": c["trial"], "type": c["type"], "label": c.get("label", c.get("order", "")),
            "verdict": c.get("verdict", ""), "class": verdict_class(c.get("verdict", "")), "resolution_nodes": json.dumps(lat, sort_keys=True) if lat else "",
            "window": w.get("verdict", ""), "window_min_coverage": min(cov) if cov else "", "window_cut": (c.get("window_cut") or {}).get("verdict", ""),
            "reconnect_s": c.get("reconnect_s", ""), "H": c.get("H", "")}

def summarize(recs, plan, batch):
    planned = [t["id"] for t in plan["batches"][batch]]
    ids = [r["id"] for r in recs]
    dup = sorted({i for i in ids if ids.count(i) > 1})
    versions = {(r.get("harness_commit"), json.dumps(r.get("hashes"), sort_keys=True)) for r in recs}
    rows = [trial_row(r) for r in recs]
    checks = [check_row(c) for r in recs for c in checks_of(r)]
    events = [event_row(r, e) for r in recs for e in process_events(r)]
    ev_ids = [e["id"] for e in events if e["id"]]
    ev_types = {}
    for e in events: ev_types[e["event"]] = ev_types.get(e["event"], 0) + 1
    by_type, by_verdict = {}, {}
    for c in checks:
        by_type[c["type"]] = by_type.get(c["type"], 0) + 1
        by_verdict.setdefault(c["type"], {}); by_verdict[c["type"]][c["verdict"]] = by_verdict[c["type"]].get(c["verdict"], 0) + 1
    cases = {}
    for r in rows: cases[r["case"]] = cases.get(r["case"], 0) + 1
    by_class = {}
    for c in checks: by_class[c["class"]] = by_class.get(c["class"], 0) + 1
    concern = [c["id"] for c in checks if c["class"] == "concern"]
    unresolved = [c["id"] for c in checks if c["class"] == "unresolved"]
    unknown = sorted([c["id"] for c in checks if c["class"] == "unknown"] + [r["id"] for r in rows if r["trial_verdict"] and verdict_class(r["trial_verdict"]) == "unknown"])
    ties = [r for r in rows if r["case"] == "tie"]
    totals = {"trials": len(rows), "planned": len(planned), "check_events": len(checks), "checks_by_type": by_type, "verdicts_by_type": by_verdict,
              "by_case": cases, "tie_depths": sorted({max(json.loads(r["depths"]).values()) for r in ties if r["depths"] != "{}"}),
              "ties_by_depth": {str(d): sum(1 for r in ties if r["depths"] != "{}" and max(json.loads(r["depths"]).values()) == d) for d in (1, 2, 3, 4, 5)},
              "checks_by_class": by_class, "concern_checks": concern, "unresolved_checks": unresolved, "errors": [r["id"] for r in rows if r["error"]],
              "unresolved_trials": [r["id"] for r in rows if (r["trial_verdict"] and verdict_class(r["trial_verdict"]) == "unresolved") or r["error"]],
              "concern_trials": [r["id"] for r in rows if r["trial_verdict"] and verdict_class(r["trial_verdict"]) == "concern"],
              "process_events": len(events), "process_events_by_type": ev_types,
              "process_events_without_id": sorted({e["trial"] for e in events if not e["id"]})}
    problems = {"missing": [p for p in planned if p not in ids], "unplanned": sorted(set(ids) - set(planned)), "duplicates": dup,
                "mixed_versions": len(versions) > 1, "hashes_changed_during_run": [r["id"] for r in rows if r["hashes_unchanged_after"] is False],
                "unknown_verdicts": unknown, "duplicate_event_ids": sorted({i for i in ev_ids if ev_ids.count(i) > 1})}
    return {"batch": batch, "totals": totals, "problems": problems, "rows": rows, "checks": checks, "events": events}

def exit_status(sm):
    """1 when any problem was found (a planned trial missing, an unplanned or duplicated record, mixed versions, a
    hash changed during the run, a verdict outside the table, a duplicated process event id), else 0."""
    return 1 if any(sm["problems"][k] for k in sm["problems"]) else 0

def write(sm, out_dir):
    b = sm["batch"]
    json.dump({k: sm[k] for k in ("batch", "totals", "problems", "rows", "checks", "events")}, open(os.path.join(out_dir, f"summary-{b}.json"), "w"), indent=1, sort_keys=True)
    for name, rows in (("trials", sm["rows"]), ("checks", sm["checks"]), ("events", sm["events"])):
        with open(os.path.join(out_dir, f"{name}-{b}.csv"), "w", newline="") as f:
            if rows:
                w = csv.DictWriter(f, fieldnames=list(rows[0]), lineterminator="\n"); w.writeheader(); w.writerows(rows)

def main():
    a = sys.argv; src = a[1]; arg = lambda k: a[a.index(k) + 1] if k in a else None
    plan = json.load(open(arg("--plan"))); batch = arg("--batch"); out = arg("--out") or os.path.dirname(os.path.abspath(src))
    recs = [r for r in load(src) if r.get("batch") == batch]
    os.makedirs(out, exist_ok=True)
    if arg("--share"):
        os.makedirs(os.path.dirname(os.path.abspath(arg("--share"))), exist_ok=True)
        json.dump(shareable(recs), open(arg("--share"), "w"), indent=1, sort_keys=True)
    sm = summarize(recs, plan, batch); write(sm, out)
    print(json.dumps({"totals": sm["totals"], "problems": sm["problems"]}, indent=1))
    return exit_status(sm)

if __name__ == "__main__": sys.exit(main())
