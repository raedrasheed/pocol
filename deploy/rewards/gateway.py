#!/usr/bin/env python3
"""Bounded read-only PoCol explorer gateway: POST /rpc, GET /health and the explorer snapshot's same-origin reads
(/api/rpc.php, /api/health.php, /api/miner-locations.php, /api/transactions.php, /api/holders.php,
/api/holders-stats.php, /api/miner-geography.php) and operator node reports (POST /api/geo-report.php; explorer_api.py).
Python 3.10+, standard library only."""
import argparse
import collections
import http.client
import ipaddress
import json
import re
import socket
import threading
import time
import sys
import os
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parent))
import sqlite3
try:
    from pocol_transactions import TransactionIndex, SnapshotChanged, valid_options
except ImportError:
    TransactionIndex = None
    class SnapshotChanged(RuntimeError): pass
    def valid_options(_): return False
try:
    import pocol_holders
    from pocol_holders import HolderIndex, valid_options as valid_holder_options
    HolderSnapshotChanged = pocol_holders.SnapshotChanged
except ImportError:
    pocol_holders = HolderIndex = None
    class HolderSnapshotChanged(RuntimeError): pass
    def valid_holder_options(_): return False
try:
    import pocol_geoip
except ImportError:
    pocol_geoip = None
# The reward and membership reader is part of the gateway (installed beside it), and so are the transaction index
# (pocol_transactions.py, used when POCOL_TX_DB names its file), the holders index (pocol_holders.py, used when
# POCOL_HOLDERS_DB names its file) and the country geography (pocol_geoip.py, MINERS-MAP-HOLDERS.md §4): the miner map
# of /api/miner-geography.php, with the GeoIP database when GEOIP_DB (or POCOL_GEOIP_DB) is installed and operator
# node reports when the geo-reporters credential is. pocol_getNetworkGeography and /api/miner-locations.php (schema v1)
# stay unavailable: the network gives no truthful per-peer miner location (deploy/explorer/README.md, Miner map), and
# nothing installs a v1 module (Gateway.geography is only set by tests).
from pocol_rewards import (snapshot_v3 as reward_snapshot, validated_fork_schedule, validated_network, DEFAULT_FORK_SCHEDULE,
                           MAX_CALLS_V3, MAX_SECONDS_V3, keccak256, _abi_two_arrays, hex_bytes, REGISTRY, CAPS, CALL_GAS,
                           ACTIVE_SLICE_GAS, MAX_MEMBERS_V3, ACTIVE_PAGE)
# Sites W8: the explorer snapshot's same-origin /api reads (the retired PHP relays' paths), installed beside it.
import explorer_api
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlsplit

MAX_REQUEST = 16384
MAX_RESPONSE = 4 * 1024 * 1024
# The holders index's own node reads (never a public answer): pocold's RESP_MAX (8 MiB, rpc.rs) plus the envelope,
# since pocol_getMiners alone is about 253 bytes per record (6.2 MB at REG_RECORDS_MAX 24,576); a batch is at most
# BATCH_MAX (20, rpc.rs) members.
INDEX_RESPONSE_MAX = 8 * 1024 * 1024 + 65536
INDEX_BATCH_MAX = 20
NO_PARAMS = {'pocol_status', 'pocol_getParams', 'pocol_getMiners', 'eth_blockNumber', 'net_peerCount', 'eth_gasPrice', 'pocol_getNetworkGeography', 'pocol_getBlockReward',
             'pocol_getRemovable', 'pocol_finality', 'pocol_getMemberCounts'}
# Sites W6: v3 membership read through MinerRegistry views (PoColSystemV3.sol): pages of the active list with each
# member's record word w0 (activeSlice), and one record's four words, its clocks and the removal verdict
# (recordWords + recordClocks + removalStatus) at one block. recordWords returns w1 as the reward address alone (V3-09),
# so lastReactHeight and lastMaintHeight mod 2^32 come only from recordClocks. w1-w3 of every member would exceed the v3 read budget at M_max 10,000, so a page carries
# w0 fields only; bond and reward address come from pocol_getMember.
# pocol_getMemberCounts: the ActList's counts at one block (live, eligible, tombs, each bond state), from the same
# per-head ActList scan as proposerEligible, so pocol.net's summary (api/network.php) need not page the whole list
# through the shared request budget (2026-11-22 review: 40 pages of pocol_getMembers cost 200 tokens at 10,000).
MEMBERS = {'pocol_getMembers', 'pocol_getMember', 'pocol_getMemberCounts'}
MEMBER_PAGE_MAX = 256
MEMBER_READS_MAX = 8
MEMBER_CACHE_MAX = 64
# pocol_getMember's proposerEligible is the draw's candidate rule for the next block (chain.rs membership_one_pass and
# assignment.rs Membership::from_parent / DrawWeights::new), which can depend on the whole proposer membership A_h*, the
# live (non-tomb) ActList members (v3 draws from all of them, D-V3-01): an ACCRUING record below B_reg/4 is excluded
# unless every member of A_h* is (the owner-approved all-probationer exception). Deciding that reads the ActList
# (lengths and at most DRAW_PAGES_MAX activeSlice pages, cached per head) and, on demand, the bond of other members (at
# most DRAW_RECORDS_MAX recordWords calls); past that bound proposerEligible is null.
DRAW_PAGES_MAX = -(-MAX_MEMBERS_V3 // ACTIVE_PAGE)
DRAW_RECORDS_MAX = 32
DRAW_READS_MAX = 3 + DRAW_PAGES_MAX + DRAW_RECORDS_MAX
DRAW_CACHE_MAX = 2
# Token cost per method (others cost 1): a reward snapshot, one member record (four calls and a fresh-block check), the
# active list's counts at one block, a transaction history page.
COSTS = {'pocol_getBlockReward': 20, 'pocol_getMember': 20, 'pocol_getMemberCounts': 20, 'pocol_getMembers': 5,
         'pocol_getRemovable': 10,
         # A transaction history page: a count and an indexed read over the index file, no node read. Measured at
         # 500,000 rows: under 0.15 s in every order at any depth, about 0.9 s for a one-digit search prefix (the
         # slowest); pocol_transactions.PAGE_SECONDS interrupts a page at 2 s. Pages run behind TX_SLOTS.
         'pocol_getTransactions': 5,
         # The holders and miner map reads (HOLDER_METHODS), over the holders index file and memory. Measured: a
         # holders page at 100,000 accounts 0.4-0.6 ms at any depth, order or type, 3 ms for a one-digit search
         # (test_pocol_holders ScaleTests; pocol_holders.PAGE_SECONDS interrupts a page at 2 s); the statistics one
         # stored row (with at most 2,000 history points); the miner map about 0.1 s at REG_RECORDS_MAX (24,576)
         # records (the registry snapshot read and the per-country counts), and at most one observer pocol_status
         # read per pocol_geoip.OBSERVE_SECONDS.
         'pocol_getHolders': 2, 'pocol_getHolderStats': 1, 'pocol_getMinerGeography': 5,
         # One operator node report (HMAC-SHA256 of at most 16 KiB and a parse; no node read).
         'pocol_geoReport': 1}
# The internal reads of /api/holders.php, /api/holders-stats.php and /api/miner-geography.php. They are not in
# valid_call (so /rpc refuses them) nor in explorer_api.METHODS (so /api/rpc.php refuses them): only those routes call
# them, with the options the route parsed.
HOLDER_METHODS = frozenset({'pocol_getHolders', 'pocol_getHolderStats', 'pocol_getMinerGeography'})
# Node reads (every method but pocol_getTransactions and HOLDER_METHODS) take one of RPC_SLOTS, transaction pages one
# of TX_SLOTS and the holder reads one of HOLDER_SLOTS, all without waiting (busy: -32021). Pages never take a node
# read's slot, so transaction or holder pages (however many clients send them) can make only their own tab busy, never
# the explorer's other reads. The miner map's observer read (one pocol_status per OBSERVE_SECONDS) runs in its
# HOLDER_SLOTS slot.
RPC_SLOTS, TX_SLOTS, HOLDER_SLOTS = 4, 2, 2
# The built GeoIP database (pocol_geoip.py build; the installer's --geoip-db copies it here). POCOL_GEOIP_DB names
# another file. Without the file nothing is located (the answer's database is null).
GEOIP_DB = '/opt/pocol-explorer-gateway/geoip/dbip-country.bin'
# MinerRegistry record word w0 (REGISTRY-LAYOUT.md): status 0..7, tomb 8..15, bondState 16..23, recPos 24..55,
# actPos 56..87, lastShare 88..151, registeredAt 152..215 (earn-in). Every value the v3 programs write is labelled.
STATUS_LABELS = {0: 'NONE', 1: 'ACTIVE', 2: 'EXITED'}
BOND_STATE_LABELS = {0: 'NONE', 1: 'HELD', 2: 'BURNED', 3: 'PAID', 4: 'ACCRUING'}
# MinerRegistry.removal (FN-2b C4), in order: 0 removable; 1 not a live active record; 2 the set is not full; 3 no more
# than M_min active; 4 a credited share or a (re)activation within Theta_inact.
REMOVAL_LABELS = {0: 'REMOVABLE', 1: 'NOT_LIVE_ACTIVE', 2: 'SET_NOT_FULL', 3: 'AT_MINIMUM', 4: 'RECENTLY_ACTIVE'}
CP_B_REG = 16
U32, U64, U160 = (1 << 32) - 1, (1 << 64) - 1, (1 << 160) - 1
HASH_METHODS = {'eth_getTransactionByHash', 'eth_getTransactionReceipt'}
ACCOUNT_METHODS = {'eth_getBalance', 'eth_getTransactionCount', 'eth_getCode'}
# The request budget: one bucket for the node (GLOBAL_BURST tokens, GLOBAL_RATE per second) shared by every caller, and
# within it a bucket per client (CLIENT_BURST, CLIENT_RATE; at most CLIENTS_MAX clients remembered, least recently seen
# first out), so one client cannot take the whole budget. A client is one IPv4 address or one IPv6 /64 (client_key):
# browsers behind one shared address (carrier-grade NAT, an office) share one budget; one open explorer tab refreshing
# its overview spends about 2.5 tokens a second. Requests to /rpc may not take the node's bucket below API_RESERVE
# tokens; requests to /api/* may. That only stops a flood sent to /rpc: /api/rpc.php is just as public (a request
# without an Origin header is accepted, as pocol.net's server-side summary sends none, and an Origin header is easy to
# forge outside a browser), so a flood of /api reads from many addresses can still spend the whole node bucket, and
# every caller then gets 429 until it refills (GLOBAL_RATE a second). Each address is still limited to its own bucket.
GLOBAL_BURST, GLOBAL_RATE = 80.0, 20.0
CLIENT_BURST, CLIENT_RATE, CLIENTS_MAX = 40.0, 10.0, 4096
API_RESERVE = 30.0


def client_address(peer, headers):
    """The client's own IP address (an ipaddress object), or None when it is not one. Behind Caddy (a loopback peer)
    it is the last X-Forwarded-For hop: the address Caddy itself appends (Caddy 2.5 and later replace a client's own
    X-Forwarded-For unless trusted_proxies is set, which the explorer block never sets). Otherwise the peer address.
    It is used in memory only: never logged or stored."""
    try:
        address = ipaddress.ip_address(peer)
    except ValueError:
        return None
    if address.is_loopback:
        values = headers.get_all('X-Forwarded-For') or [] if headers is not None else []
        if values:
            try:
                address = ipaddress.ip_address(values[-1].split(',')[-1].strip())
            except ValueError:
                return None
    return address

def client_key(peer, headers):
    """The client a request is charged to: client_address, an IPv6 client counted by its /64."""
    address = client_address(peer, headers)
    if address is None:
        return 'unknown'
    if address.version == 6 and not address.is_loopback:
        return str(ipaddress.ip_network(f'{address}/64', strict=False))
    return str(address)

def load_fork_schedule(filename=None):
    """Read operator configuration once at startup; never derive it from RPC. Without a file: [[1, 0]] (the v3 profiles
    name no fork; fork 2 is a no-op, fork 3 the cap raise)."""
    if filename is None:
        return DEFAULT_FORK_SCHEDULE
    with open(filename, 'rb') as source:
        raw = source.read(4097)
    if len(raw) > 4096:
        raise ValueError('Fork schedule file exceeds 4096 bytes')
    return validated_fork_schedule(json.loads(raw))


def load_v3_network(filename):
    """Read the operator's network configuration once at startup (required: there is no built-in network): a JSON object
    {"chainId": N, "genesisHash": "0x...", "specVersion": 2, "v3": true} and optionally "source" (an https URL the reward
    answer names). The network is never enabled by an RPC answer."""
    with open(filename, 'rb') as source:
        raw = source.read(4097)
    if len(raw) > 4096:
        raise ValueError('Network file exceeds 4096 bytes')
    return validated_network(json.loads(raw))


def matches(pattern, value):
    return isinstance(value, str) and re.fullmatch(pattern, value) is not None

def valid_call(request):
    if not isinstance(request, dict) or request.get('jsonrpc') != '2.0': return False
    ident, method, params = request.get('id'), request.get('method'), request.get('params')
    if type(ident) is not int or abs(ident) > 9007199254740991 or not isinstance(params, list): return False
    if not isinstance(method, str): return False
    tag = lambda v: v == 'latest' or matches(r'0x[0-9a-fA-F]{1,16}', v)
    hash_value = lambda v: matches(r'0x[0-9a-fA-F]{64}', v)
    if method in NO_PARAMS: return len(params) == 0
    if method == 'pocol_getTransactions': return len(params) == 1 and valid_options(params[0])
    if method == 'pocol_getMembers':
        return (len(params) == 2 and type(params[0]) is int and type(params[1]) is int
                and 0 <= params[0] < MAX_MEMBERS_V3 and 1 <= params[1] <= MEMBER_PAGE_MAX)
    if method == 'pocol_getMember': return len(params) == 1 and matches(r'0x[0-9a-fA-F]{40}', params[0])
    if method in HASH_METHODS: return len(params) == 1 and hash_value(params[0])
    if method in ACCOUNT_METHODS: return len(params) == 2 and matches(r'0x[0-9a-fA-F]{40}', params[0]) and tag(params[1])
    if method == 'eth_getBlockByNumber': return len(params) == 2 and tag(params[0]) and type(params[1]) is bool
    if method == 'eth_getBlockByHash': return len(params) == 2 and hash_value(params[0]) and type(params[1]) is bool
    return False

def valid_payload(value):
    return (0 < len(value) <= 20 and all(valid_call(v) for v in value)) if isinstance(value, list) else valid_call(value)

# The public consensus identity and wire range (VA-SPEC §2), so a wallet or explorer can tell why peers differ (A2-10).
IDENTITY_FIELDS = ('consensusIdentity', 'consensusRulesVersion', 'protocolVersionMin', 'maxForkVersion')

def sanitize(method, value):
    if not isinstance(value, dict): return value
    if method == 'pocol_status':
        keys = ('chainId', 'genesisHash', 'head', 'pool', 'lifetime', 'protocolVersion', 'compatibilitySha256',
                'forkSchedule', 'effectiveNonceMode', 'nextBlockNonceMode', 'consensusCompatibilitySha256',
                'networkName', 'networkEnvironment') + IDENTITY_FIELDS
        result = {k:value.get(k) for k in keys}
        result['peerCount'] = len(value.get('peers', []))
        # The launch approval, readiness and technical-readiness completeness (pocold readiness.rs, OWNER-DECISIONS-
        # 2026-11-20 D4), booleans only: each passes only as the boolean the node computed and is left out otherwise;
        # the blockers, the pending items and their details are always left out.
        for k in ('publicLaunchApproved', 'publicLaunchReady'):
            if type(value.get(k)) is bool: result[k] = value[k]
        technical = value.get('technicalReadiness')
        if isinstance(technical, dict) and type(technical.get('complete')) is bool: result['technicalReadiness'] = {'complete': technical['complete']}
        result['stats'] = {k:value.get('stats', {}).get(k) for k in ('reorgs', 'mined', 'imported')}
        return result
    if method == 'pocol_getParams':
        keys = ('chainId', 'genesisHash', 'profileKind', 'nodeKind', 'nonceMode', 'netKey', 'protocolVersion', 'compatibilitySha256', 'activeVersion', 'forkSchedule', 'effectiveNonceMode', 'nextBlockNonceMode', 'consensusCompatibilitySha256', 'networkName', 'networkEnvironment') + IDENTITY_FIELDS
        result = {k:value.get(k) for k in keys}
        # FN-5: a scheduled cap raise (with its fork-3 height) beside forkSchedule; absent without one, as before.
        if 'capRaise' in value: result['capRaise'] = value['capRaise']
        return result
    return value

class ChainMoved(RuntimeError):
    """The block a membership answer was read at is no longer the canonical block at its height."""

def _word_args(signature, *args):
    return '0x' + (keccak256(signature.encode())[:4] + b''.join(a.to_bytes(32, 'big') for a in args)).hex()

def label(table, value, what):
    if value not in table: raise RuntimeError('Unknown ' + what)
    return table[value]

def member_w0(w0):
    """The public fields of record word w0, every status and bondState labelled."""
    status, bond_state = w0 & 255, (w0 >> 16) & 255
    return {'status': status, 'statusLabel': label(STATUS_LABELS, status, 'record status'), 'tomb': bool((w0 >> 8) & 255),
            'bondState': bond_state, 'bondStateLabel': label(BOND_STATE_LABELS, bond_state, 'bond state'),
            'lastShare': (w0 >> 88) & U64, 'registeredAt': (w0 >> 152) & U64}

def member_counts(words):
    """The counts of ActList record words w0 (every one ACTIVE, as the scan checks): `active` every member, `live` the
    non-tomb ones, `eligible` the live HELD (1) or ACCRUING (4) ones (the rule pocol.net's summary has counted since
    v3, as pocold's wallet status does), `tomb`, and `bondStates` the members in each labelled bond state."""
    counts = {'active': 0, 'live': 0, 'eligible': 0, 'tomb': 0, 'bondStates': {name: 0 for name in BOND_STATE_LABELS.values()}}
    for w0 in words:
        record = member_w0(w0)
        counts['active'] += 1
        counts['bondStates'][record['bondStateLabel']] += 1
        if record['tomb']:
            counts['tomb'] += 1
        else:
            counts['live'] += 1
            counts['eligible'] += record['bondState'] in (1, 4)
    return counts

class DrawUndecided(Exception):
    """The candidate rule needs more member records than DRAW_RECORDS_MAX."""

def draw_candidate(target, t_words, quarter, scan, bond):
    """Whether `target` is a proposer candidate of the next block h = H + 1 drawn from state H, exactly as pocold
    decides it (chain.rs membership_one_pass, assignment.rs Membership::from_parent and DrawWeights::new on v3):
    A_h* is the live (non-tomb) ActList members; a member of A_h* is a candidate unless it is ACCRUING with a bond below
    B_reg/4 (`quarter`), and when every member of A_h* is such a probationer all of them are candidates.
    t_words: the target's (w0, bond). scan(): (the ActList at H as [(address, w0)], heldTotal), read only when the
    answer depends on other members; bond(address): the bond of another member, read on demand (DrawUndecided past its
    bound). heldTotal (MinerRegistry slot 4) is the sum of the held bonds, so below `quarter` every ACCRUING member is
    below it without reading the bonds."""
    t_w0, t_bond = t_words
    if t_w0 & 255 != 1 or (t_w0 >> 8) & 255:
        return False
    accruing = lambda w0: (w0 >> 16) & 255 == 4
    if not (accruing(t_w0) and t_bond < quarter):
        return True
    members, held = scan()
    if not any(a == target for a, _ in members): raise RuntimeError('Active record missing from the active list')
    members = [(a, w0) for a, w0 in members if not (w0 >> 8) & 255]
    # Any member of A_h* that is not a probationer ends the exception.
    if any(not accruing(w0) for _, w0 in members):
        return False
    if held < quarter:
        return True
    return not any((t_bond if a == target else bond(a)) >= quarter for a, _ in members)

def member_record(address, words, clocks, removal, b_reg):
    """pocol_getMember: recordWords' four words decoded (w0 fields, w1 reward address, w2 bond, w3 exit clocks),
    recordClocks (lastMaintHeight mod 2^32, lastReactHeight) and the removal verdict; proposerEligible is added by
    Gateway.membership (draw_candidate)."""
    w0, w1, w2, w3 = words
    maint_mod32, last_react = clocks
    # PoColSystemV3.recordWords masks w1 to 160 bits and recordClocks returns (x>>224, (x>>160)&LOW64): anything wider
    # is not the v3 registry this gateway decodes.
    if w1 > U160 or maint_mod32 > U32 or last_react > U64: raise RuntimeError('Malformed member record')
    record = member_w0(w0)
    record.update({
        'address': address, 'exists': w0 != 0, 'recPos': (w0 >> 24) & U32, 'actPos': (w0 >> 56) & U32,
        'rewardAddress': '0x' + w1.to_bytes(20, 'big').hex(), 'lastReactHeight': last_react,
        'lastMaintHeightMod32': maint_mod32, 'bondWei': str(w2), 'bondTargetWei': str(b_reg),
        'exitHeight': w3 & U64, 'dueHeight': (w3 >> 64) & U64, 'burnHeight': (w3 >> 128) & U64, 'graceStart': (w3 >> 192) & U64,
        'removal': removal, 'removalLabel': label(REMOVAL_LABELS, removal, 'removal verdict')})
    return record

class HolderMapInputs:
    """pocol_geoip.Geography's holders_index over a pocol_holders.HolderIndex: the registry, the blocks won and the
    miners' rewards of one published snapshot (HolderIndex.map_inputs, one read transaction), so one miner map answer
    never mixes block heights. inputs() gives the three together; registry(), winners() and miner_rewards() are each
    one of them.

    HolderIndex.registry() carries `tomb` as pocol_getMiners' boolean and graceStart null for a record that is not a
    live ActList member; Geography takes integers (graceStart only matters for a live ActList member, which always has
    one, so null is 0 here). The winners name the per-miner counts `perMiner`, Geography `miners`. A miner's mining
    rewards since the index start are the amounts paid for its flows plus its bond accruals as they stood at that
    snapshot, None while they are not exact. Before the first snapshot every answer is None (Geography.answer() then
    is None: the route's 503). The adapted value is cached under the snapshot's (height, blockHash), so a miner map
    answer does not parse the whole registry again until the index publishes another snapshot."""

    def __init__(self, index):
        self.index = index
        self.lock = threading.Lock()
        self.key = None
        self.value = (None, None, None)

    def inputs(self):
        unavailable = pocol_holders.Unavailable if pocol_holders is not None else RuntimeError
        with self.lock:
            key, cached = self.key, self.value
        try:
            read = self.index.map_inputs(key)
        except unavailable:
            return None, None, None
        if read is None:
            return cached
        registry, window, rewards = read['registry'], read['winners'], read['rewards']
        records = []
        for record in registry['records']:
            if type(record.get('tomb')) is not bool or not (record.get('graceStart') is None or type(record['graceStart']) is int):
                raise ValueError('A holders index registry record has another shape')
            records.append({**record, 'tomb': int(record['tomb']), 'graceStart': record['graceStart'] or 0})
        registry = {**registry, 'records': records}
        window = {'from': window['from'], 'to': window['to'], 'blocks': window['blocks'], 'miners': window['perMiner']}
        miners = None
        if rewards is not None:
            miners = {m: int(v['paidWei']) + int(v['bondAccruedWei']) for m, v in rewards['miners'].items()}
        value = (registry, window, miners)
        with self.lock:
            self.key, self.value = tuple(read['key']), value
        return value

    def registry(self):
        return self.inputs()[0]

    def winners(self, window):
        if window != pocol_geoip.BLOCKS_WINDOW:
            raise ValueError('The miner map reads the blocks of the last BLOCKS_WINDOW blocks only')
        return self.inputs()[1]

    def miner_rewards(self):
        return self.inputs()[2]


class Gateway:
    def __init__(self, upstream_port=8545, geography=None, transactions=None, *, fork_schedule=DEFAULT_FORK_SCHEDULE, network,
                 holders=None, miner_map=None):
        self.fork_schedule = validated_fork_schedule(fork_schedule)
        # The network only from the operator's validated configuration; there is no built-in one.
        self.network = validated_network(network)
        self.chain_id = self.network.chain_id
        self.port = upstream_port
        # `geography`: a schema-v1 network geography module (pocol_getNetworkGeography, /api/miner-locations.php);
        # none exists, so main() never sets one. `holders`: the holders index (pocol_holders.HolderIndex);
        # `miner_map`: the pocol-miners-geography-v3 answer and the operator reports (pocol_geoip.Geography).
        self.geography = geography
        self.transactions = transactions
        self.holders = holders
        self.miner_map = miner_map
        self.cache = collections.OrderedDict()
        self.cache_size = 0
        self.lock = threading.Lock()
        self.rpc_slots = threading.BoundedSemaphore(RPC_SLOTS)
        self.tx_slots = threading.BoundedSemaphore(TX_SLOTS)
        self.holder_slots = threading.BoundedSemaphore(HOLDER_SLOTS)
        self.reward_slot = threading.Lock()
        self.reward_failed_at = -float('inf')
        self.tokens, self.token_time = GLOBAL_BURST, time.monotonic()
        self.clients = collections.OrderedDict()
        self.member_cache = collections.OrderedDict()
        self.draw_cache = collections.OrderedDict()
    def charge(self, cost, client=None, reserve=0.0):
        """Take `cost` tokens from the node's bucket (not below `reserve`) and from `client`'s bucket (when given);
        False, and nothing taken, when either has too few."""
        with self.lock:
            now = time.monotonic()
            self.tokens = min(GLOBAL_BURST, self.tokens + (now-self.token_time)*GLOBAL_RATE)
            self.token_time = now
            own = None
            if client is not None:
                own, seen = self.clients.pop(client, (CLIENT_BURST, now))
                own = min(CLIENT_BURST, own + max(0.0, now - seen) * CLIENT_RATE)
                self.clients[client] = (own, now)
                while len(self.clients) > CLIENTS_MAX: self.clients.popitem(last=False)
                if own < cost: return False
            if self.tokens - cost < reserve: return False
            self.tokens -= cost
            if client is not None: self.clients[client] = (own - cost, now)
            return True
    def _post(self, payload, deadline, max_bytes):
        timeout = 5
        if deadline is not None:
            timeout = min(timeout, deadline - time.monotonic())
            if timeout <= 0: raise RuntimeError('Explorer read time limit reached')
        conn = http.client.HTTPConnection('127.0.0.1', self.port, timeout=timeout)
        try:
            body = json.dumps(payload, separators=(',', ':')).encode()
            conn.request('POST', '/', body=body, headers={'Content-Type':'application/json','Connection':'close'})
            reply = conn.getresponse()
            if reply.status != 200: raise RuntimeError('Node temporarily unavailable')
            raw = reply.read(max_bytes + 1)
            if len(raw) > max_bytes: raise RuntimeError('Node response exceeds explorer limit')
            return json.loads(raw)
        finally: conn.close()
    def query(self, method, params, deadline=None, max_bytes=MAX_RESPONSE):
        """One node read. With `deadline` (a time.monotonic() value) the read is refused once it has passed and its
        socket timeout is at most the time left, so a caller's total limit holds for every read it makes. `max_bytes`
        bounds the answer (MAX_RESPONSE; the holders index's own reads INDEX_RESPONSE_MAX)."""
        result = self._post({'jsonrpc':'2.0','id':1,'method':method,'params':params}, deadline, max_bytes)
        if not isinstance(result, dict) or result.get('id') != 1: raise RuntimeError('Invalid node response')
        return result
    def index_query(self, method, params, deadline=None):
        """query() for the holders index (pocol_holders.HolderIndex's `query` and its reward reads): answers up to
        INDEX_RESPONSE_MAX, so a full registry (pocol_getMiners at REG_RECORDS_MAX) is read whole."""
        return self.query(method, params, deadline=deadline, max_bytes=INDEX_RESPONSE_MAX)
    def index_batch(self, calls):
        """One pocold batch (one connection) of at most INDEX_BATCH_MAX (method, params): their envelopes in order
        (pocol_holders.HolderIndex's `batch`). A whole-batch error object or an answer that is not exactly one
        envelope per id is refused."""
        if not 1 <= len(calls) <= INDEX_BATCH_MAX: raise ValueError('A node batch has 1 to 20 reads')
        payload = [{'jsonrpc':'2.0','id':i + 1,'method':m,'params':p} for i, (m, p) in enumerate(calls)]
        result = self._post(payload, None, INDEX_RESPONSE_MAX)
        if not isinstance(result, list) or len(result) != len(calls): raise RuntimeError('Invalid node batch response')
        by_id = {}
        for item in result:
            ident = item.get('id') if isinstance(item, dict) else None
            if type(ident) is not int or not 1 <= ident <= len(calls) or ident in by_id:
                raise RuntimeError('Invalid node batch response')
            by_id[ident] = item
        return [by_id[i + 1] for i in range(len(calls))]
    def read(self, method, params, deadline):
        """query(), with the caller's deadline when it has one (a call without one reads exactly as /rpc always has)."""
        return self.query(method, params) if deadline is None else self.query(method, params, deadline=deadline)
    def observer_status(self):
        """The raw pocol_status of this host's node (its peers' addresses included), for the miner map's observer
        source only (pocol_geoip.Geography reads it at most once per OBSERVE_SECONDS and keeps only keyed ids and
        countries). One read bounded to 3 s."""
        answer = self.query('pocol_status', [], deadline=time.monotonic() + 3)
        if 'error' in answer or not isinstance(answer.get('result'), dict): raise RuntimeError('Node status unavailable')
        return answer['result']
    def reports_enabled(self):
        """Whether POST /api/geo-report.php takes reports: the miner map is installed with the geo-reporters
        credential."""
        return self.miner_map is not None and self.miner_map.reports_enabled
    def geo_report(self, headers, body, source):
        """The status of one operator node report (pocol_geoip.verify_report through Geography.report): 204 accepted,
        or 400, 401, 409, 413, 415, 503. `source` is the sender's address (client_address) or None; Geography looks it
        up and keeps only its keyed id and country, in memory."""
        if not self.reports_enabled(): return 503
        return self.miner_map.report(headers, body, None if source is None else str(source))
    def holder_read(self, method, params):
        """The result of one HOLDER_METHODS read (holder_options parsed and checked its params)."""
        if method == 'pocol_getMinerGeography':
            if self.miner_map is None: raise RuntimeError('The miner map is not installed')
            value = self.miner_map.answer()
            if value is None: raise RuntimeError('The holders index has no registry snapshot yet')
            return value
        if self.holders is None: raise RuntimeError('Holders index is not installed')
        if method == 'pocol_getHolders':
            if len(params) != 1 or not valid_holder_options(params[0]): raise ValueError('Invalid holder options')
            return self.holders.page(params[0])
        return self.holders.stats()
    def verify_network(self):
        params = self.query('pocol_getParams', []).get('result', {})
        genesis = params.get('genesisHash')
        if params.get('chainId') != self.network.chain_id or not isinstance(genesis, str) or genesis.lower() != self.network.genesis:
            raise RuntimeError('The local RPC does not belong to the configured PoCol network')
    def membership(self, method, params, deadline=None):
        """pocol_getMembers / pocol_getMember at the head block, every read at that one height, cached per head (block
        hash) and refused with ChainMoved when the block at that height changed while it was read. Every read keeps
        to `deadline` (Gateway.query)."""
        scans = method in ('pocol_getMember', 'pocol_getMemberCounts')
        remaining = MEMBER_READS_MAX + (DRAW_READS_MAX if scans else 0)
        def read(read_method, read_params):
            nonlocal remaining
            if remaining <= 0: raise RuntimeError('Membership read budget exceeded')
            remaining -= 1
            answer = self.read(read_method, read_params, deadline)
            if not isinstance(answer, dict) or 'result' not in answer or 'error' in answer: raise RuntimeError('Node read failed')
            return answer['result']
        def block(at):
            value = read('eth_getBlockByNumber', [at, False])
            if (not isinstance(value, dict) or not matches(r'0x[0-9a-fA-F]{64}', value.get('hash'))
                    or not matches(r'0x(?:0|[1-9a-fA-F][0-9a-fA-F]{0,15})', value.get('number'))):
                raise RuntimeError('Malformed block')
            return int(value['number'], 16), value['hash'].lower()
        height, head = block('latest')
        key = (head, method, json.dumps(params, separators=(',', ':')))
        with self.lock:
            if key in self.member_cache:
                self.member_cache.move_to_end(key); return json.loads(self.member_cache[key])
        def call(to, data, gas, words=None):
            raw = hex_bytes(read('eth_call', [{'to': to, 'data': data, 'gas': hex(gas)}, hex(height)]), None if words is None else 32 * words)
            return raw if words is None else [int.from_bytes(raw[i:i+32], 'big') for i in range(0, len(raw), 32)]
        if method == 'pocol_getMembers':
            start, count = params
            active = call(REGISTRY, _word_args('lengths()'), CALL_GAS, 4)[1]
            if active > MAX_MEMBERS_V3: raise RuntimeError('Unsupported active membership size')
            expected = max(0, min(count, active - start))
            members = []
            if expected:
                ids, words = _abi_two_arrays(call(REGISTRY, _word_args('activeSlice(uint256,uint256)', start, count), ACTIVE_SLICE_GAS), expected)
                for ident, w0 in zip(ids, words):
                    record = member_w0(w0)
                    if not 0 < ident <= U160 or record['status'] != 1: raise RuntimeError('Invalid active record')
                    members.append({'id': '0x' + ident.to_bytes(20, 'big').hex(), **record})
            result = {'height': height, 'blockHash': head, 'active': active, 'start': start, 'count': len(members), 'members': members}
        elif method == 'pocol_getMemberCounts':
            draw = self.draw_state(head, height, call)
            members, _ = draw['scan']()
            result = {'height': height, 'blockHash': head, **member_counts(w0 for _, w0 in members)}
        else:
            member = params[0].lower()
            words = call(REGISTRY, _word_args('recordWords(address)', int(member, 16)), CALL_GAS, 4)
            clocks = call(REGISTRY, _word_args('recordClocks(address)', int(member, 16)), CALL_GAS, 2)
            removal = call(REGISTRY, _word_args('removalStatus(address)', int(member, 16)), CALL_GAS, 1)[0]
            b_reg = call(CAPS, _word_args('get(uint256)', CP_B_REG), CALL_GAS, 1)[0]
            result = {'height': height, 'blockHash': head, **member_record(member, words, clocks, removal, b_reg)}
            draw = self.draw_state(head, height, call)
            try:
                result['proposerEligible'] = draw_candidate(member, (words[0], words[2]), b_reg // 4, draw['scan'], draw['bond'])
            except DrawUndecided:
                result['proposerEligible'] = None
        if block(hex(height))[1] != head: raise ChainMoved('Chain changed while membership was read')
        if scans:
            with self.lock:
                self.draw_cache[head] = draw['cached']
                while len(self.draw_cache) > DRAW_CACHE_MAX: self.draw_cache.popitem(last=False)
        encoded = json.dumps(result, separators=(',', ':'))
        with self.lock:
            self.member_cache[key] = encoded
            while len(self.member_cache) > MEMBER_CACHE_MAX: self.member_cache.popitem(last=False)
        return result
    def draw_state(self, head, height, call):
        """The inputs of draw_candidate at state `height` (block `head`), each read once and only when needed: the
        ActList with heldTotal (lengths and activeSlice pages) and other members' bonds. Values from a previous request
        at the same head are reused; `cached` is stored only after the caller's final block check."""
        with self.lock:
            cached = dict(self.draw_cache.get(head, {}))
        cached['bonds'] = dict(cached.get('bonds', {}))
        record_reads = 0
        def scan():
            if 'members' not in cached:
                lengths = call(REGISTRY, _word_args('lengths()'), CALL_GAS, 4)
                active, held = lengths[1], lengths[3]
                if active > MAX_MEMBERS_V3: raise RuntimeError('Unsupported active membership size')
                members, seen = [], set()
                for start in range(0, active, ACTIVE_PAGE):
                    count = min(ACTIVE_PAGE, active - start)
                    ids, w0s = _abi_two_arrays(call(REGISTRY, _word_args('activeSlice(uint256,uint256)', start, ACTIVE_PAGE), ACTIVE_SLICE_GAS), count)
                    for ident, w0 in zip(ids, w0s):
                        address = '0x' + ident.to_bytes(20, 'big').hex()
                        if not 0 < ident <= U160 or address in seen: raise RuntimeError('Invalid active record')
                        member_w0(w0)
                        if w0 & 255 != 1: raise RuntimeError('Invalid active record')
                        seen.add(address); members.append((address, w0))
                cached['members'] = (members, held)
            return cached['members']
        def bond(address):
            nonlocal record_reads
            if address not in cached['bonds']:
                if record_reads >= DRAW_RECORDS_MAX: raise DrawUndecided()
                record_reads += 1
                cached['bonds'][address] = call(REGISTRY, _word_args('recordWords(address)', int(address, 16)), CALL_GAS, 4)[2]
            return cached['bonds'][address]
        return {'scan': scan, 'bond': bond, 'cached': cached}
    def call(self, request, deadline=None):
        """One allowed read, answered from the cache or the node. `deadline` bounds every node read it makes (the
        explorer's /api reads pass theirs; /rpc keeps the per-read timeouts)."""
        method, params = request['method'], request['params']
        key = json.dumps([method, params], separators=(',', ':'))
        now = time.monotonic()
        with self.lock:
            # Membership answers are cached per head block instead (Gateway.membership).
            item = None if method in MEMBERS else self.cache.get(key)
            if item and item[0] > now:
                self.cache.move_to_end(key)
                answer = json.loads(item[1]); answer['id'] = request['id']; return answer
        slots = (self.tx_slots if method == 'pocol_getTransactions' else self.holder_slots if method in HOLDER_METHODS
                 else self.rpc_slots)
        if not slots.acquire(blocking=False):
            return {'jsonrpc':'2.0','id':request['id'],'error':{'code':-32021,'message':'Explorer busy; retry shortly'}}
        reward_locked = False
        try:
            if method == 'pocol_getBlockReward':
                if time.monotonic() - self.reward_failed_at < 3:
                    raise RuntimeError('Reward summary temporarily unavailable')
                reward_locked = self.reward_slot.acquire(blocking=False)
                if not reward_locked:
                    return {'jsonrpc':'2.0','id':request['id'],'error':{'code':-32021,'message':'Reward snapshot is being prepared; retry shortly'}}
                reward_deadline, remaining = time.monotonic() + MAX_SECONDS_V3, MAX_CALLS_V3
                # eth_getTransactionReceipt: the block's tips (V3-20).
                reads = {'pocol_status', 'pocol_getParams', 'eth_getBlockByNumber', 'eth_getBlockByHash', 'pocol_getBlockRlp', 'eth_call',
                         'eth_getCode', 'eth_getBalance', 'eth_getTransactionCount', 'eth_getTransactionReceipt'}
                def bounded_reward_query(read_method, read_params):
                    nonlocal remaining
                    if remaining <= 0 or time.monotonic() >= reward_deadline:
                        raise RuntimeError('Reward read budget exceeded')
                    if read_method not in reads:
                        raise RuntimeError('Unsupported reward read')
                    remaining -= 1
                    return self.query(read_method, read_params)
                try:
                    value = reward_snapshot(bounded_reward_query, fork_schedule=self.fork_schedule, network=self.network)
                except Exception as error:
                    self.reward_failed_at = time.monotonic()
                    if isinstance(error, (OSError, ValueError, RuntimeError, KeyError, sqlite3.Error, http.client.HTTPException)):
                        raise
                    # Any other failure (a malformed node answer of an unexpected type) is still a structured error.
                    raise RuntimeError('Reward summary failed') from error
                answer = {'jsonrpc':'2.0','id':request['id'],'result':value}
            elif method == 'pocol_getTransactions':
                if self.transactions is None: raise RuntimeError('Transaction index is not installed')
                answer = {'jsonrpc':'2.0','id':request['id'],'result':self.transactions.page(params[0])}
            elif method in HOLDER_METHODS:
                answer = {'jsonrpc':'2.0','id':request['id'],'result':self.holder_read(method, params)}
            elif method in MEMBERS:
                answer = {'jsonrpc':'2.0','id':request['id'],'result':self.membership(method, params, deadline)}
            elif method == 'pocol_getNetworkGeography':
                if self.geography is None: raise RuntimeError('No geography module is installed')
                raw_status = self.read('pocol_status', [], deadline).get('result')
                answer = {'jsonrpc':'2.0','id':request['id'],'result':self.geography.snapshot(raw_status)}
            else:
                answer = self.read(method, params, deadline)
            if 'result' in answer: answer['result'] = sanitize(method, answer['result'])
            answer['id'] = request['id']
            if 'error' not in answer and method not in MEMBERS:
                encoded = json.dumps(answer, separators=(',', ':')).encode()
                with self.lock:
                    previous = self.cache.pop(key, None)
                    if previous: self.cache_size -= len(previous[1])
                    self.cache[key] = (time.monotonic()+3, encoded)
                    self.cache_size += len(encoded)
                    while len(self.cache)>256 or self.cache_size>16*1024*1024:
                        _, removed = self.cache.popitem(last=False); self.cache_size -= len(removed[1])
            return answer
        except ChainMoved:
            return {'jsonrpc':'2.0','id':request['id'],'error':{'code':-32022,'message':'Chain changed. Retry the membership read.'}}
        except SnapshotChanged:
            return {'jsonrpc':'2.0','id':request['id'],'error':{'code':-32022,'message':'Chain changed. Refresh transactions.'}}
        except HolderSnapshotChanged:
            return {'jsonrpc':'2.0','id':request['id'],'error':{'code':-32022,'message':'The holder snapshot changed. Refresh holders.'}}
        except (OSError, ValueError, RuntimeError, KeyError, sqlite3.Error, http.client.HTTPException):
            return {'jsonrpc':'2.0','id':request['id'],'error':{'code':-32000,'message':'Node data temporarily unavailable'}}
        finally:
            if reward_locked: self.reward_slot.release()
            slots.release()

def holder_index(gateway, path):
    """The holders index of `gateway` (main(), POCOL_HOLDERS_DB): its reads loopback through Gateway.index_query
    (answers up to INDEX_RESPONSE_MAX, a full registry) and Gateway.index_batch (pocold batches of BATCH_MAX), the
    gateway's network and fork schedule."""
    if HolderIndex is None: raise RuntimeError('Holders index module is missing')
    return HolderIndex(path, gateway.index_query, gateway.network, batch=gateway.index_batch,
                       fork_schedule=gateway.fork_schedule)

class Handler(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'
    server_version = 'PoColExplorer/1.0'
    sys_version = ''
    def setup(self):
        super().setup(); self.connection.settimeout(6)
    def log_message(self, *_args): pass
    def reply(self, status, value, head=False):
        body = json.dumps(value, separators=(',', ':')).encode()
        if len(body) > MAX_RESPONSE:
            status, body = 413, b'{"error":"Explorer response limit exceeded"}'
        self.send_response(status)
        self.send_header('Content-Type','application/json')
        self.send_header('Content-Length',str(len(body)))
        self.send_header('Cache-Control','no-store')
        self.send_header('X-Content-Type-Options','nosniff')
        self.send_header('Connection','close')
        self.end_headers()
        self.close_connection = True
        if head: return
        try: self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError, socket.timeout): pass
    def dispatch(self, method):
        """The explorer snapshot's /api paths (explorer_api: every method, so a wrong one gets the PHP relays' 405 and
        Allow; another /api path is its 404), GET /health and POST /rpc; anything else is 404."""
        path = urlsplit(self.path).path
        if path.startswith('/api/'):
            self.explorer(method)
        elif method == 'GET' and self.path == '/health':
            self.reply(200, {'service':'pocol-explorer-gateway','readOnly':True,'chainId':self.server.gateway.chain_id,'note':'Service health only; the explorer checks upstream identity and freshness.'})
        elif method == 'POST' and self.path == '/rpc':
            self.rpc()
        else:
            self.reply(404, {'error':'Not found'}, head=method == 'HEAD')
    def do_GET(self): self.dispatch('GET')
    def do_HEAD(self): self.dispatch('HEAD')
    def do_POST(self): self.dispatch('POST')
    def do_PUT(self): self.dispatch('PUT')
    def do_DELETE(self): self.dispatch('DELETE')
    def do_PATCH(self): self.dispatch('PATCH')
    def do_OPTIONS(self): self.dispatch('OPTIONS')
    def __getattr__(self, name):
        # Any other method token (BaseHTTPRequestHandler would answer 501): 405 on an /api path, 404 elsewhere.
        if re.fullmatch(r'do_[A-Z]{1,16}', name): return lambda: self.dispatch(name[3:])
        raise AttributeError(name)
    def client(self):
        return client_key(self.client_address[0], self.headers)
    def explorer(self, method):
        # The sender's own address goes only to an operator node report (its country lookup), in memory.
        response = self.server.explorer.handle(method, self.path, self.headers, self.rfile, client=self.client(),
                                               source=client_address(self.client_address[0], self.headers))
        self.send_response(response.status)
        for name, value in response.headers: self.send_header(name, value)
        body = b'' if method == 'HEAD' or response.body is None else response.body
        # A 204 (an accepted report) has no body and no Content-Length (RFC 9110 8.6).
        if method != 'HEAD' and response.status != 204: self.send_header('Content-Length', str(len(body)))
        self.send_header('Connection', 'close')
        self.end_headers()
        self.close_connection = True
        try: self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError, socket.timeout): pass
    def rpc(self):
        if self.headers.get('Transfer-Encoding') or len(self.headers.get_all('Content-Length', [])) != 1:
            self.reply(400, {'error':'A single Content-Length is required'}); return
        try: size = int(self.headers.get('Content-Length', '0'))
        except ValueError: size = 0
        if not 0 < size <= MAX_REQUEST: self.reply(413, {'error':'Request size limit'}); return
        if self.headers.get('Content-Type','').split(';')[0].strip().lower() != 'application/json':
            self.reply(415, {'error':'Use application/json'}); return
        try:
            raw = self.rfile.read(size)
            if len(raw) != size: raise ValueError()
            value = json.loads(raw)
            if not valid_payload(value): raise ValueError()
        # RecursionError: a deeply nested body (within 16 KiB) is a bad request, not a dropped connection.
        except (ValueError, OSError, RecursionError): self.reply(400, {'error':'Unsupported explorer read'}); return
        items = value if isinstance(value, list) else [value]
        if not self.server.gateway.charge(sum(COSTS.get(item['method'], 1) for item in items), self.client(), API_RESERVE):
            self.reply(429, {'error':'Explorer request budget exceeded; retry shortly'}); return
        answers, size = [], 2
        for item in items:
            answer = self.server.gateway.call(item)
            size += len(json.dumps(answer)) + 1
            if size > MAX_RESPONSE: self.reply(413, {'error':'Explorer response limit exceeded'}); return
            answers.append(answer)
        self.reply(200, answers if isinstance(value, list) else answers[0])

# The answer to a connection beyond the 16 request slots: the explorer relays' JSON busy answer (lib.php answered it
# before a request reached the gateway; behind Caddy every request is one connection here), never a dropped connection
# that Caddy turns into an empty 502.
BUSY_BODY = json.dumps({'error': explorer_api.BUSY}, separators=(',', ':')).encode()
BUSY_REPLY = (b'HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json; charset=utf-8\r\nCache-Control: no-store\r\n'
              b'X-Content-Type-Options: nosniff\r\nRetry-After: 3\r\nConnection: close\r\nContent-Length: '
              + str(len(BUSY_BODY)).encode() + b'\r\n\r\n' + BUSY_BODY)
BUSY_SLOTS, BUSY_SECONDS = 8, 1.0

class Server(ThreadingHTTPServer):
    daemon_threads = True
    request_queue_size = 16
    def __init__(self, address, gateway, site_origin=explorer_api.SITE_ORIGIN):
        self.gateway = gateway
        # The explorer's /api reads: the Origin a browser request may carry (the explorer site), the gateway's call
        # costs and the transaction index's option check.
        self.explorer = explorer_api.Relay(gateway, site_origin, cost=lambda call: COSTS.get(call['method'], 1),
                                           transaction_options_valid=lambda options: valid_options(options),
                                           holder_options_valid=lambda options: valid_holder_options(options))
        self.slots = threading.BoundedSemaphore(16)
        self.busy_slots = threading.BoundedSemaphore(BUSY_SLOTS)
        super().__init__(address, Handler)
    def process_request(self, request, client_address):
        if not self.slots.acquire(blocking=False):
            # A few busy answers at a time on their own threads (the accept loop never waits on a client); beyond
            # those the connection is closed as before.
            if not self.busy_slots.acquire(blocking=False): self.shutdown_request(request); return
            try: threading.Thread(target=self.answer_busy, args=(request,), daemon=True).start()
            except BaseException: self.busy_slots.release(); self.shutdown_request(request); raise
            return
        try: super().process_request(request, client_address)
        except BaseException: self.slots.release(); raise
    def answer_busy(self, request):
        """BUSY_REPLY, after reading the request (its head and a body of up to MAX_REQUEST bytes, for at most
        BUSY_SECONDS) so that closing does not reset the connection before the client has read the answer."""
        try:
            deadline, seen, need = time.monotonic() + BUSY_SECONDS, b'', None
            while need is None or len(seen) < need:
                left = deadline - time.monotonic()
                if left <= 0 or len(seen) > MAX_REQUEST + 65536: break
                request.settimeout(left)
                chunk = request.recv(65536)
                if not chunk: break
                seen += chunk
                if need is None and b'\r\n\r\n' in seen:
                    head, _, _ = seen.partition(b'\r\n\r\n')
                    found = re.search(rb'(?im)^content-length:[ \t]*([0-9]{1,12})[ \t]*\r?$', head)
                    need = len(head) + 4 + min(int(found.group(1)) if found else 0, MAX_REQUEST)
            request.settimeout(BUSY_SECONDS)
            request.sendall(BUSY_REPLY)
        except OSError: pass
        finally:
            self.shutdown_request(request); self.busy_slots.release()
    def process_request_thread(self, request, client_address):
        try: super().process_request_thread(request, client_address)
        finally: self.slots.release()

if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bind', default='127.0.0.1')
    parser.add_argument('--port', type=int, default=8088)
    parser.add_argument('--rpc-port', type=int, default=8545)
    parser.add_argument('--fork-schedule', metavar='FILE', help='Trusted JSON fork schedule; default [[1,0]] (the v3 profiles name no fork). '
                        'Fork 2 is a no-op, fork 3 the cap raise: [[1,0],[2,h2],[3,raise_height]]')
    parser.add_argument('--v3-network', metavar='FILE', required=True,
                        help='Required trusted JSON {"chainId":N,"genesisHash":"0x..","specVersion":2,"v3":true[,"source":"https://.."]}: the network served')
    parser.add_argument('--site-origin', default=explorer_api.SITE_ORIGIN,
                        help='The only Origin a browser request to /api/rpc.php may carry (default %(default)s; '
                        'http:// only on loopback, for a test copy)')
    args = parser.parse_args()
    if not explorer_api.valid_origin(args.site_origin):
        parser.error('--site-origin: https://HOST[:PORT], or http://127.0.0.1[:PORT] for a test copy')
    try:
        fork_schedule = load_fork_schedule(args.fork_schedule)
        network = load_v3_network(args.v3_network)
    except (OSError, ValueError, RuntimeError) as error:
        parser.error(str(error))
    gateway = Gateway(args.rpc_port, fork_schedule=fork_schedule, network=network)
    gateway.verify_network()
    if os.environ.get('POCOL_TX_DB'):
        # The transaction index (pocol_transactions.py): a follower thread on this host's node, its SQLite file at
        # POCOL_TX_DB (bound by POCOL_TX_MAX_ROWS, default pocol_transactions.DEFAULT_MAX_ROWS) and the configured network.
        if TransactionIndex is None: raise RuntimeError('Transaction index module is missing')
        import pocol_transactions
        rows = os.environ.get('POCOL_TX_MAX_ROWS', str(pocol_transactions.DEFAULT_MAX_ROWS))
        if not re.fullmatch(r'[1-9][0-9]{0,9}', rows): parser.error('POCOL_TX_MAX_ROWS: a positive integer')
        gateway.transactions = TransactionIndex(os.environ['POCOL_TX_DB'], gateway.query, gateway.network, max_rows=int(rows))
        gateway.transactions.start()
    if os.environ.get('POCOL_HOLDERS_DB'):
        # The holders index (pocol_holders.py): a follower thread on this host's node, its SQLite file at
        # POCOL_HOLDERS_DB, the configured network and fork schedule.
        if HolderIndex is None: raise RuntimeError('Holders index module is missing')
        gateway.holders = holder_index(gateway, os.environ['POCOL_HOLDERS_DB'])
        gateway.holders.start()
    if pocol_geoip is not None:
        # The miner map (MINERS-MAP-HOLDERS.md §4): the GeoIP database when its file is installed, operator node
        # reports when the geo-reporters credential is ($CREDENTIALS_DIRECTORY/geo-reporters, the unit's
        # LoadCredential). A damaged database or credential is named on stderr and left out (nothing located, or the
        # report route's 503); no secret or address is printed.
        try:
            database = pocol_geoip.load_database(os.environ.get('POCOL_GEOIP_DB') or GEOIP_DB)
        except (OSError, ValueError) as error:
            print(f'GeoIP database not used: {error}', file=sys.stderr, flush=True); database = None
        try:
            credentials = pocol_geoip.load_credentials()
        except (OSError, ValueError) as error:
            print(f'Operator node reports disabled: {error}', file=sys.stderr, flush=True); credentials = None
        gateway.miner_map = pocol_geoip.Geography(database, None, gateway.network,
                                                  HolderMapInputs(gateway.holders) if gateway.holders is not None else None,
                                                  gateway.observer_status, credentials=credentials)
        # One answer per aligned 30-minute epoch (Stage 4 Revision 5 §5.2): computed near each epoch's start even
        # without a request, so a country's count can be confirmed by two consecutive epochs.
        gateway.miner_map.start()
    server = Server((args.bind, args.port), gateway, args.site_origin)
    print('PoCol explorer read-only gateway ready', flush=True)
    server.serve_forever(poll_interval=0.5)
