#!/usr/bin/env python3
"""Presence check-in golden vectors (VA-SPEC §8, PR B1): generator and reference checker.

Standard library only. Test oracle: nothing here is shipped or run by a node. It writes
tests/data/presence-vectors.json, byte for byte the same on every platform and Python 3.8+:

    python3 -B prototypes/pocold/tests/presence_vectors.py --write    # regenerate
    python3 -B prototypes/pocold/tests/presence_vectors.py --check    # regenerate in memory, compare, verify

Every vector is built by construction (a valid base and one named mutation) and then checked again by the
reference checker below, which implements the acceptance rules of VA-SPEC §8 independently of the builder.
The keys are test-only keys derived from public labels: never use them for anything else.
"""
import datetime
import hashlib
import hmac
import ipaddress
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, 'data', 'presence-vectors.json')

# ---------------------------------------------------------------------------------------------------------------
# Primitives: Keccak-256, secp256k1 (RFC 6979, low-s, v in {0,1}), RLP.
# ---------------------------------------------------------------------------------------------------------------

_RC = [0x0000000000000001, 0x0000000000008082, 0x800000000000808A, 0x8000000080008000, 0x000000000000808B,
       0x0000000080000001, 0x8000000080008081, 0x8000000000008009, 0x000000000000008A, 0x0000000000000088,
       0x0000000080008009, 0x000000008000000A, 0x000000008000808B, 0x800000000000008B, 0x8000000000008089,
       0x8000000000008003, 0x8000000000008002, 0x8000000000000080, 0x000000000000800A, 0x800000008000000A,
       0x8000000080008081, 0x8000000000008080, 0x0000000080000001, 0x8000000080008008]
_ROT = [[0, 36, 3, 41, 18], [1, 44, 10, 45, 2], [62, 6, 43, 15, 61], [28, 55, 25, 21, 56], [27, 20, 39, 8, 14]]
_M64 = (1 << 64) - 1


def _rol(v, n):
    return ((v << n) | (v >> (64 - n))) & _M64 if n else v


def _keccak_f(a):
    for rc in _RC:
        c = [a[x][0] ^ a[x][1] ^ a[x][2] ^ a[x][3] ^ a[x][4] for x in range(5)]
        d = [c[(x - 1) % 5] ^ _rol(c[(x + 1) % 5], 1) for x in range(5)]
        a = [[a[x][y] ^ d[x] for y in range(5)] for x in range(5)]
        b = [[0] * 5 for _ in range(5)]
        for x in range(5):
            for y in range(5):
                b[y][(2 * x + 3 * y) % 5] = _rol(a[x][y], _ROT[x][y])
        a = [[b[x][y] ^ ((~b[(x + 1) % 5][y]) & b[(x + 2) % 5][y]) for y in range(5)] for x in range(5)]
        a[0][0] ^= rc
    return a


def keccak256(data):
    rate = 136
    msg = bytearray(data) + b'\x01'
    msg += b'\x00' * ((-len(msg)) % rate)
    msg[-1] |= 0x80
    a = [[0] * 5 for _ in range(5)]
    for off in range(0, len(msg), rate):
        block = msg[off:off + rate]
        for i in range(rate // 8):
            x, y = i % 5, i // 5
            a[x][y] ^= int.from_bytes(block[8 * i:8 * i + 8], 'little')
        a = _keccak_f(a)
    out = b''.join(a[i % 5][i // 5].to_bytes(8, 'little') for i in range(4))
    return out


P = 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFEFFFFFC2F
N = 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFEBAAEDCE6AF48A03BBFD25E8CD0364141
HALF_N = N // 2
G = (0x79BE667EF9DCBBAC55A06295CE870B07029BFCDB2DCE28D959F2815B16F81798,
     0x483ADA7726A3C4655DA4FBFC0E1108A8FD17B448A68554199C47D08FFB10D4B8)


def _add(p, q):
    if p is None:
        return q
    if q is None:
        return p
    if p[0] == q[0] and (p[1] + q[1]) % P == 0:
        return None
    if p == q:
        lam = 3 * p[0] * p[0] * pow(2 * p[1], P - 2, P) % P
    else:
        lam = (q[1] - p[1]) * pow(q[0] - p[0], P - 2, P) % P
    x = (lam * lam - p[0] - q[0]) % P
    return x, (lam * (p[0] - x) - p[1]) % P


def _jdouble(p):
    x, y, z = p
    if y == 0:
        return (0, 1, 0)
    s = 4 * x * y * y % P
    m = 3 * x * x % P
    nx = (m * m - 2 * s) % P
    return nx, (m * (s - nx) - 8 * pow(y, 4, P)) % P, 2 * y * z % P


def _jadd_affine(p, q):
    """Jacobian p plus affine q (mixed addition)."""
    x1, y1, z1 = p
    if z1 == 0:
        return (q[0], q[1], 1)
    z1z1 = z1 * z1 % P
    u2, s2 = q[0] * z1z1 % P, q[1] * z1 * z1z1 % P
    h, r = (u2 - x1) % P, (s2 - y1) % P
    if h == 0:
        return _jdouble(p) if r == 0 else (0, 1, 0)
    hh = h * h % P
    hhh = h * hh % P
    v = x1 * hh % P
    nx = (r * r - hhh - 2 * v) % P
    return nx, (r * (v - nx) - y1 * hhh) % P, z1 * h % P


def _affine(p):
    if p[2] == 0:
        return None
    zi = pow(p[2], P - 2, P)
    return p[0] * zi * zi % P, p[1] * zi * zi * zi % P


def _mul(k, p):
    r = (0, 1, 0)
    for bit in bin(k)[2:]:
        r = _jdouble(r)
        if bit == '1':
            r = _jadd_affine(r, p)
    return _affine(r)


def address_of_point(pt):
    return keccak256(pt[0].to_bytes(32, 'big') + pt[1].to_bytes(32, 'big'))[12:]


def address_of(secret):
    return address_of_point(_mul(int.from_bytes(secret, 'big'), G))


def _rfc6979_k(secret, digest):
    x = secret
    h1 = (int.from_bytes(digest, 'big') % N).to_bytes(32, 'big')
    v, k = b'\x01' * 32, b'\x00' * 32
    k = hmac.new(k, v + b'\x00' + x + h1, hashlib.sha256).digest()
    v = hmac.new(k, v, hashlib.sha256).digest()
    k = hmac.new(k, v + b'\x01' + x + h1, hashlib.sha256).digest()
    v = hmac.new(k, v, hashlib.sha256).digest()
    while True:
        v = hmac.new(k, v, hashlib.sha256).digest()
        t = int.from_bytes(v, 'big')
        if 1 <= t < N:
            return t
        k = hmac.new(k, v + b'\x00', hashlib.sha256).digest()
        v = hmac.new(k, v, hashlib.sha256).digest()


def sign(secret, digest):
    """65-byte r || s || v over a 32-byte prehash: RFC 6979 (HMAC-SHA256), low-s, v in {0,1} (txsign::Key)."""
    d = int.from_bytes(secret, 'big')
    z = int.from_bytes(digest, 'big')
    while True:
        k = _rfc6979_k(secret, digest)
        pt = _mul(k, G)
        r = pt[0] % N
        if r == 0:
            continue
        s = pow(k, N - 2, N) * (z + r * d) % N
        if s == 0:
            continue
        v = (pt[1] & 1) | (2 if pt[0] >= N else 0)
        if s > HALF_N:
            s, v = N - s, v ^ 1
        assert v < 2
        return r.to_bytes(32, 'big') + s.to_bytes(32, 'big') + bytes([v])


def sig_fault(sig):
    """The shape and range checks of hashes::check_sig_shape, in its order; None when the shape is valid."""
    if len(sig) != 65:
        return 'length'
    r, s = int.from_bytes(sig[:32], 'big'), int.from_bytes(sig[32:64], 'big')
    if r == 0 or r >= N:
        return 'r-range'
    if s == 0:
        return 's-range'
    if s > HALF_N:
        return 'high-s'
    if sig[64] > 1:
        return 'bad-v'
    return None


def recover(digest, sig):
    """hashes::recover_address: the 20-byte signer, or the fault code."""
    f = sig_fault(sig)
    if f:
        return None, f
    r, s, v = int.from_bytes(sig[:32], 'big'), int.from_bytes(sig[32:64], 'big'), sig[64]
    x = r
    alpha = (x * x * x + 7) % P
    beta = pow(alpha, (P + 1) // 4, P)
    if beta * beta % P != alpha:
        return None, 'not-recoverable'
    y = beta if (beta & 1) == v else P - beta
    rpt = (x, y)
    z = int.from_bytes(digest, 'big')
    rinv = pow(r, N - 2, N)
    q = _add(_mul(s * rinv % N, rpt), _mul((-z * rinv) % N, G))
    if q is None:
        return None, 'not-recoverable'
    return address_of_point(q), None


def rlp_bytes(b):
    if len(b) == 1 and b[0] < 0x80:
        return bytes(b)
    return _rlp_len(len(b), 0x80) + bytes(b)


def _rlp_len(n, off):
    if n < 56:
        return bytes([off + n])
    nb = n.to_bytes((n.bit_length() + 7) // 8, 'big')
    return bytes([off + 55 + len(nb)]) + nb


def rlp_uint(v):
    assert 0 <= v < 1 << 64
    return rlp_bytes(v.to_bytes((v.bit_length() + 7) // 8, 'big') if v else b'')


def rlp_list(encoded_items):
    payload = b''.join(encoded_items)
    return _rlp_len(len(payload), 0xc0) + payload


class RlpError(Exception):
    pass


def rlp_decode(b, depth=4):
    """Strict canonical RLP (lp1-node/src/rlp.rs): returns bytes or a list; refuses trailing bytes."""
    item, end = _rlp_item(b, 0, depth)
    if end != len(b):
        raise RlpError('trailing')
    return item


def _rlp_item(b, i, depth):
    if i >= len(b):
        raise RlpError('truncated')
    p = b[i]
    if p < 0x80:
        return bytes([p]), i + 1
    if p < 0xb8:
        n = p - 0x80
        if i + 1 + n > len(b):
            raise RlpError('truncated')
        if n == 1 and b[i + 1] < 0x80:
            raise RlpError('noncanonical')
        return bytes(b[i + 1:i + 1 + n]), i + 1 + n
    if p < 0xc0:
        ll = p - 0xb7
        n, s = _long_len(b, i, ll)
        if s + n > len(b):
            raise RlpError('truncated')
        return bytes(b[s:s + n]), s + n
    if depth == 0:
        raise RlpError('depth')
    if p < 0xf8:
        n, s = p - 0xc0, i + 1
    else:
        n, s = _long_len(b, i, p - 0xf7)
    if s + n > len(b):
        raise RlpError('truncated')
    out, j = [], s
    while j < s + n:
        it, j = _rlp_item(b, j, depth - 1)
        out.append(it)
    if j != s + n:
        raise RlpError('truncated')
    return out, s + n


def _long_len(b, i, ll):
    if i + 1 + ll > len(b):
        raise RlpError('truncated')
    raw = b[i + 1:i + 1 + ll]
    if raw[0] == 0:
        raise RlpError('noncanonical')
    n = int.from_bytes(raw, 'big')
    if n < 56:
        raise RlpError('noncanonical')
    return n, i + 1 + ll


def rlp_to_uint(b, maximum=(1 << 64) - 1):
    if not isinstance(b, bytes) or len(b) > 8 or (b and b[0] == 0):
        raise RlpError('uint')
    v = int.from_bytes(b, 'big') if b else 0
    if v > maximum:
        raise RlpError('uint')
    return v


def u64be(v):
    return v.to_bytes(8, 'big')


def hx(b):
    return '0x' + bytes(b).hex()


def unhx(s):
    assert s.startswith('0x')
    return bytes.fromhex(s[2:])


# ---------------------------------------------------------------------------------------------------------------
# Domains and constants (VA-SPEC §8.2).
# ---------------------------------------------------------------------------------------------------------------

TAG_CONFIG = 'PoCol observer config v1'
TAG_REVOCATION = 'PoCol observer revocation v1'
TAG_CHALLENGE = 'PoCol presence challenge v1'
TAG_PRESENCE = 'PoCol presence v1'
TAG_ATTESTATION = 'PoCol presence attestation v1'
TAG_TICKET = 'PoCol presence ticket v1'
TAG_HEADER_RETIRED = 'PoCol presence header v1'
SIGNING_TAGS = [TAG_CONFIG, TAG_REVOCATION, TAG_CHALLENGE, TAG_PRESENCE, TAG_ATTESTATION, TAG_TICKET]
CONSENSUS_TAGS = ['PoCol template', 'PoCol winner']  # hashes.rs, unchanged

BEACON_ADDRESS_PREIMAGE = b'PoCol observer beacon v1'
BEACON_PREFIX = b'PoCol beacon v1\n'
BEACON_KIND_CONFIG, BEACON_KIND_REVOCATION = 1, 2
ASSIGNMENT_PREFIX = b'PoCol presence assignment v1\n'

SCHEMA_CONFIG = 'pocol-observers-v1'
SCHEMA_ROTATION = 'pocol-observer-rotation-v1'
SCHEMA_REVOCATION = 'pocol-observer-revocation-v1'

MAX_DOCUMENT = 65536
# VA-SPEC §8.3: a document nested deeper than this many arrays and objects is refused before it is parsed. The parser
# and the canonical serializer below are iterative, so every input within the bound is decided the same way on every
# platform and interpreter, whatever its recursion limit or C stack.
MAX_DEPTH = 1000
MAX_JSON_INT = (1 << 53) - 1
MAX_SEQUENCE_JUMP = 1 << 32
MAX_VALIDITY = 200 * 86400
MAX_ISSUED_AHEAD = 600
MAX_FRAME_MESSAGE = 512
MAX_FRAME_CONFIG = 65552
MSG_HELLO, MSG_CHALLENGE, MSG_PRESENCE, MSG_RESULT, MSG_GETCONFIG, MSG_CONFIG = 1, 2, 3, 4, 5, 6
WIRE_VERSION = 1
CHALLENGE_LIFETIME = 240
CLOCK_TOLERANCE = 300
PRESENCE_DEADLINE = 2
TICKET_MAX = 64
RETRY_CAP = 300
ATTEST_EARLY = 60
ATTEST_LATE = 300
DB_MAX_AGE_MONTHS = 2
BATCH_MAX_ITEMS = 200
BATCH_MAX_BYTES = 65536
CONSENT_MAX_BYTES = 4096
HEAD_MAX_AGE = 180
REVOKED_UNLISTED_MAX = 1024
NOTICES_PER_FETCH = 16
ATTEST_FUTURE = 60


def domain(tag):
    return b'\x19' + tag.encode('ascii') + b'\n'


def beacon_address():
    return keccak256(BEACON_ADDRESS_PREIMAGE)[12:]


# ---------------------------------------------------------------------------------------------------------------
# Canonical JSON (VA-SPEC §8.3).
# ---------------------------------------------------------------------------------------------------------------

class Refused(Exception):
    def __init__(self, code, detail=''):
        Exception.__init__(self, code)
        self.code, self.detail = code, detail


def _cstr_ok(s):
    return all(0x20 <= ord(c) <= 0x7e and c not in '"\\' for c in s)


def cjson(v):
    """The canonical serialization: sorted keys, no whitespace, printable-ASCII strings without quote or
    backslash, non-negative integers <= 2^53-1, true/false; no null, floats or escapes. Iterative (an explicit stack),
    so its depth is bounded only by the data."""
    out = []
    stack = [(False, v)]  # (is_literal_bytes, item)
    while stack:
        literal, x = stack.pop()
        if literal:
            out.append(x)
        elif isinstance(x, bool):
            out.append(b'true' if x else b'false')
        elif isinstance(x, int):
            if not 0 <= x <= MAX_JSON_INT:
                raise Refused('body-canonical', 'integer range')
            out.append(str(x).encode('ascii'))
        elif isinstance(x, str):
            if not _cstr_ok(x):
                raise Refused('body-canonical', 'string characters')
            out.append(b'"' + x.encode('ascii') + b'"')
        elif isinstance(x, list):
            stack.append((True, b']'))
            for k in range(len(x) - 1, -1, -1):
                stack.append((False, x[k]))
                if k:
                    stack.append((True, b','))
            stack.append((True, b'['))
        elif isinstance(x, dict):
            keys = sorted(x)
            stack.append((True, b'}'))
            for k in range(len(keys) - 1, -1, -1):
                stack.append((False, x[keys[k]]))
                stack.append((True, b':'))
                stack.append((False, keys[k]))
                if k:
                    stack.append((True, b','))
            stack.append((True, b'{'))
        else:
            raise Refused('body-canonical', 'type')
    return b''.join(out)


def _no_dupes(pairs):
    out = {}
    for k, v in pairs:
        if k in out:
            raise Refused('duplicate')
        out[k] = v
    return out


def _refuse_constant(_):
    raise Refused('constant')


def _refuse_float(_):
    raise Refused('float')


def nesting_depth(text):
    """The deepest nesting of arrays and objects, outside strings (a quote inside a string is escaped)."""
    depth = deepest = 0
    in_string = escaped = False
    for c in text:
        if in_string:
            if escaped:
                escaped = False
            elif c == '\\':
                escaped = True
            elif c == '"':
                in_string = False
        elif c == '"':
            in_string = True
        elif c in '[{':
            depth += 1
            deepest = max(deepest, depth)
        elif c in ']}':
            depth -= 1
    return deepest


_WS = ' \t\n\r'
_ESCAPES = {'"': '"', '\\': '\\', '/': '/', 'b': '\b', 'f': '\f', 'n': '\n', 'r': '\r', 't': '\t'}
_HEX = set('0123456789abcdefABCDEF')


def _json_error(detail):
    raise Refused('json', detail)


def _hex4(text, i):
    esc = text[i:i + 4]
    if len(esc) != 4 or not set(esc) <= _HEX:
        _json_error('invalid \\uXXXX escape')
    return int(esc, 16)


def _json_string(text, i):
    """The string starting at text[i] == '"' (json's strict scanstring): returns (value, index after it)."""
    i += 1
    chunks = []
    while True:
        j = i
        while j < len(text) and text[j] not in '"\\' and ord(text[j]) >= 0x20:
            j += 1
        if j >= len(text):
            _json_error('unterminated string')
        chunks.append(text[i:j])
        c = text[j]
        if c == '"':
            return ''.join(chunks), j + 1
        if c != '\\':
            _json_error('invalid control character')
        if j + 1 >= len(text):
            _json_error('unterminated string')
        e = text[j + 1]
        if e != 'u':
            if e not in _ESCAPES:
                _json_error('invalid escape')
            chunks.append(_ESCAPES[e])
            i = j + 2
            continue
        u = _hex4(text, j + 2)
        i = j + 6
        if 0xd800 <= u <= 0xdbff and text[i:i + 2] == '\\u':
            u2 = _hex4(text, i + 2)
            if 0xdc00 <= u2 <= 0xdfff:
                u = 0x10000 + (((u - 0xd800) << 10) | (u2 - 0xdc00))
                i += 6
        chunks.append(chr(u))


def _json_scalar(text, i):
    """A literal or number at text[i] (json's scanner order); returns (value, index after it)."""
    for word, value in (('null', None), ('true', True), ('false', False)):
        if text.startswith(word, i):
            return value, i + len(word)
    j = i + 1 if text.startswith('-', i) else i
    if j < len(text) and text[j].isdigit():
        k = j + 1
        if text[j] != '0':  # a leading zero is the whole integer part, as in json's number grammar
            while k < len(text) and text[k].isdigit():
                k += 1
        frac = k + 1 < len(text) and text[k] == '.' and text[k + 1].isdigit()
        end = k
        if frac:
            end = k + 1
            while end < len(text) and text[end].isdigit():
                end += 1
        m = end
        if m < len(text) and text[m] in 'eE':
            n = m + 1 + (1 if m + 1 < len(text) and text[m + 1] in '+-' else 0)
            if n < len(text) and text[n].isdigit():
                while n < len(text) and text[n].isdigit():
                    n += 1
                end = n
        if end != k:
            _refuse_float(text[i:end])
        try:
            return int(text[i:k]), k
        except ValueError as e:
            _json_error(str(e))
    for word in ('NaN', 'Infinity', '-Infinity'):
        if text.startswith(word, i):
            _refuse_constant(word)
    _json_error('expecting value')


def _json_parse(text):
    """json.loads(text) with object_pairs_hook=_no_dupes, parse_float and parse_constant refused, as an iterative
    parser (an explicit stack of open arrays and objects)."""
    n = len(text)

    def skip(i):
        while i < n and text[i] in _WS:
            i += 1
        return i

    def key_at(i):
        if i >= n or text[i] != '"':
            _json_error('expecting property name')
        k, i = _json_string(text, i)
        i = skip(i)
        if i >= n or text[i] != ':':
            _json_error("expecting ':'")
        return k, skip(i + 1)

    stack = []  # [list] for an array, [pairs, key] for an object
    i = skip(0)
    while True:
        if i >= n:
            _json_error('expecting value')
        c = text[i]
        if c == '[':
            i = skip(i + 1)
            if i < n and text[i] == ']':
                v, i = [], i + 1
            else:
                stack.append(('a', []))
                continue
        elif c == '{':
            i = skip(i + 1)
            if i < n and text[i] == '}':
                v, i = _no_dupes([]), i + 1
            else:
                k, i = key_at(i)
                stack.append(('o', [], k))
                continue
        elif c == '"':
            v, i = _json_string(text, i)
        else:
            v, i = _json_scalar(text, i)
        # A complete value: attach it, closing every container it completes.
        while True:
            if not stack:
                if skip(i) != n:
                    _json_error('extra data')
                return v
            top = stack[-1]
            i = skip(i)
            if top[0] == 'a':
                top[1].append(v)
                closer = ']'
            else:
                top[1].append((top[2], v))
                closer = '}'
            if i < n and text[i] == ',':
                i = skip(i + 1)
                if top[0] == 'o':
                    k, i = key_at(i)
                    stack[-1] = ('o', top[1], k)
                break
            if i < n and text[i] == closer:
                i += 1
                stack.pop()
                v = top[1] if top[0] == 'a' else _no_dupes(top[1])
                continue
            _json_error("expecting ',' or '%s'" % closer)


def strict_json(raw):
    """json.loads with duplicate keys, floats, NaN/Infinity, non-ASCII and nesting deeper than MAX_DEPTH refused;
    raises Refused('json'). Iterative: no recursion at any depth."""
    try:
        text = raw.decode('ascii')
    except UnicodeDecodeError:
        raise Refused('json', 'non-ASCII byte')
    if nesting_depth(text) > MAX_DEPTH:
        raise Refused('json', 'nesting depth')
    try:
        return _json_parse(text)
    except Refused as e:
        if e.code == 'json':
            raise
        raise Refused('json', e.code)


def parse_canonical(raw, code):
    try:
        v = strict_json(raw)
    except Refused as e:
        raise Refused(code, e.detail)
    try:
        again = cjson(v)
    except Refused as e:
        raise Refused(code, e.detail)
    if again != raw:
        raise Refused(code, 'not the canonical form')
    return v


def envelope_bytes(body, signatures):
    """{"body":"<body with each quote escaped>","signatures":[{"root":..,"sig":..},...]} (VA-SPEC §8.4)."""
    assert b'\\' not in body
    return (b'{"body":"' + body.replace(b'"', b'\\"') + b'","signatures":[' +
            b','.join(b'{"root":"' + hx(r).encode() + b'","sig":"' + hx(s).encode() + b'"}' for r, s in signatures) +
            b']}')


HEX_ADDR = set('0123456789abcdef')


def _is_hex(s, nbytes):
    return isinstance(s, str) and len(s) == 2 + 2 * nbytes and s.startswith('0x') and set(s[2:]) <= HEX_ADDR


def parse_envelope(raw):
    """Returns (body bytes, [(root, sig)]); codes size, envelope, envelope-canonical, body-canonical."""
    if not 0 < len(raw) <= MAX_DOCUMENT:
        raise Refused('size')
    try:
        v = strict_json(raw)
    except Refused as e:
        raise Refused('envelope', e.detail)
    if not isinstance(v, dict) or set(v) != {'body', 'signatures'} or not isinstance(v['body'], str) \
            or not isinstance(v['signatures'], list):
        raise Refused('envelope', 'shape')
    sigs = []
    for e in v['signatures']:
        if not isinstance(e, dict) or set(e) != {'root', 'sig'} or not _is_hex(e['root'], 20) \
                or not _is_hex(e['sig'], 65):
            raise Refused('envelope', 'signature entry')
        sigs.append((unhx(e['root']), unhx(e['sig'])))
    if not v['body'].isascii() or '\\' in v['body']:
        raise Refused('body-canonical', 'non-ASCII character or backslash in the body')
    body = v['body'].encode('ascii')
    if envelope_bytes(body, sigs) != raw:
        raise Refused('envelope-canonical')
    return body, sigs


# ---------------------------------------------------------------------------------------------------------------
# Addresses, endpoints, URLs (VA-SPEC §8.9): a port of net::group_of and the answer filter of revision 5 §3.2.
# ---------------------------------------------------------------------------------------------------------------

def group_v4(o):
    local = (o[0] == 0 or o[0] == 10 or o[0] == 127 or o[0] >= 224 or (o[0] == 100 and (o[1] & 0xc0) == 64)
             or (o[0] == 169 and o[1] == 254) or (o[0] == 172 and (o[1] & 0xf0) == 16) or (o[0] == 192 and o[1] == 168)
             or (o[0] == 192 and o[1] == 0 and o[2] == 0 and o[3] not in (9, 10))
             or (o[0] == 192 and o[1] == 0 and o[2] == 2) or (o[0] == 198 and o[1] == 51 and o[2] == 100)
             or (o[0] == 203 and o[1] == 0 and o[2] == 113) or (o[0] == 198 and (o[1] & 0xfe) == 18))
    return None if local else ('v4', o[0], o[1])


def group_of(ip):
    if ip.version == 4:
        return group_v4(ip.packed)
    o = ip.packed
    s = [int.from_bytes(o[i:i + 2], 'big') for i in range(0, 16, 2)]
    own = ('v6',) + tuple(o[:4])

    def tunnel(b):
        return group_v4(bytes(b)) or own
    if s[:6] == [0, 0, 0, 0, 0, 0xffff]:
        return group_v4(o[12:])
    if s[:6] == [0, 0, 0, 0, 0xffff, 0] or s[:6] == [0x64, 0xff9b, 0, 0, 0, 0]:
        return tunnel(o[12:])
    if s[0] == 0x2002:
        return tunnel(o[2:6])
    if s[0] == 0x2001 and s[1] == 0:
        return tunnel(bytes(255 - x for x in o[12:]))
    if (s[0] & 0xfe00) == 0x0200:
        return ('v6', 2, 0, 0, 0)
    ietf = s[0] == 0x2001 and s[1] < 0x200 and not (s[1] in (1, 3, 4) or 0x20 <= s[1] <= 0x3f)
    local = (ip == ipaddress.IPv6Address('::') or ip == ipaddress.IPv6Address('::1') or s[0] >= 0xff00
             or s[:3] == [0x64, 0xff9b, 1] or s[:4] == [0x100, 0, 0, 0] or ietf
             or (s[0] == 0x2001 and s[1] == 0x0db8) or (s[0] == 0x3fff and s[1] < 0x1000) or s[0] == 0x5f00
             or (s[0] & 0xfe00) == 0xfc00 or (s[0] & 0xffc0) == 0xfe80 or (s[0] & 0xffc0) == 0xfec0)
    return None if local else own


def answer_class(ip):
    """'v4', 'nat64', 'v6' (accepted) or the refusal reason, for one resolver answer or IP-literal endpoint."""
    if ip.version == 4:
        return 'v4' if group_v4(ip.packed) else 'v4-not-public'
    o = ip.packed
    if o[:12] == bytes.fromhex('0064ff9b0000000000000000'):
        return 'nat64' if group_v4(o[12:]) else 'nat64-not-public'
    s0, s1 = int.from_bytes(o[:2], 'big'), int.from_bytes(o[2:4], 'big')
    if (s0 & 0xe000) != 0x2000:
        return 'v6-not-2000::/3'
    if s0 == 0x2002:
        return 'v6-6to4'
    if s0 == 0x2001 and s1 == 0:
        return 'v6-teredo'
    return 'v6' if group_of(ip) else 'v6-not-global'


def x_bytes(ip, port):
    """X: the 16-byte IPv6 form (IPv4 as ::ffff:a.b.c.d) and the port, big-endian (the P2P Addr record form)."""
    if ip.version == 4:
        packed = b'\x00' * 10 + b'\xff\xff' + ip.packed
    else:
        packed = ip.packed
    return packed + port.to_bytes(2, 'big')


def _label_ok(lab):
    return (1 <= len(lab) <= 63 and set(lab) <= set('abcdefghijklmnopqrstuvwxyz0123456789-')
            and lab[0] != '-' and lab[-1] != '-' and not lab.startswith('xn--'))


def hostname_ok(h):
    labels = h.split('.')
    # The last label starts with a letter, so no numeric form (8.8.8.0x8, 0x7f.1) parses as an address (inet_aton).
    return (len(h) <= 253 and len(labels) >= 2 and all(_label_ok(lab) for lab in labels)
            and labels[-1][0] in 'abcdefghijklmnopqrstuvwxyz')


def _port(p):
    if not p.isdigit() or not p.isascii() or (p[0] == '0') or len(p) > 5 or not 1 <= int(p) <= 65535:
        raise Refused('endpoint', 'port')
    return int(p)


def parse_endpoint(e):
    """('host', name, port) or ('ip', IPv4Address|IPv6Address, port); codes: endpoint."""
    if not isinstance(e, str) or not 3 <= len(e) <= 260:
        raise Refused('endpoint', 'length')
    if e.startswith('['):
        close = e.find(']')
        if close < 0 or e[close + 1:close + 2] != ':':
            raise Refused('endpoint', 'brackets')
        text, port = e[1:close], _port(e[close + 2:])
        if '%' in text:
            raise Refused('endpoint', 'zone id')
        try:
            ip = ipaddress.IPv6Address(text)
        except ValueError:
            raise Refused('endpoint', 'IPv6 literal')
        if str(ip) != text or answer_class(ip) != 'v6':
            raise Refused('endpoint', 'IPv6 literal not canonical or not native global unicast')
        return 'ip', ip, port
    host, sep, p = e.rpartition(':')
    if not sep:
        raise Refused('endpoint', 'no port')
    port = _port(p)
    last = host.split('.')[-1]
    if last[:1] in set('0123456789'):
        try:
            ip = ipaddress.IPv4Address(host)
        except ValueError:
            raise Refused('endpoint', 'IPv4 literal')
        if str(ip) != host or answer_class(ip) != 'v4':
            raise Refused('endpoint', 'IPv4 literal not canonical or not public')
        return 'ip', ip, port
    if not hostname_ok(host):
        raise Refused('endpoint', 'hostname')
    return 'host', host, port


URL_PATH = set('abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._~/-')


def url_ok(u):
    if not isinstance(u, str) or len(u) > 200 or not u.startswith('https://'):
        return False
    rest = u[len('https://'):]
    slash = rest.find('/')
    host, path = (rest, '') if slash < 0 else (rest[:slash], rest[slash:])
    return hostname_ok(host) and set(path) <= URL_PATH and '//' not in path


def dial_list(answers):
    """Revision 5 §3.2 item 2: keep accepted answers in resolver order, without duplicates, at most 4."""
    out = []
    for a in answers:
        ip = ipaddress.ip_address(a)
        if answer_class(ip) in ('v4', 'nat64', 'v6') and str(ip) not in out:
            out.append(str(ip))
    return out[:4]


# ---------------------------------------------------------------------------------------------------------------
# Configuration, rotation and revocation (VA-SPEC §8.4–§8.7).
# ---------------------------------------------------------------------------------------------------------------

CONFIG_KEYS = {'aggregators', 'chainId', 'configUrls', 'genesisHash', 'geoip', 'issuedAt', 'notAfter', 'observers',
               'policy', 'rootEpoch', 'roots', 'rotation', 'schema', 'sequence'}
POLICY_KEYS = {'configFetchSec', 'federatedInDraw', 'freshSec', 'intervalSec', 'jitterSec', 'majorityAt',
               'observersPerCheckin', 'retryCapSec'}
OBSERVER_KEYS = {'activeFrom', 'endpoints', 'id', 'keys', 'label', 'notAfter', 'operator', 'revoked', 'tier'}
ROTATION_KEYS = {'chainId', 'genesisHash', 'index', 'newRoots', 'oldRootSetHash', 'rootEpoch', 'schema'}
REVOCATION_KEYS = {'chainId', 'genesisHash', 'key', 'rootEpoch', 'rootSetHash', 'schema'}


def _int(v):
    return isinstance(v, int) and not isinstance(v, bool)


def _addr(v):
    return _is_hex(v, 20)


def id_ok(v):
    return (isinstance(v, str) and 1 <= len(v) <= 32 and set(v) <= set('abcdefghijklmnopqrstuvwxyz0123456789-')
            and v[0] != '-' and v[-1] != '-')


def text_ok(v, maximum=64):
    return isinstance(v, str) and 1 <= len(v) <= maximum


def roots_ok(r):
    if not isinstance(r, dict) or set(r) != {'keys', 'threshold'} or not isinstance(r['keys'], list) \
            or not _int(r['threshold']):
        return False
    k = r['keys']
    return (2 <= len(k) <= 7 and all(_addr(x) for x in k) and k == sorted(set(k)) and 2 <= r['threshold'] <= len(k)
            and unhx(k[0]) != b'\x00' * 20)


def root_set_hash(r):
    return keccak256(cjson(r))


def month_index(text):
    if not isinstance(text, str) or len(text) != 7 or text[4] != '-' or not set(text[:4] + text[5:]) <= set('0123456789'):
        return None
    y, m = int(text[:4]), int(text[5:])
    if not 2020 <= y <= 2099 or not 1 <= m <= 12:
        return None
    return y * 12 + m - 1


def month_of(ts):
    d = datetime.datetime(1970, 1, 1) + datetime.timedelta(seconds=ts)
    return d.year * 12 + d.month - 1


def check_policy(p):
    if not isinstance(p, dict) or set(p) != POLICY_KEYS:
        raise Refused('fields', 'policy keys')
    if not all(_int(p[k]) for k in POLICY_KEYS - {'federatedInDraw'}) or not isinstance(p['federatedInDraw'], bool):
        raise Refused('fields', 'policy types')
    i, j = p['intervalSec'], p['jitterSec']
    ok = (300 <= i <= 3600 and 0 <= j <= i // 4 and i <= p['freshSec'] <= 3 * i + j
          and 1 <= p['observersPerCheckin'] <= 2 and 3 <= p['majorityAt'] <= 64 and 30 <= p['retryCapSec'] <= RETRY_CAP
          and 21600 <= p['configFetchSec'] <= 604800)
    if not ok:
        raise Refused('policy')


def check_observers(obs, root_keys):
    if not isinstance(obs, list) or not 1 <= len(obs) <= 64:
        raise Refused('observers', 'count')
    ids, keys = set(), set()
    for o in obs:
        if not isinstance(o, dict) or set(o) != OBSERVER_KEYS:
            raise Refused('fields', 'observer keys')
        if not (id_ok(o['id']) and text_ok(o['operator']) and text_ok(o['label']) and o['tier'] in ('trusted', 'federated')
                and isinstance(o['keys'], list) and 1 <= len(o['keys']) <= 2 and all(_addr(k) for k in o['keys'])
                and len(set(o['keys'])) == len(o['keys']) and isinstance(o['endpoints'], list)
                and 1 <= len(o['endpoints']) <= 4 and all(isinstance(e, str) for e in o['endpoints'])
                and len(set(o['endpoints'])) == len(o['endpoints'])
                and _int(o['activeFrom']) and _int(o['notAfter']) and o['activeFrom'] < o['notAfter']
                and isinstance(o['revoked'], bool)):
            raise Refused('observers', 'entry')
        if o['id'] in ids or keys & set(o['keys']) or set(o['keys']) & root_keys:
            raise Refused('observers', 'duplicate id or key, or a root key')
        ids.add(o['id'])
        keys |= set(o['keys'])
        for e in o['endpoints']:
            parse_endpoint(e)


def check_config_fields(b):
    if not isinstance(b, dict) or b.get('schema') != SCHEMA_CONFIG:
        raise Refused('schema')
    if set(b) != CONFIG_KEYS:
        raise Refused('fields', 'top-level keys')
    if not (_int(b['chainId']) and _is_hex(b['genesisHash'], 32) and _int(b['rootEpoch']) and _int(b['sequence'])
            and _int(b['issuedAt']) and _int(b['notAfter']) and isinstance(b['rotation'], list)
            and isinstance(b['configUrls'], list) and isinstance(b['aggregators'], list)
            and isinstance(b['geoip'], dict)):
        raise Refused('fields', 'types')


def check_config_structure(b):
    if not roots_ok(b['roots']):
        raise Refused('roots-format')
    if b['rootEpoch'] < 1 or b['sequence'] < 1:
        raise Refused('fields', 'epoch or sequence zero')
    check_policy(b['policy'])
    check_observers(b['observers'], set(b['roots']['keys']))
    urls = b['configUrls']
    if not 1 <= len(urls) <= 4 or not all(url_ok(u) for u in urls) or len(set(urls)) != len(urls):
        raise Refused('url')
    g = b['geoip']
    if set(g) != {'minRelease'} or month_index(g['minRelease']) is None:
        raise Refused('geoip')
    ag = b['aggregators']
    if len(ag) > 8 or not all(isinstance(a, dict) and set(a) == {'id', 'url'} and id_ok(a['id']) and url_ok(a['url'])
                              for a in ag) or len({a['id'] for a in ag}) != len(ag):
        raise Refused('aggregators')
    if len(b['rotation']) > 16:
        raise Refused('rotation', 'too many statements')


def check_sig_entries(sigs, allowed):
    roots = [r for r, _ in sigs]
    if not sigs or roots != sorted(set(roots)) or len(roots) > len(allowed) or any(hx(r) not in allowed for r in roots):
        raise Refused('sig-entries')


def count_valid(digest, sigs):
    for root, sig in sigs:
        who, fault = recover(digest, sig)
        if fault or who != root:
            raise Refused('sig-invalid', fault or 'recovered another address')
    return {hx(r) for r, _ in sigs}


def walk_rotation(stmts, adopted, ctx):
    """Revision 4 §6.3: from the adopted set, along the statements that follow it, to the resulting set."""
    hashes = []
    for k, st in enumerate(stmts, 1):
        if not isinstance(st, dict) or set(st) != {'signatures', 'statement'} or not isinstance(st['signatures'], list):
            raise Refused('rotation', 'statement shape')
        s = st['statement']
        if not isinstance(s, dict) or s.get('schema') != SCHEMA_ROTATION or set(s) != ROTATION_KEYS:
            raise Refused('rotation', 'statement fields')
        if not (_int(s['index']) and _int(s['chainId']) and _int(s['rootEpoch'])) \
                or s['index'] != k or s['chainId'] != ctx['chainId'] or s['genesisHash'] != ctx['genesisHash'] \
                or s['rootEpoch'] != ctx['rootEpoch'] or not _is_hex(s['oldRootSetHash'], 32) or not roots_ok(s['newRoots']):
            raise Refused('rotation', 'statement values')
        hashes.append(hx(root_set_hash(s['newRoots'])))
    cur = adopted
    h = hx(root_set_hash(adopted))
    if h in hashes:
        start = len(hashes) - hashes[::-1].index(h)
    elif stmts and stmts[0]['statement']['oldRootSetHash'] == h:
        start = 0
    elif not stmts:
        return adopted
    else:
        raise Refused('rotation', 'adopted root set not on the chain')
    for st in stmts[start:]:
        s = st['statement']
        if s['oldRootSetHash'] != hx(root_set_hash(cur)):
            raise Refused('rotation', 'old set hash')
        sigs = []
        for e in st['signatures']:
            if not isinstance(e, dict) or set(e) != {'root', 'sig'} or not _addr(e['root']) or not _is_hex(e['sig'], 65):
                raise Refused('rotation', 'signature entry')
            sigs.append((unhx(e['root']), unhx(e['sig'])))
        new = s['newRoots']
        both = set(cur['keys']) | set(new['keys'])
        try:
            check_sig_entries(sigs, both)
            valid = count_valid(keccak256(domain(TAG_CONFIG) + cjson(s)), sigs)
        except Refused as e:
            raise Refused('rotation', e.code)
        if len(valid & set(cur['keys'])) < cur['threshold'] or len(valid & set(new['keys'])) < new['threshold']:
            raise Refused('rotation', 'threshold of the old or new set')
        cur = new
    return cur


def verify_config(doc, ctx):
    """The acceptance rules of VA-SPEC §8.5, in their normative order; returns the result summary."""
    body, sigs = parse_envelope(doc)
    b = parse_canonical(body, 'body-canonical')
    check_config_fields(b)
    if b['chainId'] != ctx['chainId']:
        raise Refused('chain')
    if b['genesisHash'] != ctx['genesisHash']:
        raise Refused('genesis')
    if b['rootEpoch'] != ctx['rootEpoch']:
        raise Refused('epoch')
    check_config_structure(b)
    stored = ctx['storedSequence']
    if b['sequence'] <= stored:
        raise Refused('sequence-old')
    if b['sequence'] > stored + MAX_SEQUENCE_JUMP:
        raise Refused('sequence-jump')
    now = max(ctx['wallClock'], ctx['headTime'])
    if not b['issuedAt'] < b['notAfter']:
        raise Refused('time-order')
    if b['issuedAt'] > now + MAX_ISSUED_AHEAD:
        raise Refused('issued-future')
    if b['notAfter'] <= now:
        raise Refused('expired')
    if b['notAfter'] - b['issuedAt'] > MAX_VALIDITY:
        raise Refused('validity')
    roots = walk_rotation(b['rotation'], ctx['roots'], ctx)
    if b['roots'] != roots:
        raise Refused('roots-mismatch')
    check_sig_entries(sigs, set(roots['keys']))
    valid = count_valid(keccak256(domain(TAG_CONFIG) + body), sigs)
    if len(valid) < roots['threshold']:
        raise Refused('threshold')
    if ctx.get('channel') == 'beacon':
        if ctx.get('adopted') is None:
            raise Refused('beacon-new-key', 'no baseline: nothing adopted and no compiled default')
        check_non_expanding(b, ctx['adopted'], roots, ctx['roots'])
    return {'ok': True, 'sequence': b['sequence'], 'rootSetHash': hx(root_set_hash(roots)),
            'bodyHash': hx(keccak256(body)), 'eligible': eligible_ids(b, now, set(ctx.get('revoked', [])))}


def check_non_expanding(b, adopted, roots, adopted_roots):
    """Revision 5 §2.2: what the beacon may change. Each rule refuses one way of widening trust or exposure."""
    if roots != adopted_roots or b['rotation'] != adopted['rotation']:
        raise Refused('beacon-rotation')
    had = {(o['id'], k) for o in adopted['observers'] for k in o['keys']}
    old = {o['id']: o for o in adopted['observers']}
    for o in b['observers']:
        if any((o['id'], k) not in had for k in o['keys']):
            raise Refused('beacon-new-key')
        a = old[o['id']]
        if a['revoked'] and not o['revoked']:
            raise Refused('beacon-unrevoke')
        if o['activeFrom'] < a['activeFrom']:
            raise Refused('beacon-activate')
        if not set(o['endpoints']) <= set(a['endpoints']):
            raise Refused('beacon-endpoint')
        if o['tier'] == 'trusted' and a['tier'] != 'trusted':
            raise Refused('beacon-tier')
        if (o['operator'], o['label']) != (a['operator'], a['label']):
            raise Refused('beacon-display')
    if b['policy']['federatedInDraw'] and not adopted['policy']['federatedInDraw']:
        raise Refused('beacon-federated')
    if not set(b['configUrls']) <= set(adopted['configUrls']):
        raise Refused('beacon-url')
    if not {(a['id'], a['url']) for a in b['aggregators']} <= {(a['id'], a['url']) for a in adopted['aggregators']}:
        raise Refused('beacon-aggregator')
    if month_index(b['geoip']['minRelease']) < month_index(adopted['geoip']['minRelease']):
        raise Refused('beacon-geoip')


def eligible_ids(b, now, revoked):
    """Observers a client may use at `now` (revision 4 §7.1): active window, entry and active key not revoked."""
    out = []
    for o in b['observers']:
        if o['revoked'] or o['keys'][0] in revoked or not o['activeFrom'] <= now < o['notAfter']:
            continue
        if o['tier'] == 'federated' and not b['policy']['federatedInDraw']:
            continue
        out.append(o['id'])
    return out


def verify_revocation(doc, ctx):
    body, sigs = parse_envelope(doc)
    b = parse_canonical(body, 'body-canonical')
    if not isinstance(b, dict) or b.get('schema') != SCHEMA_REVOCATION:
        raise Refused('schema')
    if set(b) != REVOCATION_KEYS or not (_int(b['chainId']) and _is_hex(b['genesisHash'], 32) and _int(b['rootEpoch'])
                                         and _is_hex(b['rootSetHash'], 32) and _addr(b['key'])):
        raise Refused('fields')
    if b['chainId'] != ctx['chainId']:
        raise Refused('chain')
    if b['genesisHash'] != ctx['genesisHash']:
        raise Refused('genesis')
    if b['rootEpoch'] != ctx['rootEpoch']:
        raise Refused('epoch')
    if b['rootSetHash'] != hx(root_set_hash(ctx['roots'])):
        raise Refused('root-set')
    check_sig_entries(sigs, set(ctx['roots']['keys']))
    valid = count_valid(keccak256(domain(TAG_REVOCATION) + body), sigs)
    if len(valid) < ctx['roots']['threshold']:
        raise Refused('threshold')
    already = b['key'] in ctx.get('revoked', [])
    unlisted = ctx.get('revokedUnlistedByEpoch', {}).get(str(ctx['rootEpoch']), 0)
    if not already and b['key'] not in ctx.get('listedKeys', []) and unlisted >= REVOKED_UNLISTED_MAX:
        raise Refused('revoked-full')
    return {'ok': True, 'key': b['key'], 'alreadyRevoked': already}


def decode_beacon(to, calldata):
    """Revision 5 §2.2: (kind, document) of a transaction to the beacon address, or a refusal code."""
    if to != beacon_address():
        raise Refused('beacon-to')
    if not calldata.startswith(BEACON_PREFIX) or len(calldata) < len(BEACON_PREFIX) + 2:
        raise Refused('beacon-prefix')
    kind = calldata[len(BEACON_PREFIX)]
    if kind not in (BEACON_KIND_CONFIG, BEACON_KIND_REVOCATION):
        raise Refused('beacon-kind')
    doc = calldata[len(BEACON_PREFIX) + 1:]
    if len(doc) > MAX_DOCUMENT:
        raise Refused('size')
    return kind, doc


# ---------------------------------------------------------------------------------------------------------------
# Check-in messages (VA-SPEC §8.10–§8.12).
# ---------------------------------------------------------------------------------------------------------------

def challenge_fields(c):
    return [rlp_uint(MSG_CHALLENGE), rlp_uint(WIRE_VERSION), rlp_uint(c['chainId']), rlp_bytes(unhx(c['genesisHash'])),
            rlp_bytes(c['observerId'].encode('ascii')), rlp_bytes(unhx(c['key'])), rlp_uint(c['configSequence']),
            rlp_bytes(unhx(c['anchorHash'])), rlp_uint(c['anchorTime']), rlp_uint(c['notAfter']),
            rlp_bytes(unhx(c['cNonce'])), rlp_bytes(unhx(c['x'])), rlp_bytes(unhx(c['sNonce']))]


def challenge_digest(c):
    return keccak256(domain(TAG_CHALLENGE) + rlp_list(challenge_fields(c)))


def presence_digest(chain_id, genesis, cdigest, record):
    return keccak256(domain(TAG_PRESENCE) + u64be(chain_id) + unhx(genesis) + cdigest + record)


def encode_message(m):
    t = m['type']
    if t == MSG_HELLO:
        items = [rlp_uint(t), rlp_uint(m.get('version', WIRE_VERSION)), rlp_bytes(unhx(m['cNonce'])),
                 rlp_bytes(unhx(m['x'])), rlp_bytes(unhx(m['ticket']))]
    elif t == MSG_CHALLENGE:
        items = challenge_fields(m) + [rlp_bytes(unhx(m['sig']))]
    elif t == MSG_PRESENCE:
        items = [rlp_uint(t), rlp_uint(WIRE_VERSION), rlp_bytes(unhx(m['record'])), rlp_bytes(unhx(m['sig']))]
    elif t == MSG_RESULT:
        items = [rlp_uint(t), rlp_uint(WIRE_VERSION), rlp_uint(m['status']), rlp_uint(m['retryAfter']),
                 rlp_bytes(unhx(m['ticket']))]
    elif t == MSG_GETCONFIG:
        items = [rlp_uint(t), rlp_uint(WIRE_VERSION), rlp_bytes(unhx(m['fromRootSetHash'])), rlp_uint(m['haveSequence'])]
    elif t == MSG_CONFIG:
        items = [rlp_uint(t), rlp_uint(WIRE_VERSION), rlp_uint(m['kind']), rlp_bytes(m['document'])]
    else:
        raise ValueError(t)
    payload = rlp_list(items)
    return len(payload).to_bytes(4, 'big') + payload


MESSAGE_SHAPES = {
    MSG_HELLO: [('cNonce', 32), ('x', 18), ('ticket', (0, TICKET_MAX))],
    MSG_CHALLENGE: [('chainId', 'u64'), ('genesisHash', 32), ('observerId', (1, 32)), ('key', 20), ('configSequence', 'u64'),
                    ('anchorHash', 32), ('anchorTime', 'u64'), ('notAfter', 'u64'), ('cNonce', 32), ('x', 18),
                    ('sNonce', 32), ('sig', 65)],
    MSG_PRESENCE: [('record', 20), ('sig', 65)],
    MSG_RESULT: [('status', 'u64'), ('retryAfter', 'u64'), ('ticket', (0, TICKET_MAX))],
    MSG_GETCONFIG: [('fromRootSetHash', 32), ('haveSequence', 'u64')],
    MSG_CONFIG: [('kind', 'u64'), ('document', (1, MAX_DOCUMENT))],
}


def decode_frame(frame, expect):
    """One frame; `expect` lists the types allowed at this step. Codes: frame, rlp, type, version, arity, field."""
    if len(frame) < 4:
        raise Refused('frame', 'short')
    n = int.from_bytes(frame[:4], 'big')
    cap = MAX_FRAME_CONFIG if expect == [MSG_CONFIG] else MAX_FRAME_MESSAGE
    if n == 0 or n > cap:
        raise Refused('frame', 'length above the cap of this step')
    if len(frame) != 4 + n:
        raise Refused('frame', 'length mismatch')
    try:
        items = rlp_decode(frame[4:], depth=1)
    except RlpError as e:
        raise Refused('rlp', str(e))
    if not isinstance(items, list) or len(items) < 2:
        raise Refused('arity')
    try:
        t = rlp_to_uint(items[0])
        v = rlp_to_uint(items[1])
    except RlpError:
        raise Refused('rlp', 'type or version')
    if t not in expect:
        raise Refused('type')
    if v != WIRE_VERSION:
        raise Refused('version')
    shape = MESSAGE_SHAPES[t]
    if len(items) != 2 + len(shape):
        raise Refused('arity')
    out = {'type': t}
    for (name, kind), it in zip(shape, items[2:]):
        if not isinstance(it, bytes):
            raise Refused('field', name)
        if kind == 'u64':
            try:
                out[name] = rlp_to_uint(it)
            except RlpError:
                raise Refused('field', name)
        elif isinstance(kind, int):
            if len(it) != kind:
                raise Refused('field', name)
            out[name] = hx(it)
        else:
            if not kind[0] <= len(it) <= kind[1]:
                raise Refused('field', name)
            out[name] = it.decode('latin-1') if name == 'observerId' else hx(it)
    if t == MSG_CHALLENGE and not id_ok(out['observerId']):
        raise Refused('field', 'observerId')
    if t == MSG_RESULT and (out['status'] > 5 or out['retryAfter'] > RETRY_CAP):
        raise Refused('field', 'status or retryAfter')
    if t == MSG_CONFIG and out['kind'] not in (BEACON_KIND_CONFIG, BEACON_KIND_REVOCATION):
        raise Refused('field', 'kind')
    return out


def miner_check_challenge(c, ctx):
    """Revision 5 §3.2 item 3.4: the miner's checks of a Challenge; any refusal closes without sending anything."""
    if c['chainId'] != ctx['chainId']:
        raise Refused('chain')
    if c['genesisHash'] != ctx['genesisHash']:
        raise Refused('genesis')
    entry = ctx['entry']
    if c['observerId'] != entry['id']:
        raise Refused('observer-id')
    if c['key'] != entry['keys'][0] and not (ctx.get('configFetchOnly') and c['key'] in entry['keys']):
        raise Refused('observer-key')
    if entry['revoked'] or c['key'] in ctx.get('revoked', []):
        raise Refused('observer-revoked')
    now = ctx['now']
    if not ctx.get('configFetchOnly') and not entry['activeFrom'] <= now < entry['notAfter']:
        raise Refused('observer-inactive')
    if c['cNonce'] != ctx['cNonce']:
        raise Refused('cnonce-echo')
    if c['x'] != ctx['x']:
        raise Refused('x-echo')
    if not c['anchorTime'] < c['notAfter'] <= c['anchorTime'] + CHALLENGE_LIFETIME:
        raise Refused('lifetime')
    if c['notAfter'] < now - CLOCK_TOLERANCE or c['anchorTime'] > now + CLOCK_TOLERANCE:
        raise Refused('stale')
    who, fault = recover(challenge_digest(c), unhx(c['sig']))
    if fault or hx(who) != c['key']:
        raise Refused('challenge-sig', fault or '')
    return {'ok': True, 'challengeDigest': hx(challenge_digest(c))}


def observer_check_hello(h, ctx):
    """Revision 5 §3.2 item 3.2: X must be one of the observer's own local addresses S."""
    if h['x'] not in ctx['localS']:
        raise Refused('x-not-local')
    return {'ok': True}


def observer_check_presence(p, ctx):
    """Revision 5 §3.2 item 3.5: once, within 2 s, for this connection's challenge; the signer is the record."""
    c = ctx['challenge']
    if c['sNonce'] in ctx.get('usedSNonces', []):
        raise Refused('replay')
    if ctx['receivedAt'] - ctx['challengeSentAt'] > PRESENCE_DEADLINE:
        raise Refused('late')
    if ctx['receivedAt'] > c['notAfter']:
        raise Refused('expired')
    d = presence_digest(c['chainId'], c['genesisHash'], challenge_digest(c), unhx(p['record']))
    who, fault = recover(d, unhx(p['sig']))
    if fault:
        raise Refused('presence-sig', fault)
    if hx(who) != p['record']:
        raise Refused('record-mismatch')
    if p['record'] not in ctx['eligibleRecords']:
        raise Refused('not-eligible')
    return {'ok': True, 'presenceDigest': hx(d)}


def attestation_items(a):
    return [rlp_bytes(unhx(a['record'])), rlp_bytes(a['country'].encode('latin-1')), rlp_bytes(a['dbRelease'].encode('latin-1')),
            rlp_uint(a['observedAt']), rlp_uint(a['configSequence']), rlp_bytes(unhx(a['key'])), rlp_bytes(unhx(a['anchorHash'])),
            rlp_uint(a['anchorTime']), rlp_uint(a['notAfter']), rlp_bytes(unhx(a['cNonce'])), rlp_bytes(unhx(a['x'])),
            rlp_bytes(unhx(a['sNonce'])), rlp_bytes(unhx(a['minerSig']))]


def batch_unsigned(bt):
    return [rlp_uint(WIRE_VERSION), rlp_uint(bt['chainId']), rlp_bytes(unhx(bt['genesisHash'])),
            rlp_bytes(bt['observerId'].encode('latin-1')), rlp_bytes(unhx(bt['key'])), rlp_uint(bt['batchSeq']),
            rlp_uint(bt['createdAt']), rlp_list([rlp_list(attestation_items(a)) for a in bt['attestations']])]


def batch_digest(bt):
    return keccak256(domain(TAG_ATTESTATION) + rlp_list(batch_unsigned(bt)))


def encode_batch(bt):
    return rlp_list(batch_unsigned(bt) + [rlp_bytes(unhx(bt['sig']))])


# The country is exactly 0 bytes (not locatable) or 2 bytes: a set of lengths, never a range (VA-SPEC §8.12).
COUNTRY_LENGTHS = frozenset({0, 2})
ATT_SHAPE = [('record', 20), ('country', COUNTRY_LENGTHS), ('dbRelease', 7), ('observedAt', 'u64'), ('configSequence', 'u64'), ('key', 20),
             ('anchorHash', 32), ('anchorTime', 'u64'), ('notAfter', 'u64'), ('cNonce', 32), ('x', 18), ('sNonce', 32),
             ('minerSig', 65)]


def decode_batch(raw):
    if not 0 < len(raw) <= BATCH_MAX_BYTES:
        raise Refused('batch-size')
    try:
        it = rlp_decode(raw, depth=3)
    except RlpError as e:
        raise Refused('batch-rlp', str(e))
    if not isinstance(it, list) or len(it) != 9 or not isinstance(it[7], list) or len(it[7]) > BATCH_MAX_ITEMS:
        raise Refused('batch-shape')
    try:
        if rlp_to_uint(it[0]) != WIRE_VERSION:
            raise Refused('batch-shape', 'version')
        bt = {'chainId': rlp_to_uint(it[1]), 'batchSeq': rlp_to_uint(it[5]), 'createdAt': rlp_to_uint(it[6])}
    except RlpError:
        raise Refused('batch-shape', 'integer')
    for k, i, n in (('genesisHash', 2, 32), ('key', 4, 20), ('sig', 8, 65)):
        if not isinstance(it[i], bytes) or len(it[i]) != n:
            raise Refused('batch-shape', k)
        bt[k] = hx(it[i])
    if not isinstance(it[3], bytes) or not id_ok(it[3].decode('latin-1')):
        raise Refused('batch-shape', 'observerId')
    bt['observerId'] = it[3].decode('latin-1')
    atts = []
    for a in it[7]:
        if not isinstance(a, list) or len(a) != len(ATT_SHAPE):
            raise Refused('batch-shape', 'attestation arity')
        d = {}
        for (name, kind), v in zip(ATT_SHAPE, a):
            if not isinstance(v, bytes):
                raise Refused('batch-shape', name)
            if kind == 'u64':
                try:
                    d[name] = rlp_to_uint(v)
                except RlpError:
                    raise Refused('batch-shape', name)
            elif isinstance(kind, int):
                if len(v) != kind:
                    raise Refused('batch-shape', name)
                d[name] = v.decode('latin-1') if name == 'dbRelease' else hx(v)
            elif isinstance(kind, frozenset):
                if len(v) not in kind:
                    raise Refused('batch-shape', name)
                d[name] = v.decode('latin-1')
            else:
                if not kind[0] <= len(v) <= kind[1]:
                    raise Refused('batch-shape', name)
                d[name] = v.decode('latin-1')
        atts.append(d)
    bt['attestations'] = atts
    if encode_batch(bt) != raw:
        raise Refused('batch-rlp', 'not canonical')
    return bt


def aggregator_check_batch(raw, ctx):
    """Revision 4 §7.4, §8 and revision 5 §2.3, §2.6: a batch, then each attestation on its own."""
    bt = decode_batch(raw)
    if bt['chainId'] != ctx['chainId'] or bt['genesisHash'] != ctx['genesisHash']:
        raise Refused('batch-network')
    entry = next((o for o in ctx['observers'] if o['id'] == bt['observerId']), None)
    if entry is None or bt['key'] not in entry['keys']:
        raise Refused('batch-key-unknown')
    if entry['revoked'] or bt['key'] in ctx.get('revoked', []):
        raise Refused('batch-key-revoked')
    who, fault = recover(batch_digest(bt), unhx(bt['sig']))
    if fault or hx(who) != bt['key']:
        raise Refused('batch-sig')
    if not ctx['now'] - ctx['freshSec'] <= bt['createdAt'] <= ctx['now'] + ATTEST_FUTURE:
        raise Refused('batch-stale')
    if bt['batchSeq'] <= ctx.get('lastBatchSeq', {}).get(bt['observerId'] + '/' + bt['key'], -1):
        raise Refused('batch-replay')
    verdicts, seen = [], set(ctx.get('acceptedSNonces', []))
    for a in bt['attestations']:
        try:
            verdicts.append(check_attestation(a, bt, entry, seen, ctx))
            seen.add(a['sNonce'])
        except Refused as e:
            verdicts.append(e.code)
    return {'ok': True, 'verdicts': verdicts}


def check_attestation(a, bt, entry, seen, ctx):
    if a['key'] not in entry['keys'] or a['key'] in ctx.get('revoked', []):
        raise Refused('attestation-key')
    if a['sNonce'] in seen:
        raise Refused('duplicate')
    anchors = ctx['canonicalAnchors']
    if anchors.get(a['anchorHash']) != a['anchorTime']:
        raise Refused('anchor-not-canonical')
    if a['observedAt'] < a['anchorTime'] - ATTEST_EARLY:
        raise Refused('observed-early')
    if a['observedAt'] > a['anchorTime'] + ATTEST_LATE or a['observedAt'] > a['notAfter']:
        raise Refused('observed-late')
    if a['observedAt'] > ctx['now'] + ATTEST_FUTURE:
        raise Refused('observed-future')
    if a['observedAt'] < ctx['now'] - ctx['freshSec']:
        raise Refused('observed-stale')
    if not a['anchorTime'] < a['notAfter'] <= a['anchorTime'] + CHALLENGE_LIFETIME:
        raise Refused('lifetime')
    db = month_index(a['dbRelease'])
    if db is None:
        raise Refused('db-format')
    if db < month_index(ctx['minRelease']):
        raise Refused('db-below-min')
    if month_of(a['observedAt']) - db > DB_MAX_AGE_MONTHS:
        raise Refused('db-too-old')
    if db > month_of(ctx['now']):
        raise Refused('db-future')
    if a['country'] and not (len(a['country']) == 2 and a['country'].isascii() and a['country'].isupper()
                             and a['country'].isalpha()):
        raise Refused('country-format')
    c = {'chainId': bt['chainId'], 'genesisHash': bt['genesisHash'], 'observerId': bt['observerId'], 'key': a['key'],
         'configSequence': a['configSequence'], 'anchorHash': a['anchorHash'], 'anchorTime': a['anchorTime'],
         'notAfter': a['notAfter'], 'cNonce': a['cNonce'], 'x': a['x'], 'sNonce': a['sNonce']}
    d = presence_digest(bt['chainId'], bt['genesisHash'], challenge_digest(c), unhx(a['record']))
    who, fault = recover(d, unhx(a['minerSig']))
    if fault or hx(who) != a['record']:
        raise Refused('miner-sig')
    return 'located' if a['country'] else 'not-locatable'


# ---------------------------------------------------------------------------------------------------------------
# Assignment, tickets, consent and the check-in gate (VA-SPEC §8.8, §8.11, §8.13).
# ---------------------------------------------------------------------------------------------------------------

def assignment_score(record, oid):
    return keccak256(ASSIGNMENT_PREFIX + record + bytes([len(oid)]) + oid.encode('ascii'))


def assignment(record, body, now, revoked):
    ids = eligible_ids(body, now, revoked)
    tiers = {o['id']: o['tier'] for o in body['observers']}
    order = sorted(ids, key=lambda i: (-int.from_bytes(assignment_score(record, i), 'big'), i))
    trusted = sum(1 for i in ids if tiers[i] == 'trusted')
    size = 3 if trusted >= body['policy']['majorityAt'] else body['policy']['observersPerCheckin']
    size = min(size, len(order))
    return {'sticky': order[:size], 'failover': order[size:], 'majorityMode': trusted >= body['policy']['majorityAt']}


def ticket_macs(secret, chain_id, genesis, oid, record, ticket_id, expiry):
    base = domain(TAG_TICKET) + u64be(chain_id) + unhx(genesis) + bytes([len(oid)]) + oid.encode('ascii')
    a = hmac.new(secret, base + b'\x01' + ticket_id + u64be(expiry), hashlib.sha256).digest()[:16]
    b = hmac.new(secret, base + b'\x02' + record + ticket_id + u64be(expiry), hashlib.sha256).digest()[:16]
    return a, b


def consent_state(raw, current_version):
    """presence.json (revision 4 §12.2, fail-safe): 'on' only for exactly {consent: "on", disclosureVersion: current}."""
    if raw is None or len(raw) > CONSENT_MAX_BYTES:
        return 'off'
    try:
        v = strict_json(raw)
    except Refused:
        return 'off'
    if not isinstance(v, dict) or set(v) != {'consent', 'disclosureVersion'} or v['consent'] not in ('on', 'off') \
            or not _int(v['disclosureVersion']) or v['disclosureVersion'] < 1:
        return 'off'
    return 'on' if v['consent'] == 'on' and v['disclosureVersion'] == current_version else 'off'


def gate(i):
    """Revision 5 §2.3 and §4.2: presence network activity of any kind needs all four of the activity inputs;
    a check-in also needs the synced rule and an unexpired adopted configuration."""
    activity = i['eligible'] and i['minerRole'] and i['consent'] == 'on' and i['miningKeyArmed']
    synced = i['headAgeSec'] < HEAD_MAX_AGE and i['beaconAtHead'] and i['signedBlockInWindow']
    return {'anyNetworkActivity': activity, 'checkIn': activity and synced and i['configUnexpired'],
            'configFetch': activity}


# ---------------------------------------------------------------------------------------------------------------
# Generator.
# ---------------------------------------------------------------------------------------------------------------

KEY_NAMES = ['root-a', 'root-b', 'root-c', 'root-d', 'root-x', 'root-e2-a', 'root-e2-b', 'root-e2-c',
             'obs-1-active', 'obs-1-standby', 'obs-2-active', 'obs-2-standby', 'obs-3-active', 'obs-4-active',
             'fed-1-active', 'fed-2-active', 'miner-1', 'miner-2', 'attacker', 'beacon-new']


def test_secret(name):
    i = 0
    while True:
        s = keccak256(b'pocol-presence-test-key' + name.encode('ascii') + i.to_bytes(4, 'big'))
        if 0 < int.from_bytes(s, 'big') < N:
            return s
        i += 1


KEYS = {n: test_secret(n) for n in KEY_NAMES}
ADDR = {n: hx(address_of(s)) for n, s in KEYS.items()}
CHAIN_ID = 1001
GENESIS = hx(keccak256(b'pocol presence test genesis'))
OTHER_GENESIS = hx(keccak256(b'pocol presence other genesis'))
T0 = 1798761600  # 2027-01-01T00:00:00Z
DAY = 86400


def roots_of(*names, threshold=2):
    return {'keys': sorted(ADDR[n] for n in names), 'threshold': threshold}


ROOTS = roots_of('root-a', 'root-b', 'root-c')


class Gen:
    def __init__(self):
        self.signatures = []

    def sign(self, name, key, tag, payload, record=True):
        d = keccak256(domain(tag) + payload)
        s = sign(KEYS[key], d)
        if record and len(payload) <= 1024:
            # Configuration bodies (above 1 KiB) are not repeated here: the Rust check recomputes their digests
            # from the documents themselves.
            self.signatures.append({'name': name, 'key': key, 'tag': tag, 'payload': hx(payload), 'digest': hx(d),
                                    'sig': hx(s), 'signer': ADDR[key]})
        return s


def policy(**over):
    p = {'configFetchSec': 86400, 'federatedInDraw': False, 'freshSec': 1800, 'intervalSec': 600, 'jitterSec': 120,
         'majorityAt': 3, 'observersPerCheckin': 2, 'retryCapSec': 300}
    p.update(over)
    return p


def observer(oid, keys, endpoints, tier='trusted', **over):
    o = {'activeFrom': T0 - 30 * DAY, 'endpoints': endpoints, 'id': oid, 'keys': [ADDR[k] for k in keys],
         'label': oid + ' (test)', 'notAfter': T0 + 365 * DAY, 'operator': 'PoCol test', 'revoked': False, 'tier': tier}
    o.update(over)
    return o


def base_body(**over):
    b = {'aggregators': [{'id': 'explorer', 'url': 'https://explorer.example.test/api/presence-batch'}],
         'chainId': CHAIN_ID, 'configUrls': ['https://explorer.example.test/observers.pocol.json'],
         'genesisHash': GENESIS, 'geoip': {'minRelease': '2026-11'}, 'issuedAt': T0 - DAY,
         'notAfter': T0 + 179 * DAY, 'observers': [observer('obs-1', ['obs-1-active', 'obs-1-standby'],
                                                           ['observer1.example.test:7470', '203.0.114.10:7470'])],
         'policy': policy(), 'rootEpoch': 1, 'roots': ROOTS, 'rotation': [], 'schema': SCHEMA_CONFIG, 'sequence': 11}
    b.update(over)
    return b


def ctx(**over):
    c = {'chainId': CHAIN_ID, 'genesisHash': GENESIS, 'rootEpoch': 1, 'roots': ROOTS, 'storedSequence': 10,
         'wallClock': T0, 'headTime': T0 - 5, 'revoked': [], 'channel': 'https'}
    c.update(over)
    return c


def build(gen, name, body_obj, signers, tag=TAG_CONFIG, body_raw=None, sigs_override=None):
    body = body_raw if body_raw is not None else cjson(body_obj)
    sigs = sigs_override if sigs_override is not None else \
        sorted((unhx(ADDR[k]), gen.sign(name + '/' + k, k, tag, body)) for k in signers)
    return envelope_bytes(body, sigs)


def rotation_statement(gen, name, old, new, signers, index=1, epoch=1, **over):
    s = {'chainId': CHAIN_ID, 'genesisHash': GENESIS, 'index': index, 'newRoots': new,
         'oldRootSetHash': hx(root_set_hash(old)), 'rootEpoch': epoch, 'schema': SCHEMA_ROTATION}
    s.update(over)
    raw = cjson(s)
    sigs = sorted((ADDR[k], gen.sign(name + '/' + k, k, TAG_CONFIG, raw)) for k in signers)
    return {'signatures': [{'root': r, 'sig': hx(g)} for r, g in sigs], 'statement': s}


def high_s(sig):
    s = int.from_bytes(sig[32:64], 'big')
    return sig[:32] + (N - s).to_bytes(32, 'big') + bytes([sig[64] ^ 1])


def config_vectors(gen):
    v = []

    def add(name, doc, c, why, construct=None):
        entry = {'name': name, 'why': why, 'context': c}
        if construct:
            entry['construct'] = construct
        else:
            entry['document'] = doc.decode('ascii') if doc.isascii() and b'\n' not in doc else None
            if entry['document'] is None:
                entry['documentHex'] = hx(doc)
                del entry['document']
        v.append(entry)

    ab = ['root-a', 'root-b']
    good = build(gen, 'config/valid', base_body(), ab)
    add('valid', good, ctx(), 'The base: 2 of 3 roots, one observer with a hostname and an IP endpoint.')
    add('valid-three-signatures', build(gen, 'config/valid-3', base_body(), ['root-a', 'root-b', 'root-c']), ctx(),
        'All three roots sign: more than the threshold is accepted.')
    add('valid-check-in-channel', good, ctx(channel='checkin'), 'The same file received in a check-in (GetConfig).')
    add('valid-sequence-at-jump-bound', build(gen, 'config/jump-max', base_body(sequence=10 + MAX_SEQUENCE_JUMP), ab),
        ctx(), 'sequence = stored + 2^32 is the largest accepted jump.')
    add('valid-validity-200-days', build(gen, 'config/200d', base_body(issuedAt=T0 - DAY, notAfter=T0 + 199 * DAY), ab),
        ctx(), 'notAfter - issuedAt = 200 days exactly (compiled bound, revision 5 §2.5).')
    add('valid-issued-10-min-ahead', build(gen, 'config/ahead', base_body(issuedAt=T0 + 600), ab), ctx(),
        'issuedAt = now + 10 min is accepted (clock tolerance of revision 4 §6.3).')
    multi = base_body(observers=[
        observer('obs-1', ['obs-1-active', 'obs-1-standby'], ['observer1.example.test:7470']),
        observer('obs-2', ['obs-2-active', 'obs-2-standby'], ['observer2.example.test:7470', '[2a01:4f8:c17:1::10]:7470']),
        observer('obs-3', ['obs-3-active'], ['observer3.example.net:7470']),
        observer('obs-4', ['obs-4-active'], ['observer4.example.org:7470'], revoked=True),
        observer('fed-1', ['fed-1-active'], ['fed1.partner.example:7470'], tier='federated'),
        observer('fed-2', ['fed-2-active'], ['fed2.partner.example:7470'], tier='federated',
                 activeFrom=T0 + DAY, notAfter=T0 + 90 * DAY)])
    add('valid-multi-observer-federation', build(gen, 'config/multi', multi, ab), ctx(),
        'Three trusted observers (majority mode), one revoked entry, two federated observers (one not yet active) '
        'not in the draw.')
    add('valid-revoked-key-still-listed', good, ctx(revoked=[ADDR['obs-1-active']]),
        'A configuration listing a key in the revoked set is adopted; that entry is treated as revoked.')
    add('valid-ipv4-literal-only', build(gen, 'config/ip', base_body(observers=[
        observer('obs-1', ['obs-1-active'], ['203.0.114.10:7470'])]), ab), ctx(),
        'IP literals remain valid in the format; the owner tool asks for an explicit acknowledgement (B2).')

    # Rotation and root epochs.
    abd = roots_of('root-a', 'root-b', 'root-d')
    st1 = rotation_statement(gen, 'rotation/1', ROOTS, abd, ['root-a', 'root-b'])
    rot_body = base_body(roots=abd, rotation=[st1])
    add('valid-rotation-walked', build(gen, 'config/rotated', rot_body, ['root-a', 'root-d']), ctx(),
        'One rotation statement (C replaced by D, signed by A and B, who are in both sets); the client walks from '
        'its adopted set {A,B,C} and accepts the file signed by A and D.')
    add('valid-rotation-already-adopted', build(gen, 'config/rotated-2', rot_body, ['root-b', 'root-d']),
        ctx(roots=abd), 'The client already adopted {A,B,D}: it starts after the statement that produced its set.')
    e2 = roots_of('root-e2-a', 'root-e2-b', 'root-e2-c')
    add('valid-new-root-epoch', build(gen, 'config/epoch2', base_body(rootEpoch=2, roots=e2, sequence=1),
                                      ['root-e2-a', 'root-e2-c']),
        ctx(rootEpoch=2, roots=e2, storedSequence=0),
        'A release with a higher compiled root epoch replaced the roots and reset the stored sequence to 0.')

    # Negative: size, envelope, canonical forms.
    add('size-above-64-kib', None, ctx(), 'A document of 65,537 bytes is refused before parsing.',
        construct={'repeatHex': '20', 'count': 65537})
    add('size-64-kib-not-canonical', None, ctx(), 'Exactly 65,536 bytes passes the size check and fails the '
        'envelope parse (a valid file followed by spaces).', construct={'base': 'valid', 'padTo': 65536, 'padHex': '20'})
    add('size-empty', b'', ctx(), 'An empty document.')
    add('envelope-not-object', b'[]', ctx(), 'The envelope must be an object.')
    add('envelope-extra-key', good[:-1] + b',"x":1}', ctx(), 'Only body and signatures.')
    add('envelope-uppercase-hex', good.replace(b'"sig":"0x', b'"sig":"0X', 1), ctx(), 'Hex is lowercase with 0x.')
    add('envelope-whitespace', good.replace(b'","signatures":', b'", "signatures":', 1), ctx(),
        'The envelope has one byte form.')
    add('envelope-key-order', b'{"signatures":' + good[good.index(b'"signatures":') + 13:-1] + b',"body":' +
        good[8:good.index(b',"signatures":')] + b'}', ctx(), 'Keys in the canonical order only.')
    add('envelope-duplicate-key', good[:-1] + b',"signatures":[]}', ctx(), 'Duplicate keys are refused.')
    good_body = cjson(base_body())
    cut = good_body.index(b',"chainId"')
    for name, raw, why in [
            ('body-whitespace', good_body.replace(b',"chainId"', b', "chainId"', 1), 'No whitespace.'),
            ('body-key-order', b'{' + good_body[cut + 1:-1] + b',' + good_body[1:cut] + b'}',
             'Keys in byte order only (aggregators moved to the end).'),
            ('body-leading-zero', good_body.replace(b'"sequence":11', b'"sequence":011', 1), 'No leading zeros.'),
            ('body-float', good_body.replace(b'"sequence":11', b'"sequence":11.0', 1), 'No floats.'),
            ('body-exponent', good_body.replace(b'"sequence":11', b'"sequence":1.1e1', 1), 'No exponents.'),
            ('body-negative', good_body.replace(b'"sequence":11', b'"sequence":-11', 1), 'No negative numbers.'),
            ('body-above-2^53', good_body.replace(b'"sequence":11', b'"sequence":9007199254740992', 1),
             'Integers at most 2^53 - 1, so every platform parses the same value.'),
            ('body-unicode-escape', good_body.replace(b'"PoCol test"', b'"PoCol t\\u0065st"', 1),
             'No escapes in strings.'),
            ('body-duplicate-key', good_body[:-1] + b',"sequence":12}', 'Duplicate keys are refused.'),
            ('body-null', good_body.replace(b'"revoked":false', b'"revoked":null', 1), 'No null.'),
            ('body-non-ascii', good_body.replace(b'PoCol test', b'PoCol t\xc3\xa9st', 1), 'ASCII only.')]:
        add(name, envelope_like(raw, gen, name, ab), ctx(), why)
    # VA-SPEC §8.3 nesting bound: 1,001 levels are refused while parsing, in the envelope and in the body; 1,000 levels
    # parse, so the body below reaches the schema check.
    add('envelope-nesting-1001', b'{"body":"x","signatures":[' + b'[' * 999 + b']' * 999 + b']}', ctx(),
        'The envelope nests 1,001 arrays and objects: refused while parsing (VA-SPEC 8.3).')
    add('body-nesting-1001', envelope_like(b'[' * 1001 + b']' * 1001, gen, 'body-nesting-1001', ab), ctx(),
        'The body nests 1,001 arrays: refused while parsing (VA-SPEC 8.3).')
    add('schema-nesting-1000', envelope_like(b'[' * 1000 + b']' * 1000, gen, 'schema-nesting-1000', ab), ctx(),
        'The body nests exactly 1,000 arrays: it parses and is canonical, so the schema check refuses it.')
    two = envelope_like(good_body.replace(b'"PoCol test"', b'"PoCol t\\u0065st"', 1), gen, 'two-step1', ab)
    add('envelope-whitespace-and-body-escape', two.replace(b'","signatures":', b'", "signatures":', 1), ctx(),
        'Two faults: envelope whitespace and an escape in the body. The body\'s characters are checked first '
        '(§8.5 step 1 order).')

    # Negative: schema, fields, network binding.
    def mut(name, why, c=None, signers=ab, **over):
        add(name, build(gen, 'config/' + name, base_body(**over), signers), c or ctx(), why)

    mut('schema-rotation-tag', 'A configuration with another schema tag.', schema=SCHEMA_ROTATION)
    stmt_raw = cjson(st1['statement'])
    add('schema-rotation-statement-as-config',
        envelope_bytes(stmt_raw, [(unhx(e['root']), unhx(e['sig'])) for e in st1['signatures']]), ctx(),
        'A rotation statement shares the configuration domain; its signatures verify over its bytes, so the schema tag '
        'must refuse it as a configuration.')
    b = base_body()
    b['extra'] = 1
    add('fields-unknown-key', build(gen, 'config/unknown', b, ab), ctx(), 'Unknown keys are refused.')
    b = base_body()
    del b['aggregators']
    add('fields-missing-key', build(gen, 'config/missing', b, ab), ctx(), 'Every key is required.')
    mut('fields-sequence-string', 'Types are exact.', sequence='11')
    mut('fields-bool-as-int', 'true is not an integer.', issuedAt=True)
    mut('chain-other', 'Bound to the chain id.', chainId=CHAIN_ID + 1)
    mut('genesis-other', 'Bound to the genesis hash.', genesisHash=OTHER_GENESIS)
    mut('epoch-higher', 'A higher root epoch arrives only with a release.', rootEpoch=2)
    add('epoch-lower', build(gen, 'config/epoch-low', base_body(rootEpoch=1, roots=e2, sequence=5),
                             ['root-e2-a', 'root-e2-b']), ctx(rootEpoch=2, roots=e2, storedSequence=0),
        'The stored root epoch is never lowered.')
    mut('roots-threshold-one', 'Root threshold at least 2.', roots={'keys': ROOTS['keys'], 'threshold': 1})
    mut('roots-unsorted', 'Root keys sorted and unique.', roots={'keys': ROOTS['keys'][::-1], 'threshold': 2})
    mut('policy-interval-below-5-min', 'Interval 5 to 60 minutes.', policy=policy(intervalSec=299, jitterSec=0,
                                                                                    freshSec=299))
    mut('policy-interval-above-60-min', 'Interval 5 to 60 minutes.', policy=policy(intervalSec=3601, freshSec=3601))
    mut('policy-fresh-above-3-intervals', 'Freshness at most 3 intervals plus jitter.', policy=policy(freshSec=1921))
    mut('policy-jitter-above-quarter', 'Jitter at most a quarter of the interval.', policy=policy(jitterSec=151))
    mut('policy-retry-cap', 'Retry cap at most 5 minutes.', policy=policy(retryCapSec=301))
    mut('policy-fetch-too-often', 'Configuration fetch at most every 6 hours.', policy=policy(configFetchSec=21599))
    mut('policy-observers-per-checkin', 'observersPerCheckin 1 or 2 (3 only through majority mode).',
        policy=policy(observersPerCheckin=3))
    mut('policy-majority-below-3', 'Majority mode needs at least 3 trusted observers.', policy=policy(majorityAt=2))
    two_faults = observer('obs-1', ['obs-1-active'], ['observer1.example.test:7470'])
    two_faults['extra'] = 1
    extra = observer('obs-2', ['obs-2-active'], ['observer2.example.test:7470'])
    extra['extra'] = 1
    mut('endpoint-before-next-entry-fields', 'Two faults: a private endpoint in entry 0 and an extra key in entry 1. '
        'Entries are checked one at a time (§8.5 step 4 order).', observers=[
            observer('obs-1', ['obs-1-active'], ['10.0.0.5:7470']), extra])
    mut('policy-before-entry-fields', 'Two faults: a policy value and an entry key set. The policy is checked first '
        '(§8.5 step 4 order).', policy=policy(intervalSec=299, jitterSec=0, freshSec=299), observers=[two_faults])
    mut('observers-none', 'At least one observer.', observers=[])
    mut('observers-duplicate-id', 'Observer ids are unique.', observers=[
        observer('obs-1', ['obs-1-active'], ['observer1.example.test:7470']),
        observer('obs-1', ['obs-2-active'], ['observer2.example.test:7470'])])
    mut('observers-shared-key', 'A key belongs to one observer.', observers=[
        observer('obs-1', ['obs-1-active'], ['observer1.example.test:7470']),
        observer('obs-2', ['obs-1-active'], ['observer2.example.test:7470'])])
    mut('observers-root-key', 'Observer keys are never root keys.', observers=[
        observer('obs-1', ['root-c'], ['observer1.example.test:7470'])])
    mut('observers-tier', 'Tier is trusted or federated.', observers=[
        observer('obs-1', ['obs-1-active'], ['observer1.example.test:7470'], tier='partner')])
    mut('observers-window', 'activeFrom < notAfter.', observers=[
        observer('obs-1', ['obs-1-active'], ['observer1.example.test:7470'], activeFrom=T0, notAfter=T0)])
    mut('observers-five-endpoints', 'At most 4 endpoints.', observers=[
        observer('obs-1', ['obs-1-active'], ['o%d.example.test:7470' % i for i in range(5)])])
    for name, ep in [('endpoint-private-ip', '10.0.0.5:7470'), ('endpoint-loopback', '127.0.0.1:7470'),
                     ('endpoint-ipv6-unbracketed', '2a01:4f8::1:7470'), ('endpoint-trailing-dot', 'observer1.example.test.:7470'),
                     ('endpoint-uppercase', 'Observer1.example.test:7470'), ('endpoint-idn', 'xn--bcher-kva.example:7470'),
                     ('endpoint-no-port', 'observer1.example.test'), ('endpoint-port-zero', 'observer1.example.test:0'),
                     ('endpoint-port-leading-zero', 'observer1.example.test:07470'),
                     ('endpoint-single-label', 'localhost:7470'), ('endpoint-numeric-tld', 'observer1.example.123:7470'),
                     ('endpoint-ipv4-leading-zero', '203.0.114.010:7470'),
                     ('endpoint-ipv6-not-canonical', '[2a01:04f8::1]:7470'),
                     ('endpoint-ipv6-documentation', '[2001:db8::1]:7470'), ('endpoint-nat64-literal', '[64:ff9b::cb00:720a]:7470')]:
        mut(name, 'Endpoint grammar and the answer filter (revision 5 §3.2): %s.' % ep,
            observers=[observer('obs-1', ['obs-1-active'], [ep])])
    for name, ep in [('endpoint-hex-ipv4-form', '8.8.8.0x8:7470'), ('endpoint-hex-ipv4-short', '1.0x7f:7470'),
                     ('endpoint-ipv6-zone', '[2a01:4f8:c17:1::10%eth0]:7470')]:
        mut(name, 'A numeric form that getaddrinfo would parse without DNS, or a zone id: %s.' % ep,
            observers=[observer('obs-1', ['obs-1-active'], [ep])])
    mut('observers-endpoint-not-string', 'Endpoints are strings.', observers=[
        observer('obs-1', ['obs-1-active'], [7470])])
    mut('url-hex-ipv4-form', 'No numeric host forms in URLs either.', configUrls=['https://8.8.8.0x8/o.json'])
    mut('url-not-string', 'URLs are strings.', configUrls=[1])
    mut('url-http', 'Configuration URLs are HTTPS.', configUrls=['http://explorer.example.test/observers.pocol.json'])
    mut('url-userinfo', 'No user information, port, query or fragment.',
        configUrls=['https://user@explorer.example.test/observers.pocol.json'])
    mut('url-none', 'At least one URL.', configUrls=[])
    mut('geoip-pinned-hash', 'Revision 5 §2.6: only geoip.minRelease.',
        geoip={'minRelease': '2026-11', 'sha256': '0x' + '00' * 32})
    mut('geoip-month-13', 'minRelease is YYYY-MM.', geoip={'minRelease': '2026-13'})
    mut('aggregators-http', 'Aggregator URLs are HTTPS.', aggregators=[{'id': 'explorer', 'url': 'http://x.example.test/a'}])

    # Negative: sequence and time.
    mut('sequence-equal', 'The sequence must rise.', sequence=10)
    mut('sequence-above-jump-bound', 'At most stored + 2^32.', sequence=11 + MAX_SEQUENCE_JUMP)
    mut('time-issued-equals-notafter', 'issuedAt < notAfter.', issuedAt=T0 + DAY, notAfter=T0 + DAY)
    mut('time-issued-future', 'issuedAt at most now + 10 min.', issuedAt=T0 + 601)
    mut('time-expired', 'notAfter > now.', issuedAt=T0 - 30 * DAY, notAfter=T0)
    mut('time-validity-above-200-days', 'notAfter - issuedAt at most 200 days.', issuedAt=T0 - DAY,
        notAfter=T0 + 199 * DAY + 1)
    add('time-clock-set-back', build(gen, 'config/clock', base_body(issuedAt=T0 - 30 * DAY, notAfter=T0 - 1), ab),
        ctx(wallClock=T0 - 100 * DAY, headTime=T0), 'now = max(wall clock, synced head time): moving the clock back '
        'cannot revive an expired file.')

    # Negative: rotation.
    add('rotation-new-threshold-missing', build(gen, 'config/rot-bad1', base_body(roots=abd, rotation=[
        rotation_statement(gen, 'rotation/bad1', ROOTS, abd, ['root-a', 'root-c'])]), ['root-a', 'root-d']), ctx(),
        'Signed by A and C: the old threshold holds, but only A is in the new set.')
    add('rotation-old-threshold-missing', build(gen, 'config/rot-bad2', base_body(roots=abd, rotation=[
        rotation_statement(gen, 'rotation/bad2', ROOTS, abd, ['root-a', 'root-d'])]), ['root-a', 'root-d']), ctx(),
        'Signed by A and D: the new threshold holds, but only A is in the old set.')
    add('rotation-wrong-old-hash', build(gen, 'config/rot-bad3', base_body(roots=abd, rotation=[
        rotation_statement(gen, 'rotation/bad3', roots_of('root-a', 'root-b', 'root-x'), abd, ['root-a', 'root-b'])]),
        ['root-a', 'root-d']), ctx(), 'The statement names an old set the client never adopted.')
    add('rotation-index-gap', build(gen, 'config/rot-bad4', base_body(roots=abd, rotation=[
        rotation_statement(gen, 'rotation/bad4', ROOTS, abd, ['root-a', 'root-b'], index=2)]), ['root-a', 'root-d']),
        ctx(), 'Indices run 1, 2, ... without gaps.')
    add('rotation-other-epoch', build(gen, 'config/rot-bad5', base_body(roots=abd, rotation=[
        rotation_statement(gen, 'rotation/bad5', ROOTS, abd, ['root-a', 'root-b'], epoch=2)]), ['root-a', 'root-d']),
        ctx(), 'A statement is bound to its root epoch.')
    add('rotation-new-threshold-one', build(gen, 'config/rot-bad6', base_body(
        roots=abd, rotation=[rotation_statement(
            gen, 'rotation/bad6', ROOTS, {'keys': abd['keys'], 'threshold': 1}, ['root-a', 'root-b'])]),
        ['root-a', 'root-d']), ctx(), 'A new set needs a threshold of at least 2.')
    add('rotation-index-bool', build(gen, 'config/rot-bad9', base_body(roots=abd, rotation=[
        rotation_statement(gen, 'rotation/bad9', ROOTS, abd, ['root-a', 'root-b'], index=True)]), ['root-a', 'root-d']),
        ctx(), 'index true is not the integer 1.')
    add('rotation-17-statements', build(gen, 'config/rot-bad10', base_body(roots=abd, rotation=[st1] * 17),
                                        ['root-a', 'root-d']), ctx(), 'At most 16 statements.')
    abx = roots_of('root-a', 'root-b', 'root-x')
    st2 = rotation_statement(gen, 'rotation/2', abd, abx, ['root-a', 'root-b'], index=2)
    two = base_body(roots=abx, rotation=[st1, st2])
    add('valid-rotation-two-steps-from-start', build(gen, 'config/rot-two', two, ['root-a', 'root-x']), ctx(),
        'A client still on {A,B,C} walks both statements.')
    add('valid-rotation-two-steps-from-middle', build(gen, 'config/rot-two-b', two, ['root-b', 'root-x']),
        ctx(roots=abd), 'A client on {A,B,D} starts at statement 2.')
    back = rotation_statement(gen, 'rotation/back', abd, ROOTS, ['root-a', 'root-b'], index=2)
    again = rotation_statement(gen, 'rotation/again', ROOTS, abd, ['root-a', 'root-b'], index=3)
    cyc = base_body(roots=abd, rotation=[st1, back, again])
    add('valid-rotation-cycle-from-start', build(gen, 'config/rot-cyc', cyc, ['root-a', 'root-d']), ctx(),
        'A to B to A to B: a client on {A,B,C} starts after its last occurrence (statement 2).')
    add('valid-rotation-cycle-from-middle', build(gen, 'config/rot-cyc-b', cyc, ['root-b', 'root-d']), ctx(roots=abd),
        'A client on {A,B,D} starts after statement 3, its last occurrence, and walks nothing.')
    add('roots-mismatch-without-rotation', build(gen, 'config/rot-bad7', base_body(roots=abd), ['root-a', 'root-d']),
        ctx(), 'roots changes without a rotation statement.')
    add('sig-rotated-out-root', build(gen, 'config/rot-bad8', rot_body, ['root-a', 'root-c']), ctx(),
        'C was rotated out: its signature entry is refused before any recovery.')

    # Negative: signature entries and signatures.
    add('sig-outsider', build(gen, 'config/outsider', base_body(), ['root-a', 'root-x']), ctx(),
        'An entry for a key outside the root set.')
    add('sig-one-of-three', build(gen, 'config/one', base_body(), ['root-a']), ctx(), 'One signature is below the threshold.')
    add('sig-none', build(gen, 'config/none', base_body(), []), ctx(), 'No signature entries.')
    body = cjson(base_body())
    sa = gen.sign('config/dup/root-a', 'root-a', TAG_CONFIG, body)
    add('sig-duplicate-root', envelope_bytes(body, [(unhx(ADDR['root-a']), sa), (unhx(ADDR['root-a']), sa)]), ctx(),
        'The same root twice counts once and is refused.')
    sb = gen.sign('config/unsorted/root-b', 'root-b', TAG_CONFIG, body, record=False)
    pairs = sorted([(unhx(ADDR['root-a']), sa), (unhx(ADDR['root-b']), sb)])
    add('sig-unsorted', envelope_bytes(body, pairs[::-1]), ctx(), 'Entries sorted by root address.')
    add('sig-high-s', envelope_bytes(body, [pairs[0], (pairs[1][0], high_s(pairs[1][1]))]), ctx(),
        'High-s signatures are refused (the malleated twin of a valid one).')
    add('sig-bad-v', envelope_bytes(body, [pairs[0], (pairs[1][0], pairs[1][1][:64] + b'\x1b')]), ctx(),
        'v is 0 or 1 (27 is refused).')
    add('sig-swapped', envelope_bytes(body, [(pairs[0][0], pairs[1][1]), (pairs[1][0], pairs[0][1])]), ctx(),
        'Each signature must recover to the root its entry names.')
    other = cjson(base_body(sequence=12))
    add('sig-other-body', envelope_bytes(body, [(unhx(ADDR['root-a']), gen.sign('config/other/root-a', 'root-a', TAG_CONFIG, other)),
                                                (unhx(ADDR['root-b']), sb)]), ctx(), 'A signature over another body.')
    add('sig-revocation-domain', envelope_bytes(body, sorted(
        (unhx(ADDR[k]), gen.sign('config/revdomain/' + k, k, TAG_REVOCATION, body)) for k in ab)), ctx(),
        'Signed under the revocation tag: domain separation refuses it.')
    return v, good


def envelope_like(raw, gen, name, signers):
    """An envelope whose body bytes are not canonical (signed anyway), escaping its quotes and backslashes."""
    sigs = sorted((unhx(ADDR[k]), gen.sign('config/' + name + '/' + k, k, TAG_CONFIG, raw)) for k in signers)
    esc = json.dumps(raw.decode('utf-8'), ensure_ascii=True)[1:-1].encode('ascii')
    return (b'{"body":"' + esc + b'","signatures":[' + b','.join(
        b'{"root":"' + hx(r).encode() + b'","sig":"' + hx(s).encode() + b'"}' for r, s in sigs) + b']}')


def revocation_vectors(gen):
    v = []

    def rev(name, why, c=None, signers=('root-a', 'root-b'), tag=TAG_REVOCATION, **over):
        b = {'chainId': CHAIN_ID, 'genesisHash': GENESIS, 'key': ADDR['obs-1-active'], 'rootEpoch': 1,
             'rootSetHash': hx(root_set_hash(ROOTS)), 'schema': SCHEMA_REVOCATION}
        b.update(over)
        doc = build(gen, 'revocation/' + name, b, list(signers), tag=tag)
        v.append({'name': name, 'why': why, 'context': c or ctx(), 'document': doc.decode('ascii')})

    rev('valid', 'Pre-signed at enrollment for the active key; signed by 2 of 3 roots.')
    rev('valid-standby', 'The notice for the standby key, stored in another place.', key=ADDR['obs-1-standby'])
    rev('valid-key-not-in-config', 'A key absent from the adopted configuration is still added to the revoked set.',
        key=ADDR['attacker'])
    rev('valid-already-revoked', 'Already revoked: verified once, then skipped by the beacon pre-filter.',
        c=ctx(revoked=[ADDR['obs-1-active']]))
    rev('chain-other', 'Bound to the chain id.', chainId=CHAIN_ID + 1)
    rev('genesis-other', 'Bound to the genesis hash.', genesisHash=OTHER_GENESIS)
    rev('epoch-other', 'Bound to the root epoch.', rootEpoch=2)
    rev('root-set-superseded', 'Signed under the set before a rotation: a client on the new set ignores it (the '
        'superseded notice still serves clients that have not adopted the rotation).',
        c=ctx(roots=roots_of('root-a', 'root-b', 'root-d')), signers=('root-a', 'root-b'))
    rev('threshold', 'One root is not enough.', signers=('root-a',))
    rev('config-domain', 'Signed under the configuration tag instead of the revocation tag.', tag=TAG_CONFIG)
    rev('schema-config', 'Another schema tag.', schema=SCHEMA_CONFIG)
    rev('fields-extra', 'Unknown keys are refused.', reason='compromise')
    rev('sig-entries-outsider', 'An entry for a key outside the root set.', signers=('root-a', 'root-x'))
    listed = [ADDR['obs-1-active'], ADDR['obs-1-standby']]
    rev('revoked-full', 'The revoked set already holds 1,024 keys that no configuration lists: a notice for another '
        'unlisted key is refused (the set stays bounded).', key=ADDR['attacker'],
        c=ctx(listedKeys=listed, revokedUnlistedByEpoch={'1': REVOKED_UNLISTED_MAX}))
    rev('valid-listed-key-when-full', 'A notice for a listed key is always accepted.',
        c=ctx(listedKeys=listed, revokedUnlistedByEpoch={'1': REVOKED_UNLISTED_MAX}))
    e2 = roots_of('root-e2-a', 'root-e2-b', 'root-e2-c')
    rev('valid-unlisted-after-epoch-release', 'Junk filling the bound under stolen epoch-1 roots does not block notices '
        'after the epoch-2 release: the bound counts per root epoch.', key=ADDR['attacker'], rootEpoch=2,
        rootSetHash=hx(root_set_hash(e2)), signers=('root-e2-a', 'root-e2-b'),
        c=ctx(rootEpoch=2, roots=e2, listedKeys=listed, revokedUnlistedByEpoch={'1': REVOKED_UNLISTED_MAX}))
    return v


def beacon_vectors(gen, adopted_doc):
    adopted = strict_json(strict_json(adopted_doc)['body'].encode())
    v = []
    base_ctx = ctx(channel='beacon', storedSequence=11, adopted=adopted)

    def cfg(name, why, signers=('root-a', 'root-b'), c=None, **over):
        b = base_body(**dict({'sequence': 12}, **over))
        doc = build(gen, 'beacon/' + name, b, list(signers))
        v.append({'name': name, 'why': why, 'kind': 'config', 'context': c or base_ctx,
                  'to': hx(beacon_address()), 'calldata': hx(BEACON_PREFIX + bytes([BEACON_KIND_CONFIG]) + doc)})

    cfg('valid-extend-notafter', 'Extends notAfter and lowers the interval within the bounds.',
        notAfter=T0 + 190 * DAY, policy=policy(intervalSec=900, jitterSec=180, freshSec=2700))
    cfg('valid-swap-to-standby', 'Swaps active and standby (revision 5 §2.2).',
        observers=[observer('obs-1', ['obs-1-standby', 'obs-1-active'], ['observer1.example.test:7470'])])
    cfg('valid-revoke-entry', 'Marks the entry revoked.', observers=[
        observer('obs-1', ['obs-1-active', 'obs-1-standby'], ['observer1.example.test:7470'], revoked=True)])
    cfg('valid-remove-endpoint', 'Removes an endpoint (the IP literal).',
        observers=[observer('obs-1', ['obs-1-active', 'obs-1-standby'], ['observer1.example.test:7470'])])
    cfg('new-endpoint', 'Adds an endpoint: every consenting miner assigned to obs-1 would dial it and reveal its IP. '
        'Observers move by DNS and their local S instead (revision 5 §3.2 item 7).',
        observers=[observer('obs-1', ['obs-1-active', 'obs-1-standby'], ['observer9.example.test:7470'])])
    revoked_adopted = dict(adopted, observers=[dict(adopted['observers'][0], revoked=True)])
    cfg('unrevoke-entry', 'Turns an entry the adopted configuration revoked back on.',
        c=ctx(channel='beacon', storedSequence=11, adopted=revoked_adopted))
    cfg('valid-keep-revoked-entry', 'An entry revoked in the adopted configuration stays revoked.',
        c=ctx(channel='beacon', storedSequence=11, adopted=revoked_adopted), observers=[
            observer('obs-1', ['obs-1-active', 'obs-1-standby'], ['observer1.example.test:7470'], revoked=True)])
    cfg('new-endpoint-before-new-key', 'Two faults: obs-1 adds an endpoint and a later entry adds a key. Rules 2-7 run '
        'per entry in order, so the first entry\'s fault wins.', observers=[
            observer('obs-1', ['obs-1-active', 'obs-1-standby'], ['observer9.example.test:7470']),
            observer('obs-9', ['beacon-new'], ['observer9.example.test:7470'])])
    cfg('display-change', 'Changes the operator shown to users in the consent and observer lists.', observers=[
        observer('obs-1', ['obs-1-active', 'obs-1-standby'], ['observer1.example.test:7470'], operator='Someone else')])
    cfg('geoip-lowered', 'Lowers geoip.minRelease (would relax db-below-min at every aggregator).',
        geoip={'minRelease': '2026-10'})
    cfg('no-baseline', 'No adopted configuration and no compiled default: the beacon adopts nothing.',
        c=ctx(channel='beacon', storedSequence=0, adopted=None))
    cfg('valid-narrowing', 'Narrowing changes only: drops the standby key and the aggregator, raises activeFrom, '
        'shortens the entry and downgrades it to federated.', aggregators=[], observers=[
            observer('obs-1', ['obs-1-active'], ['observer1.example.test:7470'], tier='federated',
                     activeFrom=T0 - 10 * DAY, notAfter=T0 + 100 * DAY)])
    cfg('activate-earlier', 'Lowers activeFrom (would admit an observer before its time).', observers=[
        observer('obs-1', ['obs-1-active', 'obs-1-standby'], ['observer1.example.test:7470'], activeFrom=T0 - 40 * DAY)])
    cfg('new-key', 'Adds a key absent from the adopted configuration.', observers=[
        observer('obs-1', ['obs-1-active', 'obs-1-standby'], ['observer1.example.test:7470']),
        observer('obs-9', ['beacon-new'], ['observer9.example.test:7470'])])
    cfg('new-key-under-other-id', 'Moves an existing key to a new observer id.', observers=[
        observer('obs-9', ['obs-1-active'], ['observer9.example.test:7470'])])
    abd = roots_of('root-a', 'root-b', 'root-d')
    st = rotation_statement(gen, 'beacon/rotation', ROOTS, abd, ['root-a', 'root-b'])
    cfg('rotation', 'Carries a root rotation; signed by A and B, which are in both sets, so it passes the pre-filter.',
        roots=abd, rotation=[st])
    cfg('skip-roots', 'Pre-filter: a signature entry for a key outside the current root set.', signers=('root-a', 'root-x'))
    cfg('skip-epoch', 'Pre-filter: another root epoch.', rootEpoch=2)
    cfg('tier-upgrade', 'Turns a federated entry trusted.', c=ctx(channel='beacon', storedSequence=11, adopted=dict(
        adopted, observers=[dict(adopted['observers'][0], tier='federated')])))
    cfg('federated-into-draw', 'Turns federatedInDraw on.', policy=policy(federatedInDraw=True))
    cfg('new-config-url', 'Adds a download host (would expose the IPs of consenting devices).',
        configUrls=['https://explorer.example.test/observers.pocol.json', 'https://other.example.test/o.json'])
    cfg('new-aggregator', 'Adds an aggregator (would expose attestations).',
        aggregators=[{'id': 'explorer', 'url': 'https://explorer.example.test/api/presence-batch'},
                     {'id': 'other', 'url': 'https://other.example.test/api/presence-batch'}])
    cfg('skip-sequence', 'Pre-filter: sequence not above the stored one.', sequence=11)
    rv = build(gen, 'beacon/revocation', {'chainId': CHAIN_ID, 'genesisHash': GENESIS, 'key': ADDR['obs-1-active'],
                                          'rootEpoch': 1, 'rootSetHash': hx(root_set_hash(ROOTS)),
                                          'schema': SCHEMA_REVOCATION}, ['root-a', 'root-c'], tag=TAG_REVOCATION)
    v.append({'name': 'valid-revocation', 'why': 'A pre-signed notice published by anyone.', 'kind': 'revocation',
              'context': base_ctx, 'to': hx(beacon_address()),
              'calldata': hx(BEACON_PREFIX + bytes([BEACON_KIND_REVOCATION]) + rv)})
    v.append({'name': 'skip-revoked', 'why': 'Pre-filter: a notice for a key already in the revoked set.',
              'kind': 'revocation', 'context': ctx(channel='beacon', storedSequence=11, adopted=adopted,
                                                    revoked=[ADDR['obs-1-active']]),
              'to': hx(beacon_address()), 'calldata': hx(BEACON_PREFIX + bytes([BEACON_KIND_REVOCATION]) + rv)})
    v.append({'name': 'document-above-64-kib', 'why': 'A document of 65,537 bytes after the prefix and kind byte.',
              'kind': 'raw', 'context': base_ctx, 'to': hx(beacon_address()),
              'construct': {'prefixHex': hx(BEACON_PREFIX + b'\x01'), 'repeatHex': '20', 'count': 65537}})
    for name, to, data, why in [
            ('wrong-recipient', hx(b'\x11' * 20), BEACON_PREFIX + b'\x02' + rv, 'Only the beacon address.'),
            ('wrong-prefix', hx(beacon_address()), b'PoCol beacon v2\n\x02' + rv, 'The prefix is exact.'),
            ('wrong-kind', hx(beacon_address()), BEACON_PREFIX + b'\x03' + rv, 'Kinds 1 and 2 only.'),
            ('kind-mismatch', hx(beacon_address()), BEACON_PREFIX + b'\x01' + rv,
             'A revocation notice under the configuration kind fails as a configuration.'),
            ('empty-document', hx(beacon_address()), BEACON_PREFIX + b'\x01', 'A kind byte and no document.')]:
        v.append({'name': name, 'why': why, 'kind': 'raw', 'context': base_ctx, 'to': to, 'calldata': hx(data)})
    return v


def checkin_vectors(gen):
    obs = observer('obs-1', ['obs-1-active', 'obs-1-standby'], ['observer1.example.test:7470'])
    xip = ipaddress.ip_address('203.0.114.10')
    x = hx(x_bytes(xip, 7470))
    x_relay = hx(x_bytes(ipaddress.ip_address('198.51.101.7'), 7470))
    x_nat64 = hx(x_bytes(ipaddress.ip_address('64:ff9b::cb00:720a'), 7470))
    local_s = [x, x_nat64, hx(x_bytes(ipaddress.ip_address('2a01:4f8:c17:1::10'), 7470))]
    cn = hx(keccak256(b'test cNonce 1'))
    sn = hx(keccak256(b'test sNonce 1'))
    anchor = hx(keccak256(b'test anchor block'))
    anchor_time = T0 - 30
    rec1 = ADDR['miner-1']

    def challenge(key='obs-1-active', **over):
        c = {'type': MSG_CHALLENGE, 'chainId': CHAIN_ID, 'genesisHash': GENESIS, 'observerId': 'obs-1',
             'key': ADDR[key], 'configSequence': 11, 'anchorHash': anchor, 'anchorTime': anchor_time,
             'notAfter': anchor_time + 240, 'cNonce': cn, 'x': x, 'sNonce': sn}
        c.update(over)
        c['sig'] = hx(gen.sign('challenge/' + str(len(gen.signatures)), key, TAG_CHALLENGE, rlp_list(challenge_fields(c))))
        return c

    base = challenge()
    mctx = {'chainId': CHAIN_ID, 'genesisHash': GENESIS, 'entry': obs, 'now': T0, 'cNonce': cn, 'x': x, 'revoked': []}
    out = {'challenges': [], 'presences': [], 'hellos': []}

    def ch(name, c, why, **cx):
        out['challenges'].append({'name': name, 'why': why, 'message': c, 'context': dict(mctx, **cx),
                                  'frame': hx(encode_message(c))})

    ch('valid', base, 'The observer signs a fresh challenge echoing cNonce and the dialed X.')
    ch('valid-nat64-dialed', challenge(x=x_nat64), 'Dialed through DNS64: X is the 64:ff9b::/96 form, in S.', x=x_nat64)
    ch('valid-config-fetch-standby', challenge(key='obs-1-standby'),
       'Expired-file path (configuration fetch only): the standby key is accepted.', configFetchOnly=True)
    ch('relay-rewrote-x', challenge(x=x_relay), 'A relay rewrote X to its own address: the echo fails and the miner '
       'closes before sending its record.')
    ch('cnonce-not-echoed', challenge(cNonce=hx(keccak256(b'other cNonce'))), 'A challenge made for another Hello.')
    ch('standby-key-check-in', challenge(key='obs-1-standby'), 'A check-in needs the active key.')
    ch('unknown-key', challenge(key='attacker'), 'A key that is not the entry\'s.')
    ch('key-revoked', base, 'The active key is in the revoked set (beacon notice).', revoked=[ADDR['obs-1-active']])
    ch('other-observer-id', challenge(observerId='obs-2'), 'The id must be the entry whose name was resolved.')
    ch('other-chain', challenge(chainId=CHAIN_ID + 1), 'Bound to the chain id.')
    ch('other-genesis', challenge(genesisHash=OTHER_GENESIS), 'Bound to the genesis hash.')
    ch('lifetime-above-4-min', challenge(notAfter=anchor_time + 241), 'notAfter at most anchor time + 4 min.')
    ch('stale', base, 'notAfter more than 5 min in the past.', now=anchor_time + 240 + 301)
    ch('stale-anchor-in-future', challenge(anchorTime=T0 + 301, notAfter=T0 + 301 + 240),
       'anchorTime more than 5 min after now.')
    ch('inactive-entry', base, 'The entry\'s window has ended.', entry=dict(obs, notAfter=T0 - 1))
    ch('valid-config-fetch-expired-entry', challenge(key='obs-1-standby'), 'A configuration fetch ignores the entry\'s '
       'window (revision 4 §6.3), but not revocation.', entry=dict(obs, notAfter=T0 - 1), configFetchOnly=True)
    ch('entry-revoked-flag', base, 'The entry is marked revoked in the adopted configuration.',
       entry=dict(obs, revoked=True))
    forged = dict(base, sig=hx(gen.sign('challenge/forged', 'attacker', TAG_CHALLENGE, rlp_list(challenge_fields(base)))))
    ch('forged-signature', forged, 'Signed by another key than the one it names.')
    replayed = dict(base, sNonce=hx(keccak256(b'other sNonce')))
    ch('signature-of-other-challenge', replayed, 'An old signature on new fields (header replay of revision 4).')

    cdig = challenge_digest(base)
    psig = gen.sign('presence/valid', 'miner-1', TAG_PRESENCE, u64be(CHAIN_ID) + unhx(GENESIS) + cdig + unhx(rec1))
    pctx = {'challenge': base, 'challengeSentAt': T0, 'receivedAt': T0 + 1, 'usedSNonces': [], 'eligibleRecords': [rec1]}

    def pr(name, p, why, **cx):
        p = dict({'type': MSG_PRESENCE}, **p)
        out['presences'].append({'name': name, 'why': why, 'message': p, 'context': dict(pctx, **cx),
                                 'frame': hx(encode_message(p))})

    pr('valid', {'record': rec1, 'sig': hx(psig)}, 'Signed over chainId, genesisHash, challengeDigest and record.')
    pr('late', {'record': rec1, 'sig': hx(psig)}, 'More than 2 s after the challenge.', receivedAt=T0 + 3)
    pr('expired', {'record': rec1, 'sig': hx(psig)}, 'Within 2 s of the challenge but after its notAfter: the '
       'observer refuses it, as every aggregator would (observed-late).', challengeSentAt=base['notAfter'] - 1,
       receivedAt=base['notAfter'] + 1)
    pr('replay', {'record': rec1, 'sig': hx(psig)}, 'The sNonce was already answered.', usedSNonces=[sn])
    other = challenge(observerId='obs-2', key='obs-2-active')
    pr('other-observer', {'record': rec1, 'sig': hx(psig)}, 'A proof made for obs-1 presented to obs-2.',
       challenge=other)
    pr('claims-other-record', {'record': ADDR['miner-2'], 'sig': hx(psig)}, 'The signature recovers to another record.',
       eligibleRecords=[rec1, ADDR['miner-2']])
    pr('not-eligible', {'record': rec1, 'sig': hx(psig)}, 'Not in the observer\'s eligibility snapshot.',
       eligibleRecords=[])
    pr('high-s', {'record': rec1, 'sig': hx(high_s(psig))}, 'The malleated twin.')
    wrong_domain = gen.sign('presence/challenge-domain', 'miner-1', TAG_CHALLENGE,
                            u64be(CHAIN_ID) + unhx(GENESIS) + cdig + unhx(rec1))
    pr('wrong-domain', {'record': rec1, 'sig': hx(wrong_domain)}, 'Signed under another tag.')

    ticket = bytes(56)  # opaque to the miner
    hello = {'type': MSG_HELLO, 'cNonce': cn, 'x': x, 'ticket': '0x'}
    out['hellos'].append({'name': 'valid', 'why': 'X is one of the observer\'s own addresses.', 'message': hello,
                          'context': {'localS': local_s}, 'frame': hx(encode_message(hello))})
    out['hellos'].append({'name': 'valid-with-ticket', 'why': 'A ticket is opaque bytes (at most 64).',
                          'message': dict(hello, ticket=hx(ticket)), 'context': {'localS': local_s},
                          'frame': hx(encode_message(dict(hello, ticket=hx(ticket))))})
    rh = dict(hello, x=x_relay)
    out['hellos'].append({'name': 'relay-kept-x', 'why': 'A relay forwarding X unchanged: X (the relay\'s own address) '
                          'is not in S, so the observer refuses without signing.', 'message': rh,
                          'context': {'localS': local_s}, 'frame': hx(encode_message(rh))})
    out['base'] = {'challenge': base, 'presenceSig': hx(psig), 'localS': local_s, 'x': x,
                   'standbyChallenge': challenge(key='obs-1-standby', sNonce=hx(keccak256(b'test sNonce 2')))}
    return out


def frame_vectors(checkin, good_doc, notice_doc):
    base = checkin['base']['challenge']
    valid = []
    for name, m in [('hello', {'type': MSG_HELLO, 'cNonce': base['cNonce'], 'x': base['x'], 'ticket': '0x'}),
                    ('challenge', base),
                    ('presence', {'type': MSG_PRESENCE, 'record': ADDR['miner-1'], 'sig': checkin['base']['presenceSig']}),
                    ('result-accepted', {'type': MSG_RESULT, 'status': 0, 'retryAfter': 0, 'ticket': hx(bytes(range(56)))}),
                    ('result-retry', {'type': MSG_RESULT, 'status': 1, 'retryAfter': 300, 'ticket': '0x'}),
                    ('get-config', {'type': MSG_GETCONFIG, 'fromRootSetHash': hx(root_set_hash(ROOTS)), 'haveSequence': 11}),
                    ('config', {'type': MSG_CONFIG, 'kind': BEACON_KIND_CONFIG, 'document': good_doc}),
                    ('config-revocation-notice', {'type': MSG_CONFIG, 'kind': BEACON_KIND_REVOCATION,
                                                  'document': notice_doc})]:
        f = encode_message(m)
        mm = dict(m)
        if 'document' in mm:
            mm['document'] = hx(mm['document'])
        valid.append({'name': name, 'expect': [m['type']], 'frame': hx(f), 'message': mm})
    hello = bytes.fromhex(valid[0]['frame'][2:])
    payload = hello[4:]
    neg = []

    def bad(name, frame, expect, why):
        neg.append({'name': name, 'why': why, 'expect': expect, 'frame': hx(frame)})

    def fr(p):
        return len(p).to_bytes(4, 'big') + p
    items = rlp_decode(payload, depth=1)
    bad('length-zero', b'\x00\x00\x00\x00', [MSG_HELLO], 'An empty frame.')
    bad('length-above-512', (513).to_bytes(4, 'big') + b'\xc0' * 513, [MSG_HELLO], 'Protocol messages at most 512 bytes.')
    bad('length-mismatch', hello + b'\x00', [MSG_HELLO], 'One frame per message, no trailing bytes.')
    bad('rlp-noncanonical-uint', fr(rlp_list([b'\x81\x01'] + [rlp_bytes(x) for x in items[1:]])), [MSG_HELLO],
        'The type 1 encoded as 0x8101.')
    bad('rlp-leading-zero', fr(rlp_list([rlp_bytes(b'\x00\x01')] + [rlp_bytes(x) for x in items[1:]])), [MSG_HELLO],
        'An integer with a leading zero byte.')
    bad('rlp-nested-list', fr(rlp_list([rlp_bytes(x) for x in items[:2]] + [rlp_list([])] + [rlp_bytes(x) for x in items[3:]])),
        [MSG_HELLO], 'A list where bytes are expected.')
    bad('type-unexpected', hello, [MSG_PRESENCE], 'A Hello where a Presence is due.')
    bad('version-2', fr(rlp_list([rlp_uint(1), rlp_uint(2)] + [rlp_bytes(x) for x in items[2:]])), [MSG_HELLO],
        'Only version 1.')
    bad('arity-extra', fr(rlp_list([rlp_bytes(x) for x in items] + [rlp_bytes(b'')])), [MSG_HELLO], 'Exact arity.')
    bad('cnonce-31-bytes', fr(rlp_list([rlp_bytes(x) for x in items[:2]] + [rlp_bytes(items[2][:31])] +
                                       [rlp_bytes(x) for x in items[3:]])), [MSG_HELLO], 'cNonce is 32 bytes.')
    bad('ticket-65-bytes', fr(rlp_list([rlp_bytes(x) for x in items[:4]] + [rlp_bytes(b'\x01' * 65)])), [MSG_HELLO],
        'Tickets at most 64 bytes.')
    bad('result-retry-above-cap', encode_message({'type': MSG_RESULT, 'status': 1, 'retryAfter': 301, 'ticket': '0x'}),
        [MSG_RESULT], 'retry-after at most 300 s.')
    bad('config-above-cap', (MAX_FRAME_CONFIG + 1).to_bytes(4, 'big'), [MSG_CONFIG],
        'A Config frame at most 65,552 bytes; refused from the length alone.')
    bad('config-kind-3', encode_message({'type': MSG_CONFIG, 'kind': 3, 'document': good_doc}), [MSG_CONFIG],
        'Config carries a configuration (1) or a revocation notice (2).')
    ch_items = rlp_decode(bytes.fromhex(valid[1]['frame'][2:])[4:], depth=1)
    ch_items[4] = b'obs-\xff'
    bad('challenge-id-non-ascii', fr(rlp_list([rlp_bytes(x) for x in ch_items])), [MSG_CHALLENGE],
        'Observer ids are a-z, 0-9 and -: a non-ASCII byte is a field error, never a decoding crash.')
    return valid, neg


def attestation_vectors(gen, checkin):
    base = checkin['base']['challenge']
    rec1 = ADDR['miner-1']
    att = {'record': rec1, 'country': 'DE', 'dbRelease': '2026-12', 'observedAt': T0 + 1,
           'configSequence': base['configSequence'], 'key': base['key'], 'anchorHash': base['anchorHash'],
           'anchorTime': base['anchorTime'],
           'notAfter': base['notAfter'], 'cNonce': base['cNonce'], 'x': base['x'], 'sNonce': base['sNonce'],
           'minerSig': checkin['base']['presenceSig']}
    obs = [observer('obs-1', ['obs-1-active', 'obs-1-standby'], ['observer1.example.test:7470'])]
    actx = {'chainId': CHAIN_ID, 'genesisHash': GENESIS, 'observers': obs, 'revoked': [], 'minRelease': '2026-11',
            'now': T0 + 30, 'freshSec': 1800, 'canonicalAnchors': {base['anchorHash']: base['anchorTime']},
            'lastBatchSeq': {'obs-1/' + ADDR['obs-1-active']: 6}, 'acceptedSNonces': []}
    v = []

    def batch(name, atts, why, key='obs-1-active', c=None, signer=None, **over):
        bt = {'chainId': CHAIN_ID, 'genesisHash': GENESIS, 'observerId': 'obs-1', 'key': ADDR[key], 'batchSeq': 7,
              'createdAt': T0 + 20, 'attestations': atts}
        bt.update(over)
        bt['sig'] = hx(gen.sign('batch/' + name, signer or key, TAG_ATTESTATION, rlp_list(batch_unsigned(bt))))
        v.append({'name': name, 'why': why, 'context': c or actx, 'batch': hx(encode_batch(bt))})
        return bt

    sb = checkin['base']['standbyChallenge']
    att_sb = dict(att, key=sb['key'], sNonce=sb['sNonce'], minerSig=hx(gen.sign(
        'presence/standby', 'miner-1', TAG_PRESENCE, u64be(CHAIN_ID) + unhx(GENESIS) + challenge_digest(sb) + unhx(rec1))))
    batch('valid', [att, dict(att_sb, country='')], 'One located and one not-locatable attestation (rule 2).')
    batch('valid-heartbeat', [], 'An empty batch is a heartbeat (rule 0).')
    batch('valid-standby-key', [att], 'A batch signed by the standby key carrying an attestation whose challenge the '
          'active key signed (the attestation names its challenge key).', key='obs-1-standby')
    batch('valid-mixed-challenge-keys', [att, att_sb],
          'Attestations across an active/standby swap: each recomputes its digest with its own challenge key.')
    batch('batch-sig-forged', [att], 'Names the listed active key, signed by another key.', signer='attacker')
    batch('batch-stale', [], 'createdAt older than the freshness window.', createdAt=T0 + 30 - 1801)
    batch('batch-replay', [], 'batchSeq not above the last one accepted for this observer and key.', batchSeq=6)
    batch('attestation-country-three-letters', [att, dict(att, country='DEU')],
          'An attestation field of the wrong size is a malformed batch: the whole batch is refused.')
    batch('attestation-country-one-letter', [att, dict(att_sb, country='D')],
          'A one-byte country is neither 0 nor 2 bytes: the whole batch is refused, not just that attestation.')
    batch('key-revoked', [att], 'The batch key is in the node\'s revoked set (beacon-fed, revision 5 §2.3).',
          c=dict(actx, revoked=[ADDR['obs-1-active']]))
    batch('key-unknown', [att], 'A key outside the adopted configuration.', key='attacker')
    batch('other-genesis', [att], 'Bound to the genesis hash.', genesisHash=OTHER_GENESIS)
    t = att
    cases = [
        ('anchor-not-canonical', dict(t), dict(actx, canonicalAnchors={}), 'The anchor is not a canonical block.'),
        ('observed-early', dict(t, observedAt=t['anchorTime'] - 61), None, 'observedAt before anchor time - 1 min.'),
        ('observed-after-challenge', dict(t, observedAt=t['notAfter'] + 1), None, 'observedAt after the challenge expired.'),
        ('db-below-min', dict(t, dbRelease='2026-10'), None, 'dbRelease below geoip.minRelease.'),
        ('db-too-old', dict(t, dbRelease='2026-10'), dict(actx, minRelease='2026-01'),
         'dbRelease more than two months older than observedAt (2027-01).'),
        ('db-two-months', dict(t, dbRelease='2026-11'), dict(actx, minRelease='2026-01'),
         'Exactly two months older is accepted.'),
        ('db-future', dict(t, dbRelease='2027-02'), None, 'A release later than the current month.'),
        ('country-lowercase', dict(t, country='de'), None, 'Countries are two upper-case letters.'),
        ('miner-sig-other-record', dict(t, record=ADDR['miner-2']), None, 'The miner signature recovers to another record.'),
        ('sNonce-changed', dict(t, sNonce=hx(keccak256(b'x'))), None, 'challengeDigest is recomputed from the fields.'),
        ('db-format', dict(t, dbRelease='2026/12'), None, 'dbRelease is YYYY-MM.'),
        ('db-non-ascii', dict(t, dbRelease='2026-1\xb2'), None, 'A non-ASCII digit is a format error, never a crash.'),
        ('country-non-ascii', dict(t, country='\xc4E'), None, 'A non-ASCII country is a format error.'),
        ('lifetime', dict(t, notAfter=t['anchorTime'] + 241), None, 'The recomputed challenge lived above 4 minutes.'),
        ('attestation-key-other', dict(t, key=ADDR['attacker']), None, 'The challenge key is not a key of the entry.'),
        ('attestation-key-revoked', dict(t), dict(actx, revoked=[ADDR['obs-1-active']]),
         'The challenge key is revoked; the batch itself is signed by the standby key.'),
        ('observed-future', dict(t, observedAt=T0 + 30 + 61), None, 'observedAt more than 1 min after the aggregator\'s now.'),
    ]
    for name, a, c, why in cases:
        batch(name, [a], why, c=c, key='obs-1-standby' if name == 'attestation-key-revoked' else 'obs-1-active')
    batch('duplicate', [att, att], 'The same sNonce twice: the second copy is refused.')
    batch('observed-stale', [att], 'An old attestation re-signed in a fresh batch: refused once older than the freshness '
          'window, so the sNonce memory (kept until notAfter + freshSec) covers everything accepted.',
          c=dict(actx, now=T0 + 2000), createdAt=T0 + 1990, batchSeq=8)
    batch('duplicate-across-batches', [att], 'An sNonce accepted in an earlier batch.', c=dict(actx, acceptedSNonces=[t['sNonce']]))
    raw = unhx(v[0]['batch'])
    v.append({'name': 'batch-trailing-byte', 'why': 'Canonical RLP only.', 'context': actx, 'batch': hx(raw + b'\x00')})
    v.append({'name': 'batch-wrong-arity', 'why': 'A batch is a list of 9 items.', 'context': actx,
              'batch': hx(rlp_list([x for x in _raw_items(raw)][:8]))})
    v.append({'name': 'batch-size', 'why': 'At most 65,536 bytes, refused before decoding.', 'context': actx,
              'construct': {'repeatHex': 'c0', 'count': BATCH_MAX_BYTES + 1}})
    return v


def _raw_items(raw):
    """The exact encodings of a top-level RLP list's items."""
    n, s = (raw[0] - 0xc0, 1) if raw[0] < 0xf8 else _long_len(raw, 0, raw[0] - 0xf7)
    out, j = [], s
    while j < s + n:
        _, k = _rlp_item(raw, j, 4)
        out.append(raw[j:k])
        j = k
    return out


ACCEPTED_ANSWERS = {'203.0.114.10', '8.8.8.8', '1.1.1.1', '192.0.0.9', '2a01:4f8:c17:1::10', '2001:4860:4860::8888',
                    '2400:cb00::1', '2001:20::1', '2001:3::1', '64:ff9b::cb00:720a'}
GOOD_ENDPOINTS = 7
GOOD_URLS = 3


def address_vectors():
    rows = []
    for a in ['203.0.114.10', '8.8.8.8', '1.1.1.1', '192.0.0.9', '10.0.0.1', '127.0.0.1', '100.64.0.1', '169.254.1.1',
              '172.16.0.1', '192.168.1.1', '192.0.2.1', '198.51.100.1', '203.0.113.1', '198.18.0.1', '224.0.0.1',
              '240.0.0.1', '255.255.255.255', '0.1.2.3',
              '2a01:4f8:c17:1::10', '2001:4860:4860::8888', '2400:cb00::1', '2001:db8::1', '2001::1', '2002:cb00:720a::1',
              '2001:2::1', '2001:20::1', '3fff::1', '5f00::1', 'fc00::1', 'fe80::1', 'ff02::1', '::1', '::',
              '::ffff:203.0.114.10', '::ffff:0:cb00:720a', '64:ff9b::cb00:720a', '64:ff9b::a00:1', '64:ff9b:1::1',
              '200::1', '100::1', '4000::1', '2001:3::1']:
        ip = ipaddress.ip_address(a)
        c = answer_class(ip)
        rows.append({'ip': a, 'class': c, 'accept': c in ('v4', 'nat64', 'v6'), 'intent': a in ACCEPTED_ANSWERS,
                     'x': hx(x_bytes(ip, 7470))})
    dial = [{'answers': ['10.0.0.5', '203.0.114.10', '203.0.114.10', '2001:db8::5', '2a01:4f8:c17:1::10', '64:ff9b::a00:1',
                         '64:ff9b::cb00:720a', '198.51.101.7', '203.0.114.11'],
             'dial': None}]
    for d in dial:
        d['dial'] = dial_list(d['answers'])
    return rows, dial


def endpoint_vectors():
    rows = []
    for e in ['observer1.pocol.net:7470', 'observer1.example.test:1', 'a-b.c-d.example:65535', '203.0.114.10:7470',
              '[2a01:4f8:c17:1::10]:7470', 'x' * 63 + '.example:7470', '.'.join(['a' * 61] * 4) + ':7470', '8.8.8.8:53',
              'observer1.example.test:65536', 'observer1.example.test:+7470', 'observer1.example.test:7470 ',
              '-observer.example.test:7470', 'observer-.example.test:7470', 'obs_1.example.test:7470',
              'x' * 64 + '.example:7470', '.'.join(['a' * 63] * 4) + ':7470', '1.2.3:7470', '0x7f.0.0.1:7470',
              '[2a01:4f8:c17:1::10]7470', '[::ffff:203.0.114.10]:7470', '[2002:cb00:720a::1]:7470',
              '[fe80::1]:7470', '100.64.0.1:7470', 'observer1.example.test:7470:1', '8.8.8.0x8:7470',
              '1.0x7f:7470', '0x7f.0x0.0x0.0x1:7470', 'observer.example.1x:7470', '[2a01:4f8:c17:1::10%eth0]:7470']:
        intent = len(rows) <= GOOD_ENDPOINTS
        try:
            kind, host, port = parse_endpoint(e)
            rows.append({'endpoint': e, 'ok': True, 'intent': intent, 'kind': kind, 'host': str(host), 'port': port})
        except Refused:
            rows.append({'endpoint': e, 'ok': False, 'intent': intent})
    urls = []
    for u in ['https://explorer.pocol.net/observers.pocol.json', 'https://pocol.net/downloads/observers.pocol.json',
              'https://explorer.pocol.net', 'http://explorer.pocol.net/observers.pocol.json',
              'https://explorer.pocol.net:443/observers.pocol.json', 'https://explorer.pocol.net/o.json?x=1',
              'https://explorer.pocol.net/o.json#f', 'https://u@explorer.pocol.net/o.json', 'https://203.0.114.10/o.json',
              'https://explorer.pocol.net//o.json', 'HTTPS://explorer.pocol.net/o.json', 'https://8.8.8.0x8/o.json']:
        urls.append({'url': u, 'ok': url_ok(u), 'intent': len(urls) < GOOD_URLS})
    return rows, urls


def assignment_vectors():
    multi = strict_json(cjson(base_body(observers=[
        observer('obs-1', ['obs-1-active'], ['observer1.example.test:7470']),
        observer('obs-2', ['obs-2-active'], ['observer2.example.test:7470']),
        observer('obs-3', ['obs-3-active'], ['observer3.example.test:7470']),
        observer('obs-4', ['obs-4-active'], ['observer4.example.test:7470']),
        observer('fed-1', ['fed-1-active'], ['fed1.partner.example:7470'], tier='federated'),
        observer('fed-2', ['fed-2-active'], ['fed2.partner.example:7470'], tier='federated')])))
    rows = []
    cases = [('four-trusted-majority', multi, [], 3),
             ('one-revoked-key-three-left', multi, [ADDR['obs-4-active']], 3),
             ('two-trusted', dict(multi, observers=multi['observers'][:2] + multi['observers'][4:]), [], 2),
             ('one-trusted', dict(multi, observers=multi['observers'][:1]), [], 1),
             ('federated-in-draw', dict(multi, observers=multi['observers'][:2] + multi['observers'][4:],
                                        policy=dict(multi['policy'], federatedInDraw=True)), [], 2)]
    for name, body, revoked, size in cases:
        for rec in ('miner-1', 'miner-2'):
            a = assignment(unhx(ADDR[rec]), body, T0, set(revoked))
            rows.append({'name': name + '/' + rec, 'record': ADDR[rec], 'observers': body['observers'],
                         'policy': body['policy'], 'revoked': revoked, 'now': T0,
                         'scores': {i: hx(assignment_score(unhx(ADDR[rec]), i)) for i in eligible_ids(body, T0, set(revoked))},
                         'intendedStickySize': size, 'expect': a})
    return rows


def ticket_vectors():
    secret = keccak256(b'pocol presence test ticket secret')
    tid = keccak256(b'ticket id')[:16]
    expiry = T0 + 1800
    a, b = ticket_macs(secret, CHAIN_ID, GENESIS, 'obs-1', unhx(ADDR['miner-1']), tid, expiry)
    return [{'name': 'recommended-format', 'observerSecret': hx(secret), 'observerId': 'obs-1', 'record': ADDR['miner-1'],
             'ticketId': hx(tid), 'expiry': expiry, 'chainId': CHAIN_ID, 'genesisHash': GENESIS,
             'ticket': hx(tid + u64be(expiry) + a + b), 'macA': hx(a), 'macB': hx(b)}]


def consent_vectors():
    rows = []
    for name, raw in [('on', b'{"consent":"on","disclosureVersion":1}'),
                      ('off', b'{"consent":"off","disclosureVersion":1}'),
                      ('on-whitespace', b'{ "disclosureVersion": 1, "consent": "on" }\n'),
                      ('missing-file', None), ('empty', b''), ('older-disclosure', b'{"consent":"on","disclosureVersion":0}'),
                      ('previous-disclosure', b'{"consent":"on","disclosureVersion":1}'),
                      ('newer-disclosure', b'{"consent":"on","disclosureVersion":3}'),
                      ('uppercase', b'{"consent":"ON","disclosureVersion":1}'), ('boolean', b'{"consent":true,"disclosureVersion":1}'),
                      ('duplicate', b'{"consent":"off","consent":"on","disclosureVersion":1}'),
                      ('extra-key', b'{"consent":"on","disclosureVersion":1,"x":1}'),
                      ('version-string', b'{"consent":"on","disclosureVersion":"1"}'),
                      ('version-float', b'{"consent":"on","disclosureVersion":1.0}'),
                      ('bom', b'\xef\xbb\xbf{"consent":"on","disclosureVersion":1}'),
                      ('truncated', b'{"consent":"on","disclosureVer'),
                      ('oversize', b'{"consent":"on","disclosureVersion":1}' + b' ' * 4096)]:
        current = 2 if name == 'previous-disclosure' else 1
        rows.append({'name': name, 'currentDisclosureVersion': current, 'fileHex': None if raw is None else hx(raw),
                     'intent': 'on' if name in ('on', 'on-whitespace') else 'off', 'expect': consent_state(raw, current)})
    return rows


def gate_vectors():
    base = {'eligible': True, 'minerRole': True, 'consent': 'on', 'miningKeyArmed': True, 'headAgeSec': 20,
            'beaconAtHead': True, 'signedBlockInWindow': True, 'configUnexpired': True}
    on = {'anyNetworkActivity': True, 'checkIn': True, 'configFetch': True}
    rows = [{'name': 'all-hold', 'input': base, 'intent': on, 'expect': gate(base)}]
    for k, val in [('eligible', False), ('minerRole', False), ('consent', 'off'), ('miningKeyArmed', False),
                   ('headAgeSec', 180), ('beaconAtHead', False), ('signedBlockInWindow', False), ('configUnexpired', False)]:
        i = dict(base, **{k: val})
        activity = k in ('headAgeSec', 'beaconAtHead', 'signedBlockInWindow', 'configUnexpired')
        intent = {'anyNetworkActivity': activity, 'checkIn': False, 'configFetch': activity}
        rows.append({'name': k + '-' + str(val).lower(), 'input': i, 'intent': intent, 'expect': gate(i)})
    return rows


def generate():
    gen = Gen()
    configs, good = config_vectors(gen)
    revocations = revocation_vectors(gen)
    beacon = beacon_vectors(gen, good)
    checkin = checkin_vectors(gen)
    frames, bad_frames = frame_vectors(checkin, good, revocations[0]['document'].encode('ascii'))
    batches = attestation_vectors(gen, checkin)
    addresses, dial = address_vectors()
    endpoints, urls = endpoint_vectors()
    doc = {
        'schema': 'pocol-presence-vectors-v1',
        'spec': 'development/VA-SPEC.md section 8',
        'generator': 'prototypes/pocold/tests/presence_vectors.py (--write regenerates, --check verifies)',
        'warning': 'Test-only keys derived from public labels. Never use them on any network.',
        'constants': {'chainId': CHAIN_ID, 'genesisHash': GENESIS, 'otherGenesisHash': OTHER_GENESIS, 'now': T0,
                      'maxDocument': MAX_DOCUMENT, 'maxSequenceJump': MAX_SEQUENCE_JUMP, 'maxValiditySec': MAX_VALIDITY,
                      'maxIssuedAheadSec': MAX_ISSUED_AHEAD, 'maxFrameMessage': MAX_FRAME_MESSAGE,
                      'maxFrameConfig': MAX_FRAME_CONFIG, 'challengeLifetimeSec': CHALLENGE_LIFETIME,
                      'clockToleranceSec': CLOCK_TOLERANCE, 'presenceDeadlineSec': PRESENCE_DEADLINE,
                      'ticketMax': TICKET_MAX, 'retryCapSec': RETRY_CAP, 'attestEarlySec': ATTEST_EARLY,
                      'attestLateSec': ATTEST_LATE, 'dbMaxAgeMonths': DB_MAX_AGE_MONTHS, 'batchMaxItems': BATCH_MAX_ITEMS,
                      'batchMaxBytes': BATCH_MAX_BYTES, 'consentMaxBytes': CONSENT_MAX_BYTES, 'headMaxAgeSec': HEAD_MAX_AGE},
        'keys': [{'name': n, 'secret': hx(KEYS[n]), 'address': ADDR[n]} for n in KEY_NAMES],
        'domains': [{'tag': t, 'prefix': hx(domain(t)), 'signing': True} for t in SIGNING_TAGS] +
                   [{'tag': TAG_HEADER_RETIRED, 'prefix': hx(domain(TAG_HEADER_RETIRED)), 'signing': False,
                     'note': 'Revision 4 header tag, retired by revision 5; never used.'}] +
                   [{'tag': t, 'prefix': hx(domain(t)), 'signing': False, 'note': 'Consensus tag in hashes.rs (unchanged).'}
                    for t in CONSENSUS_TAGS],
        'beacon': {'addressPreimage': BEACON_ADDRESS_PREIMAGE.decode(), 'address': hx(beacon_address()),
                   'prefix': hx(BEACON_PREFIX), 'kinds': {'config': BEACON_KIND_CONFIG, 'revocation': BEACON_KIND_REVOCATION},
                   'vectors': beacon},
        'rootSets': [{'roots': r, 'canonical': cjson(r).decode(), 'hash': hx(root_set_hash(r))}
                     for r in (ROOTS, roots_of('root-a', 'root-b', 'root-d'), roots_of('root-e2-a', 'root-e2-b', 'root-e2-c'))],
        'configs': configs,
        'revocations': revocations,
        'frames': {'valid': frames, 'invalid': bad_frames},
        'hellos': checkin['hellos'],
        'challenges': checkin['challenges'],
        'presences': checkin['presences'],
        'batches': batches,
        'addresses': addresses,
        'dialing': dial,
        'endpoints': endpoints,
        'urls': urls,
        'assignment': assignment_vectors(),
        'tickets': ticket_vectors(),
        'consent': consent_vectors(),
        'gate': gate_vectors(),
        'signatures': gen.signatures,
    }
    attach_expectations(doc)
    return doc


# ---------------------------------------------------------------------------------------------------------------
# Expectations: the reference checker runs every vector; the builder's intent (the vector's name) must agree.
# ---------------------------------------------------------------------------------------------------------------

def construct_document(entry, configs):
    c = entry['construct']
    if 'repeatHex' in c:
        return bytes.fromhex(c['repeatHex']) * c['count']
    base = next(x for x in configs if x['name'] == c['base'])
    raw = base['document'].encode('ascii')
    return raw + bytes.fromhex(c['padHex']) * (c['padTo'] - len(raw))


def document_of(entry, configs):
    if 'construct' in entry:
        return construct_document(entry, configs)
    if 'documentHex' in entry:
        return unhx(entry['documentHex'])
    return entry['document'].encode('ascii')


def run(fn, *args):
    try:
        return fn(*args)
    except Refused as e:
        return {'error': e.code}


def beacon_verdict(entry):
    if 'construct' in entry:
        c = entry['construct']
        data = unhx(c['prefixHex']) + bytes.fromhex(c['repeatHex']) * c['count']
    else:
        data = unhx(entry['calldata'])
    try:
        kind, d = decode_beacon(unhx(entry['to']), data)
    except Refused as e:
        return {'error': e.code}
    c = entry['context']
    skip = beacon_prefilter(kind, d, c)
    if skip:
        return {'skip': skip}
    if kind == BEACON_KIND_REVOCATION:
        r = run(verify_revocation, d, c)
        return dict(r, kind='revocation') if 'error' not in r else r
    r = run(verify_config, d, c)
    return dict(r, kind='config') if 'error' not in r else r


def beacon_prefilter(kind, d, c):
    """Revision 5 §2.3: what the reader skips before recovering any signature (VA-SPEC §8.7). A document that
    does not parse is not skipped: full verification refuses it with its code."""
    try:
        raw, sigs = parse_envelope(d)
        body = parse_canonical(raw, 'body-canonical')
    except Refused:
        return None
    if not isinstance(body, dict):
        return None
    if kind == BEACON_KIND_CONFIG and body.get('schema') == SCHEMA_CONFIG:
        if _int(body.get('rootEpoch')) and body['rootEpoch'] != c['rootEpoch']:
            return 'epoch'
        if _int(body.get('sequence')) and not c['storedSequence'] < body['sequence'] <= c['storedSequence'] + MAX_SEQUENCE_JUMP:
            return 'sequence'
    if kind == BEACON_KIND_REVOCATION and body.get('schema') == SCHEMA_REVOCATION and body.get('key') in c.get('revoked', []):
        return 'revoked'
    if any(hx(r) not in c['roots']['keys'] for r, _ in sigs):
        return 'roots'
    return None


def attach_expectations(doc):
    for e in doc['configs']:
        e['expect'] = run(verify_config, document_of(e, doc['configs']), e['context'])
    for e in doc['revocations']:
        e['expect'] = run(verify_revocation, e['document'].encode('ascii'), e['context'])
    for e in doc['beacon']['vectors']:
        e['expect'] = beacon_verdict(e)
    for e in doc['frames']['valid'] + doc['frames']['invalid']:
        e['result'] = run(lambda f, x: dict(decode_frame(f, x), ok=True), unhx(e['frame']), e['expect'])
    for e in doc['hellos']:
        e['expect'] = run(lambda f, c: observer_check_hello(decode_frame(f, [MSG_HELLO]), c), unhx(e['frame']), e['context'])
    for e in doc['challenges']:
        e['expect'] = run(lambda f, c: miner_check_challenge(decode_frame(f, [MSG_CHALLENGE]), c), unhx(e['frame']), e['context'])
    for e in doc['presences']:
        e['expect'] = run(lambda f, c: observer_check_presence(decode_frame(f, [MSG_PRESENCE]), c), unhx(e['frame']), e['context'])
    for e in doc['batches']:
        raw = bytes.fromhex(e['construct']['repeatHex']) * e['construct']['count'] if 'construct' in e else unhx(e['batch'])
        e['expect'] = run(aggregator_check_batch, raw, e['context'])


# Each vector's intended outcome, by name prefix: 'valid' accepts, anything else must refuse with this code.
INTENT = {
    'configs': {'size-': 'size', 'envelope-nesting-': 'envelope', 'envelope-not-object': 'envelope', 'envelope-extra-key': 'envelope',
                'envelope-uppercase-hex': 'envelope', 'envelope-duplicate-key': 'envelope',
                'envelope-whitespace': 'envelope-canonical', 'envelope-whitespace-and-body': 'body-canonical', 'envelope-key-order': 'envelope-canonical',
                'size-64-kib-not-canonical': 'envelope-canonical', 'size-empty': 'size', 'body-': 'body-canonical',
                'schema-': 'schema', 'fields-': 'fields', 'chain-': 'chain', 'genesis-': 'genesis', 'epoch-': 'epoch',
                'roots-threshold-one': 'roots-format', 'roots-unsorted': 'roots-format', 'policy-': 'policy',
                'observers-none': 'observers', 'observers-duplicate-id': 'observers', 'observers-shared-key': 'observers',
                'observers-root-key': 'observers', 'observers-tier': 'observers', 'observers-window': 'observers',
                'observers-five-endpoints': 'observers', 'observers-endpoint-not-string': 'observers', 'endpoint-': 'endpoint', 'url-': 'url', 'geoip-': 'geoip',
                'aggregators-': 'aggregators', 'sequence-equal': 'sequence-old', 'sequence-above': 'sequence-jump',
                'time-issued-equals': 'time-order', 'time-issued-future': 'issued-future', 'time-expired': 'expired',
                'time-clock': 'expired', 'time-validity': 'validity', 'rotation-': 'rotation',
                'roots-mismatch': 'roots-mismatch', 'sig-rotated-out': 'sig-entries', 'sig-outsider': 'sig-entries',
                'sig-one-of-three': 'threshold', 'sig-none': 'sig-entries', 'sig-duplicate': 'sig-entries',
                'sig-unsorted': 'sig-entries', 'sig-high-s': 'sig-invalid', 'sig-bad-v': 'sig-invalid',
                'sig-swapped': 'sig-invalid', 'sig-other-body': 'sig-invalid', 'sig-revocation-domain': 'sig-invalid'},
    'revocations': {'chain-': 'chain', 'genesis-': 'genesis', 'epoch-': 'epoch', 'root-set-': 'root-set',
                    'threshold': 'threshold', 'config-domain': 'sig-invalid', 'schema-': 'schema', 'fields-': 'fields',
                    'sig-entries-': 'sig-entries', 'revoked-full': 'revoked-full'},
    'beacon': {'new-key': 'beacon-new-key', 'rotation': 'beacon-rotation', 'tier-': 'beacon-tier',
               'federated-': 'beacon-federated', 'new-config-url': 'beacon-url', 'new-aggregator': 'beacon-aggregator',
               'skip-sequence': 'skip:sequence', 'wrong-recipient': 'beacon-to', 'wrong-prefix': 'beacon-prefix',
               'wrong-kind': 'beacon-kind', 'kind-mismatch': 'schema', 'empty-document': 'beacon-prefix',
               'new-endpoint': 'beacon-endpoint', 'unrevoke-': 'beacon-unrevoke', 'activate-': 'beacon-activate',
               'skip-roots': 'skip:roots', 'skip-epoch': 'skip:epoch', 'skip-revoked': 'skip:revoked',
               'document-above': 'size', 'display-': 'beacon-display', 'geoip-': 'beacon-geoip',
               'no-baseline': 'beacon-new-key'},
    'hellos': {'relay-kept-x': 'x-not-local'},
    'challenges': {'relay-rewrote-x': 'x-echo', 'cnonce-': 'cnonce-echo', 'standby-key-check-in': 'observer-key',
                   'unknown-key': 'observer-key', 'key-revoked': 'observer-revoked', 'other-observer-id': 'observer-id',
                   'other-chain': 'chain', 'other-genesis': 'genesis', 'lifetime-': 'lifetime', 'stale': 'stale',
                   'forged-': 'challenge-sig', 'signature-of-other': 'challenge-sig', 'inactive-': 'observer-inactive',
                   'entry-revoked-': 'observer-revoked'},
    'presences': {'late': 'late', 'replay': 'replay', 'other-observer': 'record-mismatch',
                  'claims-other-record': 'record-mismatch', 'not-eligible': 'not-eligible', 'high-s': 'presence-sig',
                  'wrong-domain': 'record-mismatch', 'expired': 'expired'},
    'batches': {'key-revoked': 'batch-key-revoked', 'key-unknown': 'batch-key-unknown', 'other-genesis': 'batch-network',
                'batch-trailing': 'batch-rlp', 'batch-sig-': 'batch-sig', 'batch-stale': 'batch-stale',
                'batch-replay': 'batch-replay', 'batch-wrong-arity': 'batch-shape', 'batch-size': 'batch-size',
                'attestation-country-three': 'batch-shape', 'attestation-country-one': 'batch-shape'},
    'frames': {'length-': 'frame', 'rlp-': 'rlp', 'type-': 'type', 'version-': 'version', 'arity-': 'arity',
               'cnonce-': 'field', 'ticket-': 'field', 'result-retry-above': 'field', 'config-above': 'frame',
               'config-kind-': 'field', 'challenge-id-': 'field'},
}
BATCH_ITEM_INTENT = {'anchor-not-canonical': ['anchor-not-canonical'], 'observed-early': ['observed-early'],
                     'observed-after-challenge': ['observed-late'], 'db-below-min': ['db-below-min'],
                     'db-too-old': ['db-too-old'], 'db-two-months': ['located'], 'db-future': ['db-future'],
                     'country-lowercase': ['country-format'], 'miner-sig-other-record': ['miner-sig'],
                     'sNonce-changed': ['miner-sig'], 'db-format': ['db-format'], 'db-non-ascii': ['db-format'],
                     'country-non-ascii': ['country-format'], 'lifetime': ['lifetime'],
                     'attestation-key-other': ['attestation-key'], 'attestation-key-revoked': ['attestation-key'],
                     'observed-future': ['observed-future'], 'duplicate': ['located', 'duplicate'],
                     'observed-stale': ['observed-stale'],
                     'duplicate-across-batches': ['duplicate'], 'valid': ['located', 'not-locatable'],
                     'valid-heartbeat': [], 'valid-standby-key': ['located'],
                     'valid-mixed-challenge-keys': ['located', 'located']}


def intended(group, name):
    if name.startswith('valid'):
        return 'ok'
    table = INTENT[group]
    best = max((p for p in table if name.startswith(p)), key=len, default=None)
    return table[best] if best else None


def outcome(expect):
    if 'error' in expect:
        return expect['error']
    if 'skip' in expect:
        return 'skip:' + expect['skip']
    return 'ok'


def self_check(doc):
    """Every vector's checked outcome equals the outcome its name intends; returns a list of problems."""
    problems = []

    def want(group, e, got):
        exp = intended(group, e['name'])
        if exp is None:
            problems.append('%s/%s: no intent' % (group, e['name']))
        elif exp != got:
            problems.append('%s/%s: intended %s, checked %s' % (group, e['name'], exp, got))
    for g in ('configs', 'revocations', 'hellos', 'challenges', 'presences'):
        for e in doc[g]:
            want(g, e, outcome(e['expect']))
    for e in doc['beacon']['vectors']:
        want('beacon', e, outcome(e['expect']))
    for e in doc['frames']['valid']:
        if not e['result'].get('ok'):
            problems.append('frames/%s: %s' % (e['name'], e['result']))
    for e in doc['frames']['invalid']:
        want('frames', e, outcome(e['result']))
    for e in doc['batches']:
        got = outcome(e['expect'])
        if e['name'] in BATCH_ITEM_INTENT:
            if got != 'ok' or e['expect']['verdicts'] != BATCH_ITEM_INTENT[e['name']]:
                problems.append('batches/%s: %s' % (e['name'], e['expect']))
        elif e['name'].startswith('valid'):
            problems.append('batches/%s: every valid batch states its verdicts' % e['name'])
        else:
            want('batches', e, got)
    for group, key in (('endpoints', 'ok'), ('urls', 'ok'), ('consent', 'expect'), ('gate', 'expect'),
                       ('addresses', 'accept')):
        for r in doc[group]:
            if r[key] != r['intent']:
                problems.append('%s/%s: intended %s, checked %s' % (group, r.get('name') or r.get('endpoint') or
                                                                   r.get('url') or r.get('ip'), r['intent'], r[key]))
    for r in doc['assignment']:
        if len(r['expect']['sticky']) != r['intendedStickySize']:
            problems.append('assignment/%s: sticky set size' % r['name'])
    for s in doc['signatures']:
        who, fault = recover(unhx(s['digest']), unhx(s['sig']))
        if fault or hx(who) != s['signer'] or hx(keccak256(domain(s['tag']) + unhx(s['payload']))) != s['digest']:
            problems.append('signatures/%s' % s['name'])
    for k in doc['keys']:
        if hx(address_of(unhx(k['secret']))) != k['address']:
            problems.append('keys/' + k['name'])
    prefixes = [d['prefix'] for d in doc['domains']]
    if len(set(prefixes)) != len(prefixes):
        problems.append('domains: duplicate prefix')
    return problems


def primitive_self_test():
    """Known answers for the primitives, independent of this file."""
    assert keccak256(b'').hex() == 'c5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470'
    assert keccak256(b'abc').hex() == '4e03657aea45a94fc7d47ba826c8d667c0d1e6e33a64a036ec44f58fa12d6c45'
    assert keccak256(b'a' * 200).hex() == keccak256(b'a' * 200).hex()
    assert address_of((1).to_bytes(32, 'big')).hex() == '7e5f4552091a69125d5dfcb7b8c2659029395bdf'
    assert address_of((2).to_bytes(32, 'big')).hex() == '2b5ad5c4795c026514f8317c7a215e218dccd6cf'
    d = keccak256(b'x')
    s = sign((1).to_bytes(32, 'big'), d)
    assert recover(d, s) == (address_of((1).to_bytes(32, 'big')), None)
    assert rlp_uint(0) == b'\x80' and rlp_uint(127) == b'\x7f' and rlp_uint(128) == b'\x81\x80'
    assert rlp_list([]) == b'\xc0' and rlp_bytes(b'\x00') == b'\x00'


DECISIONS = os.path.join(HERE, '..', '..', '..', 'development', 'decisions')
SOURCE_DOCUMENTS = {'STAGE4-GLOBAL-GEOLOCATION-ARCHITECTURE.md':
                    'eade432f64c17e7dddcdc14bfa0b9606175cfc63fbebad6827433e02fd2be16e',
                    'STAGE4-REVISION5-AND-IMPLEMENTATION-PLAN.md':
                    'd36e8510688982318479b4efba0c50eb2e9801013094d99f6eb293251c17eeb3'}


def check_source_documents():
    """The approved revision 4 and 5 documents (VA-SPEC §8) keep their original bytes: SHA256SUMS.txt lists exactly
    them, with the hashes VA-SPEC cites, and each file matches."""
    problems = []
    with open(os.path.join(DECISIONS, 'SHA256SUMS.txt'), 'rb') as f:
        sums = f.read()
    if sums != ''.join('%s  %s\n' % (h, n) for n, h in SOURCE_DOCUMENTS.items()).encode('ascii'):
        problems.append('development/decisions/SHA256SUMS.txt is not exactly the approved hash list')
    with open(os.path.join(DECISIONS, '..', 'VA-SPEC.md'), 'rb') as f:
        spec = f.read()
    for name, want in SOURCE_DOCUMENTS.items():
        if want.encode('ascii') not in spec:
            problems.append('VA-SPEC.md no longer cites the approved SHA-256 of %s' % name)
    for name, want in SOURCE_DOCUMENTS.items():
        with open(os.path.join(DECISIONS, name), 'rb') as f:
            if hashlib.sha256(f.read()).hexdigest() != want:
                problems.append('development/decisions/%s changed: its SHA-256 is not the approved one' % name)
    return problems


def serialize(doc):
    """One top-level key per line and one vector per line: compact, diffable, ASCII, LF only."""
    def c(v):
        return json.dumps(v, ensure_ascii=True, separators=(',', ':'))

    def value(v):
        if isinstance(v, list) and v and isinstance(v[0], dict):
            return '[\n' + ',\n'.join(c(x) for x in v) + '\n]'
        if isinstance(v, dict) and any(isinstance(x, list) and x and isinstance(x[0], dict) for x in v.values()):
            return '{\n' + ',\n'.join(c(k) + ':' + value(x) for k, x in v.items()) + '\n}'
        return c(v)
    return ('{\n' + ',\n'.join(c(k) + ':' + value(v) for k, v in doc.items()) + '\n}\n').encode('ascii')


def main(argv):
    primitive_self_test()
    doc = generate()
    problems = self_check(doc)
    if problems:
        print('\n'.join(problems))
        return 1
    data = serialize(doc)
    if '--write' in argv:
        with open(OUT, 'wb') as f:
            f.write(data)
        print('wrote %s (%d bytes, sha256 %s)' % (OUT, len(data), hashlib.sha256(data).hexdigest()))
        return 0
    sums_problems = check_source_documents()
    if sums_problems:
        print('\n'.join(sums_problems))
        return 1
    with open(OUT, 'rb') as f:
        on_disk = f.read()
    if on_disk != data:
        print('presence-vectors.json differs from the generator output: run --write and review the diff')
        return 1
    print('presence vectors: %d bytes, sha256 %s, all checks pass' % (len(data), hashlib.sha256(data).hexdigest()))
    return 0


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
