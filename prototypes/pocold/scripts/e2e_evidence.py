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
    checked with `ipaddress`; the forms below; a Rust `a::b` path piece the context proves is no address, `rust_path`;
    what cannot be told apart from part of an address is redacted) replaced by
    [REDACTED]; it is then its LAST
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
# ':port' (the IPv6 text forms: compressed, '::'-led, IPv4-embedded, bracketed or not); a ':N' that could be a group
# (at most 4 digits) is hidden with it. Every reading of a run (whole, after a label colon) that is an address is
# hidden, with what lies between (`ipv6_readings`; owner decision 2027-01-02: when in doubt, redact). One run per
# start, no nested repetition: linear in the text (the earlier three-star candidate backtracked cubically on a long ':'
# run, PR #139 review). Not covered: abbreviated forms that are no address (an address-group prefix such as '10.1', a
# leading-zero quad); node logs print whole addresses. A reading that is a piece of a Rust path which the context
# proves (`Key::devnet` holds the run '::de', `pocold::wallet` 'd::', both between letters) is kept: see `rust_path`
# (before 2027-01-01 such pieces were redacted, so evidence collected before then, e.g.
# evidence-2026-12-18-frozen-split-main, has false markers; since 2027-01-02 unproven ones such as `Node::fee_ranks` are
# redacted again).
# A run's leading '.' characters are punctuation ('failed.fe80::1', 'dialing...2001:db8::1'), and an IPv4 candidate may
# follow a '.' that follows no digit ('failed.192.0.2.1'), though not a digit and '.' ('1.2.3.4.5' is no address); both
# were kept in the clear before the 2027-01-01 review.
IPV4_CANDIDATE = re.compile(r'(?<!\d)(?<!\d\.)\d{1,3}(?:\.\d{1,3}){3}(?!\d|\.\d)')
IPV6_CANDIDATE = re.compile(r'(?<![0-9A-Fa-f:.])[0-9A-Fa-f:.]+(?:%[\w.-]+)?')
# PAIR: the `\w*`-led names start at a word boundary. A match of one inside a word also matches from the word's start
# (`\w*` takes the letters before it), so the matches are the same; without the `\b` each position inside a long word run
# rescanned it, quadratic (2027-01-01). PAIR and USERINFO are the reference definitions: `redact_pairs` and
# `redact_userinfo` apply them in linear time (below), and the self-test compares the two on short texts.
PAIR = re.compile(r'(?i)((?:\b\w*secret\w*|\b\w*private[ _-]?key\w*|passw(?:or)?d\w*|passphrase|mnemonic|\b\w*token|api[ _-]?key\w*)["\']?[ \t]*[:=][ \t]*)("[^"\n]*"|\'[^\'\n]*\'|[^\s"\',}]+)')
BEARER = re.compile(r'(?i)\b((?:bearer|basic)[ \t]+)([A-Za-z0-9._~+/=-]+)')
COOKIE = re.compile(r'(?i)\b((?:set-)?cookie[ \t]*:[ \t]*)([^\r\n]+)')
USERINFO = re.compile(r'(?i)\b([a-z][a-z0-9+.-]*://)[^/\s@:]+:[^/\s@]+@')
# PAIR one word at a time (owner decision 2027-01-02). PAIR's `\w*` after a key word rescanned the rest of the word at
# each of the word's occurrences of it ('secret' * N: quadratic), and Python before 3.11 has no possessive quantifier.
# What follows a name in PAIR (a quote, blank, ':' or '=') is never a word character, so a name always ends where its
# word ends, or, for 'private key' and 'api key' written with ' ' or '-', where the next word (led by 'key') ends; and
# the rest of the match (separator and value) depends on that end alone. So a word matches if it holds secret,
# private[_]key, passw[or]d or api[_]key, or ends in token, passphrase or mnemonic, and the separator and a value
# follow it; else if it ends in 'private' or 'api', a ' ' or '-' and a word led by 'key' follow, and then the separator
# and a value. Words inside a replaced value are skipped, as PAIR resumes after it. Each word is searched a bounded
# number of times, and a value's scan ends at its quote or line end, which no later failing value can reuse: linear.
PAIR_WORD = re.compile(r'\w+')
PAIR_NAME = re.compile(r'(?i)secret|private_?key|passw(?:or)?d|api_?key')
PAIR_NAME_END = re.compile(r'(?i)(?:token|passphrase|mnemonic)\Z')
PAIR_SPLIT_END = re.compile(r'(?i)(?:private|api)\Z')
PAIR_KEY = re.compile(r'(?i)key')
PAIR_VALUE = re.compile(r'["\']?[ \t]*[:=][ \t]*("[^"\n]*"|\'[^\'\n]*\'|[^\s"\',}]+)')
# USERINFO one scheme run at a time: USERINFO rescanned a run of letters, digits and '+.-' from each letter after a
# '.', '-' or '+' ('a.' * N: quadratic, on main too). Its scheme must run to the end of the maximal such run (':' is
# not in it), so the run is followed by '://' and a user:password@, and holds a letter at a word start.
SCHEME_RUN = re.compile(r'(?i)[a-z0-9+.-]+')
SCHEME_START = re.compile(r'(?i)\b[a-z]')
USER_PASSWORD = re.compile(r'://[^/\s@:]+:[^/\s@]+@')


def redact_pairs(text):
    """PAIR.subn(group 1 + '[REDACTED]', text), in linear time: (the text, the number of values replaced)."""
    out, pos, n = [], 0, 0
    for w in PAIR_WORD.finditer(text):
        s, e = w.span()
        if s < pos:
            continue
        word = w.group()
        # each pattern character matches one character, so a name that ends the word lies in its last 10 (7) characters
        m = PAIR_VALUE.match(text, e) if PAIR_NAME.search(word) or PAIR_NAME_END.search(word[-10:]) else None
        if m is None and text[e:e + 1] in (' ', '-') and PAIR_KEY.match(text, e + 1) and PAIR_SPLIT_END.search(word[-7:]):
            m = PAIR_VALUE.match(text, PAIR_WORD.match(text, e + 1).end())
        if m:
            out += [text[pos:m.start(1)], '[REDACTED]']
            pos = m.end()
            n += 1
    return ''.join(out) + text[pos:], n


def redact_userinfo(text):
    """USERINFO.subn(group 1 + '[REDACTED]@', text), in linear time: (the text, the number of credentials replaced)."""
    out, pos, n = [], 0, 0
    for r in SCHEME_RUN.finditer(text):
        s, e = r.span()
        if s < pos or text[e:e + 3] != '://':
            continue
        m = USER_PASSWORD.match(text, e)
        if m and SCHEME_START.search(text, s, e):
            out += [text[pos:e + 3], '[REDACTED]@']
            pos = m.end()
            n += 1
    return ''.join(out) + text[pos:], n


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
    """The IPv6 address an IPV6_CANDIDATE run holds and the length of the text to hide, or None: the run whole,
    without a trailing '.' or ':', or without a trailing ':N'. An unbracketed ':N' is read as a port only when N cannot
    be an IPv6 group (5 digits or more); otherwise it is hidden with the address (owner decision 2027-01-02:
    'a:2001:db8:0:1:2:3:4:5' showed its last group as a port)."""
    if run.count(':') < 2:
        return None
    bare = run.rstrip('.:')
    for address in (run, bare):
        if parse_ip(address) is not None:
            return address, len(address)
    head, _, port = bare.rpartition(':')
    if port.isdigit() and head.count(':') >= 2 and parse_ip(head) is not None:
        return head, len(head) if len(port) > 4 else len(bare)
    return None


def ipv6_readings(run):
    """Every reading of a run as an address: (start, end, address), run[start:end] the text it hides. The run whole
    (`ipv6_in`), and the address that starts after one of its first two single ':' (a label such as 'addr:' or 'id:'
    runs into the candidate: 'addr:fe80::1' gives the run ':fe80::1', 'id:fe80::1' the run 'd:fe80::1'; 2027-01-01),
    a label colon right before the run's first '::' included ('addr:::abcd' gives the run ':::abcd'). The caller hides
    the union of the readings that are addresses (owner decision 2027-01-02: 'a:2001:db8:0:1:2:3:4:5' is both the label
    'a:' before an address and an address before the port ':5', so neither 'a' nor '5' may stay visible). Before
    2027-01-02 only the first reading found was hidden, the label ones only when the whole run was none."""
    out = []
    hit = ipv6_in(run)
    if hit:
        out.append((0, hit[1], hit[0]))
    limit = run.find('::') if '::' in run else len(run)
    starts = [i + 1 for i, c in enumerate(run[:limit]) if c == ':']
    if run[limit:limit + 3] == ':::':
        starts.append(limit + 1)
    for k in starts[:2]:
        hit = ipv6_in(run[k:])
        if hit:
            out.append((k, k + hit[1], hit[0]))
    return out


IDENT = frozenset('ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_')
NOT_HEX = frozenset('GHIJKLMNOPQRSTUVWXYZghijklmnopqrstuvwxyz')


def rust_path(address, text, start, end):
    """Whether an address reading at text[start:end] is a piece of a Rust `a::b` path, not an address: only where the
    context proves a path (owner decision 2027-01-02: what cannot be told apart from part of an address is redacted).
    It must be `L::R` with no other ':' and no '.' or '%' (so no IPv4-embedded, zone-indexed or ':'-grouped address),
    R empty or letter-led, and the identifiers it would belong to must carry it: the left one (L with the ASCII
    identifier characters before it) and the right one (R with those after it) each hold a letter no IPv6 group can
    hold (g-z), unless empty (the 2027-01-01 rule, kept so nothing it redacted comes back). Then one proof: an ASCII
    letter (g-z, as the candidate run is maximal over hex) touches the candidate on BOTH sides (`Key::devnet`,
    `Sha256::digest`, `u8::MAX`, `pocold::wallet`); or a letter on its left and Rust-only syntax right after an empty R
    (`Vec::<u8>`, `std::{io}`, `glob::*`); or a letter on one side whose identifier text goes on to another '::' (a
    path chain: `<T as ::core::fmt>`, `Self::Node::`, `::beefy::run`). Redacted, as an address could be read there:
    `peerfd00::`, `to2001::,`, `via ::beefy`, `link_fe80::abcscope`, `id_fe80::beef`, `fd00::beefx`, hex-only names
    (`cafe::Facet`, `B256::ZERO`, `f::raw`), and, on purpose, paths whose identifier runs on through '_' or a digit on
    one side only (`Node::fee_ranks`, `tests::a_store`, `state_store::FEE_CAP`, `link_fe80::scope`) or ends the
    path (`Node::,`), and a path after '>' (`<T as Trait>::call_once`, `Vec<u8>::from`: a '>' may close a tag or end an
    arrow before an address, so it proves nothing). `latency::` stays: '::' is the unspecified address. Each scan stops at the first non-identifier
    character, and the texts between candidates are disjoint, so the collector stays linear."""
    if any(c in address for c in '.%') or address.count(':') != 2 or '::' not in address:
        return False
    left, right = address.split('::')
    if right and not right[0].isalpha():
        return False
    i = start
    while i and text[i - 1] in IDENT:
        i -= 1
    j = end
    while j < len(text) and text[j] in IDENT:
        j += 1
    fl, fr = text[i:start] + left, right + text[end:j]
    safe = lambda s: not s or any(c in NOT_HEX for c in s)
    letter = lambda c: c.isascii() and c.isalpha()
    lt = start > 0 and letter(text[start - 1])
    rt = end < len(text) and letter(text[end])
    proof = ((lt and rt) or (lt and not right and text[end:end + 1] in ('<', '{', '*'))
             or (rt and text[j:j + 2] == '::') or (lt and i >= 2 and text[i - 2:i] == '::'))
    return safe(fl) and safe(fr) and proof


def redact(text, secrets):
    hit = False
    for v in secrets:
        if v in text or v.lower() in text.lower():
            text = re.sub(re.escape(v), '[REDACTED]', text, flags=re.I)
            hit = True
    text, n = redact_pairs(text)
    text, b = BEARER.subn(lambda m: m.group(1) + '[REDACTED]', text)
    text, c = COOKIE.subn(lambda m: m.group(1) + '[REDACTED]', text)
    text, u = redact_userinfo(text)
    found = []

    def address(m):
        if is_address(m.group(0)):
            found.append(1)
            return '[REDACTED-IP]'
        return m.group(0)

    def address6(m):
        run = m.group(0)
        body = run.lstrip('.')  # leading dots are punctuation: 'failed.fe80::1', 'dialing...2001:db8::1'
        base = m.start() + len(run) - len(body)
        spans = [(a, b) for a, b, addr in ipv6_readings(body)
                 if is_address(addr) and not rust_path(addr, m.string, base + a, base + b)]
        if not spans:
            return run
        found.append(1)
        a, b = min(s for s, _ in spans), max(e for _, e in spans)  # every reading hidden, and what lies between
        return run[:len(run) - len(body) + a] + '[REDACTED-IP]' + body[b:]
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
           + '{"token": "abc def"} Authorization: Basic dXNlcjpwYXNz Cookie: sid=c00k1e; x=y url http://usr:pw9@example.org/\n'
           + 'rust pocold::wallet::register: core::result::Result Key::devnet latency:: Sha256::digest to [2001:db8::9]:30303\n')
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
    # 2027-01-01: a long run of word characters (a hex blob such as raw transaction data) made the secret-pair
    # pattern quadratic (about 5 s at 16,000 characters, 4x per doubling), on main too.
    for adversarial in ('a:' * 50_000 + 'g', ':' * 100_000 + 'g', '1.' * 50_000 + 'x', ('ab:' * 30 + ' ') * 3000,
                        'x' * 40_000, '0x' + 'ab' * 20_000):
        redact(adversarial, set())
    linear = time.monotonic() - t < 5.0
    # Owner decision 2027-01-02: one word made of a key word repeated kept the secret-pair pattern quadratic (each
    # occurrence rescanned the rest of the word: 80,000 characters of 'secret' took about 19 s), and a run of letters
    # and '.', '-' or '+' kept the URL-credential pattern quadratic (each letter after a '.' rescanned the run). Judged
    # by growth, so a CI machine's speed does not matter: the best of 5 timings at 8 times the length (taken in turn
    # with those at 1 time, so both see the same load) must stay under 24 times the best at 1 time (linear: about 8;
    # quadratic: 64) and under 2 s; an attempt over 2 s fails at once.
    def growth_ok(unit, n=4000, cap=2.0):
        texts, best = ((unit * n)[:n], (unit * 8 * n)[:8 * n]), [float('inf')] * 2
        for _ in range(5):
            for k, s in enumerate(texts):
                a = time.perf_counter()
                redact(s, set())
                best[k] = min(best[k], time.perf_counter() - a)
                if best[k] > cap:
                    return False
        return best[1] < 24 * max(best[0], 1e-4)
    # The linear scanners give exactly what their reference patterns give, on short texts where the patterns are fast:
    # fixed edge cases and seeded random joins of the names, separators, values and the characters that fold to them.
    import random
    rng = random.Random(20270102)
    parts = ['secret', 'Private', 'private', 'key', 'KEY', 'api', 'passwd', 'password', 'passphrase', 'mnemonic', 'token',
             'x', '_', ' ', '-', '=', ':', '"', "'", '\t', ',', '}', '\n', 'v', '\u017f', '\u212a',
             'http', 'git+ssh', '://', 'u', '@', '/', '.', '+', '1', '\u00e9']
    samples = ['private key=1', 'api-key: "a b"', 'secret"= v', 'x_apikey_y=1 z', 'PASSWORD\t:\t\'q\'', 'private  key=1',
               'a.b-http://u:p@h', '-http://u:p@x', '1http://u:p@x', '\u00e9http://u:p@x', 'x.://u:p@y', 'h://u:p@x://v:w@y',
               'secret="x"token=2 secret=', 'api key', 'private-keyed=v', 'tokens=1 mytoken=2 \u212aEY=3',
               'my_private_key=abc PRIVATE_KEY: x']
    samples += [''.join(rng.choice(parts) for _ in range(rng.randrange(1, 12))) for _ in range(6000)]
    pick = lambda alphabet, k: ''.join(rng.choice(alphabet) for _ in range(rng.randrange(k)))
    samples += [pick(' (.-+_a1\u00e9', 4) + pick('ahZ9+.-_\u212a\u017f\u00e9', 7) + rng.choice(['://', '://', ':/'])
                + 'u' + pick('u1.-%', 4) + rng.choice(['', '', ':', '@', '/', ' ']) + rng.choice([':', ':', '']) + pick('p1.-:', 4)
                + rng.choice(['', '', '@', '/', ' ']) + rng.choice(['@', '@', '']) + pick('h./ @', 4)
                for _ in range(3000)]
    same = all(redact_pairs(s) == PAIR.subn(lambda m: m.group(1) + '[REDACTED]', s)
               and redact_userinfo(s) == USERINFO.subn(lambda m: m.group(1) + '[REDACTED]@', s) for s in samples)
    growth = {u: growth_ok(u) for u in ('secret', 'privatekey', 'apikey', 'passwd', 'password', 'private_key',
                                        'SecretPasswdApiKeyPrivateKeyToken', 'a.', 'x-', 'k+')}
    with open(os.path.join(small, 'out', 'run-s', 'n.log'), 'rb') as f:
        small_out = f.read()
    # Rust `::` paths are no address (the 2026-12-18 evidence had 353 false markers such as `txsign::Key[REDACTED-IP]vnet`):
    # each line must come out exactly as given. R = '[REDACTED-IP]'.
    R = '[REDACTED-IP]'
    lines = {
        'Rust paths kept verbatim in error messages': [
            ('error: pocold::wallet::register failed: core::result::Result<(), std::io::Error>',) * 2,
            ('bounded by latency::BOUND_BYTES and latency:: at the end, pocol_lp4_execution::txsign::Key::devnet).',) * 2,
            ('(state_store::CACHE_ENTRY, Node::resident_bytes) receipts::encode chain::checkedOwners Limits::disk Node::open',) * 2,
            ('whole paths: crate::abc::def::run Self::cafe::Face::new <T as ::core::fmt::Debug>',) * 2,
            ('generics and groups: Vec::<u8> HashMap::<Key, u8>::new std::{io, fmt} or Vec::new',) * 2,
            # proven by Rust-only syntax or a '::' chain through identifier text (owner decision 2027-01-02)
            ('use crate::glob::*; Self::Node:: x ::beefy::run Sha256::digest u8::MAX latency::',) * 2,
        ],
        # Owner decision 2027-01-02: a fragment that cannot be told apart from part of an address is redacted; a path
        # is kept only when an ASCII letter touches the candidate on both sides or Rust syntax proves it. These paths
        # are redacted on purpose (an identifier runs on through '_' or a digit on one side only, or a trailing '::'
        # with nothing after it); before 2027-01-02 they were kept.
        'intended over-redaction: a path the context does not prove': [
            ('(state_store::FEE_CAP, Node::) Node::fee_ranks tests::a_store super::F_OFF',
             f'(state_stor{R}_CAP, No{R}) No{R}_ranks tests{R}_store super{R}_OFF'),
            # a '>' proves nothing (owner decision 2027-01-02, round 2 review): it may close a tag or end an arrow
            ('<T as Trait>::call_once Vec<u8>::from <_>::deserialize Option::<Address>::default',
             f'<T as Trait>{R}ll_once Vec<u8>{R}rom <_>{R}serialize Option::<Address>{R}ult'),
            ('secp256k1::ec_recover bls12_381::map_fp link_fe80::scope crate::a::*',
             f'secp256k{R}_recover bls12_{R}map_fp link_{R}scope crat{R}::*'),
        ],
        'a Rust path and an address on one line: the address redacted, the path kept': [
            ('pocold::wallet::register dialing 2001:db8::8a2e:370:7334 failed: std::io::Error',
             f'pocold::wallet::register dialing {R} failed: std::io::Error'),
            ('Key::devnet peer [2001:db8::1]:30303 core::result::Result fe80::1', f'Key::devnet peer [{R}]:30303 core::result::Result {R}'),
        ],
        'IPv6 forms redacted exactly: compressed, bracketed with a port, punctuation, embedded IPv4': [
            ('fe80::1 fe80::1%eth0 2001:db8::8a2e:370:7334 [2001:db8::1]:30303', f'{R} {R} {R} [{R}]:30303'),
            ('to 2001:db8::1, then (2001:db8::1) and 2001:db8::1.', f'to {R}, then ({R}) and {R}.'),
            ('mapped ::ffff:192.0.2.1 nat64 64:ff9b::192.0.2.33 id_2001:db8::8 id_fe80::1', f'mapped {R} nat64 {R} id_{R} id_{R}'),
            # next to a word character, but no `L::R` identifier pair: ':'-grouped, IPv4-embedded, zone-indexed
            ('id_2001:db8::abcd peer_::ffff:192.0.2.1 id_fe80::abcd%eth0 id_64:ff9b::c000:221x', f'id_{R} peer_{R} id_{R} id_{R}x'),
            # next to a word character, but no identifier before or after the '::' (a digit-led group)
            ('2001::beef_x 2001::Thing fe80::1abc_x', f'{R}_x {R}Thing {R}_x'),
        ],
        'IPv4 with ports redacted, loopback and the unspecified address kept': [
            ('peer 198.51.100.23:30300 self 192.0.2.7:9 at 203.0.113.87.', f'peer {R}:30300 self {R}:9 at {R}.'),
            ('loop 127.0.0.1:8540 [::1]:8545 ::1 :: any 0.0.0.0 [::]:30300',) * 2,
        ],
        'an address right after a colon-terminated label is redacted (the candidate starts at that colon)': [
            ('addr:fe80::1 peer:2001:db8::8a2e:370:7334 x ip:2001:db8::1, v4:198.51.100.7', f'addr:{R} peer:{R} x ip:{R}, v4:{R}'),
            ('to:[2001:db8::1]:30303 from:2001:db8::5:30300', f'to:[{R}]:30303 from:{R}:30300'),
            # 'd:fe80::1' is itself a valid address, so the run is redacted whole (privacy first), as before.
            ('id:fe80::1%eth0', f'i{R}'),
        ],
        'an ambiguous token that is an address on its own is redacted': [
            # review 2027-01-01: a name whose left or right identifier holds no letter beyond a-f is redacted, privacy
            # first (before the review the branch kept these, and so an address glued to '_' leaked);
            # `link_fe80::scope` is redacted too since 2027-01-02 (a '_' on its left, not a letter)
            ('hex-letter names: Abc::define dead::beef_t my_dead::beef cafe::Facet x_cafe::Face link_fe80::scope fe80::Thing',
             f'hex-letter names: {R}ine {R}_t my_{R} {R}t x_{R} link_{R}scope {R}Thing'),
            ('abc::def dead::beef cafe::Face (fe80::) =abc::def; abc::def.x dead::beef:y', f'{R} {R} {R} ({R}) ={R}; {R}.x {R}:y'),
        ],
    }
    # Independent review 2027-01-01: these addresses were left in the clear (the first two groups by this branch's
    # Rust-path rule, which main redacted; the dotted forms on main too; the ':::' forms by the label rule).
    lines.update({
        'an address glued to an identifier by "_" or a trailing letter is redacted': [
            ('id_fe80::beef peer_fd00::beef:30303 conn_2001::beef eth0_fe80::a', f'id_{R} peer_{R}:30303 conn_{R} eth0_{R}'),
            ('fd00::beefx fe80::abcd_peer x_fd00:: ip6_::beef addr:fe80::beefx', f'{R}x {R}_peer x_{R} ip6_{R} addr:{R}x'),
            # a letter on one side only, where the other side holds a group; a digit-led right group
            ('addrfe80::cafe peerfd00::beef, xfe80::1abcy', f'addr{R} peer{R}, x{R}y'),
        ],
        'an address after ".", ".." or "..." is redacted, IPv4 and IPv6; a dotted version is not an address': [
            ('failed.192.168.1.7 dialing...10.0.0.1:30303 retry..203.0.113.9, end', f'failed.{R} dialing...{R}:30303 retry..{R}, end'),
            ('host.fe80::1 dialing...2001:db8:0:1:2:3:4:5 retry.fe80::1:2:3:4 v1.2.3.4.5', f'host.{R} dialing...{R} retry.{R} v1.2.3.4.5'),
            # dots, then a label the address runs into; a non-ASCII letter is no identifier letter here
            ('retry..12345:fe80::1 \u00f1fe80::beef\u00f1', f'retry..12345:{R} \u00f1{R}\u00f1'),
            # a non-ASCII letter before an empty left side glues nothing (second review, 2027-01-01)
            ('\u00e9::cafe_id peer \u00f1::ab_z end', f'\u00e9{R}_id peer \u00f1{R}_z end'),
        ],
        'an address after a label colon right before "::", or after the second label colon, is redacted': [
            ('addr:::abcd addr:::ffff:a00:1 ae:12345:fe80::1 loop:::1', f'addr:{R} addr:{R} ae:12345:{R} loop:::1'),
        ],
    })
    # Owner decision 2027-01-02: what the 2027-01-01 rule still kept (its documented residual) is redacted.
    lines.update({
        'a one-group address glued to identifier text on one side is redacted': [
            ('peerfd00:: up', f'peer{R} up'),
            ('dial to2001::, ok', f'dial to{R}, ok'),
            ('{"v6":"hostfd00:::30303"}', '{"v6":"host' + R + ':30303"}'),
            ('via ::beefy and ::cafez', f'via {R}y and {R}z'),
            # a '>' before '::' proves nothing: an arrow or a closing tag may stand before an address
            ('peer=>::beef up ->::cafe, <x>::fd00 <td>::beefy', f'peer=>{R} up ->{R}, <x>{R} <td>{R}y'),
            ('link_fe80::abcscope', f'link_{R}scope'),
        ],
        'a trailing ":N" that could be a group, and a short label that could be a group, are hidden with the address': [
            ('x ...a:2001:db8:0:1:2:3:4:5 y', f'x ...{R} y'),
            ('_.a:1:2:3:4:5:6:7:8...', f'_.{R}...'),
            ('ab:2001:db8:0:1:2:3:4:5 end', f'{R} end'),
            # a 5-digit ':N' cannot be a group: it stays a port; a 1-digit one could be, so it is hidden
            ('fe80::1:2:3:4:5:6:9 and 2001:db8:0:0:1:2:3:4:65535', f'{R} and {R}:65535'),
        ],
        # each clause of the proof with a case it alone decides (mutation run, 2027-01-02): Rust syntax needs a letter
        # on its left and an empty R, a chain '::' and a letter on its side; the left and right identifiers must hold
        # g-z; a non-ASCII letter glues nothing
        'a reading kept only by the clause that proves it': [
            ('allow [fd00::*] and fd00::{a,b} <td>hostfd00::beef</td>', f'allow [{R}*] and {R}{{a,b}} <td>host{R}</td>'),
            ('allow x_fd00::* and y_fd00::{a}', f'allow x_{R}* and y_{R}{{a}}'),
            ('<peerfd00::> x', f'<peer{R}> x'),  # '<', '{' or '*' after an empty R is Rust syntax; a '>' is not
            ('->::cafe_x', f'->{R}_x'),
            ('peer ::cafez:30303 x ::cafe_z::y log::x_fd00:: up id:Node:: up', f'peer {R}z:30303 x {R}_z::y log::x_{R} up id:No{R} up'),
            ('x fd00::beefy::run Self::Key::de end \u00f1::cafez', f'x {R}y::run Self::Key{R} end \u00f1{R}z'),
            # a label reading that ends past the whole run's bare reading; a 4-digit ':N' could be a group
            ('1:2:3:4:5:6:7:8:: x fe80::1:2:3:4:5:6:8080 ok', f'{R} x {R} ok'),
        ],
        'an address and a proven Rust path on one line: the address redacted, the path kept': [
            ('Vec::<u8> dial fd00::beefy, std::{io} peerfd00:: up', f'Vec::<u8> dial {R}y, std::{{io}} peer{R} up'),
        ],
    })
    # The collector's output packaged like the CI artifact (upload-artifact zips the output directory): a synthetic keep
    # tree with the ambiguous cases above, collected, zipped (deflated, as the artifact is, and stored, so the archive's
    # own bytes can be scanned), and every packaged byte checked, not only redact()'s return value.
    import zipfile
    zkeep = os.path.join(root, 'zkeep', 'run-z')
    os.makedirs(zkeep)
    zlog = ('[z 01:02:03] peerfd00:: up\ndial to2001::, ok\n{"v6":"hostfd00:::30303"}\nvia ::beefy and ::cafez\n'
            'link_fe80::abcscope\nx ...a:2001:db8:0:1:2:3:4:5 y\n_.a:1:2:3:4:5:6:7:8...\n'
            'Vec::<u8> std::{io} <T as ::core::fmt::Debug> latency:: Key::devnet dial [2001:db8::7]:30303\n')
    with open(os.path.join(zkeep, 'z.log'), 'w') as f:
        f.write(zlog)
    with open(os.path.join(zkeep, 'status-z.json'), 'w') as f:
        f.write('{"peer": "198.51.100.9:30303", "self": "fd00::beef"}')
    zout = os.path.join(root, 'zout')
    collect([zkeep], zout, 100_000, 1_000_000, 50)
    packaged = []
    for mode, name in ((zipfile.ZIP_DEFLATED, 'deflated.zip'), (zipfile.ZIP_STORED, 'stored.zip')):
        zpath = os.path.join(root, name)
        with zipfile.ZipFile(zpath, 'w', mode) as z:
            for base, _, names in sorted(os.walk(zout)):
                for n in sorted(names):
                    p = os.path.join(base, n)
                    z.writestr(zipfile.ZipInfo(os.path.relpath(p, zout), (1980, 1, 1, 0, 0, 0)), open(p, 'rb').read(), mode)
        with zipfile.ZipFile(zpath) as z:
            members = {i.filename: z.read(i) for i in z.infolist()}
        packaged.append((members, open(zpath, 'rb').read(), mode == zipfile.ZIP_STORED))
    zleak = (b'fd00:', b'2001:', b':beef', b':cafe', b'fe80:', b'db8:', b'a:1:2', b':5 y', b':8.', b'peerfd', b'to2001',
             b'hostfd', b'beefy', b'cafez', b'abcscope', b'198.51.100.9')
    zlines = (b'peer[REDACTED-IP] up', b'dial to[REDACTED-IP], ok', b'host[REDACTED-IP]:30303', b'via [REDACTED-IP]y and [REDACTED-IP]z',
              b'link_[REDACTED-IP]scope', b'x ...[REDACTED-IP] y', b'_.[REDACTED-IP]...',
              b'Vec::<u8> std::{io} <T as ::core::fmt::Debug> latency:: Key::devnet dial [[REDACTED-IP]]:30303')
    zipped = all(set(members) == {'INDEX.json', 'run-z/z.log', 'run-z/status-z.json'}
                 and not any(s in b for s in zleak for b in list(members.values()) + [raw])
                 and all(s in members['run-z/z.log'] and (s in raw or not stored) for s in zlines) for members, raw, stored in packaged)
    line_checks = {name: all(redact(a, set())[0] == b for a, b in cases) for name, cases in lines.items()}
    line_misses = [(a, redact(a, set())[0]) for cases in lines.values() for a, b in cases if redact(a, set())[0] != b]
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
        'a copied log keeps its Rust paths and redacts the address beside them':
            b'rust pocold::wallet::register: core::result::Result Key::devnet latency:: Sha256::digest to [[REDACTED-IP]]:30303\n' in blob,
        'linear on long colon, hex and word runs': linear,
        'linear on a key word repeated in one word, and on letters joined by ".", "-" or "+"': all(growth.values()),
        'the linear pair and URL-credential scanners give what PAIR and USERINFO give': same,
        'the packaged artifact (zipped, deflated and stored) holds no ambiguous address fragment and keeps the proven paths': zipped,
        **line_checks,
    }
    shutil.rmtree(root, ignore_errors=True)
    print(json.dumps({'result': 'PASS' if all(checks.values()) else 'FAIL', 'checks': checks, 'included': len(index['included']),
                      **({'lines not as expected': line_misses} if line_misses else {}),
                      **({'superlinear inputs': [u for u, v in growth.items() if not v]} if not all(growth.values()) else {})}))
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
