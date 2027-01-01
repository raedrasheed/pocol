#!/usr/bin/env python3
"""Issue #141 / NPR-04 convergence study: equal or near-equal work, delivery order, clocks, restarts and resumed mining
on an isolated loopback devnet, with the UNMODIFIED pocold binary (test tooling only; no node, rule or parameter
change). P0 partition document §5 (NPR-04): "Document tie behavior and test convergence once work differs; no
oscillation or hidden permanent lock-in." Fork choice under test: consensus.md §9 (W first; equal W: key(child of the
LCA) = (untimely, unsigned, importSeq, hash), local import order, D133), chain.rs Chain::better / Chain::key.

    POCOLD=<pocold> convergence_study.py OUT_DIR TRIAL[,TRIAL...] [--seeds 1,2] [--depths 1,2,5]
    convergence_study.py --self-test

TRIAL: ref | tie | diff | order | skew | resume. OUT_DIR receives one JSON record per trial (results.jsonl), a CSV
summary and, for every trial, its work directory (node data, logs, keys: throwaway, never commit). Ports: RPC 9640+i,
P2P 31400+i (i = a, b, c, d), so it can run next to e2e_devnet.py (8540+, 30300+). All nodes run with
--no-discovery; partitions come from explicit --peer lists and are checked through each node's peer list.

Every bound is fixed before the run (BOUNDS) and printed with the outcome; a trial that did not produce the split it
needs is recorded as such and is never counted as evidence for that case."""
import csv, json, os, random, shutil, signal, subprocess, sys, tempfile, time

HERE = os.path.dirname(os.path.abspath(__file__)); sys.path.insert(0, HERE)
import devnet as dn

RPC0, P2P0 = 9640, 31400
L = ["a", "b", "c", "d"]; IDX = {l: i for i, l in enumerate(L)}; MINERS = ["a", "b", "c"]
NET_ARGS = ["--t-blk", "2", "--tau", "20", "--c", "8", "--d-att", "41", "--fb-wait", "3", "--work-bits", "15"]  # as e2e_devnet.py
FAKETIME_LIB = "/usr/lib/x86_64-linux-gnu/faketime/libfaketime.so.1"
BOUNDS = {  # seconds, fixed before any run
    "bootstrap": 180, "sync": 60, "side_depth": 240, "side_agree": 30, "stored_all": 60, "observe": 30,
    "converge": 60, "grown": 240, "agree_to_H": 120, "one_work": 60, "extra_block": 90,
}

def now(): return time.time()

# ---------------------------------------------------------------------------------------------------------------
# Pure helpers (exercised by --self-test)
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
    ok = all(c.values())
    print(json.dumps({"result": "PASS" if ok else "FAIL", "scope": "convergence_study --self-test", "checks": c}))
    return 0 if ok else 1

# ---------------------------------------------------------------------------------------------------------------
class Net:
    def __init__(self, work, seed):
        self.work, self.seed, self.procs, self.events, self.skew = work, seed, {}, [], {}
        self.net = os.path.join(work, "net"); self.t0 = now()

    def ev(self, what, **kw):
        e = {"t": round(now() - self.t0, 2), "event": what}; e.update(kw); self.events.append(e)
        print(f"  [{e['t']:7.1f}s] {what} {json.dumps(kw) if kw else ''}", flush=True)

    # RPC
    def rpc(self, l, m, p=None, timeout=10): return dn.rpc(RPC0 + IDX[l], m, p, timeout)
    def st(self, l): return self.rpc(l, "pocol_status")
    def tip(self, l):
        s = self.st(l); x = s["head"]
        return {"hash": x["hash"], "number": x["height"], "work": int(x["totalWork"], 16), "signed": x["signed"],
                "peers": len(s["peers"]), "reorgs": s["stats"]["reorgs"], "maxReorgDepth": s["retention"]["maxReorgDepth"],
                "syncSessions": s["stats"]["syncSessions"]}
    def blk(self, l, h):
        try: return self.rpc(l, "eth_getBlockByHash", [h, False])
        except Exception: return None
    def canon(self, l, n):
        b = self.rpc(l, "eth_getBlockByNumber", [hex(n), False]); return b and b["hash"]
    def triple(self, l, n):
        b = self.rpc(l, "eth_getBlockByNumber", [hex(n), False]); return b and (b["hash"], b["stateRoot"], b["receiptsRoot"])
    def target_of(self, l, n):
        hdr = self.rpc(l, "pocol_getBlockRlp", [hex(n)])["header"][2:]
        return int.from_bytes(rlp_decode(bytes.fromhex(hdr))[0][0][8], "big")  # as e2e_devnet.py target_of
    def pywork(self, l, top):
        """W computed here from node l's committed targets over its canonical 1..top (consensus.md §5 work(t), §9 W);
        every block's difficulty and totalDifficulty must equal it. Returns (W, first height that differs or None)."""
        total, bad = 0, None
        for n in range(1, top + 1):
            w = 2**256 // (self.target_of(l, n) + 1); total += w; b = self.rpc(l, "eth_getBlockByNumber", [hex(n), False])
            if bad is None and (int(b["difficulty"], 16) != w or int(b["totalDifficulty"], 16) != total): bad = n
        return total, bad

    # processes
    def up(self, l):
        try: self.rpc(l, "pocol_status", timeout=2); return True
        except Exception: return False
    def run(self, l, miner=False, peers=(), listen=True, stop_at=None, wait_up=True):
        i = IDX[l]; assert l not in self.procs, l
        cmd = [dn.BIN, "run", "--network", self.net, "--data", os.path.join(self.work, "data", l), "--name", l,
               "--rpc", f"127.0.0.1:{RPC0+i}", "--log", "--no-discovery"]
        if miner: cmd += ["--miner", l]
        if stop_at is not None: cmd += ["--stop-at", str(stop_at)]  # the process exits once its head reaches it
        if listen: cmd += ["--listen", f"127.0.0.1:{P2P0+i}"]
        for p in peers: cmd += ["--peer", f"127.0.0.1:{P2P0+IDX[p]}"]
        env = dict(os.environ)
        if self.skew.get(l):
            env["LD_PRELOAD"] = FAKETIME_LIB; env["FAKETIME"] = f"{self.skew[l]:+g}"; env["FAKETIME_DONT_FAKE_MONOTONIC"] = "1"
        p = subprocess.Popen(cmd, stdout=open(os.path.join(self.work, f"{l}.log"), "ab"), stderr=subprocess.STDOUT,
                             start_new_session=True, env=env)
        self.procs[l] = p
        if wait_up and not wait_for(lambda: self.up(l) or p.poll() is not None, 60): raise RuntimeError(f"{l} did not answer RPC")
    def stop(self, ls=None):
        ls = [l for l in (ls or list(self.procs))]
        for l in ls:
            p = self.procs.pop(l, None)
            if p:
                try: os.killpg(p.pid, signal.SIGTERM)
                except ProcessLookupError: pass
        for l in ls:
            t = now()
            while now() - t < 30 and (port_open(RPC0 + IDX[l]) or port_open(P2P0 + IDX[l])): time.sleep(0.1)
    def layout(self, sides, miners=(), isolated=()):
        """Restart every listed node with peers only inside its side (a side is a list of labels); `miners` mine."""
        self.stop([l for s in sides for l in s if l in self.procs])
        for s in sides:
            for k, l in enumerate(s):
                if l in isolated: self.run(l, miner=l in miners, peers=(), listen=False); continue
                self.run(l, miner=l in miners, peers=s[:k], listen=True)
        self.ev("layout", sides=sides, miners=list(miners), isolated=list(isolated))

    def snapshot(self, ls):
        return {l: self.tip(l) for l in ls}

def wait_for(pred, timeout, step=0.2):
    t = now()
    while now() - t < timeout:
        try:
            if pred(): return True
        except Exception: pass
        time.sleep(step)
    return False

def port_open(p):
    import socket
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

# ---------------------------------------------------------------------------------------------------------------
# Trial building blocks
def bootstrap(n, with_d=False, height=8):
    dn.init(n.work, ",".join(MINERS), NET_ARGS)
    ls = MINERS + (["d"] if with_d else [])
    n.layout([ls], miners=MINERS)
    if not wait_for(lambda: min(n.tip(l)["number"] for l in ls) >= height, BOUNDS["bootstrap"]): raise RuntimeError("bootstrap: no progress")
    # One common head before the partition: stopping every miner at once can itself freeze an equal-work tie at the
    # top (seen in the first smoke run: a on 0x7697…, b and c on 0xa520…, equal work), which would blur the fork point.
    # So the miners stop one at a time, as e2e_devnet.py step 2 does: all but one stop, every node follows the last
    # miner's next block (a single producer cannot make a sibling), then it stops too.
    last = MINERS[-1]
    for attempt in range(4):
        others = [l for l in ls if l != last]
        n.stop(others)
        for k, l in enumerate(others): n.run(l, peers=[last] + others[:k])
        h0 = n.tip(last)["number"]
        if wait_for(lambda: n.tip(last)["number"] > h0 and len({n.tip(l)["hash"] for l in ls}) == 1, BOUNDS["sync"]):
            n.stop([last]); n.run(last, peers=others)
            if wait_for(lambda: len({n.tip(l)["hash"] for l in ls}) == 1, BOUNDS["sync"]):
                base = n.tip("a"); n.ev("base", head=short(base), attempt=attempt); return base
        n.layout([ls], miners=MINERS); time.sleep(3)
    raise RuntimeError("bootstrap: no common head")

def grow_sides(n, sides, base_h, depth):
    """Partitioned mining: every side mines until all its nodes are >= base_h + depth[side], then its miners stop
    (the side restarts without miners, still partitioned). Returns when every side is frozen."""
    # One miner per side (its first node): a side with two miners could split inside itself at the stop. The miner
    # runs with --stop-at base_h + depth, so it mines exactly to that height and exits (no polling race); the side's
    # follower keeps running, and the miner restarts without mining once it has exited.
    n.stop([l for s in sides for l in s if l in n.procs])
    for k, s in enumerate(sides):
        lone = len(s) == 1
        n.run(s[0], miner=True, peers=(), listen=not lone, stop_at=base_h + depth[k], wait_up=False)
        for j, l in enumerate(s[1:], 1): n.run(l, peers=s[:j])
    n.ev("partitioned mining", sides=sides, stop_at=[base_h + d for d in depth])
    frozen = set(); t = now()
    while len(frozen) < len(sides) and now() - t < BOUNDS["side_depth"]:
        for k, s in enumerate(sides):
            if k in frozen or n.procs[s[0]].poll() is None: continue
            n.procs.pop(s[0]); n.run(s[0], peers=s[1:] if len(s) > 1 else (), listen=len(s) > 1)
            frozen.add(k); n.ev("side frozen", side=s, height=n.tip(s[0])["number"])
        time.sleep(0.1)
    if len(frozen) < len(sides): raise RuntimeError("partitioned mining did not reach the target depth")
    for s in sides:  # every side agrees inside itself (its own block relay)
        if not wait_for(lambda: len({n.tip(l)["hash"] for l in s}) == 1, BOUNDS["side_agree"]): n.ev("side does not agree inside", side=s)
    isolation = {l: n.tip(l)["peers"] for s in sides for l in s}
    tips = {"".join(s): n.tip(s[0]) for s in sides}
    n.ev("frozen split", tips={k: short(v) for k, v in tips.items()}, peers=isolation)
    return tips, isolation

def record_nodes(n, ls):
    out = {}
    for l in ls:
        t = n.tip(l); w, bad = n.pywork(l, t["number"]); tr = n.triple(l, t["number"])
        out[l] = dict(t, W_independent_ok=(bad is None and w == t["work"]), stateRoot=tr[1], receiptsRoot=tr[2])
    return out

def observe(n, ls, secs):
    samples = []
    t = now()
    while now() - t < secs:
        try: samples.append({l: n.tip(l)["hash"] for l in ls})
        except Exception: pass
        time.sleep(1)
    return changes(samples), samples[-1] if samples else {}

def lca_height(n, ls):
    low = min(n.tip(l)["number"] for l in ls)
    return next(k for k in range(low, -1, -1) if k == 0 or len({n.canon(l, k) for l in ls}) == 1)

def stored_all(n, ls, tips):
    return all(n.blk(l, t["hash"]) is not None for l in ls for t in tips)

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

def resume_and_check(n, ls, miners):
    """#143's criterion: H = highest head when mining resumes + kSafe; every node above H + kSafe within the bound;
    one canonical (hash, stateRoot, receiptsRoot) at every height 1..H; then the miners stop and one totalWork is
    required on one snapshot, whose every head must equal its independently computed W."""
    top = max(n.tip(l)["number"] for l in ls); k_safe = n.st("a")["retention"]["kSafe"]; H = top + k_safe
    n.layout([ls], miners=miners)
    grown = wait_for(lambda: min(n.tip(l)["number"] for l in ls) >= H + k_safe, BOUNDS["grown"])
    agree = grown and wait_for(lambda: first_disagreement(H, lambda i, k: n.triple(ls[i], k), range(len(ls))) is None, BOUNDS["agree_to_H"])
    first = first_disagreement(H, lambda i, k: n.triple(ls[i], k), range(len(ls)))
    n.layout([ls])
    seen = {}
    def one_work():
        s = {l: n.tip(l) for l in ls}; seen["s"] = s; return len({v["work"] for v in s.values()}) == 1
    equal = wait_for(one_work, BOUNDS["one_work"])
    ws = {l: n.pywork(l, seen["s"][l]["number"]) for l in ls} if equal else {}
    w_ok = equal and all(bad is None and w == seen["s"][l]["work"] for l, (w, bad) in ws.items())
    res = {"H": H, "kSafe": k_safe, "grown": grown, "agree_1_to_H": agree and first is None, "first_disagreement": first,
           "one_work_same_snapshot": equal, "W_each_head_ok": w_ok, "heads": {l: short(v) for l, v in seen.get("s", {}).items()}}
    n.ev("resume check", **res); return res

# ---------------------------------------------------------------------------------------------------------------
def roles(seed):
    r = random.Random(seed); lone = r.choice(MINERS); pair = [m for m in MINERS if m != lone]; r.shuffle(pair)
    return lone, pair, r

def trial_ref(n, seed):
    base = bootstrap(n)
    n.layout([MINERS], miners=MINERS)
    wait_for(lambda: min(n.tip(l)["number"] for l in MINERS) >= base["number"] + 15, BOUNDS["bootstrap"])
    n.layout([MINERS]); wait_for(lambda: len({n.tip(l)["work"] for l in MINERS}) == 1, BOUNDS["sync"])
    shared = lca_height(n, MINERS); recs = record_nodes(n, MINERS)
    first = first_disagreement(shared, lambda i, k: n.triple(MINERS[i], k), range(3))
    return {"base": short(base), "shared": shared, "nodes": recs, "identical_1_to_shared": first is None,
            "connected": all(r["peers"] >= 1 for r in recs.values()),
            "verdict": "pass" if first is None and all(r["W_independent_ok"] for r in recs.values()) else "FAIL"}

def split_then(n, seed, depth, extra_for=None):
    """A 1|2 partition by seed roles; each side mines `depth` blocks past the base (one side `depth+1` when
    extra_for names it). Returns the frozen split."""
    lone, pair, r = roles(seed)
    base = bootstrap(n, with_d=False)
    sides = [[lone], pair]
    d = [depth + (1 if extra_for == 0 else 0), depth + (1 if extra_for == 1 else 0)]
    tips, iso = grow_sides(n, sides, base["number"], d)
    split = classify_split(tips)
    return base, sides, tips, iso, split

def after_reconnect(n, tips, split):
    ls = MINERS
    n.layout([ls])
    # A tie needs every node to hold both tips (else the disagreement is missing data, not a tie); when the work
    # differs, what counts is that every node holds the heavier one (a node already on it need not fetch the lighter).
    need = tips.values() if split["case"] == "tie" else [tips[split["heavier"]]] if split["case"] == "diff" else []
    known = wait_for(lambda: stored_all(n, ls, need), BOUNDS["stored_all"])
    out = {"stored_all_needed": known, "stored_lighter_too": stored_all(n, ls, tips.values())}
    if split["case"] == "tie":
        ch, last = observe(n, ls, BOUNDS["observe"])
        heads = {l: n.tip(l) for l in ls}
        own = {l: next((k for k, t in tips.items() if t["hash"] == heads[l]["hash"]), "other") for l in ls}
        out.update({"tie_choices": own, "head_changes": ch, "verdict": "tie-held" if known and not ch else ("inconclusive" if not known else "oscillation")})
    else:
        heavy = tips[split["heavier"]]["hash"]
        t = now(); conv = wait_for(lambda: all(n.tip(l)["hash"] == heavy for l in ls), BOUNDS["converge"])
        out.update({"converged_to_heavier": conv, "converge_s": round(now() - t, 2), "nodes": {l: short(n.tip(l)) for l in ls},
                    "reorgs": {l: n.tip(l)["reorgs"] for l in ls}, "maxReorgDepth": {l: n.tip(l)["maxReorgDepth"] for l in ls},
                    "verdict": "converged" if conv else ("lighter-kept-after-heavier-stored" if known else "inconclusive-heavier-not-stored")})
    n.ev("after reconnect", **{k: v for k, v in out.items() if k != "nodes"})
    return out

def restart_all(n, ls):
    before = {l: n.tip(l)["hash"] for l in ls}
    n.stop(ls); n.layout([ls])
    wait_for(lambda: all(n.up(l) for l in ls), 60); time.sleep(5)
    after = {l: n.tip(l)["hash"] for l in ls}
    res = {"same_head_after_restart": before == after, "before": before, "after": after}
    n.ev("restart all", same=before == after); return res

def overtake(n, tips, winner_side):
    """From a reconnected tie: one node whose head is on `winner_side`'s branch mines until its head grows by one
    block, then stops; every node must adopt that heavier tip."""
    ls = MINERS; w_hash = tips[winner_side]["hash"]
    miner = next((l for l in ls if n.tip(l)["hash"] == w_hash), None)
    if miner is None: return {"verdict": "inconclusive-no-node-on-branch"}
    h0 = n.tip(miner)["number"]
    n.stop([miner]); n.run(miner, miner=True, peers=[l for l in ls if l != miner and l in n.procs])
    grew = wait_for(lambda: n.tip(miner)["number"] > h0, BOUNDS["extra_block"], step=0.05)
    n.stop([miner]); n.run(miner, peers=[l for l in ls if l != miner])
    new = n.tip(miner); n.ev("overtake block", miner=miner, tip=short(new))
    t = now(); conv = wait_for(lambda: all(n.tip(l)["hash"] == new["hash"] for l in ls), BOUNDS["converge"])
    res = {"grew": grew, "winner_tip": short(new), "miner": miner, "converged": conv, "converge_s": round(now() - t, 2),
           "reorgs": {l: n.tip(l)["reorgs"] for l in ls}, "maxReorgDepth": {l: n.tip(l)["maxReorgDepth"] for l in ls},
           "verdict": "converged" if conv else "lighter-kept-after-heavier-stored"}
    n.ev("after overtake", **{k: v for k, v in res.items()}); return res

def trial_tie(n, seed, depth):
    base, sides, tips, iso, split = split_then(n, seed, depth)
    rec = {"base": short(base), "sides": sides, "target_depth": depth, "frozen": {k: short(v) for k, v in tips.items()},
           "isolation_peers": iso, "split": split, "lca_before_reconnect": base["number"]}
    if split["case"] != "tie":
        rec["note"] = "no equal-work split produced: recorded under the near-equal (diff) case, not as a tie"
    rec["depths"] = {k: v["number"] - base["number"] for k, v in tips.items()}
    rec["state_frozen"] = full(n, MINERS, work_check=True)
    rec["reconnect"] = after_reconnect(n, tips, split)
    rec["state_reconnected"] = full(n, MINERS)
    rec["restart_during"] = restart_all(n, MINERS)
    for cyc in range(2):  # disconnect / reconnect cycles without mining
        n.layout([[m] for m in MINERS], isolated=MINERS); n.layout([MINERS]); time.sleep(5)
        rec[f"cycle{cyc}"] = {l: n.tip(l)["hash"] for l in MINERS}
    rec["cycles_stable"] = rec["cycle0"] == rec["cycle1"] == rec["restart_during"]["after"]
    _, _, r = roles(seed)
    if split["case"] == "tie":
        rec["overtake"] = overtake(n, tips, r.choice(sorted(tips)))
        rec["state_overtaken"] = full(n, MINERS, work_check=True)
        rec["restart_after"] = restart_all(n, MINERS)
    rec["resume"] = resume_and_check(n, MINERS, MINERS)
    rec["state_final"] = full(n, MINERS, work_check=True)
    return rec

def trial_diff(n, seed, depth):
    _, _, r = roles(seed)
    base, sides, tips, iso, split = split_then(n, seed, depth, extra_for=r.choice([0, 1]))
    rec = {"base": short(base), "sides": sides, "frozen": {k: short(v) for k, v in tips.items()}, "isolation_peers": iso,
           "split": split, "depths": {k: v["number"] - base["number"] for k, v in tips.items()}}
    rec["state_frozen"] = full(n, MINERS, work_check=True)
    rec["reconnect"] = after_reconnect(n, tips, split)
    rec["state_reconnected"] = full(n, MINERS, work_check=True)
    rec["restart_after"] = restart_all(n, MINERS)
    rec["resume"] = resume_and_check(n, MINERS, MINERS)
    rec["state_final"] = full(n, MINERS, work_check=True)
    return rec

def trial_order(n, seed, depth):
    """Observer d (no miner) holds the base, stays isolated during the split, then receives one side first (its
    only peer), and the other side only after it stores the first side's tip."""
    lone, pair, r = roles(seed)
    base = bootstrap(n, with_d=True)
    n.layout([["d"]], isolated=["d"])
    sides = [[lone], pair]
    tips, iso = grow_sides(n, sides, base["number"], [depth, depth])
    split = classify_split(tips)
    first = "".join(sides[seed % 2]); second = "".join(sides[1 - seed % 2])
    n.stop(["d"]); n.run("d", peers=(), listen=True)  # d listens; each side's first node dials it, one side at a time
    def attach(side):
        s0 = side[0]; n.stop([s0]); n.run(s0, peers=["d"], listen=len(side) > 1); n.ev("attach to d", side=side)
    attach(first)
    got1 = wait_for(lambda: n.blk("d", tips[first]["hash"]) is not None, BOUNDS["stored_all"])
    d1 = n.tip("d")
    attach(second)
    got2 = wait_for(lambda: n.blk("d", tips[second]["hash"]) is not None, BOUNDS["stored_all"])
    ch, _ = observe(n, ["d"], BOUNDS["observe"]); d2 = n.tip("d")
    # The children of the fork point decide a tie (consensus.md §9): key = (untimely, unsigned, importSeq, hash). RPC
    # gives `signed` and the attempt, not the local timely flag or importSeq; so "the first imported child is kept" is
    # the expectation only when both children carry the same signed flag and attempt (a late signed block is untimely
    # at a node that was isolated when it was made, while a late attempt-0 fallback is timely, §9).
    kids = {}
    for k in tips:
        h = n.canon(k[0], base["number"] + 1); b = n.blk("d", h) or {}
        kids[k] = {"hash": h, "signed": (b.get("pocol") or {}).get("signed"), "attempt": (b.get("pocol") or {}).get("attempt")}
    same_flags = len({(v["signed"], v["attempt"]) for v in kids.values()}) == 1
    if split["case"] == "tie" and same_flags: expect = tips[first]["hash"]; rule = "tie, same signed flag and attempt: the first imported child is kept (importSeq)"
    elif split["case"] == "tie": expect = None; rule = "tie, children differ in signed flag or attempt: timely/signed precede import order (§9); recorded, not predicted from RPC"
    elif split["case"] == "diff": expect = tips[split["heavier"]]["hash"]; rule = "heavier work, whatever the order"
    else: expect = tips[first]["hash"]; rule = "one tip"
    ok_choice = (d2["hash"] == expect) if expect else d2["hash"] in {t["hash"] for t in tips.values()}
    rec = {"base": short(base), "sides": sides, "split": split, "frozen": {k: short(v) for k, v in tips.items()},
           "fork_children": kids, "first": first, "second": second, "d_after_first": short(d1), "stored_first": got1, "stored_second": got2,
           "d_final": short(d2), "d_changes": ch, "expected": rule,
           "verdict": ("as-specified" if expect else "recorded-flag-decided") if (got1 and got2 and ok_choice and not ch) else ("inconclusive" if not (got1 and got2) else "UNEXPECTED")}
    n.ev("order", **{k: rec[k] for k in ("first", "d_final", "verdict")})
    rec["reconnect_all"] = after_reconnect(n, tips, split) if split["case"] != "same" else {}
    rec["resume"] = resume_and_check(n, MINERS, MINERS)
    return rec

def trial_skew(n, seed, depth, skew=0.5):
    lone, pair, r = roles(seed)
    n.skew = {lone: +skew, pair[0]: -skew, pair[1]: 0}
    rec = trial_tie(n, seed, depth); rec["skew_s"] = n.skew; return rec

def trial_resume(n, seed, depth):
    """From a reconnected split: the miners of ONE side resume first (all of them next)."""
    lone, pair, r = roles(seed)
    base, sides, tips, iso, split = split_then(n, seed, depth)
    rec = {"base": short(base), "sides": sides, "split": split, "frozen": {k: short(v) for k, v in tips.items()}}
    rec["reconnect"] = after_reconnect(n, tips, split)
    one = sides[seed % 2]
    rec["resume_one_side"] = dict(resume_and_check(n, MINERS, one), side=one)
    rec["resume_all"] = resume_and_check(n, MINERS, MINERS)
    return rec

TRIALS = {"ref": lambda n, s, d: trial_ref(n, s), "tie": trial_tie, "diff": trial_diff, "order": trial_order,
          "skew": trial_skew, "resume": trial_resume}

def main():
    if sys.argv[1:] == ["--self-test"]: return self_test()
    out, kinds = sys.argv[1], sys.argv[2].split(",")
    seeds = [int(x) for x in (arg("--seeds") or "1,2").split(",")]; depths = [int(x) for x in (arg("--depths") or "2").split(",")]
    busy = [p for l in L for p in (RPC0 + IDX[l], P2P0 + IDX[l]) if port_open(p)]
    if busy: print(json.dumps({"result": "FAIL", "error": f"ports busy {busy}"})); return 1
    os.makedirs(out, exist_ok=True)
    sha = subprocess.run(["sha256sum", dn.BIN], capture_output=True, text=True).stdout.split()[0]
    for kind in kinds:
        for depth in (depths if kind not in ("ref",) else [0]):
            for seed in seeds:
                tid = f"{kind}-d{depth}-s{seed}-{int(now())}"; work = os.path.join(out, tid)
                print(f"== trial {tid}", flush=True); n = Net(work, seed); t = now()
                rec = {"id": tid, "kind": kind, "seed": seed, "depth_target": depth, "pocold_sha256": sha, "net_args": NET_ARGS,
                       "bounds_s": BOUNDS, "ports": {"rpc0": RPC0, "p2p0": P2P0}}
                try: rec.update(TRIALS[kind](n, seed, depth))
                except Exception as e: rec["error"] = repr(e)[:500]
                finally:
                    n.stop()
                rec["events"] = n.events; rec["elapsed_s"] = round(now() - t, 1)
                with open(os.path.join(out, "results.jsonl"), "a") as f: f.write(json.dumps(rec) + "\n")
                print(f"== {tid}: {json.dumps({k: rec.get(k) for k in ('split', 'error')})}", flush=True)
    return 0

def arg(name):
    a = sys.argv; return a[a.index(name) + 1] if name in a else None

if __name__ == "__main__": sys.exit(main())
