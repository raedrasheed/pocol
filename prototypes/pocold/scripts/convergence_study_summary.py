#!/usr/bin/env python3
"""Summarize a convergence_study.py output directory (Issue #141 / NPR-04) into a sanitized table.

    convergence_study_summary.py OUT_DIR [--csv FILE] [--json FILE]

Reads OUT_DIR/results.jsonl (one record per trial) and, for the fork point's children where a trial predates their
recording, the nodes' own `head h=.. 0x.. signed=..` log lines. Writes only what the study measured: trial id, kind,
seed, target and achieved depths, the split (tie or work difference), per-step verdicts, convergence time, reorg
counters, restart and resume results. No work directory, key, journal or path is copied."""
import csv, json, os, re, sys

def flags_from_logs(work, hashes):
    """{hash prefix: signed} from the nodes' head log lines (the node prints each new head with its signed flag)."""
    out = {}
    for l in "abcd":
        p = os.path.join(work, f"{l}.log")
        if not os.path.exists(p): continue
        for line in open(p, errors="replace"):
            m = re.search(r"head h=(\d+) (0x[0-9a-f]{12}) signed=(true|false)", line)
            for h in hashes:  # the summary keeps 10 hex digits of a hash, the log 12
                if m and (m.group(2).startswith(h) or h.startswith(m.group(2))): out[h] = m.group(3) == "true"
    return out

def row(r, out_dir):
    sp = r.get("split") or {}; rc = r.get("reconnect") or r.get("reconnect_all") or {}; ov = r.get("overtake") or {}
    res = r.get("resume") or r.get("resume_all") or {}; one = r.get("resume_one_side") or {}
    rs = r.get("restart_during") or r.get("restart_after") or {}
    frozen = r.get("frozen") or {}
    tips = [v.split(":")[1] for v in frozen.values()] if frozen else []
    work = os.path.join(out_dir, r["id"])
    fl = flags_from_logs(work, tips) if tips else {}
    return {
        "id": r["id"], "kind": r["kind"], "seed": r["seed"], "depth_target": r["depth_target"],
        "depths": json.dumps(r.get("depths") or {}), "case": sp.get("case", ""), "work_delta": sp.get("delta", ""),
        "heavier": sp.get("heavier", ""), "frozen_tip_signed": json.dumps({t: fl.get(t) for t in tips}) if tips else "",
        "isolation_peers": json.dumps(r.get("isolation_peers") or {}),
        "stored_needed": rc.get("stored_all_needed", rc.get("stored_all_tips", "")),
        "reconnect_verdict": rc.get("verdict", ""), "converge_s": rc.get("converge_s", ""),
        "tie_choices": json.dumps(rc.get("tie_choices") or {}), "head_changes": json.dumps(rc.get("head_changes") or {}),
        "reorgs": json.dumps(rc.get("reorgs") or ov.get("reorgs") or {}), "max_reorg_depth": json.dumps(rc.get("maxReorgDepth") or ov.get("maxReorgDepth") or {}),
        "restart_same_head": rs.get("same_head_after_restart", ""), "cycles_stable": r.get("cycles_stable", ""),
        "overtake_verdict": ov.get("verdict", ""), "overtake_converge_s": ov.get("converge_s", ""),
        "order_first": r.get("first", ""), "order_verdict": r.get("verdict", "") if r["kind"] == "order" else "",
        "order_rule": r.get("expected", ""), "fork_children": json.dumps(r.get("fork_children") or {}),
        "skew_s": json.dumps(r.get("skew_s") or {}),
        "resume_H": res.get("H", ""), "resume_agree_1_to_H": res.get("agree_1_to_H", ""), "resume_one_work_same_snapshot": res.get("one_work_same_snapshot", ""),
        "resume_W_ok": res.get("W_each_head_ok", ""), "resume_one_side_agree": one.get("agree_1_to_H", ""),
        "ref_verdict": r.get("verdict", "") if r["kind"] == "ref" else "", "error": r.get("error", ""), "elapsed_s": r.get("elapsed_s", ""),
        "pocold_sha256": r.get("pocold_sha256", ""),
    }

def main():
    out = sys.argv[1]
    rows = [row(json.loads(l), out) for l in open(os.path.join(out, "results.jsonl"))]
    a = sys.argv
    csv_path = a[a.index("--csv") + 1] if "--csv" in a else os.path.join(out, "summary.csv")
    json_path = a[a.index("--json") + 1] if "--json" in a else os.path.join(out, "summary.json")
    with open(csv_path, "w", newline="") as f:
        w = csv.DictWriter(f, fieldnames=list(rows[0]), lineterminator="\n"); w.writeheader(); w.writerows(rows)
    cases = {}
    for r in rows: cases.setdefault(r["case"] or r["kind"], []).append(r["id"])
    totals = {
        "trials": len(rows), "errors": [r["id"] for r in rows if r["error"]],
        "by_case": {k: len(v) for k, v in cases.items()},
        "ties": [r["id"] for r in rows if r["case"] == "tie"],
        "tie_depths_achieved": sorted({max(json.loads(r["depths"]).values()) for r in rows if r["case"] == "tie" and r["depths"] not in ("", "{}")}),
        "tie_held": sum(1 for r in rows if r["reconnect_verdict"] == "tie-held"),
        "diff_converged": sum(1 for r in rows if r["case"] == "diff" and r["reconnect_verdict"] == "converged"),
        "lighter_kept_after_heavier_stored": [r["id"] for r in rows if "lighter-kept" in str(r["reconnect_verdict"]) + str(r["overtake_verdict"])],
        "oscillation": [r["id"] for r in rows if r["reconnect_verdict"] == "oscillation" or (r["head_changes"] not in ("", "{}"))],
        "overtake_converged": sum(1 for r in rows if r["overtake_verdict"] == "converged"),
        "restart_same_head": sum(1 for r in rows if r["restart_same_head"] is True), "restart_checked": sum(1 for r in rows if r["restart_same_head"] != ""),
        "resume_pass": sum(1 for r in rows if r["resume_agree_1_to_H"] is True and r["resume_W_ok"] is True), "resume_checked": sum(1 for r in rows if r["resume_agree_1_to_H"] != ""),
        "order": {r["id"]: r["order_verdict"] for r in rows if r["kind"] == "order"},
    }
    json.dump({"totals": totals, "rows": rows}, open(json_path, "w"), indent=1)
    print(json.dumps(totals, indent=1))

if __name__ == "__main__": main()
