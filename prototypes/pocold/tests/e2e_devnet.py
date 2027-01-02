#!/usr/bin/env python3
"""LP5/LP7 end-to-end devnet test with real pocold processes on loopback.

Gates exercised (LOCAL-DEVNET-PLAN.md LP5/LP7):
  * >=100 freshly produced H-full blocks from a fresh genesis across 3 nodes
  * late join (node c starts after height 15) and sync
  * partition and heal with a known winner that is strictly heavier and strictly LOWER than the
    other tip, so most work (consensus.md:209) and longest chain disagree (D133, consensus.md §9):
    c is isolated and frozen (no miner); a and b mine on until they lead c by LEAD c tip blocks of
    work and are frozen on one tip; c then mines late (PAUSE s after its tip), when ASERT makes its
    blocks cheap, until it is at least 2 blocks higher than a and b, and is frozen too: no tip can
    move. Heal: c fetches a/b's branch by Status sync (consensus.md:235) and reorganizes once; every
    head is exactly a/b's tip, c's tip is canonical on no node, and a and b neither reorganize nor
    start a session. Node d, a copy of c's store from before the heal, is sent a/b's branch tip
    first by a peer claiming genesis (no session, so through the orphan pool) and must switch to
    a/b's tip once, never sending a Status lighter than c's tip. Node f, a copy of b's store after
    the heal (head a/b's tip, none of c's late blocks), is sent c's lighter branch tip first the same
    way and must keep a/b's tip: no reorganization and no Status naming another head (the orphan
    path in both directions). Then a, which holds none of c's late blocks, is sent c's branch twice: below
    c's tip by a peer claiming genesis (no session; the branch ends above a's head), and in full in
    a sync session with a peer claiming more work than a; a stores it and keeps its head (the head
    is the maximum of ≻ whatever the order of arrival, consensus.md:215), with no reorganization,
    no other session and no Status naming another head, also after replaying its journal alone
  * heal while the miners run: node e, a second copy of c's store from before the heal, joins the
    mining a, b and c and must follow their chain (bounded wait)
  * SIGKILL crash of node b during production: b replays its journal alone (to its pre-kill
    height, less a torn tail of at most one record, holding the pre-kill head's parent and the
    pre-kill canonical block CONFIRM below that head), then rejoins
  * malicious peer: a garbage frame and a wrong-network Hello close the connection (a well-formed
    Hello does not); a corrupted block sent after a valid Hello adds exactly one reject entry, for
    a block a does not store; a keeps producing
  * user transactions submitted over RPC are included and their receipts match
  * work: every canonical block's difficulty and totalDifficulty, and the heavier/lighter
    precondition, are checked against W computed here from the committed targets, not the nodes'
    own totalWork (review R4-1)
  * relay and Status refresh: a listening test peer receives every block a imported from the relay
    peer, and a second Hello on that connection claiming more work starts a session (review R4-2)
  * convergence: identical canonical hash, stateRoot and receiptsRoot at every confirmed height on
    every node while mining; after the miners stop, the frozen tips have one totalWork, each the W
    computed here, an identical canonical prefix at every shared height, and every node stores every
    other node's head (an equal-work tie of any depth, consensus.md §9; the depth is printed as
    FROZEN SPLIT); once mining resumes, one canonical hash/stateRoot/receiptsRoot at every height
    1..H (H = highest frozen head + kSafe) and each head's W again; full restart replays to the
    same head
Every wait is bounded, names what it waited for and prints how long it took. Exit status 0 only if
every check passes. POCOLD selects the pocold binary; pocol-sign is taken from the same directory
(or POCOL_SIGN).
"""
import ast, contextlib, inspect, io, json, os, shutil, signal, socket, struct, subprocess, sys, tempfile, textwrap, time
HERE = os.path.dirname(os.path.abspath(__file__)); ROOT = os.path.dirname(HERE)
sys.path.insert(0, os.path.join(ROOT, "scripts"))
import devnet as dn
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(ROOT)), "deploy", "public-testnet"))  # the repository root
import pocol_identity
SIGN = os.environ.get("POCOL_SIGN", os.path.join(os.path.dirname(dn.BIN), "pocol-sign"))
L = "abc"
# Node index: RPC port 8540+i, P2P port 30300+i. d and e are copies of c's store taken before the heal,
# f a copy of b's store taken after it.
IDX = {l: i for i, l in enumerate("abcdef")}
# Partition: a/b's lead over frozen c, in works of c's tip block, and when c mines late (s after its
# tip's timestamp; > D_att + Gamma = 46, so the first late block takes attempt >= 1).
LEAD, PAUSE = 4, 120
# Depth at which a canonical block is compared while miners run (equal-work tip forks resolve by
# D133 once one branch is extended first).
CONFIRM = 6

def waited(pred, timeout, what=None, clock=time.time, sleep=time.sleep):
    # clock/sleep: the real ones, except in --self-test, which drives a controlled clock (no real waiting).
    t = clock(); met = False
    while clock() - t < timeout:
        try:
            if pred(): met = True; break
        except Exception: pass
        sleep(0.5)
    if what: print(f"WAIT {what}: {'met' if met else 'NOT met'} after {clock()-t:.1f}s (bound {timeout}s)", flush=True)
    return met
def wait(pred, timeout, what, clock=time.time, sleep=time.sleep):
    if not waited(pred, timeout, what, clock, sleep): raise AssertionError(f"timeout waiting for {what}")

def st(i): return dn.rpc(8540 + i, "pocol_status")
def h(i): return st(i)["head"]["height"]
def tip(i): x = st(i)["head"]; return {"hash": x["hash"], "number": x["height"], "work": int(x["totalWork"], 16)}
def canon(i, n): b = dn.rpc(8540 + i, "eth_getBlockByNumber", [hex(n), False]); return b and b["hash"]
def blk(i, hsh): return dn.rpc(8540 + i, "eth_getBlockByHash", [hsh, False])
def short(t): return f"{t['number']}:{t['hash'][:12]}:w={t['work']:#x}"
def counters(i): s = st(i)["stats"]; return {"reorgs": s["reorgs"], "syncSessions": s["syncSessions"]}
def port_open(p):
    with socket.socket() as s: s.settimeout(0.5); return s.connect_ex(("127.0.0.1", p)) == 0

def frame(payload): return struct.pack(">I", len(payload)) + payload
def rlp_bytes(b):
    if len(b) == 1 and b[0] < 0x80: return b
    if len(b) < 56: return bytes([0x80 + len(b)]) + b
    l = len(b).to_bytes((len(b).bit_length() + 7) // 8, "big"); return bytes([0xb7 + len(l)]) + l + b
def rlp_list(items):
    p = b"".join(items)
    if len(p) < 56: return bytes([0xc0 + len(p)]) + p
    l = len(p).to_bytes((len(p).bit_length() + 7) // 8, "big"); return bytes([0xf7 + len(l)]) + l + p
def uint(v): return rlp_bytes(v.to_bytes((v.bit_length() + 7) // 8, "big") if v else b"")
# Wire v2 carries the sender's maximum protocolVersion and the consensus identity (VA-SPEC §2.1), computed from
# devnet.json and build-info, then peer discovery's listenPort and nonce (VA-SPEC §1a): this test peer advertises
# no port and sends no nonce. `info` is the network's devnet.json.
def hello(chain_id, genesis, head, height, work, name, info):
    build = json.loads(subprocess.check_output([dn.BIN, 'build-info'], text=True))
    return frame(rlp_list([uint(0), uint(chain_id), rlp_bytes(genesis), rlp_bytes(head), uint(height), rlp_bytes(work.to_bytes(32, "big")), rlp_bytes(name), uint(build['protocolVersion']), rlp_bytes(bytes.fromhex(pocol_identity.for_network(info, build))), uint(0), rlp_bytes(bytes(8))]))
def block_frame(blk): return frame(rlp_list([uint(1), rlp_bytes(bytes.fromhex(blk["header"][2:])), rlp_bytes(bytes.fromhex(blk["body"][2:]))]))
def closed_by_peer(s, t):
    """Drops what the node sends until it closes the connection: True if it does within t s."""
    end = time.time() + t
    try:
        while time.time() < end:
            s.settimeout(max(0.05, end - time.time()))
            try:
                if not s.recv(65536): return True
            except socket.timeout: return False
    except OSError: return True
    return False
def msg_type(p):
    """The message type of a frame payload (an RLP list whose first item is the type)."""
    k = 1 if p[0] <= 0xf7 else 1 + p[0] - 0xf7; b = p[k]
    return 0 if b == 0x80 else b if b < 0x80 else None
def frames(s, t, until=None, buf=b""):
    """Reads the node's frames for t s, or until one of type `until` arrives or the node closes:
    (the frame payloads read, the bytes of a partial frame left over)."""
    end = time.time() + t; out = []
    try:
        while True:
            while len(buf) >= 4 and len(buf) >= 4 + struct.unpack(">I", buf[:4])[0]:
                n = struct.unpack(">I", buf[:4])[0]; p, buf = buf[4:4 + n], buf[4 + n:]
                if p: out.append(p)
                if p and until is not None and msg_type(p) == until: return out, buf
            if time.time() >= end: break
            s.settimeout(max(0.05, end - time.time()))
            try: chunk = s.recv(65536)
            except socket.timeout: break
            if not chunk: break
            buf += chunk
    except OSError: pass
    return out, buf
def rlp_items(p):
    """The items of an RLP list of byte strings (a frame payload)."""
    i, out = (1 if p[0] <= 0xf7 else 1 + p[0] - 0xf7), []
    while i < len(p):
        b = p[i]
        if b < 0x80: out.append(p[i:i + 1]); i += 1
        elif b <= 0xb7: out.append(p[i + 1:i + 1 + b - 0x80]); i += 1 + b - 0x80
        elif b <= 0xbf: k = b - 0xb7; n = int.from_bytes(p[i + 1:i + 1 + k], "big"); out.append(p[i + 1 + k:i + 1 + k + n]); i += 1 + k + n
        else: raise ValueError("nested list")
    return out
def status_claims(ps):
    """(head hash, totalWork) of every Status (Hello, network.md:7) among frame payloads. pocold sends
    one on connect and one on every new head (its Status refresh), so a head change shows here even if
    the node reverts it before its head is read."""
    return [("0x" + it[3].hex(), int.from_bytes(it[5], "big")) for it in (rlp_items(p) for p in ps if msg_type(p) == 0)]
def status_heads(ps): return [x for x, _ in status_claims(ps)]
def rlp_decode(b):
    """A whole RLP item: bytes, or a list of items (nested)."""
    def item(i):
        c = b[i]
        if c < 0x80: return b[i:i + 1], i + 1
        if c <= 0xb7: return b[i + 1:i + 1 + c - 0x80], i + 1 + c - 0x80
        if c <= 0xbf: k = c - 0xb7; n = int.from_bytes(b[i + 1:i + 1 + k], "big"); return b[i + 1 + k:i + 1 + k + n], i + 1 + k + n
        if c <= 0xf7: k, n = 0, c - 0xc0
        else: k = c - 0xf7; n = int.from_bytes(b[i + 1:i + 1 + k], "big")
        j, end, out = i + 1 + k, i + 1 + k + n, []
        while j < end: x, j = item(j); out.append(x)
        return out, end
    x, _ = item(0); return x
def target_of(i, n):
    """The target committed in canonical block n's header on node i: item 8 of the UT list (after TAG,
    chainId, genesisHash, parentHash, h, a, protocolVersion, ts), read from the header RLP."""
    return int.from_bytes(rlp_decode(bytes.fromhex(dn.rpc(8540 + i, "pocol_getBlockRlp", [hex(n)])["header"][2:]))[0][0][8], "big")
def pywork(i, top):
    """Review R4-1: W(t) computed here, independently of the node: Σ floor(2^256/(target+1)) over node i's
    canonical blocks 1..top (consensus.md:117, §9). Every block's totalDifficulty and difficulty over RPC
    must equal it; the first block where one differs is returned with the sum."""
    total, bad = 0, None
    if int(dn.rpc(8540 + i, "eth_getBlockByNumber", ["0x0", False])["totalDifficulty"], 16) != 0: bad = 0
    for n in range(1, top + 1):
        w = 2**256 // (target_of(i, n) + 1); total += w; b = dn.rpc(8540 + i, "eth_getBlockByNumber", [hex(n), False])
        if bad is None and (int(b["difficulty"], 16) != w or int(b["totalDifficulty"], 16) != total): bad = n
    return total, bad

def triple(i, n):
    """Node i's canonical (hash, stateRoot, receiptsRoot) at height n, or None."""
    b = dn.rpc(8540 + i, "eth_getBlockByNumber", [hex(n), False])
    return b and (b["hash"], b["stateRoot"], b["receiptsRoot"])

def frozen_verdicts(heads, triple_at, stored, work_of):
    """The frozen-tips verdicts, independent of RPC (`--self-test` drives them with synthetic chains). heads[i]: node
    i's head {"hash", "number", "work"}; triple_at(i, n): node i's canonical (hash, stateRoot, receiptsRoot) at n, or
    None; stored(i, hash): whether node i holds that block; work_of(i, top): (W computed here from node i's committed
    targets over 1..top, the first height where the node's own difficulty or totalDifficulty differs, or None) (pywork).
    Returns the verdicts, each (ok, detail), and the measured split: the lowest head, the last height every node
    shares, and the equal-work divergence depth (lowest head - shared). A split of any depth is a legitimate frozen
    state (consensus.md §9: an equal-work tie is broken locally) only as a TIE: equal work, the W computed here, one
    shared prefix, and every node storing every other node's head."""
    n = len(heads)
    pw = [work_of(i, heads[i]["number"]) for i in range(n)]
    low = min(t["number"] for t in heads)
    shared = next(k for k in range(low, -1, -1) if k == 0 or len({(triple_at(i, k) or (None,))[0] for i in range(n)}) == 1)
    mism = [k for k in range(1, shared + 1) if triple_at(0, k) is None or len({triple_at(i, k) for i in range(n)}) != 1]
    missing = [(i, j) for i in range(n) for j in range(n) if heads[j]["hash"] != heads[i]["hash"] and not stored(i, heads[j]["hash"])]
    split = {"lowestHead": low, "highestHead": max(t["number"] for t in heads), "shared": shared, "depth": low - shared,
             "siblings": len({t["hash"] for t in heads}) > 1}
    return {"same_work": (len({t["work"] for t in heads}) == 1, [t["work"] for t in heads]),
            "work": (all(bad is None and w == heads[i]["work"] for i, (w, bad) in enumerate(pw)), [bad for _, bad in pw]),
            "prefix": (not mism, mism[:5]),
            "tie": (not missing, missing)}, split

RESUMED_WORK_WAIT = 60  # seconds: the bound for one totalWork once mining has stopped again

def resumed_work(tips, work_of, clock=time.time, sleep=time.sleep):
    """The work re-check once mining has stopped again, independent of RPC (`--self-test` drives this same function
    with synthetic nodes and a controlled clock). tips(): every node's head {"hash", "number", "work"}; work_of(i, top):
    as in frozen_verdicts (pywork). One totalWork is REQUIRED first, through the enforcing wait (it raises on timeout),
    so nodes whose own chains are internally consistent but whose totalWork differs can never reach the per-head check
    below (PR #143 review: the bounded wait's result was ignored). Then each head's totalWork must be the W computed
    here, on the very snapshot that satisfied the wait (PR #143 review: a fresh read after the wait could hold unequal
    totalWork again). Returns (heads, per-node (W, first bad height), verdict)."""
    def works(ts): return [hex(t["work"]) for t in ts]
    seen = {}
    def one_work():
        ts = tips(); seen["heads"] = ts  # the snapshot this poll judged; the last one is the one that met the wait
        return len({t["work"] for t in ts}) == 1
    try: wait(one_work, RESUMED_WORK_WAIT, "one totalWork once mining has stopped again", clock, sleep)
    except AssertionError as e:
        try: last = works(tips())
        except Exception as r: last = f"unreadable: {r!r}"[:200]
        raise AssertionError(f"{e}; totalWork a/b/c at the timeout: {last}") from None
    now = seen["heads"]; pw = [work_of(i, now[i]["number"]) for i in range(len(now))]
    return now, pw, all(bad is None and w == now[i]["work"] for i, (w, bad) in enumerate(pw))

RESUMED_WORK_CHECK = "mining resumed: each head's totalWork is the W computed here from the committed targets of its canonical chain"

def check_resumed_work(ok, tips, work_of, clock=time.time, sleep=time.sleep):
    """The live run's work re-check once mining has stopped again, verbatim: resumed_work, then main's check on its
    verdict. ok(name, cond, detail) is main's (it records the check and raises AssertionError when cond is false);
    tips, work_of, clock and sleep as in resumed_work. A timeout of the enforcing wait propagates as AssertionError
    before ok is called. `--self-test` drives this same function with a recording ok, synthetic nodes and a
    controlled clock (work F2-F4), and checks that main calls it unguarded (work F1)."""
    now, pw, work_ok = resumed_work(tips, work_of, clock, sleep)
    ok(RESUMED_WORK_CHECK, work_ok, f"heads {[short(t) for t in now]}; first mismatch a/b/c: {[bad for _, bad in pw]}")

def live_call_verdict(fn, call, forbidden=(), forbidden_names=(), src=None):
    """Work F1, a static check of fn's own parsed code (so comments do not count; module-level code and the functions
    fn calls are not read): (whether `call`, one exact statement, runs on every
    path that can return 0 and nothing can swallow its AssertionError, the reasons it does not). It must be the only
    reference to its function, a plain statement directly in the body of fn's one top-level `try` (so not under an
    `if`, a loop, a `with` or a nested `try`), before that body's last statement, `return 0`, the only `return 0` in
    fn; no `try` around it may catch AssertionError, Exception, BaseException or everything, except that top-level one,
    whose handlers then cannot reach `return 0`; nothing in fn may rebind a name the call reads (below); none of the
    `forbidden` texts and no name in `forbidden_names` may
    appear in fn's code. `src`, when given, is judged in place of fn's own source (the self-test's mutants)."""
    try: tree = ast.parse(textwrap.dedent(src if src is not None else inspect.getsource(fn)))
    except (OSError, TypeError, SyntaxError) as e: return False, [f"source unreadable: {e!r}"]
    body = tree.body[0].body; name = call.split("(", 1)[0]; why = []
    refs = [n for n in ast.walk(tree) if isinstance(n, ast.Name) and n.id == name]
    defs = [n for n in ast.walk(tree) if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)) and n.name == name]
    if len(refs) != 1 or defs: why.append(f"{len(refs)} references to {name}, {len(defs)} local definitions (want 1, 0)")
    tries = [s for s in body if isinstance(s, ast.Try)]
    top = tries[0] if len(tries) == 1 else None
    if top is None: why.append(f"{len(tries)} top-level try statements (want 1)")
    stmts = [k for k, s in enumerate(top.body) if isinstance(s, ast.Expr) and ast.unparse(s.value) == call] if top else []
    if len(stmts) != 1: why.append(f"{len(stmts)} statements `{call}` directly in the top-level try body (want 1)")
    def is_return0(s): return isinstance(s, ast.Return) and isinstance(s.value, ast.Constant) and s.value.value == 0
    ret0 = [n for n in ast.walk(tree) if is_return0(n)]
    if not (top and top.body and is_return0(top.body[-1]) and len(ret0) == 1):
        why.append(f"`return 0` is not only the top-level try body's last statement ({len(ret0)} in all)")
    elif stmts and stmts[0] >= len(top.body) - 1: why.append("the call is not before `return 0`")
    def catches(h):
        kinds = h.type.elts if isinstance(h.type, ast.Tuple) else [h.type]
        return any(k is None or getattr(k, "id", None) in ("AssertionError", "Exception", "BaseException") for k in kinds)
    target = [n for n in ast.walk(tree) if isinstance(n, ast.Call) and ast.unparse(n) == call]
    swallow = [t for t in ast.walk(tree) if isinstance(t, ast.Try) and t is not top and any(catches(h) for h in t.handlers)
               and any(c in ast.walk(t) for c in target)]
    if swallow: why.append(f"{len(swallow)} try statements around the call catch AssertionError")
    # Nothing in fn may rebind what the call reads (review 2027-01-01: `ok = lambda *a, **k: None` or a rebound input
    # just before the call neutered the re-check while the statement stayed as it was). The names it reads, less those
    # it binds itself (its lambdas' parameters and comprehension targets), have no binding in fn but one `def ok`
    # directly in its body: no assignment, loop, `with` or `except` target, `del`, nested `def` or `class`; and fn
    # calls none of globals(), locals(), vars(), setattr(), delattr(), exec(), eval(), compile() or __import__() and
    # touches no __dict__, __globals__ or __builtins__. (Imports, attribute stores and `global`/`nonlocal` are refused
    # outright below.)
    if target:
        inner = set()
        for n in ast.walk(target[0]):
            if isinstance(n, ast.comprehension): inner |= {x.id for x in ast.walk(n.target) if isinstance(x, ast.Name)}
            if isinstance(n, ast.Lambda):
                a = n.args; inner |= {x.arg for x in a.posonlyargs + a.args + a.kwonlyargs + [a.vararg, a.kwarg] if x}
        reads = {n.id for n in ast.walk(target[0]) if isinstance(n, ast.Name)} - inner
        fndef = tree.body[0]; own_ok = {id(s) for s in fndef.body if isinstance(s, ast.FunctionDef) and s.name == "ok"}
        binds = []
        for n in ast.walk(tree):
            if n is fndef: continue
            if isinstance(n, ast.Name) and not isinstance(n.ctx, ast.Load) and n.id in reads: binds.append(n.id)
            elif isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)) and n.name in reads and id(n) not in own_ok: binds.append(n.name)
            elif isinstance(n, ast.ExceptHandler) and n.name in reads: binds.append(n.name)
        if binds: why.append(f"rebinds what the call reads: {sorted(set(binds))}")
        dyn = {"globals", "locals", "vars", "setattr", "delattr", "exec", "eval", "compile", "__import__"}
        dyn_calls = sorted({n.func.id for n in ast.walk(tree) if isinstance(n, ast.Call) and isinstance(n.func, ast.Name) and n.func.id in dyn}
                           | {n.attr for n in ast.walk(tree) if isinstance(n, ast.Attribute) and n.attr in ("__dict__", "__globals__", "__builtins__")}
                           | {n.id for n in ast.walk(tree) if isinstance(n, ast.Name) and n.id == "__builtins__"})
        if dyn_calls: why.append(f"can rebind names dynamically: {dyn_calls}")
    # Second review (2027-01-01): fn may leave only through its one `return 0` or a `return` of another integer constant
    # (a failure), calls no exit or signal function, imports nothing, sets or deletes no attribute and declares nothing
    # `global` or `nonlocal` (so nothing the checker reaches through a module changes), and its `def ok` ends in
    # `if not cond: raise AssertionError(name)` with no return, try or yield in it and no store to its parameters.
    # F1 reads fn's own code only: module-level code and the functions fn calls are F2-F4's and review's concern.
    fndef = tree.body[0]
    def own(node):  # fn's own statements and expressions, not those of the functions, lambdas or classes it defines
        for c in ast.iter_child_nodes(node):
            yield c
            if not isinstance(c, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda, ast.ClassDef)): yield from own(c)
    bad_ret = [ast.unparse(n) for n in own(fndef) if isinstance(n, ast.Return)
               and not (isinstance(n.value, ast.Constant) and type(n.value.value) is int)]
    if bad_ret: why.append(f"returns other than an integer constant: {bad_ret}")
    exits = {"os._exit", "sys.exit", "exit", "quit", "os.abort", "signal.signal", "signal.alarm", "signal.setitimer",
             "atexit.register"}
    called = sorted({ast.unparse(n.func) for n in ast.walk(tree) if isinstance(n, ast.Call) and ast.unparse(n.func) in exits})
    if called: why.append(f"can exit or install a signal handler: {called}")
    if any(isinstance(n, (ast.Import, ast.ImportFrom)) for n in ast.walk(tree)): why.append("imports inside the function")
    stores = sorted({ast.unparse(n) for n in ast.walk(tree) if isinstance(n, ast.Attribute) and not isinstance(n.ctx, ast.Load)})
    if stores: why.append(f"sets or deletes attributes: {stores}")
    if any(isinstance(n, (ast.Global, ast.Nonlocal)) for n in ast.walk(tree)): why.append("declares global or nonlocal names")
    oks = [s for s in fndef.body if isinstance(s, ast.FunctionDef) and s.name == "ok"]
    if oks:
        okd = oks[0]; last = okd.body[-1]; params = [x.arg for x in okd.args.args]
        ends = (isinstance(last, ast.If) and ast.unparse(last.test) == "not cond" and not last.orelse and len(last.body) == 1
                and ast.unparse(last.body[0]) == "raise AssertionError(name)")
        loose = [n for n in ast.walk(okd) if isinstance(n, (ast.Return, ast.Try, ast.Yield, ast.YieldFrom, ast.Global, ast.Nonlocal))
                 or (isinstance(n, ast.Name) and not isinstance(n.ctx, ast.Load) and n.id in params)]
        if len(oks) != 1 or not ends or loose:
            why.append("def ok does not end in `if not cond: raise AssertionError(name)`, or can return or rebind its arguments")
    code = ast.unparse(tree)
    why += [f"holds {f!r}" for f in forbidden if f in code]
    why += [f"names {n.id}" for n in ast.walk(tree) if isinstance(n, ast.Name) and n.id in forbidden_names]
    return not why, why

def first_disagreement(n_max, triple_at, nodes):
    """The first height 1..n_max at which the nodes' canonical triples differ (or one is missing), or None."""
    for k in range(1, n_max + 1):
        ts = [triple_at(i, k) for i in range(nodes)]
        if ts[0] is None or len(set(ts)) != 1: return k
    return None

def self_test():
    """The frozen-tips verdicts and the convergence check on synthetic chains (no binaries, no network): 3 positive
    checks (a legitimate equal-work tie five blocks deep passes; the replaced one-block tolerance rejected it; a chain
    converged after mining resumes passes) and 7 negative controls, each of which must fail exactly its own verdict:
    a missing head, a head's wrong work, a block off its committed target, unequal frozen work, a shared height with
    another stateRoot, a disagreement that persists after mining resumes, a node short of H. Then the work re-check
    once mining has stopped again (resumed_work, under a controlled clock): A persistently unequal totalWork fails at
    the 60 s bound, B temporarily unequal passes, C immediately equal passes without waiting, D unequal fails although
    each node's own work is consistent, E equal work with a block off its target fails, G heads changing between reads
    never yield a passing verdict over unequal totalWork. Then the live fragment, check_resumed_work (resumed_work and
    main's check on its verdict): F1 main calls it as one plain statement nothing can swallow (structural), and, driven
    with a recording ok that raises like main's, F2 a timeout of the wait fails it, F3 a per-head work failure fails it,
    F4 it passes only on the verdict of the snapshot that met the wait; and F5, main's own code around the live call
    (its try body reduced to that call and `return 0`, with a stub devnet layer and the same clock), run through the
    module's `__main__` statement: the timeout (F5a), a per-head failure (F5b) and a wrong snapshot that met the wait
    among changing reads (F5c) make it print its FAIL result and exit 1, a right one exit 0."""
    W = 1000
    def chains(c_branch, top=106, fork=101, c_top=None):
        # a and b on branch A from fork+1, c on `c_branch` (A or B); the prefix 1..fork shared.
        def t(i, k):
            br = c_branch if i == 2 else "A"
            if k > (c_top if (i == 2 and c_top) else top): return None
            return (f"0x{k}", f"s{k}", f"r{k}") if k <= fork else (f"0x{br}{k}", f"s{br}{k}", f"r{br}{k}")
        return t
    heads = [{"hash": "0xA106", "number": 106, "work": 106 * W}, {"hash": "0xA106", "number": 106, "work": 106 * W}, {"hash": "0xB106", "number": 106, "work": 106 * W}]
    every = lambda i, hsh: True
    honest = lambda i, top: (top * W, None)
    checks = {}
    # Each negative control must fail its own verdict and only that one (so it cannot pass for another reason).
    def only(v, failing):
        return all(ok is (name != failing) for name, (ok, _) in v.items())
    v, split = frozen_verdicts(heads, chains("B"), every, honest)
    checks["a legitimate equal-work tie 5 blocks deep passes every frozen verdict"] = all(ok for ok, _ in v.values()) and split["depth"] == 5 and split["shared"] == 101
    checks["the replaced one-block tolerance rejected that legitimate tie"] = not (split["shared"] >= split["lowestHead"] - 1)
    v, _ = frozen_verdicts(heads, chains("B"), lambda i, hsh: not (i == 2 and hsh == "0xA106"), honest)
    checks["negative control 1: a node missing another's head fails the tie verdict (only)"] = only(v, "tie") and v["tie"][1] == [(2, 0), (2, 1)]
    v, _ = frozen_verdicts(heads, chains("B"), every, lambda i, top: (top * W + (1 if i == 1 else 0), None))
    checks["negative control 2: a head whose work is not the W computed here fails the work verdict (only)"] = only(v, "work")
    v, _ = frozen_verdicts(heads, chains("B"), every, lambda i, top: (top * W, 50 if i == 0 else None))
    checks["negative control 3: a block whose difficulty differs from its committed target fails the work verdict (only)"] = only(v, "work") and v["work"][1] == [50, None, None]
    unequal = [dict(heads[0]), dict(heads[1]), dict(heads[2], work=106 * W + 1)]
    v, _ = frozen_verdicts(unequal, chains("B"), every, lambda i, top: (unequal[i]["work"], None))
    checks["negative control 4: unequal frozen work fails the same-work verdict (only)"] = only(v, "same_work")
    bad = chains("B")
    v, _ = frozen_verdicts(heads, lambda i, k: (bad(i, k)[0], "s-other", bad(i, k)[2]) if (i == 2 and k == 50) else bad(i, k), every, honest)
    checks["negative control 5: a shared height with another stateRoot fails the prefix verdict (only)"] = only(v, "prefix") and v["prefix"][1] == [50]
    H = 106 + 6
    checks["negative control 6: a disagreement that persists after mining resumes fails convergence"] = first_disagreement(H, chains("B", top=H), 3) == 102
    checks["negative control 7: a node that does not reach H fails convergence"] = first_disagreement(H, chains("A", top=H, c_top=H - 2), 3) == H - 1
    checks["a chain converged after mining resumes passes"] = first_disagreement(H, chains("A", top=H), 3) is None
    # The work re-check once mining has stopped again (resumed_work, the function the live run calls), on synthetic
    # nodes with a controlled clock: the real enforcing wait runs, but each 0.5 s poll advances the clock, not time.
    class Clock:
        def __init__(self): self.t = 0.0; self.sleeps = 0
        def time(self): return self.t
        def sleep(self, s): self.t += s; self.sleeps += 1
    def node(work, number=118): return {"hash": f"0x{work:x}", "number": number, "work": work}
    def run(tips_at, work_of):
        """resumed_work on nodes whose heads depend on the controlled time; returns (outcome, clock, work_of calls,
        printed diagnostics). outcome: ("pass"|"fail", verdict or the AssertionError text)."""
        c, calls, out = Clock(), [], io.StringIO()
        def counted(i, top): calls.append((i, top)); return work_of(i, top)
        with contextlib.redirect_stdout(out):
            try: c.heads, _, verdict = resumed_work(lambda: tips_at(c.t), counted, c.time, c.sleep); res = ("pass", verdict)
            except AssertionError as e: res = ("fail", str(e))
        return res, c, calls, out.getvalue()
    own = lambda ts: (lambda i, top: (ts[i]["work"], None))  # every node's own chain internally consistent
    unequal = [node(5000), node(5000), node(5001)]
    res, c, calls, out = run(lambda t: unequal, own(unequal))
    checks["work A: persistently unequal totalWork fails when the 60 s wait expires, before any per-head check"] = (
        res[0] == "fail" and "timeout waiting for one totalWork once mining has stopped again" in res[1] and "0x1389" in res[1]
        and RESUMED_WORK_WAIT <= c.t < RESUMED_WORK_WAIT + 1 and calls == [] and "NOT met after 60.0s (bound 60s)" in out)
    later = [node(5001), node(5001), node(5001)]
    res, c, calls, out = run(lambda t: unequal if t < 20 else later, own(later))
    checks["work B: temporarily unequal totalWork passes once equal within the wait"] = (
        res == ("pass", True) and 20 <= c.t < 21 and sorted(calls) == [(0, 118), (1, 118), (2, 118)] and "met after 20.0s" in out)
    res, c, calls, out = run(lambda t: later, own(later))
    checks["work C: immediately equal totalWork passes with no waiting"] = res == ("pass", True) and c.t == 0 and c.sleeps == 0 and sorted(calls) == [(0, 118), (1, 118), (2, 118)]
    # D: the odd node in every position (a, b, c), each node's own chain internally consistent.
    odd = [[node(5001 if k == j else 5000) for k in range(3)] for j in range(3)]
    alone = all(own(u)(i, t["number"]) == (t["work"], None) for u in odd for i, t in enumerate(u))  # the per-head check alone
    rr = [run(lambda t, u=u: u, own(u)) for u in odd]
    checks["work D: unequal totalWork fails although every node's own work is internally consistent (odd node a, b or c)"] = (
        alone and all(r[0][0] == "fail" and r[2] == [] for r in rr))
    # E: equal totalWork, but on one node (a, b or c) a block off its committed target, or W unequal to its totalWork.
    ee = [run(lambda t: later, lambda i, top, j=j: (5001, 7 if i == j else None)) for j in range(3)]
    ee += [run(lambda t: later, lambda i, top, j=j: (5000 if i == j else 5001, None)) for j in range(3)]
    checks["work E: equal totalWork still fails the per-head check on any node off its target or its W"] = all(r[0] == ("pass", False) and r[1].t == 0 for r in ee)
    # F1 (structural): main's code (parsed, so comments do not count) runs the live work re-check through
    # check_resumed_work, the fragment F2-F4 drive below, as one plain statement that nothing can swallow (no `if`,
    # loop, `with` or nested `try` around it; the top-level try's handlers cannot reach `return 0`), and holds neither
    # the replaced inline wait nor a call of resumed_work or a check of that name of its own.
    f1, f1_why = live_call_verdict(main, "check_resumed_work(ok, lambda: [tip(i) for i in range(3)], pywork)",
                                   ("one totalWork once mining has stopped again", "mining resumed: each head's totalWork"),
                                   ("resumed_work", "RESUMED_WORK_CHECK", "RESUMED_WORK_WAIT"))
    checks["work F1: the live run calls check_resumed_work unguarded, and nothing in main can swallow its failure"] = f1
    # F1 mutants (independent review 2027-01-01): main rebinding the checker, the ok it is given or the inputs it
    # reads, just before the live call, neuters the re-check while the call statement itself stays as it was. Each
    # must be refused; main as it is must still pass.
    live = "check_resumed_work(ok, lambda: [tip(i) for i in range(3)], pywork)"
    main_src = textwrap.dedent(inspect.getsource(main)); at = main_src.index(live)
    indent = main_src[main_src.rindex("\n", 0, at) + 1:at]
    rebinds = ["ok = lambda *a, **k: None", 'pywork = lambda i, n: (tip(i)["work"], None)', "range = lambda n: []",
               'tip = lambda i: {"hash": "0x0", "number": 0, "work": 0}', "globals()['check_resumed_work'] = print",
               "setattr(sys.modules[__name__], 'check_resumed_work', print)", "exec('check_resumed_work = print')",
               "for ok in [print]: pass", "import builtins as pywork", "sys.modules[__name__].check_resumed_work = print",
               "builtins.range = lambda n: []", "def tip(i): return {}", "def ok(*a, **k): pass", "ok += 0", "del tip",
               "with open(os.devnull) as ok: pass", "try: pass\nexcept Exception as ok: pass", "vars()['ok'] = print",
               "pywork.__code__ = (lambda i, n: (0, None)).__code__"]
    f1_mutants = {m: live_call_verdict(main, live, src=main_src[:at] + m.replace("\n", "\n" + indent) + "\n" + indent
                                       + main_src[at:])[0] for m in rebinds}
    checks["work F1 mutants: main rebinding the checker, its ok or its inputs before the live call is refused"] = (
        f1 and not any(f1_mutants.values()))
    # F1 mutants, second review (2027-01-01): main leaving before the call or with status 0 after a failure, patching
    # what the checker reaches through a module attribute, or an ok that no longer raises. Each is a (text, its
    # replacement) edit of main's source; each must be refused.
    call_at = indent + live
    exits = [(call_at, indent + "return\n" + call_at), (call_at, indent + "return None\n" + call_at),
             (call_at, indent + "os._exit(0)\n" + call_at), (call_at, indent + "sys.exit(0)\n" + call_at),
             (call_at, indent + "signal.signal(signal.SIGALRM, lambda *a: os._exit(0)); signal.alarm(1)\n" + call_at),
             (call_at, indent + "dn.rpc = lambda *a, **k: None\n" + call_at),
             (call_at, indent + "import __main__; __main__.resumed_work = lambda *a: ([], [], True)\n" + call_at),
             (call_at, indent + "global st\n" + indent + "st = lambda i: {}\n" + call_at),
             ("        dn.stop(work)", "        dn.stop(work)\n        return"),
             ("        error = e", "        error = e\n        return"),
             ("        if not cond: raise AssertionError(name)", '        if not cond and "W computed" not in name: raise AssertionError(name)'),
             ("        if not cond: raise AssertionError(name)", "        if not cond: pass"),
             ("        if not cond: raise AssertionError(name)", "        cond = True\n        if not cond: raise AssertionError(name)"),
             ("        if not cond: raise AssertionError(name)", "        if name: return\n        if not cond: raise AssertionError(name)"),
             (call_at, indent + "from os import _exit as die; die(0)\n" + call_at)]
    f1_exits = {}
    for old, new in exits:
        assert main_src.count(old) == 1, old
        f1_exits[new.strip()] = live_call_verdict(main, live, src=main_src.replace(old, new))[0]
    checks["work F1 mutants: main leaving early or with status 0, patching a module attribute, or an ok that cannot fail, is refused"] = (
        f1 and not any(f1_exits.values()))
    # G: the heads change between successive reads (odd node a, b or c; each node's own chain internally consistent,
    # W = 10 x height). The per-head check must judge the very snapshot that met the wait, so a successful verdict
    # never holds unequal totalWork. G1: equal, then one node higher (1180 x3, then 1190 on the odd node). G2: unequal,
    # then equal one block higher, then one node higher again: the retained snapshot is the one that met the wait.
    hn = lambda n: {"hash": f"0x{n}", "number": n, "work": n * 10}
    def seq(snaps):
        k = [0]
        def at(t): k[0] += 1; return snaps[min(k[0], len(snaps)) - 1]
        return at
    hw = lambda i, top: (top * 10, None)
    g = []
    for j in range(3):
        odd = lambda base: [hn(base + 1 if k == j else base) for k in range(3)]
        g.append((run(seq([[hn(118)] * 3, odd(118)]), hw), [1180] * 3, 0))
        g.append((run(seq([odd(117), [hn(118)] * 3, odd(118)]), hw), [1180] * 3, 0.5))
    checks["work G: heads changing between reads never give a passing verdict with unequal totalWork (odd node a, b or c)"] = all(
        r[0] == ("pass", True) and [t["work"] for t in r[1].heads] == want and r[1].t == t0 for r, want, t0 in g)
    # F2-F4 (behavioural): check_resumed_work, the live fragment itself (resumed_work, then main's check on its verdict),
    # with a recording ok that raises AssertionError on a false condition as main's does, on synthetic nodes under the
    # controlled clock. The outcome is the live run's: a raise fails the run, a return is a passing check.
    def live(tips_at, work_of):
        """(outcome "pass" or "fail: <AssertionError text>", the ok calls recorded, clock, printed diagnostics)."""
        c, rec, out = Clock(), [], io.StringIO()
        def rok(name, cond, detail=""):
            rec.append((name, bool(cond), detail))
            if not cond: raise AssertionError(name)
        with contextlib.redirect_stdout(out):
            try: check_resumed_work(rok, lambda: tips_at(c.t), work_of, c.time, c.sleep); res = "pass"
            except AssertionError as e: res = f"fail: {e}"
        return res, rec, c, out.getvalue()
    def detail(ts, bads): return f"heads {[short(t) for t in ts]}; first mismatch a/b/c: {bads}"
    # F2: the wait times out (the odd node a, b or c; each node's own chain internally consistent, so the per-head check
    # alone would pass): the run fails at the 60 s bound with the timeout, and no check passes. Also when the heads
    # reach one totalWork only after the bound.
    odd3 = [[node(5001 if k == j else 5000) for k in range(3)] for j in range(3)]
    f2 = [live(lambda t, u=u: u, own(u)) for u in odd3]
    f2 += [live(lambda t, u=u: u if t < RESUMED_WORK_WAIT else later, own(later)) for u in odd3]
    checks["work F2: a timeout of the wait fails the live work re-check, with no check recorded"] = all(
        r[0].startswith("fail: timeout waiting for one totalWork once mining has stopped again") and r[1] == []
        and RESUMED_WORK_WAIT <= r[2].t < RESUMED_WORK_WAIT + 1 for r in f2)
    # F3: one totalWork at once, but on one node (a, b or c) a block off its committed target, or W unequal to its
    # totalWork: the check is recorded as failed with that node's mismatch, and the run fails on it.
    f3 = [(live(lambda t: later, lambda i, top, j=j: (5001, 7 if i == j else None)), [7 if i == j else None for i in range(3)]) for j in range(3)]
    f3 += [(live(lambda t: later, lambda i, top, j=j: (5000 if i == j else 5001, None)), [None] * 3) for j in range(3)]
    checks["work F3: a per-head work failure fails the live work re-check"] = all(
        r[0] == f"fail: {RESUMED_WORK_CHECK}" and r[1] == [(RESUMED_WORK_CHECK, False, detail(later, bads))] and r[2].t == 0 for r, bads in f3)
    # F4: success only from the snapshot that met the wait (W = 10 x height). The reads before it (40, then the one at
    # 20 s) and every read after it hold one node (a, b or c) whose totalWork is neither equal nor its W, so the check
    # passes only if the verdict is the met snapshot's: one passing check naming exactly that snapshot's heads.
    f4 = []
    for j in range(3):
        skew = lambda w: [dict(hn(118), hash=f"0x{w}", work=w) if k == j else hn(118) for k in range(3)]
        snaps = [skew(1179)] * 40 + [[hn(118)] * 3, skew(1181)]
        f4.append(live(seq(snaps), hw))
    checks["work F4: the live work re-check passes only on the verdict of the snapshot that met the wait"] = all(
        r[0] == "pass" and r[1] == [(RESUMED_WORK_CHECK, True, detail([hn(118)] * 3, [None] * 3))] and r[2].t == 20 and "met after 20.0s" in r[3]
        for r in f4)
    # F5 (behavioural, owner decision 2027-01-02): a failed re-check reaches the run's result, main's final FAIL line and
    # exit status 1, through main's own handlers. main is compiled from its source with its top-level try body reduced
    # to the live call statement and `return 0`, both verbatim; what comes before the try, its handlers, its finally
    # and the failure tail after it are kept as they are. It runs in a copy of this module's namespace in which the
    # devnet layer is a stub (dn.rpc answers pocol_status from the synthetic heads; no process, port or file is touched),
    # pywork is the synthetic work of F2-F4, and st, tip, resumed_work and check_resumed_work are compiled from their
    # source there, so the live call's own tip reads the stub and the real 60 s wait runs, unshortened, on the
    # controlled clock. The module's own `__main__` statement starts it, so the status is the one sys.exit gets.
    import types
    class Devnet:
        BIN, EXTRA = "pocold-stub", []
        def __init__(self, tips_at, c): self.tips_at, self.c, self.calls = tips_at, c, []
        def rpc(self, port, method, params=None, timeout=10):
            if method != "pocol_status": raise AssertionError(f"unexpected RPC {method}")
            if port == 8540: self.snap = self.tips_at(self.c.t)  # a poll reads a, b, c in turn: one snapshot per poll
            t = self.snap[port - 8540]
            return {"head": {"hash": t["hash"], "height": t["number"], "totalWork": hex(t["work"])}}
        def status(self, work): self.calls.append("status"); return {"stub": True}
        def stop(self, work, only=None, sig=None, wait_s=30): self.calls.append("stop")
        def keep_on_failure(self, suite, work, extra=None): self.calls.append(("keep", suite, (extra or {}).get("error"))); return "kept"
    live_call = "check_resumed_work(ok, lambda: [tip(i) for i in range(3)], pywork)"  # F1's statement (`live` is F2-F4's driver now)
    module_tree = ast.parse(inspect.getsource(sys.modules[__name__]))
    guard = [s for s in module_tree.body if isinstance(s, ast.If) and ast.unparse(s.test) == "__name__ == '__main__'"]
    def main_result(tips_at, work_of):
        """(exit status, the final JSON line or None, every printed line, the stub's calls, clock), or None when main's
        source has no single top-level try holding the live call."""
        c = Clock(); stub = Devnet(tips_at, c)
        fn = ast.parse(textwrap.dedent(inspect.getsource(main))).body[0]
        tries = [s for s in fn.body if isinstance(s, ast.Try)]
        call = [s for s in tries[0].body if isinstance(s, ast.Expr) and ast.unparse(s.value) == live_call] if len(tries) == 1 else []
        if len(call) != 1 or len(guard) != 1: return None
        tries[0].body = call + tries[0].body[-1:]
        ns = dict(globals(), dn=stub, port_open=lambda p: False, pywork=work_of, time=types.SimpleNamespace(time=c.time, sleep=c.sleep),
                  tempfile=types.SimpleNamespace(mkdtemp=lambda prefix="": "/nonexistent/pocol-e2e-selftest"),
                  sys=types.SimpleNamespace(argv=["e2e_devnet.py"], exit=sys.exit))
        for f in (st, tip, resumed_work, check_resumed_work):  # bound to the stub and the clock, not to the real ones
            exec(compile(textwrap.dedent(inspect.getsource(f)), inspect.getsourcefile(f), "exec"), ns)
        exec(compile(ast.fix_missing_locations(ast.Module(body=[fn], type_ignores=[])), inspect.getsourcefile(main), "exec"), ns)
        out, status = io.StringIO(), "no exit"
        with contextlib.redirect_stdout(out):
            try: exec(compile(ast.Module(body=guard[0].body, type_ignores=[]), inspect.getsourcefile(main), "exec"), ns)
            except SystemExit as e: status = e.code
            except BaseException as e: status = f"main raised {e!r}"  # nothing may escape main's own handlers
        printed = out.getvalue().splitlines()
        final = json.loads(printed[-1]) if printed and printed[-1].startswith("{") else None
        return status, final, printed, stub.calls, c
    def failed(r, error):
        """main printed its FAIL result with `error`, kept the evidence, stopped the nodes and exited 1."""
        return (r is not None and r[0] == 1 and r[1] is not None and r[1]["result"] == "FAIL" and r[1]["error"] == error
                and r[1]["kept"] == "kept" and r[3] == ["status", "stop", ("keep", "e2e_devnet", error)])
    f5a = [(main_result(lambda t, u=u: u, own(u)), u) for u in odd3]
    f5a += [(main_result(lambda t, u=u: u if t < RESUMED_WORK_WAIT else later, own(later)), later) for u in odd3]
    checks["work F5a: a timeout of the wait makes main print its FAIL result and exit 1 (odd node a, b or c)"] = all(
        failed(r, "timeout waiting for one totalWork once mining has stopped again; totalWork a/b/c at the timeout: "
               + str([hex(t["work"]) for t in at_end]))
        and not any(x.startswith(("PASS ", "FAIL ")) for x in r[2]) and r[1]["checks"] == [] and r[1]["elapsed_s"] == RESUMED_WORK_WAIT
        and "WAIT one totalWork once mining has stopped again: NOT met after 60.0s (bound 60s)" in r[2]
        and RESUMED_WORK_WAIT <= r[4].t < RESUMED_WORK_WAIT + 1 for r, at_end in f5a)
    f5b = [(main_result(lambda t: later, lambda i, top, j=j: (5001, 7 if i == j else None)), [7 if i == j else None for i in range(3)]) for j in range(3)]
    f5b += [(main_result(lambda t: later, lambda i, top, j=j: (5000 if i == j else 5001, None)), [None] * 3) for j in range(3)]
    checks["work F5b: a per-head work failure makes main print its FAIL result and exit 1"] = all(
        failed(r, RESUMED_WORK_CHECK) and f"FAIL {RESUMED_WORK_CHECK} — {detail(later, bads)}" in r[2] and r[1]["checks"] == [] and r[4].t == 0
        for r, bads in f5b)
    # F5c: the heads change between reads. Bad: the snapshot that met the wait (at 20 s) has one totalWork but not its W,
    # while every read after it would pass, so main must fail on the met snapshot. Good: F4's reads, main exits 0.
    f5c_bad, f5c_good = [], []
    for j in range(3):
        skew = lambda w: [dict(hn(118), hash=f"0x{w}", work=w) if k == j else hn(118) for k in range(3)]
        wrong = [dict(hn(118), work=1181)] * 3
        f5c_bad.append(main_result(seq([skew(1179)] * 40 + [wrong, [hn(118)] * 3]), hw))
        f5c_good.append(main_result(seq([skew(1179)] * 40 + [[hn(118)] * 3, skew(1181)]), hw))
    checks["work F5c: with changing reads main's result is the verdict of the snapshot that met the wait (FAIL and 1, or 0)"] = (
        all(failed(r, RESUMED_WORK_CHECK) and f"FAIL {RESUMED_WORK_CHECK} — {detail(wrong, [None] * 3)}" in r[2] and r[4].t == 20 for r in f5c_bad)
        and all(r is not None and r[0] == 0 and r[1] is None and r[3] == ["stop"] and r[4].t == 20
                and r[2][-1] == f"PASS {RESUMED_WORK_CHECK} — {detail([hn(118)] * 3, [None] * 3)}" for r in f5c_good))
    # F5d: a CI cancel (KeyboardInterrupt) during the wait keeps the evidence at once, then as any failure, and exits 1.
    def cancelled(t):
        if t >= 10: raise KeyboardInterrupt
        return unequal
    r = main_result(cancelled, own(unequal))
    checks["work F5d: a cancel during the wait keeps the evidence first, then prints the FAIL result and exits 1"] = (
        r is not None and r[0] == 1 and r[1] is not None and r[1]["result"] == "FAIL" and r[1]["error"] == "" and r[4].t == 10
        and r[3] == [("keep", "e2e_devnet-interrupted", "KeyboardInterrupt()"), "status", "stop", ("keep", "e2e_devnet", "")])
    ok = all(checks.values())
    print(json.dumps({"result": "PASS" if ok else "FAIL", "scope": "e2e_devnet --self-test: frozen-tips verdicts and convergence on synthetic chains",
                      "checks": checks, "work F1 reasons": f1_why}))
    return 0 if ok else 1

def main():
    busy = [p for p in (30300, 30301, 30302, 30303, 30305, 8540, 8541, 8542, 8543, 8544, 8545) if port_open(p)]
    if busy: print(json.dumps({"result": "FAIL", "error": f"ports busy {busy}"})); return 1
    work = tempfile.mkdtemp(prefix="pocol-e2e-"); net = os.path.join(work, "net"); t_start = time.time()
    checks = []; procs = {}; mined = {l: 0 for l in L}
    def ok(name, cond, detail=""):
        checks.append((name, bool(cond), detail)); print(("PASS " if cond else "FAIL ") + name + (f" — {detail}" if detail else ""), flush=True)
        if not cond: raise AssertionError(name)
    def run_node(l, miner=True, connect=True, listen=None, peers=None):
        # As devnet.py start. connect=False: no listener and no peers; listen/peers override that
        # (d listens with no peers; e dials a, b and c with no listener).
        i = IDX[l]
        if port_open(8540 + i) or port_open(30300 + i): raise AssertionError(f"{l} is still running")  # else RPC would answer from the old process
        listen = connect if listen is None else listen
        peers = ([j for j in range(3) if j != i] if connect else []) if peers is None else peers
        cmd = [dn.BIN, "run", "--network", net, "--data", os.path.join(work, "data", l), "--name", l, "--rpc", f"127.0.0.1:{8540+i}", "--log"] + dn.EXTRA
        if miner: cmd += ["--miner", l]
        if listen: cmd += ["--listen", f"127.0.0.1:{30300+i}"]
        cmd += sum([["--peer", f"127.0.0.1:{30300+j}"] for j in peers], [])
        procs[l] = subprocess.Popen(cmd, stdout=open(os.path.join(work, f"{l}.log"), "ab"), stderr=subprocess.STDOUT, start_new_session=True)
        pf = os.path.join(work, "pids.json"); pids = json.load(open(pf)) if os.path.exists(pf) else {}
        pids[l] = procs[l].pid; json.dump(pids, open(pf, "w"))
        wait(lambda: st(i) is not None, 60, f"{l} answers RPC")
    def stop_nodes(ls, sig=signal.SIGTERM):
        # Signals all of `ls` at once. The `mined` counter restarts with its process, so it is added up
        # just before each stop; a block mined after this read is not counted, so the sum can only be
        # low. A process leaves `procs` only once it has exited (the finally block kills what is left).
        for l in ls:
            if l not in mined: continue
            try: mined[l] += st(IDX[l])["stats"]["mined"]
            except Exception: pass
        dn.stop(work, only=list(ls), sig=sig)
        for l in ls:
            p = procs[l]
            try: p.wait(30)
            except subprocess.TimeoutExpired:
                os.killpg(p.pid, signal.SIGKILL); p.wait(30); procs.pop(l)
                raise AssertionError(f"{l} still running 30 s after {sig.name}")
            procs.pop(l)
        for l in ls: i = IDX[l]; wait(lambda: not port_open(8540 + i) and not port_open(30300 + i), 30, f"{l} stopped")
    def stop_node(l, sig=signal.SIGTERM): stop_nodes([l], sig)
    try:
        with contextlib.redirect_stdout(io.StringIO()):  # init-devnet echoes devnet.json
            dn.init(work, "a,b,c", ["--t-blk", "2", "--tau", "20", "--c", "8", "--d-att", "41", "--fb-wait", "3", "--work-bits", "15"])
        info = json.load(open(os.path.join(net, "devnet.json"))); genesis = bytes.fromhex(info["genesisHash"][2:])
        run_node("a"); run_node("b")
        wait(lambda: h(0) >= 15 and h(1) >= 15, 120, "a,b reach 15")
        ok("two nodes produce blocks from fresh genesis", True, f"a={h(0)} b={h(1)}")
        # Late join.
        run_node("c")
        wait(lambda: h(2) >= h(0) - 1 >= 15, 90, "c syncs")
        ok("late-joining node c syncs to the head", True, f"c={h(2)}")
        # The state mode every node reports (POCOLD_RUN_ARGS=--state-store runs the suite in store mode).
        modes = [dn.rpc(8540 + i, "pocol_status")["stateStore"] for i in range(3)]
        ok("every node runs in the requested state mode", modes == ["--state-store" in dn.EXTRA] * 3, f"stateStore={modes}")
        # R14/R19: a store-mode node's admission timing includes the calibration through a scratch state store.
        timed = [any("node store" in c["detail"] for c in dn.rpc(8540 + i, "pocol_status")["admission"]["conditions"] if c["id"] == "timing-not-a-bound") for i in range(3)]
        ok("each node's R14/R19 timing covers the state mode it runs", timed == ["--state-store" in dn.EXTRA] * 3, f"store timing={timed}")
        # Transactions over RPC (alice -> bob), via node a.
        alice = next(x for x in info["accounts"] if x["label"] == "alice"); bob = next(x for x in info["accounts"] if x["label"] == "bob")
        txs = []
        sign = subprocess.run([SIGN, "--chain-id", str(info["chainId"]), "--account", "alice", "--to", bob["address"], "--value", "1000", "--count", "5"],
                              capture_output=True, text=True, check=True).stdout.split()
        for raw in sign: txs.append(dn.rpc(8540, "eth_sendRawTransaction", [raw]))
        def receipts_ok():
            return all(dn.rpc(8540 + i, "eth_getTransactionReceipt", [t]) not in (None,) for t in txs for i in range(3))
        wait(receipts_ok, 90, "tx receipts on all nodes")
        def same_receipts():
            rs = [dn.rpc(8540 + i, "eth_getTransactionReceipt", [txs[-1]]) for i in range(3)]
            return all(r == rs[0] for r in rs)
        waited(same_receipts, 60, "identical receipts on all nodes")
        rs = [dn.rpc(8540 + i, "eth_getTransactionReceipt", [txs[-1]]) for i in range(3)]
        if not all(r == rs[0] for r in rs): print(json.dumps(rs, indent=1))
        ok("user transactions included; receipts identical on all nodes", all(r == rs[0] for r in rs) and rs[0]["status"] == "0x1", rs[0]["blockNumber"])
        bal = int(dn.rpc(8541, "eth_getBalance", [bob["address"], "latest"]), 16)
        ok("transfer value applied", bal == 10**24 + 5000, str(bal))
        # Malicious peer against node a (VA-SPEC: malformed frames and a wrong network close the
        # connection). The control, a well-formed Hello of this network, keeps it open, so a close
        # is attributable to the input; the corrupted block is sent after that Hello, so it reaches
        # validation (before a Hello any other frame closes the connection unread).
        s = socket.create_connection(("127.0.0.1", 30300)); s.sendall(frame(b"\xff\xfe garbage")); garbage = closed_by_peer(s, 5); s.close()
        s = socket.create_connection(("127.0.0.1", 30300)); s.sendall(hello(1, b"\x01" * 32, b"\x02" * 32, 5, 5, b"evil", info)); wrong = closed_by_peer(s, 5); s.close()
        s = socket.create_connection(("127.0.0.1", 30300)); s.sendall(hello(info["chainId"], genesis, genesis, 0, 0, b"e2e", info)); kept = not closed_by_peer(s, 2)
        ok("malicious peer: a garbage frame and a wrong-network Hello close the connection; a well-formed Hello does not", garbage and wrong and kept,
           f"garbage closed={garbage} wrong-network closed={wrong} valid kept={kept}")
        rej0 = {json.dumps(r, sort_keys=True) for r in dn.rpc(8540, "pocol_getRejects")}
        def new_rejects(): return [r for r in dn.rpc(8540, "pocol_getRejects") if json.dumps(r, sort_keys=True) not in rej0]
        n = h(0); raw = dn.rpc(8540, "pocol_getBlockRlp", [hex(n)]); orig = dn.rpc(8540, "eth_getBlockByNumber", [hex(n), False]); sr = bytes.fromhex(orig["stateRoot"][2:])
        hdr = bytearray(bytes.fromhex(raw["header"][2:])); k = hdr.find(sr); hdr[k + 16 if k >= 0 else 200] ^= 0xff  # a stateRoot byte: still decodes, new hash
        s.sendall(frame(rlp_list([uint(1), rlp_bytes(bytes(hdr)), rlp_bytes(bytes.fromhex(raw["body"][2:]))])))
        waited(lambda: new_rejects(), 15, "a new reject entry"); s.close(); nr = new_rejects()
        # Exactly one new entry, for a block a does not store (a rejected block is not stored) and that
        # is not the original: the entry is the corrupted block's (its hash is not recomputed here).
        rejected = len(nr) == 1 and nr[0]["hash"] != orig["hash"] and blk(0, nr[0]["hash"]) is None
        before = h(0); progressed = waited(lambda: h(0) > before, 60, "a produces after the corrupted block")
        ok("malicious peer: a corrupted block after a valid Hello is rejected and a keeps producing", rejected and progressed,
           f"new rejects={nr} a {before}->{h(0)}")
        # Partition and heal (D133, consensus.md §9) with a winner fixed before the heal that is
        # strictly heavier and strictly LOWER than the other tip, so the most-work rule
        # (consensus.md:209) and a longest-chain rule choose differently.
        # 1. c is isolated and frozen: restarted with no listener, no peers and no miner, at head c0.
        stop_node("c"); run_node("c", miner=False, connect=False)
        c0 = tip(2); t_c = st(2)["head"]["ts"]; d_c = int(blk(2, c0["hash"])["difficulty"], 16)  # the work of c's tip block
        # 2. a and b mine on until they lead c0 by LEAD c tip blocks of work, >= 2 blocks past it; then
        #    they are frozen on ONE tip (an equal-work sibling tie would be local, D133): a's miner stops
        #    first, a follows b's next block, then b's miner stops too.
        t0 = time.time(); lead = waited(lambda: min(h(0), h(1)) >= c0["number"] + 2 and min(tip(0)["work"], tip(1)["work"]) > c0["work"] + LEAD * d_c, 180, "a/b lead isolated c")
        ok(f"partition: a and b lead isolated c by more than {LEAD} c tip blocks of work", lead, f"a/b={[short(tip(i)) for i in (0, 1)]} c={short(c0)} in {time.time()-t0:.0f}s")
        stop_node("a"); run_node("a", miner=False)
        hb = h(1); wait(lambda: h(1) > hb and tip(0)["hash"] == tip(1)["hash"], 180, "a follows b's next block")  # a lone miner may wait out an attempt (46 s)
        stop_node("b"); run_node("b", miner=False)
        wait(lambda: tip(0)["hash"] == tip(1)["hash"], 60, "a and b settle on one tip")
        ab_tip = tip(0)
        # 3. c mines LATE, from PAUSE s after its tip's timestamp: that tip's attempt 0 has expired
        #    (C > U(0)+Γ), so its child takes an attempt >= 1 fallback timestamp L(a) >= p.ts+42
        #    (consensus.md:93-97), and ASERT's target grows with p.ts-g_ts-T_blk·p.h (consensus.md §7):
        #    every late block after the first is cheap. c climbs at least 2 blocks past a/b's height
        #    with little work (the precondition below checks it), so the relay without a session (step
        #    5) ends with a block that is higher than a's head and lighter. c is then frozen again. From
        #    here no tip can move.
        time.sleep(max(0.0, t_c + PAUSE - time.time()))  # a wall-clock deadline: nothing to poll
        stop_node("c"); run_node("c", connect=False)
        need = ab_tip["number"] + 2 - c0["number"]
        t0 = time.time(); up = waited(lambda: h(2) >= ab_tip["number"] + 2, 240, f"c climbs to a/b's height + 2 ({need} late blocks)"); t_up = time.time() - t0
        stop_node("c"); run_node("c", miner=False, connect=False); c_tip = tip(2)
        fork = next(n for n in range(ab_tip["number"], -1, -1) if canon(0, n) == canon(2, n))
        late = [dn.rpc(8542, "eth_getBlockByNumber", [hex(n), False]) for n in range(c0["number"] + 1, c_tip["number"] + 1)]  # c's late blocks
        # The work is computed here from the committed targets (R4-1), not taken from the nodes' totalWork.
        (w_ab, bad_ab), (w_c, bad_c) = pywork(0, ab_tip["number"]), pywork(2, c_tip["number"])
        ok("work: on a's and c's branches every block's difficulty and totalDifficulty equal W computed here from its committed target",
           bad_ab is None and bad_c is None and (w_ab, w_c) == (ab_tip["work"], c_tip["work"]), f"first mismatch a: {bad_ab}, c: {bad_c}")
        ok("partition: a/b's tip is strictly heavier than c's tip (by the W computed here) and at least 2 blocks lower, both >= 2 blocks past the fork",
           up and w_ab > w_c and ab_tip["number"] + 2 <= c_tip["number"] and fork + 2 <= ab_tip["number"],
           f"a/b={short(ab_tip)} c={short(c_tip)} fork={fork}; work above c0 in c tip blocks: a/b {(ab_tip['work']-c0['work'])/d_c:.2f}, "
           f"late c {(c_tip['work']-c0['work'])/d_c:.2f}; {len(late)} late blocks, attempts {[b['pocol']['attempt'] for b in late]} in {t_up:.0f}s")
        relay = [dn.rpc(8542, "pocol_getBlockRlp", [hex(n)]) for n in range(fork + 1, c_tip["number"] + 1)]  # c's branch, parents first
        relay_h = [canon(2, n) for n in range(fork + 1, c_tip["number"] + 1)]  # their hashes (c's branch is canonical on c only until the heal)
        r0 = st(2)["stats"]["reorgs"]
        # 4. Heal: c rejoins without a miner. Nothing is mined, so no block is broadcast and the heal can
        #    only start from Status sync (consensus.md:235): c sees a and b claim more work and fetches
        #    their branch. a and b, which claim more work than c, start no session with c and keep their
        #    head. Before c rejoins, its store (head c's tip) is copied twice, for d and e below.
        ab0 = [counters(i) for i in (0, 1)]
        stop_node("c")
        for l in "de": shutil.copytree(os.path.join(work, "data", "c"), os.path.join(work, "data", l))
        run_node("c", miner=False)
        t0 = time.time(); healed = waited(lambda: all(tip(i)["hash"] == ab_tip["hash"] for i in range(3)), 120, "every head is a/b's tip")
        heads = [tip(i) for i in range(3)]
        ok("heal: every node's head is a/b's tip (heavier, and lower than c's tip)", healed, f"heads a/b/c={[short(t) for t in heads]} a/b tip={short(ab_tip)} in {time.time()-t0:.0f}s")
        ok("heal: on every node the canonical block at a/b's tip height is a/b's tip", all(canon(i, ab_tip["number"]) == ab_tip["hash"] for i in range(3)))
        ok("heal: c's tip is not canonical on any node", all(canon(i, c_tip["number"]) != c_tip["hash"] for i in range(3)), f"c tip={short(c_tip)}")
        r = st(2)["stats"]["reorgs"]
        ok("heal: c reorganized exactly once (one head switch, nothing mined)", r - r0 == 1, f"c reorgs {r0} -> {r}")
        ab1 = [counters(i) for i in (0, 1)]
        ok("heal: a and b neither reorganized nor started a sync session", ab1 == ab0, f"a/b counters {ab0} -> {ab1}")
        # Heal without a session, through the orphan pool: d, the copy of c's pre-heal store (head c's
        # tip), listens with no peers and no miner. A test peer claiming genesis (so d starts no session)
        # sends a/b's branch above the fork TIP FIRST: each block arrives before its parent and waits
        # in the orphan pool until the lowest one, whose parent d holds, releases the chain. d must
        # switch to a/b's tip with exactly one reorganization, and every Status it sends the peer (on
        # connect, then on each new head) must name c's tip or a head with at least its work: fork
        # choice never takes a lighter block, even one released from the orphan pool.
        abr = [dn.rpc(8540, "pocol_getBlockRlp", [hex(n)]) for n in range(fork + 1, ab_tip["number"] + 1)]
        run_node("d", miner=False, listen=True, peers=[])
        d0 = st(IDX["d"])
        s = socket.create_connection(("127.0.0.1", 30300 + IDX["d"])); s.sendall(hello(info["chainId"], genesis, genesis, 0, 0, b"e2e-orphans", info))
        for b in reversed(abr): s.sendall(block_frame(b))
        adopted = waited(lambda: tip(IDX["d"])["hash"] == ab_tip["hash"], 60, "d adopts a/b's tip"); seen, _ = frames(s, 2); s.close(); d1 = st(IDX["d"]); ann = status_claims(seen)
        ok("heal without a session: d (c's pre-heal store), sent a/b's branch tip first by a peer claiming genesis, adopts a/b's tip through the orphan pool, reorganizing once",
           d0["head"]["hash"] == c_tip["hash"] and adopted and d1["stats"]["reorgs"] - d0["stats"]["reorgs"] == 1 and d1["stats"]["syncSessions"] == 0,
           f"{len(abr)} blocks h={fork+1}..{ab_tip['number']} sent tip first; d head {d0['head']['height']}->{d1['head']['height']} "
           f"reorgs {d0['stats']['reorgs']}->{d1['stats']['reorgs']} sessions {d1['stats']['syncSessions']}")
        ok("heal without a session: every Status d sent the test peer names c's tip or a head with at least its work, the first c's tip, the last a/b's tip",
           ann and ann[0] == (c_tip["hash"], c_tip["work"]) and ann[-1][0] == ab_tip["hash"] and all(w >= c_tip["work"] for _, w in ann),
           f"{len(ann)} Status (head, work above c's tip in c tip blocks) {[(x[:12], round((w - c_tip['work']) / d_c, 2)) for x, w in ann]}")
        stop_node("d")
        # 4c. The orphan path the other way: f, a copy of b's store after the heal (head a/b's tip, none
        #     of c's late blocks), listens with no peers and no miner. A test peer claiming genesis sends
        #     c's lighter branch above the fork TIP FIRST, so its late blocks, higher than f's head and
        #     lighter, are released from the orphan pool. f must keep a/b's tip (the head is the maximum
        #     of ≻ whatever the order of arrival, consensus.md:215): no reorganization, no session, and
        #     every Status it sends the peer names a/b's tip.
        i_f = IDX["f"]; stop_node("b"); shutil.copytree(os.path.join(work, "data", "b"), os.path.join(work, "data", "f")); run_node("b", miner=False)
        run_node("f", miner=False, listen=True, peers=[]); f0 = st(i_f); held = sum(1 for b in late if blk(i_f, b["hash"]) is not None)
        s = socket.create_connection(("127.0.0.1", 30300 + i_f)); s.sendall(hello(info["chainId"], genesis, genesis, 0, 0, b"e2e-orphans-light", info))
        for b in reversed(relay): s.sendall(block_frame(b))
        fst = waited(lambda: blk(i_f, c_tip["hash"]) is not None, 60, "f stores c's tip"); seen, _ = frames(s, 2); s.close(); ann = status_heads(seen); f1 = st(i_f)
        ok("heal without a session, lighter branch: f (b's store: head a/b's tip, none of c's late blocks), sent c's branch tip first by a peer claiming genesis, stores c's tip through the orphan pool and keeps a/b's tip, c's tip not canonical, no reorganization, no session",
           f0["head"]["hash"] == ab_tip["hash"] and held == 0 and fst and f1["head"]["hash"] == ab_tip["hash"] and canon(i_f, c_tip["number"]) != c_tip["hash"]
           and f1["stats"]["reorgs"] == f0["stats"]["reorgs"] and f1["stats"]["syncSessions"] == f0["stats"]["syncSessions"],
           f"{len(relay)} blocks h={fork+1}..{c_tip['number']} sent tip first; f held {held}/{len(late)} late blocks; stored={fst} f head {short(tip(i_f))} "
           f"reorgs {f0['stats']['reorgs']}->{f1['stats']['reorgs']} sessions {f0['stats']['syncSessions']}->{f1['stats']['syncSessions']}")
        ok("heal without a session, lighter branch: every Status f sent the test peer names a/b's tip",
           ann and all(x == ab_tip["hash"] for x in ann), f"{len(ann)} Status heads {[x[:12] for x in ann]}")
        stop_node("f")
        # 5. Relay without a session: a test peer (valid Hello claiming genesis, so a starts no session
        #    with it) delivers c's branch below c's tip, parents first, to a, which holds none of c's late
        #    blocks (c mined them isolated; c0 itself may be a side block a holds). The last block sent
        #    is higher than a's head (precondition) and lighter. a must not reorganize at all, not even
        #    for a moment (the head changes only at import, at most once per import, consensus.md:220):
        #    its counters must not move, and every Status it sends the test peer (on connect, then on
        #    each new head) must name a/b's tip. The connect Status is the control that the peer reads.
        ok("relay: a holds none of c's late blocks", all(blk(0, b["hash"]) is None for b in late), f"{len(late)} blocks h={c0['number']+1}..{c_tip['number']}")
        a0 = counters(0)
        # Review R4-2: a second test peer, claiming genesis, only reads. a must forward to it every block it
        # imports from the relay peer (network.md "Receiving block" step 3, then the broadcast): no node of the
        # full mesh needs relay, this peer does.
        #    A block a already holds is a duplicate and is not imported again, so only the others are expected.
        new_to_a = [blk(0, x) is None for x in relay_h[:-1]]
        lis = socket.create_connection(("127.0.0.1", 30300)); lis.sendall(hello(info["chainId"], genesis, genesis, 0, 0, b"e2e-listen", info)); frames(lis, 1)
        s = socket.create_connection(("127.0.0.1", 30300)); s.sendall(hello(info["chainId"], genesis, genesis, 0, 0, b"e2e-relay", info))
        for b in relay[:-1]: s.sendall(block_frame(b))
        stored = waited(lambda: blk(0, late[-2]["hash"]) is not None, 60, "a stores c's branch below c's tip")
        seen, rest = frames(s, 2); seen5 = seen; ann = status_heads(seen)
        got, _ = frames(lis, 3); lis.close(); fwd = {bytes(rlp_items(p)[1]) for p in got if msg_type(p) == 1}
        sent = [bytes.fromhex(b["header"][2:]) for b, new in zip(relay[:-1], new_to_a) if new]
        ok("relay: a forwards every block it imported from the relay peer to its other peers (a listening test peer receives each one)",
           sent and all(x in fwd for x in sent), f"{sum(1 for x in sent if x in fwd)}/{len(sent)} blocks new to a received by the listening peer")
        a_now = tip(0); a1 = counters(0)
        ok("relay: a stores c's lighter branch below c's tip (higher than a's head), keeps its head, the branch is not canonical (head = maximum of ≻, consensus.md:215), no reorganization and no session",
           stored and a_now["hash"] == ab_tip["hash"] and canon(0, c_tip["number"] - 1) != late[-2]["hash"] and a1 == a0,
           f"stored={stored} up to h={c_tip['number']-1} a head={short(a_now)} a counters {a0} -> {a1}")
        ok("relay: every Status a sent the relay peer names a/b's tip (no head change, not even one reverted later)",
           ann and all(x == ab_tip["hash"] for x in ann), f"{len(ann)} Status heads {[x[:12] for x in ann]} a/b tip={ab_tip['hash'][:12]}")
        # 6. Relay in a sync session: a second test peer claims c's tip with more work than a's head, so
        #    a opens a session with it and asks (GetFrom); the peer answers with all of c's branch. a
        #    stores c's tip and keeps its head: the work of the blocks decides, not the peer's claim.
        #    Every Status a sends this peer must name a/b's tip, as in step 5.
        #    Review R4-2: the claim is a SECOND Hello on step 5's connection (a Status refresh), not a first
        #    Hello on a new one: a must take it into its round-robin and ask within SESSION_GAP_MS (1 s) and
        #    a tick. 15 s is the bound.
        a0 = counters(0)
        s.sendall(hello(info["chainId"], genesis, bytes.fromhex(c_tip["hash"][2:]), c_tip["number"], ab_tip["work"] + 1, b"e2e-relay", info))
        t_ask = time.time(); seen, rest = frames(s, 15, until=7, buf=rest); asked = any(msg_type(p) == 7 for p in seen); t_ask = time.time() - t_ask  # 7 = GetFrom
        ok("relay: a Status refresh (a second Hello on the same connection) claiming more work starts a session: a asks with GetFrom",
           asked, f"GetFrom after {t_ask:.1f}s")
        if asked:
            for b in relay: s.sendall(block_frame(b))
        stored = asked and waited(lambda: blk(0, c_tip["hash"]) is not None, 60, "a stores c's tip from the session")
        more, _ = frames(s, 2, buf=rest); s.close(); ann = status_heads(seen5 + seen + more)  # one connection: its connect Status came in step 5
        a_now = tip(0); a1 = counters(0)
        ok("relay: a syncs c's tip in one session from a peer claiming more work, keeps its head, c's tip is not canonical, no reorganization",
           stored and a1["syncSessions"] == a0["syncSessions"] + 1 and a1["reorgs"] == a0["reorgs"] and a_now["hash"] == ab_tip["hash"] and canon(0, c_tip["number"]) != c_tip["hash"],
           f"GetFrom={asked} stored={stored} a counters {a0} -> {a1} a head={short(a_now)}")
        ok("relay: every Status a sent the session peer on that connection (the connect Status of step 5 and any later one) names a/b's tip",
           ann and all(x == ab_tip["hash"] for x in ann), f"{len(ann)} Status heads {[x[:12] for x in ann]}")
        # 7. a restarts alone (no peers, no miner) and replays a journal whose last records are c's
        #    branch: the replayed head is still a/b's tip, whatever the order of the records (consensus.md:215).
        stop_node("a"); run_node("a", miner=False, connect=False)
        a_now = tip(0)
        ok("replay after the relay: a's head is a/b's tip; c's tip is stored and not canonical",
           a_now["hash"] == ab_tip["hash"] and blk(0, c_tip["hash"]) is not None and canon(0, c_tip["number"]) != c_tip["hash"], f"a head={short(a_now)}")
        # Every node mines again on the healed chain.
        stop_nodes(L)
        for l in L: run_node(l)
        wait(lambda: min(h(i) for i in range(3)) > c_tip["number"], 120, "production resumes on the healed chain")
        # Heal while the miners run (F10): e, the second copy of c's pre-heal store (head c's tip, lighter
        # than the live chain), dials a, b and c, which keep mining, so its target moves while it syncs
        # (sessions, broadcasts and parent fetches overlap). Bounded: e's canonical block CONFIRM below
        # its head is a's, above c's tip height; c's tip is not canonical on e; e reorganized. Telling
        # most work from longest chain remains the frozen heal's job (the live chain is also higher).
        # e first opens its store alone, to read its starting head (connected, it syncs at once).
        ie = IDX["e"]; run_node("e", miner=False, connect=False); e0 = tip(ie); stop_node("e")
        run_node("e", miner=False, listen=False, peers=[0, 1, 2])
        def e_follows():
            n = h(ie) - CONFIRM
            return n > c_tip["number"] and canon(ie, n) == canon(0, n) and canon(ie, c_tip["number"]) != c_tip["hash"]
        t0 = time.time(); followed = waited(e_follows, 120, "e follows the mining nodes"); t_e = time.time() - t0
        e1 = tip(ie); es = st(ie)["stats"]; live = [h(i) for i in range(3)]
        ok("heal while mining: e (c's pre-heal store) joins the mining nodes and follows their chain: its block CONFIRM below its head is a's, c's tip is not canonical, e reorganized",
           e0["hash"] == c_tip["hash"] and followed and es["reorgs"] >= 1,
           f"e head {short(e0)} -> {short(e1)} in {t_e:.0f}s, reorgs {es['reorgs']} sessions {es['syncSessions']} imported {es['imported']}; a/b/c at {live}")
        stop_node("e")
        # Crash: SIGKILL b mid-production. b first replays its journal alone (no peers, no miner), so a
        # lost or truncated journal cannot be hidden by a resync: its replayed head is at least its
        # pre-kill height less one (a torn tail of one record), it holds the pre-kill head's parent
        # (journaled before that head, so never the torn record), and its canonical block CONFIRM below
        # the pre-kill head is the one it had. b mines until the kill, so a tip race between these reads
        # and the kill may replace its canonical block one below the head, not one CONFIRM deep.
        # Then it rejoins.
        kb = tip(1); kp = blk(1, kb["hash"])["parentHash"]; kc = canon(1, kb["number"] - CONFIRM)
        stop_node("b", signal.SIGKILL); run_node("b", miner=False, connect=False); rb = tip(1)
        ok("SIGKILL crash: b replays its journal alone to at least its pre-kill height less one, holds the pre-kill head's parent, and keeps its canonical block CONFIRM below the pre-kill head",
           rb["number"] >= kb["number"] - 1 and blk(1, kp) is not None and canon(1, kb["number"] - CONFIRM) == kc,
           f"pre-kill head {short(kb)}, replayed head {short(rb)}; pre-kill parent canonical after replay: {canon(1, kb['number'] - 1) == kp}")
        stop_node("b"); run_node("b")
        wait(lambda: abs(h(1) - h(0)) <= 1, 90, "b recovers")
        ok("SIGKILL crash: b rejoins", True, f"b={h(1)}")
        # Reach >= 100 blocks.
        wait(lambda: min(h(i) for i in range(3)) >= 100, 400, "100 blocks on all nodes")
        # Convergence on every height of the confirmed common prefix (>= 100). Equal-work tip forks
        # (simultaneous seals while ASERT is easy after the partition/crash) resolve by D133 as soon
        # as one branch is extended first, so the very tip is compared only once it is CONFIRM deep.
        def common_top():
            top = min(h(i) for i in range(3)) - CONFIRM
            if top < 100: return None
            return top if len({canon(i, top) for i in range(3)}) == 1 else None
        wait(lambda: common_top() is not None, 300, "confirmed common prefix >= 100")
        top = common_top() or min(h(i) for i in range(3)) - CONFIRM
        mism = []
        for n in range(1, top + 1):
            bs = [dn.rpc(8540 + i, "eth_getBlockByNumber", [hex(n), False]) for i in range(3)]
            if not all((b["hash"], b["stateRoot"], b["receiptsRoot"]) == (bs[0]["hash"], bs[0]["stateRoot"], bs[0]["receiptsRoot"]) for b in bs): mism.append(n)
        ok(f"identical canonical hash/stateRoot/receiptsRoot at heights 1..{top} on 3 nodes", not mism, str(mism[:5]))
        # Every miner produced blocks: each process's `mined` counter (own blocks imported) added up
        # over its restarts. Cross-check on the chain (winner = owner(nonce)): a and b won canonical
        # blocks (they mine heights 1..15 alone), and every block of c's isolated late branch names c
        # (c mined it alone; c's canonical wins are not certain, its branch is abandoned at the heal).
        stats = {l: st(i)["stats"] for i, l in enumerate(L)}
        total = {k: mined[k] + stats[k]["mined"] for k in L}
        ok("every miner produced blocks", all(v > 0 for v in total.values()), json.dumps(total))
        blocks = [dn.rpc(8540, "eth_getBlockByNumber", [hex(n), False]) for n in range(1, top + 1)]
        ids = {m["id"].lower(): m["label"] for m in info["miners"]}
        wins = {l: sum(1 for b in blocks if ids.get(b["miner"].lower()) == l) for l in L}
        late_c = sum(1 for b in late if ids.get(b["miner"].lower()) == "c")
        ok("every miner won blocks: a and b canonical ones, c every block of its isolated late branch", wins["a"] > 0 and wins["b"] > 0 and late_c == len(late),
           json.dumps({"canonical": wins, "c late": f"{late_c}/{len(late)}"}))
        signed = sum(1 for b in blocks if b["pocol"]["signed"])
        ok("signed and fallback templates both occur", 0 < signed < top, f"signed={signed}/{top}")
        # Frozen tips: the miners stop and a, b and c restart connected without miners, so no tip can
        # move. They must reach one totalWork (each holds a most-work tip, consensus.md:209), each head's work
        # must be the W computed here, and their canonical chains must be identical at every height all share.
        # Two equal-work siblings may stay apart while no block extends them, at any depth (D133's tie-break is
        # local, consensus.md §9; run 3 of 2026-12-09 and CI 2026-12-10 froze two blocks apart): what the frozen
        # state must show is a TIE, every node storing every other node's head, not a missing branch. Convergence
        # is then checked where the protocol promises it, once mining resumes (below).
        stop_nodes(L)
        for l in L: run_node(l, miner=False)
        same = waited(lambda: len({tip(i)["work"] for i in range(3)}) == 1, 60, "one totalWork on the frozen tips")
        # A sibling head whose relay was cut by the stop reaches the other nodes only through the restart's sync
        # session, which runs asynchronously: wait for it (bounded) before the tie verdict reads the stores.
        def all_heads_stored():
            hs = [tip(i)["hash"] for i in range(3)]
            return all(hs[j] == hs[i] or blk(i, hs[j]) is not None for i in range(3) for j in range(3))
        waited(all_heads_stored, 60, "every node storing every other node's frozen head")
        heads = [tip(i) for i in range(3)]
        v, frozen_split = frozen_verdicts(heads, triple, lambda i, hsh: blk(i, hsh) is not None, pywork)
        # The equal-work divergence depth, measured and kept (printed, and in the result line): how far below the lowest
        # frozen head the nodes' canonical chains part.
        print("FROZEN SPLIT " + json.dumps(dict(frozen_split, heads=[short(t) for t in heads])), flush=True)
        ok("frozen tips: a, b and c reach the same totalWork", same and v["same_work"][0], f"heads a/b/c={[short(t) for t in heads]}")
        ok("frozen tips: each head's totalWork is the W computed here from the committed targets of its canonical chain",
           v["work"][0], f"first mismatch a/b/c: {v['work'][1]}")
        ok(f"frozen tips: identical canonical hash/stateRoot/receiptsRoot at every shared height 1..{frozen_split['shared']}", v["prefix"][0],
           f"lowest head h={frozen_split['lowestHead']}; heads {'equal-work siblings' if frozen_split['siblings'] else 'identical'}; divergence depth {frozen_split['depth']}; {v['prefix'][1]}")
        ok("frozen tips: every node stores every other node's head (an equal-work tie, not a missing branch)", v["tie"][0],
           f"divergence depth {frozen_split['depth']} (split below h={frozen_split['shared'] + 1}); missing {[f'{L[i]} lacks {L[j]}' for i, j in v['tie'][1]]}")
        # Convergence after mining resumes (replaces the old one-block tolerance with a stronger check): the miners
        # restart; ONE target height is fixed now, kSafe above the highest frozen head (the nodes' own local
        # confirmation depth, consensus.md §12; never finality), and within a bounded wait every node must report the
        # same hash, stateRoot and receiptsRoot at EVERY height 1..H, the frozen split's heights included, with each
        # head's totalWork again the W computed here.
        k_safe = st(0)["retention"]["kSafe"]
        top = max(t["number"] for t in heads); H = top + k_safe
        stop_nodes(L)
        for l in L: run_node(l)
        grown = waited(lambda: min(h(i) for i in range(3)) >= H + k_safe, 240, f"every node {k_safe} blocks above the fixed height {H}")
        agree_to = lambda n_max: first_disagreement(n_max, triple, 3)
        converged = grown and waited(lambda: agree_to(H) is None, 120, f"one canonical chain to the fixed height {H}")
        first = agree_to(H)
        ok(f"mining resumed: one canonical hash/stateRoot/receiptsRoot at every height 1..{H} on a, b and c (frozen heads {[short(t) for t in heads]})",
           grown and converged and first is None, f"first disagreement at h={first}; heads {[short(tip(i)) for i in range(3)]}")
        # The miners stop again, for the work re-check (pywork walks the chain block by block, so the chain must not
        # move while it runs, as for the frozen check above) and for the restart and replay checks below.
        stop_nodes(L)
        for l in L: run_node(l, miner=False)
        # Enforced: a timeout raises (the run fails with the three totalWork values) before the per-head check.
        check_resumed_work(ok, lambda: [tip(i) for i in range(3)], pywork)
        # Full restart: deterministic replay. Each journal is replayed by a fresh process with no
        # peers and no miner; the replayed canonical chain must contain the live head observed
        # before the stop (a block imported between that read and SIGTERM may extend it), with the
        # same stateRoot/receiptsRoot, and two independent replays must agree byte-for-byte.
        live = {}
        for i, l in enumerate(L):
            hd = st(i)["head"]; b = dn.rpc(8540 + i, "eth_getBlockByNumber", [hex(hd["height"]), False])
            live[l] = (hd["height"], b["hash"], b["stateRoot"], b["receiptsRoot"])
        for l in L: stop_node(l)
        for i, l in enumerate(L):
            port = 8540 + i
            rp = subprocess.Popen([dn.BIN, "run", "--network", net, "--data", os.path.join(work, "data", l), "--name", l + "-replay", "--rpc", f"127.0.0.1:{port}"] + dn.EXTRA,
                                  stdout=open(os.path.join(work, f"{l}-replay.log"), "ab"), stderr=subprocess.STDOUT, start_new_session=True)
            try:
                wait(lambda: dn.rpc(port, "pocol_status") is not None, 60, f"replay {l}")
                hgt, hsh, sr, rr = live[l]; b = dn.rpc(port, "eth_getBlockByNumber", [hex(hgt), False])
                rhead = dn.rpc(port, "pocol_status")["head"]
                ok(f"replay of {l} reproduces its live head h={hgt} (hash/stateRoot/receiptsRoot)", (b["hash"], b["stateRoot"], b["receiptsRoot"]) == (hsh, sr, rr), f"replayed head h={rhead['height']}")
            finally:
                os.killpg(rp.pid, signal.SIGTERM); rp.wait()
            st1 = subprocess.run([dn.BIN, "status", "--network", net, "--data", os.path.join(work, "data", l)] + dn.EXTRA, capture_output=True, text=True, check=True).stdout
            st2 = subprocess.run([dn.BIN, "status", "--network", net, "--data", os.path.join(work, "data", l)] + dn.EXTRA, capture_output=True, text=True, check=True).stdout
            ok(f"two independent replays of {l} agree", json.loads(st1)["head"] == json.loads(st2)["head"] and json.loads(st1)["head"]["hash"] == rhead["hash"], json.loads(st1)["head"]["hash"][:14])
        print(json.dumps({"result": "PASS", "checks": len(checks), "elapsed_s": round(time.time() - t_start), "work": work, "frozenSplit": frozen_split}))
        return 0
    except BaseException as e:  # B1: an interrupted run (a CI cancel) keeps its evidence too, and still exits 1
        error = e
        if isinstance(e, KeyboardInterrupt):
            # A CI cancel (or timeout-minutes): the runner's SIGTERM follows its SIGINT within seconds, too soon for the
            # status requests and node stops below, so the logs and inputs are kept first, as they are now (PR #139 review).
            try: dn.keep_on_failure("e2e_devnet-interrupted", work, {"error": repr(e), "checks": [{"name": c[0], "pass": c[1]} for c in checks]})
            except Exception as k: print(f"evidence not kept: {k!r}", flush=True)
        # B1 (2026-12-09): each node's head, peers and stats (orphans, rebuild counters) while the nodes still run.
        try: snapshot = dn.status(work)
        except Exception as s: snapshot = {"error": str(s)[:200]}
    finally:
        dn.stop(work)
        for p in procs.values():
            try: os.killpg(p.pid, signal.SIGTERM); p.wait(30)
            except Exception: pass
    # The nodes have stopped: their logs and journals are whole when they are kept.
    kept = dn.keep_on_failure("e2e_devnet", work, {"error": str(error), "status": snapshot, "checks": [{"name": c[0], "pass": c[1], "detail": str(c[2])[:300]} for c in checks]})
    print(json.dumps({"result": "FAIL", "error": str(error), "checks": [c[0] for c in checks if c[1]], "elapsed_s": round(time.time() - t_start), "work": work, "kept": kept}))
    return 1

if __name__ == "__main__":
    sys.exit(self_test() if sys.argv[1:] == ["--self-test"] else main())
