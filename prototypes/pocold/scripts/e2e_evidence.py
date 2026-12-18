#!/usr/bin/env python3
"""Bounded, sanitized failure evidence of the end-to-end tests for a CI artifact (network convergence hardening B1,
2026-12-09).

    e2e_evidence.py --out DIR SRC [SRC ...]

Copies from each SRC (a directory a failed test kept: POCOL_E2E_KEEP) only what explains a failure and nothing that is
a secret or bulk data:
  * included (allowlist): node and test logs (*.log, *.out), the kept run's manifest.json, the test's own status and
    agreement snapshots (status*.json, evidence*.json), and the throwaway test genesis description net/devnet.json;
  * excluded whatever its name (denylist, checked first): key and credential files (*key*, *secret*, *credential*,
    *seed*, identity*, wallet*, keystore, *.pem, *.p12), block journals and every node data store (*.journal, *.redb,
    blocks.commit, addrbook, signed-*, LOCK, retention.*, launcher.lock), the network invitation and profiles
    (network.pocol.json, *profile*.json, alloc.json, genesis.spec.hex);
  * every copied text file has each secret value found in a denied key file of the same SRC (text keys, and raw 32-byte
    keys as hex and base64), any `secret|private key|password|passphrase|mnemonic|token|api key = value` pair (a quoted
    value whole), `Bearer` or `Basic` credential, `Cookie:` value and URL user:password, and every IP address but
    loopback and the unspecified address (node logs print their peers' and their own addresses; each candidate is
    checked with `ipaddress`; the forms below) replaced by [REDACTED]; it is then its LAST
    --max-file-bytes (1 MiB) of OUTPUT, cut at a line start so no value is split; nothing is cut from a file within
    the bound;
  * at most --max-files (400) files and --max-total-bytes (40 MiB) in all; what was left out is listed by path and reason.
INDEX.json lists every included file (size, SHA-256, truncated or redacted) and every excluded path with its reason.
Exit status 0 even when SRC is empty or missing (a passing run keeps nothing)."""
import argparse
import base64
import hashlib
import ipaddress
import json
import os
import re
import shutil
import sys

DENY = re.compile(r'(key|secret|credential|seed|passw|identity|wallet|keystore|\.pem$|\.p12$|\.journal$|\.redb|blocks\.commit$|addrbook|'
                  r'signed-|(^|/)LOCK$|retention\.|launcher\.lock$|network\.pocol\.json$|profile[^/]*\.json$|alloc\.json$|genesis\.spec\.hex$)', re.I)
ALLOW = re.compile(r'(\.log$|\.out$|(^|/)manifest\.json$|(^|/)status[^/]*\.json$|(^|/)evidence[^/]*\.json$|(^|/)net/devnet\.json$)')
# A key file's secret values: long hex runs and long base64-like runs (a 32-byte key is 64 hex digits).
SECRET_VALUE = re.compile(r'(?:0x)?[0-9a-fA-F]{32,}|[A-Za-z0-9+/_-]{40,}={0,2}')
# Address candidates, each confirmed with `ipaddress` (so clock times, MACs and hashes, which are no address, are kept):
# a dotted quad not inside a longer dotted number (a letter or '_' before it, a sentence's period after it allowed), and
# a maximal run of hex digits, ':' and '.' (a zone index after '%' included) that `ipv6_in` takes as an address when it
# has at least two ':' and parses as one whole, without a trailing '.' or ':' (punctuation), or without a trailing
# ':port' (the IPv6 text forms: compressed, '::'-led, IPv4-embedded, bracketed or not). One run per start, no nested
# repetition: linear in the text (the earlier three-star candidate backtracked cubically on a long ':' run, PR #139
# review). Not covered: abbreviated forms that are no address (an address-group prefix such as '10.1', a leading-zero
# quad); node logs print whole addresses.
IPV4_CANDIDATE = re.compile(r'(?<![\d.])\d{1,3}(?:\.\d{1,3}){3}(?!\d|\.\d)')
IPV6_CANDIDATE = re.compile(r'(?<![0-9A-Fa-f:.])[0-9A-Fa-f:.]+(?:%[\w.-]+)?')
PAIR = re.compile(r'(?i)((?:\w*secret\w*|\w*private[ _-]?key\w*|passw(?:or)?d\w*|passphrase|mnemonic|\w*token|api[ _-]?key\w*)["\']?[ \t]*[:=][ \t]*)("[^"\n]*"|\'[^\'\n]*\'|[^\s"\',}]+)')
BEARER = re.compile(r'(?i)\b((?:bearer|basic)[ \t]+)([A-Za-z0-9._~+/=-]+)')
COOKIE = re.compile(r'(?i)\b((?:set-)?cookie[ \t]*:[ \t]*)([^\r\n]+)')
USERINFO = re.compile(r'(?i)\b([a-z][a-z0-9+.-]*://)[^/\s@:]+:[^/\s@]+@')


def secrets_of(root):
    """Every secret-looking value inside the denied key and credential files under `root` (read at most 64 KiB each)."""
    out = set()
    for base, _, names in os.walk(root):
        for n in names:
            rel = os.path.relpath(os.path.join(base, n), root).replace(os.sep, '/')
            if re.search(r'(key|secret|credential|seed|wallet|keystore|\.pem$)', rel, re.I) and not rel.endswith('.address'):
                try:
                    with open(os.path.join(base, n), 'rb') as f:
                        raw = f.read(65536)
                except OSError:
                    continue
                if 16 <= len(raw) <= 64 and not raw.isascii():  # a raw binary key (pocol-key files hold 32 bytes)
                    out.update({raw.hex(), base64.b64encode(raw).decode().rstrip('='), base64.urlsafe_b64encode(raw).decode().rstrip('=')})
                for v in SECRET_VALUE.findall(raw.decode('utf-8', 'replace')):
                    out.add(v[2:] if v.lower().startswith('0x') else v)
    return {v for v in out if len(v) >= 20}


def parse_ip(s):
    """`s` as an IP address (an IPv4-mapped one as its IPv4 address; a zone index ignored), or None."""
    try:
        a = ipaddress.ip_address(s.split('%', 1)[0])
    except ValueError:
        return None
    return a.ipv4_mapped if a.version == 6 and a.ipv4_mapped is not None else a


def is_address(s):
    """Whether `s` is an IP address to redact: any but loopback and the unspecified address."""
    a = parse_ip(s)
    return a is not None and not (a.is_loopback or a.is_unspecified)


def ipv6_in(run):
    """The IPv6 address an IPV6_CANDIDATE run holds and the text after it, or None: the run whole, without a trailing
    '.' or ':', or without a trailing ':port'."""
    if run.count(':') < 2:
        return None
    bare = run.rstrip('.:')
    forms = [(run, ''), (bare, run[len(bare):])]
    head, _, port = bare.rpartition(':')
    if port.isdigit() and head.count(':') >= 2:
        forms.append((head, run[len(head):]))
    for address, rest in forms:
        if parse_ip(address) is not None:
            return address, rest
    return None


def redact(text, secrets):
    hit = False
    for v in secrets:
        if v in text or v.lower() in text.lower():
            text = re.sub(re.escape(v), '[REDACTED]', text, flags=re.I)
            hit = True
    text, n = PAIR.subn(lambda m: m.group(1) + '[REDACTED]', text)
    text, b = BEARER.subn(lambda m: m.group(1) + '[REDACTED]', text)
    text, c = COOKIE.subn(lambda m: m.group(1) + '[REDACTED]', text)
    text, u = USERINFO.subn(lambda m: m.group(1) + '[REDACTED]@', text)
    found = []

    def address(m):
        if is_address(m.group(0)):
            found.append(1)
            return '[REDACTED-IP]'
        return m.group(0)

    def address6(m):
        hit = ipv6_in(m.group(0))
        if hit and is_address(hit[0]):
            found.append(1)
            return '[REDACTED-IP]' + hit[1]
        return m.group(0)
    text = IPV6_CANDIDATE.sub(address6, text)
    text = IPV4_CANDIDATE.sub(address, text)
    return text, hit or n > 0 or b > 0 or c > 0 or u > 0 or bool(found)


def collect(sources, out, max_file, max_total, max_files):
    os.makedirs(out, exist_ok=True)
    index = {'included': [], 'excluded': [], 'bounds': {'maxFileBytes': max_file, 'maxTotalBytes': max_total, 'maxFiles': max_files}}
    total = 0
    for src in sources:
        if not os.path.isdir(src):
            continue
        tag = os.path.basename(os.path.normpath(src))
        secrets = secrets_of(src)
        for base, dirs, names in os.walk(src):
            dirs.sort()
            for n in sorted(names):
                path = os.path.join(base, n)
                rel = os.path.relpath(path, src).replace(os.sep, '/')
                label = f'{tag}/{rel}'
                if os.path.islink(path) or not os.path.isfile(path):
                    index['excluded'].append({'path': label, 'reason': 'not a regular file'})
                    continue
                if DENY.search(rel):
                    index['excluded'].append({'path': label, 'reason': 'secret, key, journal, data store or network description'})
                    continue
                if not ALLOW.search(rel):
                    index['excluded'].append({'path': label, 'reason': 'not on the evidence allowlist'})
                    continue
                if len(index['included']) >= max_files or total >= max_total:
                    index['excluded'].append({'path': label, 'reason': 'over the artifact bounds'})
                    continue
                size = os.path.getsize(path)
                limit = min(max_file, max_total - total)  # the bound on the bytes WRITTEN
                keep = min(size, limit)
                with open(path, 'rb') as f:
                    f.seek(size - keep)
                    data = f.read(keep)
                if keep < size:  # start at a line, so no secret or address is cut in two (and left half unredacted)
                    nl = data.find(b'\n')
                    data = data[nl + 1:] if nl >= 0 else b''
                text, redacted = redact(data.decode('utf-8', 'replace'), secrets)
                data = text.encode('utf-8')
                cut = keep < size
                if len(data) > limit:  # markers and replacement characters grew it past the bound: its tail, from a line
                    data = data[len(data) - limit:]
                    nl = data.find(b'\n')
                    data = data[nl + 1:] if nl >= 0 else b''
                    cut = True
                dest = os.path.join(out, tag, rel)
                os.makedirs(os.path.dirname(dest), exist_ok=True)
                with open(dest, 'wb') as f:
                    f.write(data)
                total += len(data)
                index['included'].append({'path': label, 'bytes': len(data), 'sourceBytes': size, 'truncated': cut,
                                          'redacted': redacted, 'sha256': hashlib.sha256(data).hexdigest()})
    index['totalBytes'] = total
    with open(os.path.join(out, 'INDEX.json'), 'w', encoding='utf-8') as f:
        json.dump(index, f, indent=1)
    return index


def self_test():
    """The collector on adversarial input: a key value in a log (whole, and cut by the tail bound), secret pairs,
    addresses (IPv4, IPv6, loopback kept, clock times kept), invalid UTF-8, an oversized file, denied names, a
    symlinked run directory and a symlinked file. Exit status 0 only if nothing secret or address-like is copied and
    every bound holds."""
    import tempfile
    root = tempfile.mkdtemp(prefix='e2e-evidence-selftest-')
    keep, out, outside = os.path.join(root, 'keep'), os.path.join(root, 'out'), os.path.join(root, 'outside')
    run = os.path.join(keep, 'run-1')
    for d in (os.path.join(run, 'f1', 'state'), os.path.join(run, 'reward-keys'), outside):
        os.makedirs(d)
    key = 'ab' * 32
    with open(os.path.join(run, 'reward-keys', 'r1.pocol-key'), 'w') as f:
        f.write(json.dumps({'secret': key}))
    bound = 2000
    raw_key = bytes(range(200, 232))  # a pocol-key file: 32 raw bytes
    with open(os.path.join(run, 'f1', 'identity.pocol-key'), 'wb') as f:
        f.write(raw_key)
    log = ('[f1 06:35:42] start\n' + f'leaked {key} here\n' + 'password=hunter2 token: abc123\n'
           + 'peer 198.51.100.23:30300 self 192.0.2.7 v6 [2001:db8::1]:30301 2001:db8:0:0:1:2:3:4 loopback 127.0.0.1:8540 any 0.0.0.0\n'
           + 'rust [2001:db8::1:2]:30300 [2001:db8::1ff:fe23:4567:890a]:30300 [64:ff9b::c000:207]:30300 [::ffff:c000:207]:1 [2001:db8::2%eth0]:9\n'
           + 'connected to 203.0.113.87. mapped ::ffff:198.51.100.4 loop [::1]:8545\n'
           + f'raw key 0x{raw_key.hex()} and {raw_key.hex().upper()}\n'
           + '{"secretKey": "s3cr3tvalue", "privateKeyHex": "deadbeefcafe", "mnemonic": "word word"} Authorization: Bearer abc.def-ghi\n'
           + 'kept: mac 00:1a:2b:3c:4d:5e hash 0xfefefaafc711 time 12:34:56 v1.2.3\n'
           # PR #139 review: unbracketed with a port, before punctuation, after '_' or a letter; quoted and other credentials
           + 'v6 2001:db8::5:30300 then 2001:db8::6. and 2001:db8::7: refused id_2001:db8::8 peer_10.1.2.3 v10.1.2.4 10.1.2.5x\n'
           + '{"token": "abc def"} Authorization: Basic dXNlcjpwYXNz Cookie: sid=c00k1e; x=y url http://usr:pw9@example.org/\n')
    with open(os.path.join(run, 'f1.log'), 'w') as f:
        f.write(log)
    with open(os.path.join(run, 'cut.log'), 'w') as f:  # the tail bound starts inside the key value
        f.write('x' * 10 + key + '\n' + 'y' * (bound - 41) + '\n')  # bound + 35 bytes: the tail starts 25 digits into the key
    with open(os.path.join(run, 'bin.log'), 'wb') as f:
        f.write(b'\xff\xfe' * 1500 + b'\n')
    with open(os.path.join(run, 'f1', 'state', 'blocks.journal'), 'w') as f:
        f.write(key)
    with open(os.path.join(run, 'status-f1.json'), 'w') as f:
        f.write('{"head": 1}')
    with open(os.path.join(outside, 'secret.log'), 'w') as f:
        f.write('outside the keep tree\n')
    os.symlink(outside, os.path.join(keep, 'run-link'))
    os.symlink(os.path.join(outside, 'secret.log'), os.path.join(run, 'linked.log'))
    roots = [os.path.join(keep, d) for d in sorted(os.listdir(keep)) if not os.path.islink(os.path.join(keep, d))]
    index = collect(roots, out, bound, 100_000, 50)
    copied = {}
    for base, _, names in os.walk(out):
        for n in names:
            with open(os.path.join(base, n), 'rb') as f:
                copied[os.path.relpath(os.path.join(base, n), out)] = f.read()
    blob = b''.join(copied.values())
    small = os.path.join(root, 'small')  # a file within the bound whose redaction makes it longer loses no line
    os.makedirs(os.path.join(small, 'run-s'))
    with open(os.path.join(small, 'run-s', 'n.log'), 'w') as f:
        f.write('first line\n' + 'peer 203.0.113.5\n' * 20)
    collect([os.path.join(small, 'run-s')], os.path.join(small, 'out'), 400, 10_000, 50)
    # PR #139 review: runs that backtracked cubically (about 6 s at 1,600 characters, 8x per doubling) take milliseconds.
    import time
    t = time.monotonic()
    for adversarial in ('a:' * 50_000 + 'g', ':' * 100_000 + 'g', '1.' * 50_000 + 'x', ('ab:' * 30 + ' ') * 3000):
        redact(adversarial, set())
    linear = time.monotonic() - t < 5.0
    with open(os.path.join(small, 'out', 'run-s', 'n.log'), 'rb') as f:
        small_out = f.read()
    checks = {
        'no key value, whole or in part': key[:16].encode() not in blob and key[-16:].encode() not in blob,
        'no raw binary key value, any case': raw_key.hex().encode() not in blob.lower(),
        'no secret pair or bearer value': all(v not in blob for v in (b'hunter2', b'abc123', b's3cr3tvalue', b'deadbeefcafe', b'word word', b' word"', b'abc.def-ghi')),
        'no quoted, Basic, cookie or URL credential': all(v not in blob for v in (b'abc def', b' def"', b'dXNlcjpwYXNz', b'c00k1e', b'pw9', b'usr:')),
        'no non-loopback address': all(a not in blob for a in (b'198.51.100.23', b'192.0.2.7', b'2001:db8::1]', b'2001:db8', b'fe23:4567', b'64:ff9b', b'c000:207', b'2001:db8::2', b'203.0.113.87', b'198.51.100.4',
                                                               b'10.1.2.3', b'10.1.2.4', b'10.1.2.5')),
        'a port and punctuation after an address kept': b'[REDACTED-IP]:30300 then [REDACTED-IP]. and [REDACTED-IP]: refused id_[REDACTED-IP]' in blob,
        'loopback and clock times kept': b'127.0.0.1:8540' in blob and b'06:35:42' in blob and b'[::1]:8545' in blob,
        'macs, hashes, times and versions kept': all(v in blob for v in (b'00:1a:2b:3c:4d:5e', b'0xfefefaafc711', b'12:34:56', b'v1.2.3')),
        'a file within the bound keeps its first line after redaction': small_out.startswith(b'first line') and b'203.0.113.5' not in small_out,
        'no journal, key file or symlinked content': not any(k.endswith(('.journal', '.pocol-key')) for k in copied) and b'outside the keep tree' not in blob,
        'per-file bound on output bytes (invalid UTF-8 included)': all(len(v) <= bound for k, v in copied.items() if k != 'INDEX.json'),
        'the cut file kept its whole last line': copied.get('run-1/cut.log', b'').startswith(b'y'),
        'status snapshot kept': 'run-1/status-f1.json' in copied,
        'linear on long colon and hex runs': linear,
    }
    shutil.rmtree(root, ignore_errors=True)
    print(json.dumps({'result': 'PASS' if all(checks.values()) else 'FAIL', 'checks': checks, 'included': len(index['included'])}))
    return 0 if all(checks.values()) else 1


def main():
    if sys.argv[1:] == ['--self-test']:
        return self_test()
    a = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    a.add_argument('--out', required=True)
    a.add_argument('--max-file-bytes', type=int, default=1 << 20)
    a.add_argument('--max-total-bytes', type=int, default=40 << 20)
    a.add_argument('--max-files', type=int, default=400)
    a.add_argument('sources', nargs='*')
    args = a.parse_args()
    roots = []
    for s in args.sources:  # a keep directory holds one subdirectory per kept run
        if os.path.isdir(s) and not os.path.islink(s):  # a symlinked run directory is not followed
            roots += [os.path.join(s, d) for d in sorted(os.listdir(s)) if os.path.isdir(os.path.join(s, d)) and not os.path.islink(os.path.join(s, d))] or [s]
    index = collect(roots, args.out, args.max_file_bytes, args.max_total_bytes, args.max_files)
    print(json.dumps({'included': len(index['included']), 'excluded': len(index['excluded']), 'totalBytes': index['totalBytes'],
                      'redacted': sum(1 for x in index['included'] if x['redacted'])}))
    return 0


if __name__ == '__main__':
    sys.exit(main())
