#!/usr/bin/env python3
"""POCOLGEO cross-language vectors (Stage 4 PR B4, VA-SPEC §8.20): generator and check.

Standard library only; a test oracle that nothing ships or runs on a node. Every expected answer comes from the Python
reader the explorer already runs (deploy/rewards/pocol_geoip.py): its CSV build, its GeoDatabase (open, verify,
lookup) and its public_address filter. tests/geoip.rs checks the Rust reader (pocold::node::geoip) against
tests/data/geoip-vectors.json, byte for byte the same on every platform:

    python3 -B prototypes/pocold/tests/geoip_vectors.py --write    # regenerate
    python3 -B prototypes/pocold/tests/geoip_vectors.py --check    # regenerate in memory and compare

All data is synthetic: the countries are invented and it is NOT DB-IP data.
"""
import hashlib
import ipaddress
import json
import os
import random
import struct
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, 'data', 'geoip-vectors.json')
REWARDS = os.path.normpath(os.path.join(HERE, '..', '..', '..', 'deploy', 'rewards'))
sys.path.insert(0, REWARDS)
import pocol_geoip as geo  # noqa: E402

SEED = 20261204
COUNTRIES = ['AR', 'AU', 'BR', 'CA', 'DE', 'FR', 'GB', 'IE', 'JP', 'NL', 'NZ', 'US', 'ZA']


def python_open(raw):
    """('ok', header) or ('refused', message) for a database, by the Python reader: open (header, size, digest), then
    verify (every record), as `pocol_geoip.py info` does."""
    with tempfile.TemporaryDirectory() as tmp:
        path = os.path.join(tmp, 'db.bin')
        with open(path, 'wb') as f:
            f.write(raw)
        try:
            with geo.GeoDatabase(path) as db:
                db.verify()
                return 'ok', {'release': db.release, 'sourceSha256': db.source_sha256, 'ipv4Ranges': db.ipv4_ranges,
                              'ipv6Ranges': db.ipv6_ranges}
        except geo.GeoDatabaseError as error:
            return 'refused', str(error).split(': ', 1)[-1]


def python_lookups(raw, addresses):
    """[address, country or '', public 0/1] per address, by the Python reader."""
    out = []
    with tempfile.TemporaryDirectory() as tmp:
        path = os.path.join(tmp, 'db.bin')
        with open(path, 'wb') as f:
            f.write(raw)
        with geo.GeoDatabase(path) as db:
            for a in addresses:
                out.append([a, db.lookup(a) or '', 1 if geo.public_address(a) is not None else 0])
    return out


def database(csv_text, release, source):
    v4, v6 = geo.parse_csv(csv_text)
    return geo.encode_database(v4, v6, release, hashlib.sha256(source).hexdigest()), v4, v6


def ip4(n):
    return str(ipaddress.IPv4Address(n))


def ip6(n):
    return str(ipaddress.IPv6Address(n))


def edges(v4, v6):
    """Every record's first - 1, first, last and last + 1 (within the family), as text."""
    out = []
    for ranges, top, text in ((v4, 2**32 - 1, ip4), (v6, 2**128 - 1, ip6)):
        for low, high, _ in ranges:
            for x in (low - 1, low, high, high + 1):
                if 0 <= x <= top:
                    out.append(text(x))
    return out


def random_csv(rng):
    """A DB-IP-like CSV: sorted, non-overlapping rows from the first to the last address of each family, with gaps,
    'ZZ' rows and adjacent rows of one country (which the build merges)."""
    rows = []
    for top, text, count in ((2**32 - 1, ip4, 700), (2**128 - 1, ip6, 500)):
        at, span = 0, top // count
        for i in range(count):
            if at > top:
                break
            size = rng.randrange(1, max(2, span // 2)) if rng.random() < 0.9 else rng.randrange(1, 4)
            end = min(top, at + size - 1) if i < count - 1 else top
            country = 'ZZ' if rng.random() < 0.07 else rng.choice(COUNTRIES)
            rows.append(f'{text(at)},{text(end)},{country}')
            if end == top:
                break
            at = end + 1 + (0 if rng.random() < 0.6 else rng.randrange(1, max(2, span // 4)))
    return '\n'.join(rows) + '\n'


def public_edges():
    """The public filter's table edges, both families, plus IPv4-mapped forms."""
    out = []
    for net in geo._V4_EXCLUDED + geo._V6_EXCLUDED + (geo._V6_GLOBAL_UNICAST,):
        text = ip4 if net.version == 4 else ip6
        top = 2**32 - 1 if net.version == 4 else 2**128 - 1
        first, last = int(net.network_address), int(net.broadcast_address)
        for x in (first - 1, first, last, last + 1):
            if 0 <= x <= top:
                out.append(text(x))
                if net.version == 4:
                    out.append('::ffff:' + text(x))
    return out + ['::', '::1', 'fe80::1', 'fc00::1', 'ff02::1', '64:ff9b::808:808', '100::1', '::ffff:0:0']


def mutations(raw, n4):
    """(name, bytes, Rust refusal code or 'ok') for damaged copies of a valid database with n4 IPv4 records."""
    head, body = raw[:96], raw[96:]

    def with_header(**fields):
        magic, version, flags, release, source, records, c4, c6, reserved = geo.HEADER.unpack(head)
        values = dict(magic=magic, version=version, flags=flags, release=release, source=source, records=records, c4=c4,
                      c6=c6, reserved=reserved)
        values.update(fields)
        return geo.HEADER.pack(*(values[k] for k in ('magic', 'version', 'flags', 'release', 'source', 'records', 'c4', 'c6',
                                                       'reserved')))

    def redigest(new_body):
        return with_header(records=hashlib.sha256(new_body).digest()) + new_body

    def v4_record(i, first=None, last=None, country=None):
        f, l, c = geo.V4_RECORD.unpack_from(body, i * 10)
        rec = geo.V4_RECORD.pack(f if first is None else first, l if last is None else last, c if country is None else country)
        return body[:i * 10] + rec + body[(i + 1) * 10:]

    def v6_record(i, first=None, country=None):
        at = n4 * 10 + i * 34
        f, l, c = geo.V6_RECORD.unpack_from(body, at)
        rec = geo.V6_RECORD.pack(f if first is None else first, l, c if country is None else country)
        return body[:at] + rec + body[at + 34:]

    f0, l0, _ = geo.V4_RECORD.unpack_from(body, 0)
    f1, _, _ = geo.V4_RECORD.unpack_from(body, 10)
    _, l6_0, _ = geo.V6_RECORD.unpack_from(body, n4 * 10)
    swapped = body[10:20] + body[0:10] + body[20:]
    flipped = bytearray(body)
    flipped[5] ^= 1
    return [
        ('empty file', b'', 'size'),
        ('a truncated header', raw[:95], 'size'),
        ('another magic', b'POCOLGEP' + raw[8:], 'magic'),
        ('format version 2', with_header(version=2) + body, 'version'),
        ('format version 0', with_header(version=0) + body, 'version'),
        ('flags set', with_header(flags=1) + body, 'version'),
        ('reserved bytes set', with_header(reserved=b'\0\0\0\1') + body, 'version'),
        ('release month 13', with_header(release=b'2026-13\0') + body, 'release'),
        ('release before 2000', with_header(release=b'1999-12\0') + body, 'release'),
        ('release with a one-digit month', with_header(release=b'2026-1\0\0') + body, 'release'),
        ('release without its NUL', with_header(release=b'2026-110') + body, 'release'),
        ('release with a slash', with_header(release=b'2026/11\0') + body, 'release'),
        ('release empty', with_header(release=b'\0' * 8) + body, 'release'),
        ('release not ASCII', with_header(release=b'2026-1\xc3\0') + body, 'release'),
        ('one byte more', raw + b'\0', 'size'),
        ('one byte less', raw[:-1], 'size'),
        ('an IPv4 count one too high', with_header(c4=n4 + 1) + body, 'size'),
        ('an IPv6 count of 2^32 - 1', with_header(c6=2**32 - 1) + body, 'size'),
        ('a record byte changed', head + bytes(flipped), 'digest'),
        ('the records digest changed', with_header(records=b'\0' * 32) + body, 'digest'),
        ('two IPv4 records swapped', redigest(swapped), 'record'),
        ('an IPv4 record ending before it starts', redigest(v4_record(0, first=l0 + 1, last=l0)), 'record'),
        ('an IPv4 record overlapping the one before', redigest(v4_record(1, first=l0)), 'record'),
        ('an IPv4 record adjacent to the one before', redigest(v4_record(1, first=l0 + 1)) if f1 > l0 + 1 else None, 'ok'),
        ('a lower-case country', redigest(v4_record(0, country=b'de')), 'record'),
        ('the unknown country ZZ', redigest(v4_record(0, country=b'ZZ')), 'record'),
        ('a country of digits', redigest(v4_record(0, country=b'12')), 'record'),
        ('a country not ASCII', redigest(v4_record(0, country=b'\xc3\x89')), 'record'),
        ('an IPv6 record overlapping the one before', redigest(v6_record(1, first=l6_0)), 'record'),
        ('another source SHA-256 (not checked: informational)', with_header(source=b'\x11' * 32) + body, 'ok'),
        ('another release (valid)', with_header(release=b'2099-12\0') + body, 'ok'),
    ]


def build():
    rng = random.Random(SEED)
    sample_path = os.path.join(REWARDS, 'testdata', 'geoip-sample.csv')
    with open(sample_path, 'rb') as f:
        sample = f.read().replace(b'\r\n', b'\n')
    databases = []
    random_text = random_csv(rng)
    full_text = '0.0.0.0,255.255.255.255,US\n::,ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff,AU\n'
    for name, text, release, source in (
        ('sample', sample.decode('utf-8'), '2026-11', sample),
        ('random', random_text, '2026-10', random_text.encode()),
        ('full', full_text, '2026-12', full_text.encode()),
        ('empty', '', '2026-09', b''),
    ):
        raw, v4, v6 = database(text, release, source)
        status, header = python_open(raw)
        assert status == 'ok', (name, header)
        queries = edges(v4, v6) + public_edges()
        for _ in range(400 if name == 'random' else 40):
            queries.append(ip4(rng.randrange(2**32)))
            queries.append(ip6(rng.randrange(2**128)))
            queries.append('::ffff:' + ip4(rng.randrange(2**32)))
        header.update({'recordsSha256': hashlib.sha256(raw[96:]).hexdigest(), 'bytes': len(raw)})
        databases.append({'name': name, 'database': raw.hex(), 'header': header, 'lookups': python_lookups(raw, queries)})
    sample_raw = bytes.fromhex(databases[0]['database'])
    damaged = []
    for name, raw, code in mutations(sample_raw, databases[0]['header']['ipv4Ranges']):
        if raw is None:
            continue
        status, detail = python_open(raw)
        assert (status == 'ok') == (code == 'ok'), (name, status, detail)
        damaged.append({'name': name, 'database': raw.hex(), 'python': status, 'rust': code})
    return {
        'schema': 'pocol-geoip-vectors-v1',
        'generator': 'prototypes/pocold/tests/geoip_vectors.py (--write regenerates, --check verifies)',
        'note': 'SYNTHETIC test data: invented countries, not DB-IP data. Expected answers are those of deploy/rewards/pocol_geoip.py.',
        'databases': databases,
        'damaged': damaged,
    }


def encoded():
    return (json.dumps(build(), sort_keys=True, separators=(',', ':')) + '\n').encode('ascii')


def main(argv):
    data = encoded()
    if '--write' in argv:
        os.makedirs(os.path.dirname(OUT), exist_ok=True)
        with open(OUT, 'wb') as f:
            f.write(data)
        print(f'geoip vectors: wrote {len(data)} bytes, sha256 {hashlib.sha256(data).hexdigest()}')
        return 0
    if '--check' in argv:
        with open(OUT, 'rb') as f:
            have = f.read()
        if have != data:
            print('geoip vectors: tests/data/geoip-vectors.json differs from the generator (run --write)', file=sys.stderr)
            return 1
        print(f'geoip vectors: {len(data)} bytes, sha256 {hashlib.sha256(data).hexdigest()}, all checks pass')
        return 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
