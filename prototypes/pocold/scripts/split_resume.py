#!/usr/bin/env python3
"""Network convergence hardening B4 (2026-12-09): does a frozen equal-work split that a failed e2e_devnet run kept
(its frozen-tips check) persist (R) when nodes a, b and c reconnect with no miner, and (M) when mining resumes?

    POCOLD=<pocold binary> split_resume.py KEPT_WORK OUT_DIR TRIALS

KEPT_WORK is the `work` directory of a run kept by e2e_devnet.py (POCOL_E2E_KEEP): net/ and data/<node>/. Each
trial copies a, b and c's kept files (the journal, its commit marker and the signed-template record; not the lock)
into OUT_DIR/trial-<k>, so the kept run is never modified; the data stores are rebuilt by replay. It uses the
devnet's fixed loopback ports (RPC 8540-8542, P2P 30300-30302) and writes OUT_DIR/b4.json. OUT_DIR holds node
data: keep it out of the repository. development/reports/NETWORK-CONVERGENCE-INVESTIGATION-2026-12-09.md §5."""
import json, os, shutil, subprocess, sys, time, urllib.request, socket
KEPT, OUT, TRIALS = sys.argv[1], sys.argv[2], int(sys.argv[3])
BIN = os.environ['POCOLD']
L = ['a', 'b', 'c']

def rpc(i, m, p=None):
    req = urllib.request.Request(f'http://127.0.0.1:{8540+i}/', data=json.dumps({'jsonrpc': '2.0', 'id': 1, 'method': m, 'params': p or []}).encode(), headers={'content-type': 'application/json'})
    with urllib.request.urlopen(req, timeout=10) as r:
        v = json.load(r)
    if 'error' in v: raise RuntimeError(v['error'])
    return v['result']

def port_open(p):
    with socket.socket() as s:
        s.settimeout(0.2)
        return s.connect_ex(('127.0.0.1', p)) == 0

def canon(i, n):
    b = rpc(i, 'eth_getBlockByNumber', [hex(n), False])
    return b and (b['hash'][:14], b['stateRoot'][:12], b['receiptsRoot'][:12])

def stores(i, h):
    try:
        return rpc(i, 'eth_getBlockByHash', [h, False]) is not None
    except RuntimeError:
        return False

TIPS = {}  # every node's own 105/106 hashes at the first view: whether each node stores the others' (a sync
           # session starts only for an unknown head of at least our work, Node::wants)

def view():
    out = {}
    for i, l in enumerate(L):
        s = rpc(i, 'pocol_status')
        out[l] = {'h': s['head']['height'], 'head': s['head']['hash'][:14], 'w': s['head']['totalWork'], 'peers': len(s['peers']),
                  'reorgs': s['stats']['reorgs'], 'sessions': s['stats']['syncSessions'], '105': canon(i, 105), '106': canon(i, 106)}
        for n in (105, 106):
            b = rpc(i, 'eth_getBlockByNumber', [hex(n), False])
            TIPS.setdefault((l, n), b['hash'] if b else None)
    for i, l in enumerate(L):
        out[l]['storesOthers'] = sorted({f'{m}:{n}' for (m, n), h in TIPS.items() if m != l and h and stores(i, h)})
    return out

def start(work, miner):
    procs = {}
    for i, l in enumerate(L):
        assert not port_open(8540 + i) and not port_open(30300 + i), f'{l} port busy'
        cmd = [BIN, 'run', '--network', os.path.join(work, 'net'), '--data', os.path.join(work, 'data', l), '--name', l,
               '--rpc', f'127.0.0.1:{8540+i}', '--listen', f'127.0.0.1:{30300+i}', '--log'] + sum([['--peer', f'127.0.0.1:{30300+j}'] for j in range(3) if j != i], [])
        if miner: cmd += ['--miner', l]
        procs[l] = subprocess.Popen(cmd, stdout=open(os.path.join(work, f'{l}.log'), 'ab'), stderr=subprocess.STDOUT, start_new_session=True)
    t = time.monotonic()
    while time.monotonic() - t < 120:
        try:
            view(); return procs
        except Exception:
            time.sleep(0.5)
    raise SystemExit('nodes did not answer')

def stop(procs):
    for p in procs.values(): p.terminate()
    for p in procs.values():
        try: p.wait(30)
        except subprocess.TimeoutExpired: p.kill(); p.wait()

def trial(k):
    work = os.path.join(OUT, f'trial-{k}')
    shutil.rmtree(work, ignore_errors=True); os.makedirs(os.path.join(work, 'data'))
    shutil.copytree(os.path.join(KEPT, 'net'), os.path.join(work, 'net'))
    for l in L:  # every kept file but the lock (the journal, its commit marker, the signed-template record)
        assert os.path.isfile(os.path.join(KEPT, 'data', l, 'blocks.journal')), f'no kept journal for {l}'
        shutil.copytree(os.path.join(KEPT, 'data', l), os.path.join(work, 'data', l), ignore=shutil.ignore_patterns('LOCK'))
    rec = {'trial': k}
    TIPS.clear()
    # R: reconnect, no miner, 60 s.
    procs = start(work, miner=False)
    rec['R_start'] = view(); time.sleep(60); rec['R_end'] = view(); stop(procs)
    rec['R_split_persists'] = len({v['106'] for v in rec['R_end'].values()}) > 1 or len({v['105'] for v in rec['R_end'].values()}) > 1
    # M: mining resumes (connected), until every node is 8 above 106 or 300 s.
    procs = start(work, miner=True); t = time.monotonic(); agree106 = None; samples = []
    while time.monotonic() - t < 300:
        v = view(); samples.append((round(time.monotonic() - t, 1), {l: (x['h'], x['head']) for l, x in v.items()}))
        if agree106 is None and len({x['105'] for x in v.values()}) == 1 and len({x['106'] for x in v.values()}) == 1: agree106 = round(time.monotonic() - t, 1)
        if min(x['h'] for x in v.values()) >= 114: break
        time.sleep(1)
    rec['M_end'] = view(); rec['M_agree_105_106_after_s'] = agree106; rec['M_samples_first'] = samples[:6]
    low = min(x['h'] for x in rec['M_end'].values())
    rec['M_agree_to_low_minus_kSafe'] = all(len({canon(i, n) for i in range(3)}) == 1 for n in range(100, low - 6 + 1))
    stop(procs)
    return rec

if __name__ == '__main__':
    os.makedirs(OUT, exist_ok=True)
    res = [trial(k) for k in range(TRIALS)]
    json.dump(res, open(os.path.join(OUT, 'b4.json'), 'w'), indent=1)
    for r in res:
        print(json.dumps({'trial': r['trial'], 'R_split_persists': r['R_split_persists'], 'R_end': {l: (v['105'][0], v['106'][0], v['peers'], v['sessions'], v['storesOthers']) for l, v in r['R_end'].items()},
                          'M_agree_105_106_after_s': r['M_agree_105_106_after_s'], 'M_end': {l: (v['h'], v['105'][0], v['106'][0]) for l, v in r['M_end'].items()},
                          'M_agree_to_low_minus_kSafe': r['M_agree_to_low_minus_kSafe']}))
