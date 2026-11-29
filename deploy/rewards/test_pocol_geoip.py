"""pocol_geoip.py (development/explorer/MINERS-MAP-HOLDERS.md §4, §4.1, §5.3): the DB-IP CSV build, lookups at range
edges, the public-unicast filter, keyed ids, the credential file, every answer of POST /api/geo-report.php and the
pocol-miners-geography-v3 answer, the live-map contract of Stage 4 Revision 5 §5.2 (PR D1): its exact keys (no
per-country blocks, rewards, activity split or "connected"), its invariants, one answer per aligned 30-minute epoch,
the two-epoch confirmation of appearances and rises, nodes without delay, and the epoch ticker. Standard library only,
no network; every database is closed before its temporary directory is removed (Windows cannot delete a mapped file)."""
import contextlib
import gzip
import hashlib
import hmac
import io
import ipaddress
import json
from pathlib import Path
import re
import sys
import tempfile
import time
import types
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import pocol_geoip as geo  # noqa: E402
import explorer_api as api  # noqa: E402  (the explorer's validator of the public answer)

SAMPLE = HERE / 'testdata' / 'geoip-sample.csv'
NET = {'chainId': 777963, 'genesisHash': '0x' + '5a' * 32}
SALT_HEX, KEY1_HEX, KEY2_HEX, KEY3_HEX = 'aa' * 32, 'b1' * 32, 'b2' * 32, 'b3' * 32
CREDENTIAL_RAW = json.dumps({'salt': SALT_HEX, 'reporters': {'founder-1': KEY1_HEX, 'founder-2': KEY2_HEX,
                                                            'founder-3': KEY3_HEX}}).encode()
KEYS = {'founder-1': bytes.fromhex(KEY1_HEX), 'founder-2': bytes.fromhex(KEY2_HEX), 'founder-3': bytes.fromhex(KEY3_HEX)}
SALT = bytes.fromhex(SALT_HEX)
HEAD_HASH = '0x' + 'cd' * 32
MINER_A, MINER_B, MINER_C, MINER_D, MINER_E = ('0x' + c * 40 for c in 'abcde')
NOT_A_RECORD = '0x' + '9' * 40
EPOCH = geo.EPOCH_SECONDS                # 1800: the live map's aligned epoch
EPOCH0 = 1_795_298_400                   # an epoch start (997388 * 1800)
NOW = EPOCH0 + 100                       # 100 s into that epoch
assert EPOCH == 1800 and EPOCH0 % EPOCH == 0
V3_KEYS = ['schema', 'chainId', 'genesisHash', 'generatedAt', 'epochSeconds', 'height', 'blockHash', 'database', 'miners',
           'nodes', 'sources', 'countries']
MINER_KEYS = ['registered', 'eligible', 'sharedRecently', 'exited', 'punished', 'located', 'unknown', 'thetaInact']
NODE_KEYS = ['observed', 'located', 'unlocated']
COUNTRY_KEYS = ['code', 'miners', 'nodes']
SOURCE_KEYS = ['kind', 'name', 'fresh']
# The v2 keys the live map never carries again (Revision 5 §5.2 items 1-3); 'unknown' is removed at the top level only
# (miners.unknown stays).
REMOVED_KEYS = frozenset({'blocks', 'blocksSharePercentE10', 'rewardsWei', 'connected', 'active', 'inactive', 'blocksWindow',
                          'reportedAt'})
MAP_NETWORK = types.SimpleNamespace(chain_id=NET['chainId'], genesis=NET['genesisHash'])   # as explorer_api reads it


class DatabaseCase(unittest.TestCase):
    """A database built from the synthetic sample, shared by the class and closed before its folder is removed."""

    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory()
        cls.path = Path(cls.tmp.name) / 'geoip-country.bin'
        cls.counts = geo.build(SAMPLE, '2026-11', cls.path)
        cls.db = geo.GeoDatabase(cls.path)

    @classmethod
    def tearDownClass(cls):
        cls.db.close()
        cls.tmp.cleanup()


class BuildTests(DatabaseCase):
    def test_the_sample_builds_merged_sorted_records_with_its_header(self):
        n4, n6, digest = self.counts
        # IPv4: DE (two adjacent rows merged), FR, US, US, JP, BR, AR, US, GB, AU, NZ; the ZZ rows are left out.
        # IPv6: NL, IE, DE (two adjacent rows merged), ZA, CA; the ZZ row is left out.
        self.assertEqual((n4, n6), (11, 5))
        self.assertEqual(digest, hashlib.sha256(SAMPLE.read_bytes()).hexdigest())
        self.assertEqual((self.db.release, self.db.source_sha256, self.db.ipv4_ranges, self.db.ipv6_ranges),
                         ('2026-11', digest, 11, 5))
        self.assertTrue(self.db.verify())
        self.assertEqual(self.db.descriptor(), {'provider': 'DB-IP Lite', 'release': '2026-11', 'license': 'CC BY 4.0'})
        raw = self.path.read_bytes()
        self.assertEqual(raw[:8], b'POCOLGEO')
        self.assertEqual(len(raw), 96 + 11 * 10 + 5 * 34)

    def test_lookups_at_range_edges(self):
        table = {
            '4.255.255.255': None, '5.0.0.0': 'DE', '5.0.0.255': 'DE', '5.0.1.0': 'DE', '5.0.1.255': 'DE',
            '5.0.2.0': 'FR', '5.0.2.255': 'FR', '5.0.3.0': None, '5.0.3.255': None, '5.0.4.0': None,
            '9.9.8.255': None, '9.9.9.0': 'US', '9.9.9.255': 'US', '9.9.10.0': None, '11.0.0.0': 'US', '11.255.255.255': 'US',
            '23.0.0.0': 'JP', '23.0.0.255': 'JP', '45.0.0.127': 'BR', '45.0.0.128': 'AR', '45.0.1.0': None,
            '223.255.255.0': 'NZ', '223.255.255.255': 'NZ', '255.255.255.255': None, '0.0.0.0': None,
            '2a00:144f:ffff:ffff:ffff:ffff:ffff:ffff': None, '2a00:1450::': 'IE', '2a00:1450:ffff:ffff:ffff:ffff:ffff:ffff': 'IE',
            '2a00:1451::': None, '2a01::': 'DE', '2a01:0:0:1:ffff:ffff:ffff:ffff': 'DE', '2a01:0:0:2::': None,
            '2c0f:fb50::1': 'ZA', '2c0f:fb51::1': None, '3ffe::1': 'CA', '::': None, 'ffff::1': None,
            # IPv4-mapped IPv6 is searched as the IPv4 address it maps.
            '::ffff:5.0.2.1': 'FR', '::ffff:9.9.9.9': 'US',
        }
        for address, country in table.items():
            with self.subTest(address=address):
                self.assertEqual(self.db.lookup(address), country)
        self.assertEqual(self.db.lookup(ipaddress.ip_address('23.0.0.7')), 'JP')
        for bad in ('', 'x', '5.0.0.1:30300', '5.0.0.0/8', 'fe80::1%eth0', None, 5):
            self.assertIsNone(self.db.lookup(bad))

    def test_a_gzip_source_builds_the_same_records_and_names_the_file_it_was_given(self):
        with tempfile.TemporaryDirectory() as folder:
            source = Path(folder) / 'dbip-country-lite-2026-11.csv.gz'
            source.write_bytes(gzip.compress(SAMPLE.read_bytes()))
            out = Path(folder) / 'out.bin'
            n4, n6, digest = geo.build(source, '2026-11', out)
            self.assertEqual((n4, n6), (11, 5))
            self.assertEqual(digest, hashlib.sha256(source.read_bytes()).hexdigest())
            self.assertEqual(out.read_bytes()[96:], self.path.read_bytes()[96:])
            source.write_bytes(b'\x1f\x8b not gzip')
            with self.assertRaisesRegex(geo.GeoDatabaseError, 'gzip'):
                geo.build(source, '2026-11', out)

    def test_malformed_rows_are_refused_with_their_line(self):
        cases = {
            '1.0.0.0,1.0.0.255\n': 'expected start_ip,end_ip,country_code',
            '1.0.0.0,1.0.0.255,US,extra\n': 'expected',
            '1.0.0.x,1.0.0.255,US\n': 'not an IP address',
            '1.0.0.0/24,1.0.0.255,US\n': 'not an IP address',
            'fe80::1%eth0,fe80::2,US\n': 'not an IP address',
            '1.0.0.0,::1,US\n': 'mixes IPv4 and IPv6',
            '1.0.0.0,1.0.0.255,us\n': 'two upper-case letters',
            '1.0.0.0,1.0.0.255,USA\n': 'two upper-case letters',
            '1.0.0.0,1.0.0.255,\n': 'two upper-case letters',
            '1.0.0.9,1.0.0.1,US\n': 'start after end',
            '2.0.0.0,2.0.0.255,US\n1.0.0.0,1.0.0.255,US\n': 'not sorted',
            '1.0.0.0,1.0.0.255,US\n1.0.0.255,1.0.1.255,FR\n': 'overlaps',
            '1.0.0.0,1.0.0.255,US\n1.0.0.0,1.0.0.255,US\n': 'overlaps',
            '2a00::,2a00::ff,US\n2a00::80,2a00::1ff,DE\n': 'overlaps',
            '1.0.0.0,1.0.0.255,US\n' + 'x' * 300 + '\n': 'longer than',
        }
        for text, message in cases.items():
            with self.subTest(text=text[:40]), self.assertRaisesRegex(geo.GeoDatabaseError, message):
                geo.parse_csv(text)
        with self.assertRaisesRegex(geo.GeoDatabaseError, 'line 2'):
            geo.parse_csv('1.0.0.0,1.0.0.255,US\n1.0.0.7,1.0.0.9,US\n')
        # Families are ordered separately (DB-IP lists IPv4 then IPv6); 'ZZ' rows still take part in the order.
        v4, v6 = geo.parse_csv('1.0.0.0,1.0.0.255,ZZ\n::1,::1,ZZ\n2.0.0.0,2.0.0.255,US\n\n')
        self.assertEqual((v4, v6), ([(int(ipaddress.ip_address('2.0.0.0')), int(ipaddress.ip_address('2.0.0.255')), 'US')], []))
        with self.assertRaisesRegex(geo.GeoDatabaseError, 'overlaps'):
            geo.parse_csv('1.0.0.0,1.0.0.255,ZZ\n1.0.0.9,1.0.0.9,US\n')

    def test_the_release_and_a_failed_build_leave_nothing_behind(self):
        with tempfile.TemporaryDirectory() as folder:
            out = Path(folder) / 'out.bin'
            for release in ('2026-13', '26-11', '2026-1', '', '2026-11x'):
                with self.subTest(release=release), self.assertRaisesRegex(geo.GeoDatabaseError, 'YYYY-MM'):
                    geo.build(SAMPLE, release, out)
            self.assertEqual(list(Path(folder).iterdir()), [])

    def test_a_damaged_or_foreign_file_does_not_open(self):
        raw = self.path.read_bytes()
        with tempfile.TemporaryDirectory() as folder:
            bad = Path(folder) / 'bad.bin'
            cases = {'flipped record': raw[:-3] + bytes([raw[-3] ^ 1]) + raw[-2:], 'truncated': raw[:-1],
                     'too short': raw[:40], 'magic': b'NOTPOCOL' + raw[8:], 'version': raw[:8] + b'\0\x02' + raw[10:],
                     'release': raw[:12] + b'2026-99\0' + raw[20:]}
            for name, content in cases.items():
                bad.write_bytes(content)
                with self.subTest(name), self.assertRaises(geo.GeoDatabaseError):
                    geo.GeoDatabase(bad)
            self.assertIsNone(geo.load_database(Path(folder) / 'absent.bin'))
            self.assertIsNone(geo.load_database(None))
            bad.write_bytes(raw)
            with geo.load_database(bad) as db:
                self.assertEqual(db.lookup('5.0.0.1'), 'DE')
            self.assertIsNone(db.lookup('5.0.0.1'), 'a closed database looks nothing up')

    def test_the_command_line(self):
        with tempfile.TemporaryDirectory() as folder:
            out = Path(folder) / 'cli.bin'
            printed = io.StringIO()
            with contextlib.redirect_stdout(printed):
                self.assertEqual(geo.main(['build', '--input', str(SAMPLE), '--release', '2026-11', '--output', str(out)]), 0)
                self.assertEqual(geo.main(['info', str(out)]), 0)
                self.assertEqual(geo.main(['lookup', str(out), '5.0.2.9']), 0)
                self.assertEqual(geo.main(['lookup', str(out), '192.0.2.1']), 0)
            lines = printed.getvalue().splitlines()
            self.assertTrue(lines[0].startswith('BUILT ') and '11 IPv4 and 5 IPv6' in lines[0])
            self.assertEqual(json.loads(lines[1])['release'], '2026-11')
            self.assertEqual(lines[2:], ['FR', 'not a public unicast address (never looked up)'])
            with contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(geo.main(['info', str(Path(folder) / 'absent.bin')]), 1)
                self.assertEqual(geo.main(['build', '--input', str(SAMPLE), '--release', 'x', '--output', str(out)]), 1)


class AddressTests(unittest.TestCase):
    def test_the_public_unicast_filter(self):
        excluded = ['0.0.0.0', '0.1.2.3', '10.0.0.1', '100.64.0.1', '100.127.255.255', '127.0.0.1', '169.254.1.1',
                    '172.16.0.1', '172.31.255.255', '192.0.0.8', '192.0.2.1', '192.88.99.1', '192.168.1.1', '198.18.0.1',
                    '198.19.255.255', '198.51.100.7', '203.0.113.9', '224.0.0.1', '239.255.255.255', '240.0.0.1',
                    '255.255.255.255', '::', '::1', 'fe80::1', 'fec0::1', 'fc00::1', 'fd12:3456::1', 'ff02::1',
                    '64:ff9b::1.2.3.4', '100::1', '2001::1', '2001:0:4136:e378::1', '2001:db8::1', '2002:c000:0204::1',
                    '3fff::1', '::ffff:10.0.0.1', '::ffff:127.0.0.1', '::ffff:0:0', '::1.2.3.4', 'fe80::1%eth0',
                    '', 'localhost', '5.0.0.1:30300', '1.2.3', None]
        public = ['5.0.0.1', '9.9.9.9', '100.63.255.255', '100.128.0.0', '172.15.255.255', '172.32.0.0', '192.0.1.255',
                  '198.17.255.255', '198.20.0.0', '223.255.255.255', '2a00:1450::1', '2c0f:fb50::1', '2600::1',
                  '::ffff:5.0.0.1']
        for address in excluded:
            with self.subTest(excluded=address):
                self.assertIsNone(geo.public_address(address))
        for address in public:
            with self.subTest(public=address):
                self.assertIsNotNone(geo.public_address(address))
        self.assertEqual(geo.public_address('::ffff:5.0.0.1'), ipaddress.ip_address('5.0.0.1'))

    def test_keyed_ids_are_stable_salt_dependent_and_canonical(self):
        one = geo.keyed_id(SALT, '5.0.0.1')
        self.assertRegex(one, r'^[0-9a-f]{24}$')
        self.assertEqual(one, hmac.new(SALT, bytes([5, 0, 0, 1]), hashlib.sha256).hexdigest()[:24])
        self.assertEqual(one, geo.keyed_id(SALT, '5.0.0.1'))
        self.assertEqual(one, geo.keyed_id(SALT, '::ffff:5.0.0.1'), 'IPv4-mapped IPv6 is the IPv4 address')
        self.assertEqual(one, geo.keyed_id(SALT, ipaddress.ip_address('5.0.0.1')))
        self.assertNotEqual(one, geo.keyed_id(b'\xbb' * 32, '5.0.0.1'))
        self.assertNotEqual(one, geo.keyed_id(SALT, '5.0.0.2'))
        self.assertEqual(geo.keyed_id(SALT, '2A00:1450::1'), geo.keyed_id(SALT, '2a00:1450:0:0:0:0:0:1'))
        with self.assertRaises(ValueError):
            geo.keyed_id(SALT, 'not an ip')

    def test_pocold_peer_strings(self):
        cases = {'5.0.0.1:30300': '5.0.0.1', '[2a00:1450::1]:30300': '2a00:1450::1', '[::ffff:5.0.0.1]:41000': '5.0.0.1',
                 '[fe80::1%eth0]:30300': None, '[fe80::1%2]:30300': None, '5.0.0.1': None, 'host.example:30300': None,
                 '[2a00:1450::1]': None, '5.0.0.1:30300:1': None, '': None, 7: None, 'x' * 100: None}
        for text, address in cases.items():
            with self.subTest(text=text):
                found = geo.peer_address(text)
                self.assertEqual(str(found) if found is not None else None, address)


class ObservePeersTests(DatabaseCase):
    def test_peers_are_deduplicated_by_ip_and_only_public_ones_are_looked_up(self):
        peers = ['5.0.0.1:30300', '5.0.0.1:51234', '[::ffff:5.0.0.1]:40000', '10.0.0.7:30300', '[fe80::1%eth0]:30300',
                 '192.0.2.5:30300', '[2a00:1450::9]:30300', '45.0.1.1:30300', 'garbage']
        nodes, unlocated = geo.observe_peers(peers, SALT, self.db)
        self.assertEqual(nodes, {geo.keyed_id(SALT, '5.0.0.1'): 'DE', geo.keyed_id(SALT, '2a00:1450::9'): 'IE',
                                 geo.keyed_id(SALT, '45.0.1.1'): None})
        self.assertEqual(unlocated, 4, '10.0.0.7, the zoned link-local, the documentation address and the garbage')
        nodes, unlocated = geo.observe_peers(peers, SALT, None)
        self.assertEqual(set(nodes.values()), {None}, 'without a database nothing is located')
        self.assertEqual(geo.observe_peers('not a list', SALT, self.db), ({}, 0))


class CredentialTests(unittest.TestCase):
    def test_a_valid_credential(self):
        credentials = geo.parse_credentials(CREDENTIAL_RAW)
        self.assertEqual(credentials.salt, SALT)
        self.assertEqual(credentials.reporters, KEYS)
        self.assertNotIn(SALT_HEX, repr(credentials)); self.assertNotIn(KEY1_HEX, repr(credentials))

    def test_invalid_credentials_never_show_a_secret(self):
        good = json.loads(CREDENTIAL_RAW)
        bad = [b'', b'[]', b'{', b'x' * 70000, json.dumps({'salt': SALT_HEX}).encode(),
               json.dumps({**good, 'extra': 1}).encode(),
               json.dumps({**good, 'salt': SALT_HEX.upper()}).encode(), json.dumps({**good, 'salt': 'aa' * 31}).encode(),
               json.dumps({**good, 'salt': 'aa' * 65}).encode(), json.dumps({**good, 'reporters': {}}).encode(),
               json.dumps({**good, 'reporters': {'Founder-1': KEY1_HEX}}).encode(),
               json.dumps({**good, 'reporters': {'-x': KEY1_HEX}}).encode(),
               json.dumps({**good, 'reporters': {'founder-1': 'zz' * 32}}).encode(),
               json.dumps({**good, 'reporters': {'founder-1': 7}}).encode(),
               json.dumps({**good, 'reporters': {'founder-1': SALT_HEX}}).encode(),
               json.dumps({**good, 'reporters': {'a': KEY1_HEX, 'b': KEY1_HEX}}).encode(),
               json.dumps({**good, 'reporters': {f'r{i}': f'{i:02x}' * 32 for i in range(17)}}).encode(),
               b'{"salt": "' + SALT_HEX.encode() + b'", "salt": "' + SALT_HEX.encode() + b'", "reporters": {}}',
               '{"salt": NaN, "reporters": {}}'.encode()]
        for raw in bad:
            with self.subTest(raw=raw[:60]):
                with self.assertRaises(geo.CredentialError) as caught:
                    geo.parse_credentials(raw)
                for secret in (SALT_HEX, KEY1_HEX, SALT_HEX.upper(), 'zz' * 32):
                    self.assertNotIn(secret, str(caught.exception))

    def test_the_systemd_credential_directory(self):
        with tempfile.TemporaryDirectory() as folder:
            self.assertIsNone(geo.load_credentials(folder), 'no credential: the report route answers 503')
            self.assertIsNone(geo.load_credentials(''))
            (Path(folder) / 'geo-reporters').write_bytes(CREDENTIAL_RAW)
            self.assertEqual(geo.load_credentials(folder).salt, SALT)
            (Path(folder) / 'geo-reporters').write_bytes(b'{}')
            with self.assertRaises(geo.CredentialError):
                geo.load_credentials(folder)


def report_value(reporter='founder-1', at=NOW, height=1000, miner=MINER_A, peer_ips=(), unlocated=0, **changes):
    value = {'schema': 'pocol-geo-report-v1', 'reporter': reporter, 'chainId': NET['chainId'],
             'genesisHash': NET['genesisHash'], 'at': at, 'head': {'height': height, 'hash': HEAD_HASH}, 'miner': miner,
             'peers': [{'id': geo.keyed_id(SALT, ip), 'country': country} for ip, country in peer_ips],
             'unlocated': unlocated}
    value.update(changes)
    return value


def signed(value, reporter=None, key=None, raw=None):
    """(headers, body) of a report as the reporter sends it."""
    body = raw if raw is not None else json.dumps(value, separators=(',', ':')).encode()
    name = reporter or (value.get('reporter') if isinstance(value, dict) else 'founder-1')
    signature = hmac.new(key if key is not None else KEYS.get(name, b'\0'), body, hashlib.sha256).hexdigest()
    return [('Content-Type', 'application/json'), ('Content-Length', str(len(body))), ('X-PoCol-Reporter', name),
            ('X-PoCol-Signature', signature)], body


class VerifyReportTests(DatabaseCase):
    def setUp(self):
        self.credentials = geo.parse_credentials(CREDENTIAL_RAW)
        self.state = geo.ReportState(NET, self.db)

    def verify(self, headers, body, source='5.0.0.10', now=NOW):
        return geo.verify_report(headers, body, source, self.credentials, self.state, now)

    def test_an_accepted_report_keeps_the_source_country_and_never_the_ip(self):
        headers, body = signed(report_value(peer_ips=[('9.9.9.9', 'US'), ('45.0.0.1', 'ZZ')], unlocated=2, miner=MINER_A.upper().replace('0X', '0x')))
        status, report = self.verify(headers, body)
        self.assertEqual(status, 204)
        self.assertEqual(report, {'reporter': 'founder-1', 'at': NOW, 'receivedAt': NOW, 'head': (1000, HEAD_HASH),
                                  'miner': MINER_A, 'unlocated': 2,
                                  'peers': ((geo.keyed_id(SALT, '9.9.9.9'), 'US'), (geo.keyed_id(SALT, '45.0.0.1'), None)),
                                  'sourceId': geo.keyed_id(SALT, '5.0.0.10'), 'sourceCountry': 'DE'})
        self.assertNotIn('5.0.0.10', repr(report))
        # An IPv4-mapped source is the same node; a source that is not public is never looked up.
        status, report = self.verify(*signed(report_value(at=NOW + 1)), source='::ffff:5.0.0.10', now=NOW + 1)
        self.assertEqual((status, report['sourceId'], report['sourceCountry']), (204, geo.keyed_id(SALT, '5.0.0.10'), 'DE'))
        status, report = self.verify(*signed(report_value(at=NOW + 2)), source='127.0.0.1', now=NOW + 2)
        self.assertEqual((status, report['sourceId'], report['sourceCountry']), (204, None, None))
        state = geo.ReportState(NET, None)
        status, report = geo.verify_report(*signed(report_value()), '5.0.0.10', self.credentials, state, NOW)
        self.assertEqual((status, report['sourceCountry']), (204, None), 'no database: the source is not located')
        status, _ = self.verify(*signed(report_value(reporter='founder-2', miner=None)))
        self.assertEqual(status, 204)

    def test_503_without_credentials(self):
        self.assertEqual(geo.verify_report(*signed(report_value()), '5.0.0.10', None, self.state, NOW), (503, None))

    def test_413_and_415(self):
        headers, body = signed(report_value())
        self.assertEqual(self.verify(headers, body + b' ' * (16385 - len(body)))[0], 413)
        self.assertEqual(self.verify(headers, b' ' * 16384)[0], 400, 'exactly 16384 bytes is not too large')
        self.assertEqual(self.verify(headers, 'text')[0], 413)
        for content_type in (None, 'text/plain', 'application/json-seq', ['application/json', 'application/json']):
            changed = [h for h in headers if h[0] != 'Content-Type']
            if isinstance(content_type, list):
                changed += [('Content-Type', c) for c in content_type]
            elif content_type is not None:
                changed.append(('Content-Type', content_type))
            with self.subTest(content_type=content_type):
                self.assertEqual(self.verify(changed, body)[0], 415)
        charset = [h if h[0] != 'Content-Type' else ('content-type', 'Application/JSON; charset=utf-8') for h in headers]
        self.assertEqual(self.verify(charset, body)[0], 204)

    def test_400_on_headers(self):
        headers, body = signed(report_value())
        def without(name):
            return [h for h in headers if h[0] != name]
        cases = {'origin': headers + [('Origin', 'https://explorer.pocol.net')],
                 'transfer-encoding': headers + [('Transfer-Encoding', 'chunked')],
                 'length mismatch': without('Content-Length') + [('Content-Length', str(len(body) + 1))],
                 'two lengths': headers + [('Content-Length', str(len(body)))],
                 'no reporter': without('X-PoCol-Reporter'), 'no signature': without('X-PoCol-Signature'),
                 'bad name': without('X-PoCol-Reporter') + [('X-PoCol-Reporter', 'Founder 1')],
                 'two names': headers + [('X-PoCol-Reporter', 'founder-2')],
                 'short signature': without('X-PoCol-Signature') + [('X-PoCol-Signature', 'ab' * 31)],
                 'signature not hex': without('X-PoCol-Signature') + [('X-PoCol-Signature', 'zz' * 32)]}
        for name, changed in cases.items():
            with self.subTest(name):
                self.assertEqual(self.verify(changed, body), (400, None))
        self.assertEqual(self.verify(without('Content-Length'), body)[0], 204, 'Content-Length is optional (the gateway read it)')

    def test_401_unknown_reporter_or_bad_signature(self):
        value = report_value(reporter='founder-9')
        self.assertEqual(self.verify(*signed(value, key=KEYS['founder-1'])), (401, None))
        self.assertEqual(self.verify(*signed(report_value(), key=KEYS['founder-2'])), (401, None))
        headers, body = signed(report_value())
        self.assertEqual(self.verify(headers, body.replace(b'1000', b'1001')), (401, None), 'the signature covers the body')
        upper = [h if h[0] != 'X-PoCol-Signature' else (h[0], h[1].upper()) for h in headers]
        self.assertEqual(self.verify(upper, body)[0], 204)
        # A bad signature does not consume the replay state: the genuine report is still accepted afterwards.
        self.assertEqual(self.state.last_at, {'founder-1': NOW})

    def test_400_on_the_body(self):
        too_many = [{'id': f'{i:024x}', 'country': None} for i in range(513)]
        cases = {'not json': None, 'schema': dict(schema='pocol-geo-report-v2'), 'reporter differs': dict(reporter='founder-2'),
                 'chain': dict(chainId=1), 'chain bool': dict(chainId=True), 'chain string': dict(chainId=str(NET['chainId'])),
                 'genesis': dict(genesisHash='0x' + '00' * 32), 'genesis upper': dict(genesisHash=NET['genesisHash'].upper()),
                 'at float': dict(at=NOW + 0.5), 'at string': dict(at=str(NOW)), 'at negative': dict(at=-1),
                 'head missing hash': dict(head={'height': 1}), 'head extra': dict(head={'height': 1, 'hash': HEAD_HASH, 'x': 1}),
                 'head negative': dict(head={'height': -1, 'hash': HEAD_HASH}),
                 'head hash short': dict(head={'height': 1, 'hash': '0x' + 'cd' * 31}),
                 'head hash upper': dict(head={'height': 1, 'hash': HEAD_HASH.upper()}),
                 'miner short': dict(miner='0x' + 'ab' * 19), 'miner number': dict(miner=7), 'miner no prefix': dict(miner='ab' * 20),
                 'peers not a list': dict(peers={}), 'peer extra key': dict(peers=[{'id': 'a' * 24, 'country': None, 'ip': '5.0.0.1'}]),
                 'peer id short': dict(peers=[{'id': 'a' * 23, 'country': None}]),
                 'peer id upper': dict(peers=[{'id': 'A' * 24, 'country': None}]),
                 'peer ip as id': dict(peers=[{'id': '5.0.0.1', 'country': None}]),
                 'peer country lower': dict(peers=[{'id': 'a' * 24, 'country': 'us'}]),
                 'peer country long': dict(peers=[{'id': 'a' * 24, 'country': 'USA'}]),
                 'duplicate peer': dict(peers=[{'id': 'a' * 24, 'country': None}] * 2),
                 'unlocated negative': dict(unlocated=-1), 'unlocated bool': dict(unlocated=True), 'unlocated huge': dict(unlocated=5000),
                 'extra key': dict(ip='5.0.0.1'), 'missing key': 'drop-unlocated'}
        for name, change in cases.items():
            with self.subTest(name):
                if change is None:
                    headers, body = signed(None, reporter='founder-1', raw=b'{"schema":')
                elif change == 'drop-unlocated':
                    value = report_value(); del value['unlocated']; headers, body = signed(value)
                else:
                    headers, body = signed(report_value(**change), reporter='founder-1')
                self.assertEqual(self.verify(headers, body), (400, None))
        dup = b'{"schema":"pocol-geo-report-v1","schema":"pocol-geo-report-v1"}'
        self.assertEqual(self.verify(*signed(None, reporter='founder-1', raw=dup)), (400, None))
        self.assertEqual(self.state.last_at, {}, 'a malformed report consumes no replay state')
        # More than 512 peers cannot fit in 16384 bytes (about 390 do): the size limit answers first.
        headers, body = signed(report_value() | {'peers': too_many})
        self.assertEqual(self.verify(headers, body)[0], 413)
        self.assertIsNone(geo._report_shape(report_value() | {'peers': too_many}, 'founder-1', self.state))
        self.assertIsNotNone(geo._report_shape(report_value() | {'peers': too_many[:512]}, 'founder-1', self.state))

    def test_409_stale_and_replayed(self):
        self.assertEqual(self.verify(*signed(report_value(at=NOW - 121))), (409, None))
        self.assertEqual(self.verify(*signed(report_value(at=NOW + 121))), (409, None))
        self.assertEqual(self.verify(*signed(report_value(at=NOW - 120)))[0], 204)
        self.assertEqual(self.verify(*signed(report_value(at=NOW - 120)))[0], 409, 'the same report again is a replay')
        self.assertEqual(self.verify(*signed(report_value(at=NOW - 121)), now=NOW - 60)[0], 409, 'older than the last')
        self.assertEqual(self.verify(*signed(report_value(at=NOW + 120)))[0], 204)
        self.assertEqual(self.verify(*signed(report_value(at=NOW + 5)))[0], 409, 'not newer than the last accepted')
        self.assertEqual(self.verify(*signed(report_value(reporter='founder-2', at=NOW)))[0], 204, 'per reporter')



def key_paths(value, path=()):
    """Every dict key of a JSON value with its path (list items as '[]')."""
    found = set()
    if isinstance(value, dict):
        for key, item in value.items():
            found.add(path + (key,))
            found |= key_paths(item, path + (key,))
    elif isinstance(value, list):
        for item in value:
            found |= key_paths(item, path + ('[]',))
    return found


def record(ident, status=1, tomb=0, bond_state=1, last_share=990, grace_start=0):
    return {'id': ident, 'status': status, 'tomb': tomb, 'bondState': bond_state, 'lastShare': last_share,
            'graceStart': grace_start}


def default_records():
    return [record(MINER_A), record(MINER_B), record(MINER_C, last_share=100), record(MINER_D, status=2),
            record(MINER_E, tomb=1)]


class FakeHolders:
    """The holders index as Geography reads it: registry() only, counted in `reads`. The live map has no blocks or
    rewards, so winners() and miner_rewards() fail the test if Geography ever calls them."""

    def __init__(self, height=1000, records='default'):
        self.height = height
        self.records = records if records != 'default' else default_records()
        self.reads = 0

    def registry(self):
        self.reads += 1
        if self.records is None:
            return None
        return {'height': self.height, 'blockHash': HEAD_HASH, 'thetaInact': 360, 'records': list(self.records)}

    def winners(self, window=None):
        raise AssertionError('the live map reads no blocks won')

    def miner_rewards(self):
        raise AssertionError('the live map reads no rewards')


class Together(FakeHolders):
    """gateway.HolderMapInputs' shape: inputs() gives (registry, blocks won, rewards) of one snapshot. The blocks and
    rewards are there (4321 blocks, 7 POCOL to MINER_A) and must not reach the answer."""

    def registry(self):
        raise AssertionError('read through inputs() only')

    def inputs(self):
        return (FakeHolders.registry(self), {'from': 1, 'to': 1000, 'blocks': 4321, 'miners': {MINER_A: 4321}},
                {MINER_A: 7 * 10 ** 18, MINER_B: 3})


class Clock:
    def __init__(self, now=NOW):
        self.now = now

    def __call__(self):
        return self.now


OBSERVER_PEERS = ['5.0.0.10:30300', '23.0.0.5:4444', '23.0.0.5:5555', '10.0.0.1:30300', '[2a00:1450::1]:30300',
                  '[fe80::1%eth0]:30300']
# (reporter, source address, report values): founder-1's node in DE runs MINER_A, founder-2's in US runs MINER_B.
SCENARIO = [('founder-1', '5.0.0.10', {'miner': MINER_A, 'height': 1000, 'peer_ips': [('9.9.9.9', 'US'), ('45.0.0.1', 'BR')],
                                       'unlocated': 1}),
            ('founder-2', '9.9.9.9', {'miner': MINER_B, 'height': 990, 'peer_ips': [('5.0.0.10', 'DE'), ('45.0.0.1', 'BR')]})]
A_DE = ('founder-1', '5.0.0.10', {'miner': MINER_A})
A_US = ('founder-1', '9.9.9.9', {'miner': MINER_A})
B_DE = ('founder-2', '5.0.0.11', {'miner': MINER_B})
B_US = ('founder-2', '9.9.9.9', {'miner': MINER_B})
C_FR = ('founder-3', '5.0.2.10', {'miner': MINER_C})


def by_code(answer, field):
    return {c['code']: c[field] for c in answer['countries']}


class GeographyTests(DatabaseCase):
    def make(self, database='db', holders=None, peers=OBSERVER_PEERS, credentials=True, status=None, epoch_seconds=None):
        self.clock = Clock()
        self.observer_calls = 0
        self.peers = list(peers)
        def observer():
            self.observer_calls += 1
            if isinstance(status, Exception):
                raise status
            return status if status is not None else {'chainId': NET['chainId'], 'genesisHash': NET['genesisHash'],
                                                      'peers': list(self.peers), 'miner': None}
        self.holders = holders or FakeHolders()
        return geo.Geography(self.db if database == 'db' else database, None, NET, self.holders, observer, self.clock,
                             credentials=geo.parse_credentials(CREDENTIAL_RAW) if credentials else None,
                             epoch_seconds=epoch_seconds)

    def send(self, geography, reporter, source, **value):
        value.setdefault('at', int(self.clock.now))
        return geography.report(*signed(report_value(reporter=reporter, **value)), source)

    def at_epoch(self, geography, n, reports=(), offset=100):
        """The answer asked `offset` seconds into the n-th epoch after EPOCH0, right after `reports` (reporter, source,
        values) were sent at that time. Reports of an earlier 30-minute epoch are stale by then (180 s)."""
        self.clock.now = EPOCH0 + n * geography.epoch_seconds + offset
        for reporter, source, values in reports:
            self.assertEqual(self.send(geography, reporter, source, **values), 204)
        answer = geography.answer()
        if answer is not None:
            self.assertInvariants(answer)
        return answer

    def confirmed(self, geography, reports):
        """(answer of epoch 0, answer of epoch 1), the same reports sent in each (a reporter sends every few minutes)."""
        return self.at_epoch(geography, 0, reports), self.at_epoch(geography, 1, reports)

    def assertInvariants(self, answer):
        self.assertIs(api.miner_geography(answer, MAP_NETWORK), answer, "the explorer's v3 validator accepts it")
        self.assertEqual(set(answer), set(V3_KEYS))
        miners, nodes, countries = answer['miners'], answer['nodes'], answer['countries']
        self.assertEqual(set(miners), set(MINER_KEYS))
        self.assertEqual(set(nodes), set(NODE_KEYS))
        self.assertEqual(miners['located'] + miners['unknown'], miners['registered'])
        self.assertLessEqual(miners['sharedRecently'], miners['eligible'])
        self.assertLessEqual(miners['eligible'], miners['registered'])
        self.assertLessEqual(max(miners['exited'], miners['punished']), miners['registered'])
        self.assertEqual(nodes['located'] + nodes['unlocated'], nodes['observed'])
        self.assertEqual(sum(c['miners'] for c in countries), miners['located'])
        self.assertEqual(sum(c['nodes'] for c in countries), nodes['located'])
        self.assertEqual(len({c['code'] for c in countries}), len(countries), 'codes are unique')
        self.assertEqual(countries, sorted(countries, key=lambda c: (-c['miners'], -c['nodes'], c['code'])))
        for country in countries:
            self.assertEqual(set(country), set(COUNTRY_KEYS))
            self.assertRegex(country['code'], r'^[A-Z]{2}$')
            self.assertNotEqual(country['code'], 'ZZ')
            self.assertGreater(country['miners'] + country['nodes'], 0, 'a country is listed only with a miner or a node')
        for source in answer['sources']:
            self.assertEqual(set(source), set(SOURCE_KEYS))
        self.assertEqual(answer['generatedAt'] % answer['epochSeconds'], 0, 'the time is the epoch start')
        self.assertEqual({p[-1] for p in key_paths(answer)} & REMOVED_KEYS, set())
        self.assertNotIn('unknown', answer)
        self.assertNoLeak(answer)

    def assertNoLeak(self, answer):
        text = json.dumps(answer)
        self.assertIsNone(re.search(r'(?<![0-9.])\d{1,3}(\.\d{1,3}){3}(?![0-9.])', text), 'no IPv4 address')
        self.assertIsNone(re.search(r'[0-9a-fA-F]{0,4}::?[0-9a-fA-F]{1,4}:', text), 'no IPv6 address')
        self.assertIsNone(re.search(r'(?<![0-9a-f])[0-9a-f]{24}(?![0-9a-f])', text), 'no keyed id')
        self.assertIsNone(re.search(r'0x[0-9a-fA-F]{40}(?![0-9a-fA-F])', text), 'no miner or reward address')
        for secret in (SALT_HEX, KEY1_HEX, KEY2_HEX):
            self.assertNotIn(secret, text)
        allowed = {NET['genesisHash'], HEAD_HASH}
        self.assertTrue(set(re.findall(r'0x[0-9a-f]+', text)) <= allowed)

    # ---- the answer's shape and counts -------------------------------------------------------------------------

    def test_the_answer_shape_and_every_count(self):
        first, answer = self.confirmed(self.make(), SCENARIO)
        self.assertEqual(list(answer), V3_KEYS)
        self.assertEqual(list(answer['miners']), MINER_KEYS)
        self.assertEqual(list(answer['nodes']), NODE_KEYS)
        self.assertEqual(answer['schema'], 'pocol-miners-geography-v3')
        self.assertEqual((answer['chainId'], answer['genesisHash'], answer['generatedAt'], answer['epochSeconds'],
                          answer['height'], answer['blockHash']),
                         (NET['chainId'], NET['genesisHash'], EPOCH0 + EPOCH, EPOCH, 1000, HEAD_HASH))
        self.assertEqual(answer['database'], {'provider': 'DB-IP Lite', 'release': '2026-11', 'license': 'CC BY 4.0'})
        # Eligible: A, B, C (D exited, E punished). Actively mining (on-chain): A and B (C's last share is 900 blocks
        # old). Located after the two-epoch confirmation: A (DE) and B (US).
        self.assertEqual(answer['miners'], {'registered': 5, 'eligible': 3, 'sharedRecently': 2, 'exited': 1, 'punished': 1,
                                            'located': 2, 'unknown': 3, 'thetaInact': 360})
        # Nodes by keyed id: 5.0.0.10 (founder-1's own node, an observer peer and founder-2's peer), 23.0.0.5 (two
        # ports, one node), 2a00:1450::1, 9.9.9.9 (founder-2's node and founder-1's peer), 45.0.0.1 (two servers'
        # peer); not locatable: the observer's 10.0.0.1 and zoned link-local, and founder-1's one.
        self.assertEqual(answer['nodes'], {'observed': 8, 'located': 5, 'unlocated': 3})
        self.assertEqual(answer['sources'], [
            {'kind': 'observer', 'name': 'explorer', 'fresh': True},
            {'kind': 'operator', 'name': 'founder-1', 'fresh': True},
            {'kind': 'operator', 'name': 'founder-2', 'fresh': True},
            {'kind': 'operator', 'name': 'founder-3', 'fresh': False}])
        self.assertEqual(answer['countries'], [
            {'code': 'DE', 'miners': 1, 'nodes': 1}, {'code': 'US', 'miners': 1, 'nodes': 1},
            {'code': 'BR', 'miners': 0, 'nodes': 1}, {'code': 'IE', 'miners': 0, 'nodes': 1}, {'code': 'JP', 'miners': 0, 'nodes': 1}])
        # The first epoch: the same nodes, no miner published yet.
        self.assertEqual((first['generatedAt'], first['miners']['located'], first['miners']['unknown']), (EPOCH0, 0, 5))
        self.assertEqual(first['nodes'], answer['nodes'])
        self.assertEqual(first['countries'], [{'code': c, 'miners': 0, 'nodes': 1} for c in ('BR', 'DE', 'IE', 'JP', 'US')])

    def test_the_answer_has_exactly_the_v3_keys_and_none_of_the_removed_ones(self):
        # The holders inputs carry blocks won and rewards (Together): none of them may reach the live map.
        _, answer = self.confirmed(self.make(holders=Together()), SCENARIO)
        self.assertEqual(by_code(answer, 'miners'), {'DE': 1, 'US': 1, 'BR': 0, 'IE': 0, 'JP': 0})
        paths = key_paths(answer)
        self.assertEqual({p[-1] for p in paths} & REMOVED_KEYS, set(), 'no removed key at any level')
        self.assertEqual({p for p in paths if p[-1] == 'unknown'}, {('miners', 'unknown')}, 'no top-level unknown')
        self.assertEqual(paths, {(k,) for k in V3_KEYS} | {('miners', k) for k in MINER_KEYS} | {('nodes', k) for k in NODE_KEYS}
                         | {('database', k) for k in ('provider', 'release', 'license')}
                         | {('sources', '[]', k) for k in SOURCE_KEYS} | {('countries', '[]', k) for k in COUNTRY_KEYS})
        for country in answer['countries']:
            self.assertEqual([type(country['miners']), type(country['nodes'])], [int, int], 'counts, not objects')
        text = json.dumps(answer)
        for figure in ('4321', str(7 * 10 ** 18)):
            self.assertNotIn(figure, text, 'no blocks won or rewards')
        self.assertEqual(answer['miners']['sharedRecently'], 2, 'never from blocks won')

    # ---- epochs ----------------------------------------------------------------------------------------------------

    def test_one_answer_per_epoch_whatever_changes_inside_it(self):
        geography = self.make()
        self.assertEqual(self.send(geography, *A_DE[:2], **A_DE[2]), 204)
        first = geography.answer()
        snapshot = json.dumps(first)
        self.assertEqual((first['generatedAt'], first['epochSeconds']), (EPOCH0, EPOCH))
        self.assertNotEqual(first['generatedAt'], NOW, 'rounded to the epoch, never the request time')
        self.assertEqual((self.holders.reads, self.observer_calls), (1, 1))
        # Inside the same epoch: a new report, a new registry snapshot, a new observer peer and many requests.
        self.clock.now = EPOCH0 + EPOCH - 1
        self.assertEqual(self.send(geography, *C_FR[:2], **C_FR[2]), 204)
        self.holders.height, self.holders.records = 1001, default_records() + [record('0x' + 'f' * 40)]
        self.peers.append('45.0.0.1:30300')
        for _ in range(5):
            self.assertEqual(geography.answer(), first)
        self.assertEqual((self.holders.reads, self.observer_calls), (1, 1), 'the index and the observer read once per epoch')
        # The caller gets a copy: changing it does not change what the next client is served.
        served = geography.answer(); served['countries'].clear(); served['miners']['registered'] = 99
        self.assertEqual(json.dumps(geography.answer()), snapshot)
        # The next epoch starts at its first second.
        self.clock.now = EPOCH0 + EPOCH
        second = geography.answer()
        self.assertInvariants(second)
        self.assertEqual((second['generatedAt'], second['height'], second['miners']['registered']), (EPOCH0 + EPOCH, 1001, 6))
        self.assertEqual((self.holders.reads, self.observer_calls), (2, 2))
        self.assertEqual(by_code(second, 'nodes'), {'BR': 1, 'DE': 1, 'FR': 1, 'IE': 1, 'JP': 1})
        self.assertEqual(by_code(second, 'miners')['FR'], 0, "C's first epoch: not published yet")

    def test_two_epoch_confirmation_of_appearances_and_rises_and_immediate_decreases(self):
        geography = self.make(peers=[])
        # E0: A reported in DE for the first time: not published (its reporter's node is, at once).
        e0 = self.at_epoch(geography, 0, [A_DE])
        self.assertEqual((e0['miners']['located'], e0['miners']['unknown']), (0, 5))
        self.assertEqual(e0['countries'], [{'code': 'DE', 'miners': 0, 'nodes': 1}])
        # E1: still reported: published.
        e1 = self.at_epoch(geography, 1, [A_DE])
        self.assertEqual(e1['countries'], [{'code': 'DE', 'miners': 1, 'nodes': 1}])
        self.assertEqual((e1['miners']['located'], e1['miners']['unknown']), (1, 4))
        # E2: B joins in DE: the rise from 1 to 2 waits for a second epoch (its node does not).
        e2 = self.at_epoch(geography, 2, [A_DE, B_DE])
        self.assertEqual(e2['countries'], [{'code': 'DE', 'miners': 1, 'nodes': 2}])
        self.assertEqual(e2['miners']['located'], 1)
        e3 = self.at_epoch(geography, 3, [A_DE, B_DE])
        self.assertEqual(e3['countries'], [{'code': 'DE', 'miners': 2, 'nodes': 2}])
        # E4: B's report is stale: the decrease shows in the first epoch that computes it.
        e4 = self.at_epoch(geography, 4, [A_DE])
        self.assertEqual(e4['countries'], [{'code': 'DE', 'miners': 1, 'nodes': 1}])
        self.assertEqual(e4['miners']['located'], 1)
        # E5: A moves to US: it leaves DE at once (DE, with no node left, is not listed) and waits in US.
        e5 = self.at_epoch(geography, 5, [A_US])
        self.assertEqual(e5['countries'], [{'code': 'US', 'miners': 0, 'nodes': 1}])
        self.assertEqual(e5['miners']['located'], 0)
        e6 = self.at_epoch(geography, 6, [A_US])
        self.assertEqual(e6['countries'], [{'code': 'US', 'miners': 1, 'nodes': 1}])
        # An epoch gap (E7 never computed): E8 has no previous epoch and publishes no miner.
        e8 = self.at_epoch(geography, 8, [A_US])
        self.assertEqual(e8['countries'], [{'code': 'US', 'miners': 0, 'nodes': 1}])
        self.assertEqual((e8['miners']['located'], e8['miners']['unknown']), (0, 5))
        e9 = self.at_epoch(geography, 9, [A_US])
        self.assertEqual(e9['countries'], [{'code': 'US', 'miners': 1, 'nodes': 1}])
        # A clock that goes back serves the newest computed answer and never computes an older epoch.
        reads, calls = self.holders.reads, self.observer_calls
        for n in (5, 8, 0):
            self.clock.now = EPOCH0 + n * EPOCH + 100
            self.assertEqual(geography.answer(), e9)
        self.assertEqual((self.holders.reads, self.observer_calls), (reads, calls))
        self.assertEqual(geography.raw[0], EPOCH0 // EPOCH + 9, 'the kept previous epoch is still E9')
        e10 = self.at_epoch(geography, 10, [A_US])
        self.assertEqual(e10['countries'], [{'code': 'US', 'miners': 1, 'nodes': 1}], 'E9 still confirms E10')

    def test_network_wide_located_is_the_sum_of_the_published_counts(self):
        geography = self.make(peers=[])
        e0 = self.at_epoch(geography, 0, [A_DE, B_US, C_FR])
        self.assertEqual((e0['miners']['located'], e0['miners']['unknown']), (0, 5), 'never the raw count of 3')
        e1 = self.at_epoch(geography, 1, [A_DE, B_US])
        self.assertEqual(e1['countries'], [{'code': 'DE', 'miners': 1, 'nodes': 1}, {'code': 'US', 'miners': 1, 'nodes': 1}])
        self.assertEqual((e1['miners']['located'], e1['miners']['unknown']), (2, 3))
        e2 = self.at_epoch(geography, 2, [A_DE, B_US, C_FR])
        self.assertEqual(by_code(e2, 'miners'), {'DE': 1, 'US': 1, 'FR': 0})
        self.assertEqual((e2['miners']['located'], e2['miners']['unknown']), (2, 3), 'raw 3, published 2')

    def test_nodes_are_not_delayed_and_sources_show_only_kind_name_and_freshness(self):
        geography = self.make(peers=[])
        e0 = self.at_epoch(geography, 0)
        self.assertEqual((e0['countries'], e0['nodes']), ([], {'observed': 0, 'located': 0, 'unlocated': 0}))
        self.peers[:] = ['23.0.0.5:4444', '[2a00:1450::1]:30300', '10.0.0.1:30300']
        e1 = self.at_epoch(geography, 1)
        self.assertEqual(e1['countries'], [{'code': 'IE', 'miners': 0, 'nodes': 1}, {'code': 'JP', 'miners': 0, 'nodes': 1}])
        self.assertEqual(e1['nodes'], {'observed': 3, 'located': 2, 'unlocated': 1})
        self.peers[:] = ['23.0.0.5:4444']
        e2 = self.at_epoch(geography, 2, [('founder-1', '5.0.0.10', {'miner': None, 'peer_ips': [('45.0.0.1', 'BR')]})])
        self.assertEqual(by_code(e2, 'nodes'), {'BR': 1, 'DE': 1, 'JP': 1}, "a new node shows at once, a lost one goes at once")
        self.assertEqual(e2['sources'], [{'kind': 'observer', 'name': 'explorer', 'fresh': True},
                                         {'kind': 'operator', 'name': 'founder-1', 'fresh': True},
                                         {'kind': 'operator', 'name': 'founder-2', 'fresh': False},
                                         {'kind': 'operator', 'name': 'founder-3', 'fresh': False}])
        for source in e2['sources']:
            self.assertEqual(list(source), SOURCE_KEYS)
            self.assertIs(type(source['fresh']), bool)

    def test_start_computes_each_epoch_without_any_request(self):
        geography = self.make(peers=[])
        self.addCleanup(geography.stop)
        good = self.holders.records
        self.holders.records = [{'id': 'x'}]           # the first computations fail (ValueError): retried
        self.clock.now = EPOCH0 + 5
        self.assertEqual(self.send(geography, *A_DE[:2], **A_DE[2]), 204)

        def wait_for(condition):
            deadline = time.monotonic() + 20
            while not condition():
                self.assertLess(time.monotonic(), deadline, 'the epoch ticker did not run')
                time.sleep(0.002)
        with patch.object(geo, 'TICK_SECONDS', 0.005):
            thread = geography.start()
            self.assertTrue(thread.daemon)
            wait_for(lambda: self.holders.reads >= 3)
            self.assertIsNone(geography.published)
            self.assertTrue(thread.is_alive(), 'a failed computation does not end the ticker')
            self.holders.records = good
            wait_for(lambda: geography.published is not None)
            self.assertEqual(geography.published[0], EPOCH0 // EPOCH)
            # The next epoch: computed by the ticker alone, with A's report sent again (a reporter sends every few
            # minutes) so that it is fresh.
            self.clock.now = EPOCH0 + EPOCH
            self.assertEqual(self.send(geography, *A_DE[:2], **A_DE[2]), 204)
            wait_for(lambda: geography.published[0] == EPOCH0 // EPOCH + 1)
            self.assertEqual(by_code(geography.published[1], 'miners'), {'DE': 1},
                             'the ticker computed the previous epoch, so the first request finds A confirmed')
            reads = self.holders.reads
            answer = geography.answer()
            self.assertEqual(answer['generatedAt'], EPOCH0 + EPOCH)
            self.assertEqual(answer['countries'], [{'code': 'DE', 'miners': 1, 'nodes': 1}])
            self.assertEqual(self.holders.reads, reads, 'the request computed nothing')
            geography.stop()
            thread.join(10)
            self.assertFalse(thread.is_alive(), 'stop() ends the thread')

    def test_a_previous_epoch_sampled_late_confirms_nothing(self):
        # Epoch 0 is first computed 10 s before its end (the holders index had no snapshot until then), epoch 1 10 s
        # after its start: two samples 20 s apart must not confirm A, who first reported 15 s before epoch 0 ended.
        geography = self.make(peers=[])
        registry = self.holders.records
        self.holders.records = None
        self.assertIsNone(self.at_epoch(geography, 0, [A_DE], offset=EPOCH - 15))
        self.holders.records = registry
        late = self.at_epoch(geography, 0, [A_DE], offset=EPOCH - 10)
        self.assertEqual((late['miners']['located'], by_code(late, 'miners')), (0, {'DE': 0}))
        early = self.at_epoch(geography, 1, [A_DE], offset=10)
        self.assertEqual((early['miners']['located'], by_code(early, 'miners')), (0, {'DE': 0}),
                         'a previous epoch sampled 20 s earlier is not a second epoch agreeing')
        # Epoch 2, sampled a whole epoch after epoch 1: A, still reported, is confirmed.
        confirmed = self.at_epoch(geography, 2, [A_DE], offset=10)
        self.assertEqual((confirmed['miners']['located'], by_code(confirmed, 'miners')), (1, {'DE': 1}))
        # Exactly half an epoch between the samples is enough; one second less is not.
        for gap, expected in ((EPOCH // 2, 1), (EPOCH // 2 - 1, 0)):
            g = self.make(peers=[])
            self.at_epoch(g, 0, [A_DE], offset=EPOCH - (gap - 10))
            self.assertEqual(self.at_epoch(g, 1, [A_DE], offset=10)['miners']['located'], expected, gap)

    # ---- registry categories (Stage 4 Revision 5 §4.3) ---------------------------------------------------------

    def test_eligible_and_actively_mining_use_accruing_and_the_exact_boundary(self):
        # Height 1000, theta 360: A is new (no share yet) inside its grace window; B is ACCRUING (bond state 4) with
        # its share exactly Theta_inact blocks old at the next height (1001 = 641 + 360); C is one block short of it;
        # D has exited.
        holders = FakeHolders(records=[record(MINER_A, last_share=0, grace_start=700),
                                       record(MINER_B, bond_state=4, last_share=641),
                                       record(MINER_C, last_share=642), record(MINER_D, status=2)])
        reports = [A_DE, B_US, ('founder-3', '5.0.2.10', {'miner': MINER_D})]
        _, answer = self.confirmed(self.make(holders=holders, peers=[]), reports)
        self.assertEqual(answer['countries'], [{'code': 'DE', 'miners': 1, 'nodes': 1}, {'code': 'FR', 'miners': 1, 'nodes': 1},
                                               {'code': 'US', 'miners': 1, 'nodes': 1}])
        # Actively mining (on-chain) counts only C: A's grace window is no share, B's is just too old.
        self.assertEqual(answer['miners'], {'registered': 4, 'eligible': 3, 'sharedRecently': 1, 'exited': 1, 'punished': 0,
                                            'located': 3, 'unknown': 1, 'thetaInact': 360})

    def test_actively_mining_is_on_chain_evidence_only(self):
        # sharedRecently is the registry's lastShare alone: a located miner without a recent share is not mining; a
        # miner no server reports, with a recent share, is.
        holders = FakeHolders(records=[record(MINER_A, last_share=100), record(MINER_B, last_share=999),
                                       record(MINER_C, last_share=0, grace_start=999)])
        _, reported = self.confirmed(self.make(holders=holders, peers=[]), [A_DE, ('founder-2', '9.9.9.9', {'miner': MINER_C})])
        self.assertEqual((reported['miners']['located'], reported['miners']['eligible'], reported['miners']['sharedRecently']),
                         (2, 3, 1))
        silent = self.make(holders=holders, peers=[], credentials=False).answer()['miners']
        self.assertEqual((silent['located'], silent['sharedRecently']), (0, 1), 'no report: the same on-chain count')

    def test_records_that_are_not_eligible_are_never_actively_mining(self):
        # Every last share is recent; only A is eligible. D has exited, E is punished (a tomb) and F's bond is not held
        # (bond state 3): located when reported, never eligible or actively mining.
        miner_f = '0x' + 'f' * 40
        holders = FakeHolders(records=[record(MINER_A), record(MINER_D, status=2), record(MINER_E, tomb=1),
                                       record(miner_f, bond_state=3)])
        reports = [('founder-1', '5.0.0.10', {'miner': MINER_D}), ('founder-2', '9.9.9.9', {'miner': MINER_E}),
                   ('founder-3', '5.0.2.10', {'miner': miner_f})]
        _, answer = self.confirmed(self.make(holders=holders, peers=[]), reports)
        self.assertEqual(answer['miners'], {'registered': 4, 'eligible': 1, 'sharedRecently': 1, 'exited': 1, 'punished': 1,
                                            'located': 3, 'unknown': 1, 'thetaInact': 360})
        self.assertEqual(by_code(answer, 'miners'), {'DE': 1, 'FR': 1, 'US': 1})

    # ---- placement rules (unchanged by D1) -------------------------------------------------------------------------

    def test_servers_that_disagree_on_a_peer_leave_it_unlocated(self):
        geography = self.make(peers=[])
        self.assertEqual(self.send(geography, 'founder-1', '5.0.0.10', miner=None, peer_ips=[('77.7.7.7', 'US')]), 204)
        self.assertEqual(self.send(geography, 'founder-2', '9.9.9.9', miner=None, peer_ips=[('77.7.7.7', 'BR')]), 204)
        answer = geography.answer()
        self.assertEqual(answer['nodes'], {'observed': 3, 'located': 2, 'unlocated': 1})
        self.assertEqual(by_code(answer, 'nodes'), {'DE': 1, 'US': 1})   # the two servers; the disputed peer is in neither
        self.assertInvariants(answer)

    def test_the_gateways_own_lookup_beats_a_reporters_claim(self):
        geography = self.make(peers=[])
        self.assertEqual(self.send(geography, 'founder-1', '5.0.0.10', miner=None), 204)
        self.assertEqual(self.send(geography, 'founder-2', '9.9.9.9', miner=None, peer_ips=[('5.0.0.10', 'BR')]), 204)
        answer = geography.answer()
        self.assertEqual(answer['nodes'], {'observed': 2, 'located': 2, 'unlocated': 0})
        self.assertEqual(by_code(answer, 'nodes'), {'DE': 1, 'US': 1})

    def test_inputs_of_one_snapshot_are_read_together(self):
        geography = self.make(holders=Together())
        _, answer = self.confirmed(geography, [A_DE])
        self.assertEqual([(c['code'], c['miners']) for c in answer['countries'] if c['miners']], [('DE', 1)])
        self.assertEqual(self.holders.reads, 2, 'one inputs() read per epoch')

    def test_peers_are_never_counted_as_miners(self):
        geography = self.make(peers=OBSERVER_PEERS + ['9.9.9.9:30300', '45.0.0.1:30300'])
        _, answer = self.confirmed(geography, [])
        self.assertEqual((answer['miners']['located'], answer['miners']['unknown']), (0, 5))
        self.assertEqual(answer['nodes'], {'observed': 7, 'located': 5, 'unlocated': 2})
        self.assertTrue(all(c['miners'] == 0 for c in answer['countries']))

    def test_one_miner_reported_by_two_servers_counts_once(self):
        reports = [A_DE, ('founder-3', '5.0.0.11', {'miner': MINER_A.upper().replace('0X', '0x')})]
        _, answer = self.confirmed(self.make(), reports)
        self.assertEqual(answer['miners']['located'], 1)
        self.assertEqual(answer['countries'][0], {'code': 'DE', 'miners': 1, 'nodes': 2})

    def test_a_miner_two_servers_place_in_different_countries_stays_unknown(self):
        _, answer = self.confirmed(self.make(), [A_DE, ('founder-3', '45.0.0.1', {'miner': MINER_A})])
        self.assertEqual((answer['miners']['located'], answer['miners']['unknown']), (0, 5))
        self.assertEqual(by_code(answer, 'nodes'), {'DE': 1, 'BR': 1, 'IE': 1, 'JP': 1})
        self.assertEqual(set(by_code(answer, 'miners').values()), {0})
        # A report from an address the database does not locate does not contradict a located one.
        _, answer = self.confirmed(self.make(), [A_DE, ('founder-3', '45.0.1.1', {'miner': MINER_A})])
        self.assertEqual(answer['miners']['located'], 1)

    def test_a_report_naming_no_registry_record_places_no_miner_but_counts_its_node(self):
        reports = [('founder-1', '5.0.0.10', {'miner': NOT_A_RECORD, 'peer_ips': [('23.0.0.5', 'JP')]})]
        _, answer = self.confirmed(self.make(peers=[]), reports)
        self.assertEqual(answer['miners']['located'], 0)
        self.assertEqual(answer['nodes'], {'observed': 2, 'located': 2, 'unlocated': 0})

    def test_stale_reports_and_observer_readings_are_dropped(self):
        # One-second epochs, so freshness (180 s) can be checked to the second.
        geography = self.make(epoch_seconds=1)
        for reporter, source, values in SCENARIO:
            self.assertEqual(self.send(geography, reporter, source, **values), 204)
        self.assertEqual(geography.answer()['miners']['located'], 0)
        self.clock.now = NOW + 1
        self.assertEqual(geography.answer()['miners']['located'], 2)
        self.clock.now = NOW + 179
        self.assertEqual(geography.answer()['miners']['located'], 0, 'NOW + 178 was not computed: no previous epoch')
        self.clock.now = NOW + 180
        answer = geography.answer()
        self.assertEqual(answer['miners']['located'], 2, 'fresh for 180 s')
        self.clock.now = NOW + 181
        answer = geography.answer()
        self.assertInvariants(answer)
        self.assertEqual((answer['miners']['located'], answer['countries'][0]['miners']), (0, 0))
        self.assertEqual([s['fresh'] for s in answer['sources']], [True, False, False, False])
        self.assertEqual(answer['nodes'], {'observed': 5, 'located': 3, 'unlocated': 2}, 'only the observer')

    def test_the_observer_is_read_once_per_epoch_at_most_every_10_seconds_and_a_failure_keeps_the_last_reading(self):
        geography = self.make()
        geography.answer(); geography.answer()
        self.clock.now += 1000
        geography.answer()
        self.assertEqual(self.observer_calls, 1, 'once per epoch')
        geography = self.make(epoch_seconds=1)
        geography.answer()
        self.clock.now += 1
        geography.answer()
        self.assertEqual((self.observer_calls, geography.published[0]), (1, NOW + 1), 'a new epoch, not a new read')
        self.clock.now = NOW + 10
        geography.answer()
        self.assertEqual(self.observer_calls, 2)
        geography.observer_status_fn = lambda: (_ for _ in ()).throw(OSError('node down'))
        self.clock.now = NOW + 110
        answer = geography.answer()
        self.assertEqual((answer['nodes']['located'], answer['sources'][0]['fresh']), (3, True))
        self.clock.now = NOW + 191
        answer = geography.answer()
        self.assertEqual(answer['nodes'], {'observed': 0, 'located': 0, 'unlocated': 0})
        self.assertEqual(answer['sources'][0], {'kind': 'observer', 'name': 'explorer', 'fresh': False})
        # A node of another network is not read as the observer.
        geography = self.make(status={'chainId': 1, 'genesisHash': NET['genesisHash'], 'peers': OBSERVER_PEERS})
        self.assertEqual(geography.answer()['sources'][0], {'kind': 'observer', 'name': 'explorer', 'fresh': False})
        geography = self.make(status=OSError('down'))
        self.assertEqual(geography.answer()['nodes']['observed'], 0)

    def test_without_a_database_nothing_is_located_and_the_answer_is_still_valid(self):
        _, answer = self.confirmed(self.make(database=None), SCENARIO)
        self.assertIsNone(answer['database'])
        self.assertEqual(answer['countries'], [])
        self.assertEqual((answer['miners']['located'], answer['miners']['unknown']), (0, 5))
        self.assertEqual(answer['nodes'], {'observed': 8, 'located': 0, 'unlocated': 8})

    def test_without_credentials_only_the_observer_is_shown(self):
        geography = self.make(credentials=False)
        self.assertFalse(geography.reports_enabled)
        self.assertEqual(self.send(geography, 'founder-1', '5.0.0.10', miner=MINER_A), 503)
        answer = geography.answer()
        self.assertEqual(answer['sources'], [{'kind': 'observer', 'name': 'explorer', 'fresh': True}])
        self.assertEqual(answer['miners']['located'], 0)
        self.assertInvariants(answer)
        self.assertEqual(len(geography.salt), 32)

    def test_an_answer_needs_the_holders_index(self):
        holders = FakeHolders(records=None)
        geography = self.make(holders=holders)
        self.assertIsNone(geography.answer())
        holders.records = default_records()
        self.assertIsNotNone(geography.answer(), 'nothing is cached while there is no snapshot')
        self.assertIsNone(geo.Geography(self.db, None, NET, None, None, Clock()).answer())
        bad = [FakeHolders(records=[{'id': 'x'}]), FakeHolders(records=[record(MINER_A), record(MINER_A.upper().replace('0X', '0x'))]),
               FakeHolders(records=[record(MINER_A, status='1')]), FakeHolders(records=[record(MINER_A, last_share=True)])]
        for holders in bad:
            with self.subTest(holders=holders.records[:1]), self.assertRaises(ValueError):
                self.make(holders=holders).answer()

    def test_a_newer_report_replaces_the_reporters_previous_one(self):
        geography = self.make(peers=[])
        self.at_epoch(geography, 0, [A_DE])
        self.clock.now = EPOCH0 + EPOCH + 40
        self.assertEqual(self.send(geography, *A_DE[:2], **A_DE[2]), 204)
        self.clock.now += 60
        self.assertEqual(self.send(geography, 'founder-1', '5.0.0.10', miner=None), 204)
        answer = geography.answer()
        self.assertEqual((answer['miners']['located'], answer['nodes']['observed']), (0, 1))
        self.assertEqual(self.send(geography, 'founder-1', '5.0.0.10', miner=MINER_A, at=EPOCH0 + EPOCH + 40), 409)

    def test_the_salt_is_the_credential_salt_and_the_epoch_is_checked(self):
        credentials = geo.parse_credentials(CREDENTIAL_RAW)
        self.assertEqual(geo.Geography(None, SALT, NET, FakeHolders(), None, credentials=credentials).salt, SALT)
        with self.assertRaises(ValueError):
            geo.Geography(None, b'\x01' * 32, NET, FakeHolders(), None, credentials=credentials)
        with self.assertRaises(ValueError):
            geo.Geography(None, b'short', NET, FakeHolders(), None)
        with self.assertRaises(ValueError):
            geo.Geography(None, None, {'chainId': 0, 'genesisHash': NET['genesisHash']}, FakeHolders(), None)
        self.assertEqual(geo.Geography(None, None, NET, FakeHolders(), None).epoch_seconds, 1800)
        for epoch in (0, -1, 86401, 1.5, True, '1800'):
            with self.subTest(epoch=epoch), self.assertRaises(ValueError):
                geo.Geography(None, None, NET, FakeHolders(), None, epoch_seconds=epoch)


class EligibilityCrossCheckTests(unittest.TestCase):
    """The eligibility rule (§2) is written twice: in Geography (pocol_geoip, over any holders index) and in the
    holders index's published registry flags (pocol_holders, HolderIndex._publish: `active`). Both are evaluated here
    on one table of boundary records at one snapshot of the real holders index (holders_fakes' in-process v3 node),
    record by record, and must agree; actively mining (on-chain) is checked on the same records."""

    def test_geography_and_the_holders_index_classify_every_boundary_record_alike(self):
        import pocol_holders as H
        import holders_fakes as HF
        # theta 5; the registry snapshot is at height 8, so h + 1 = 9 >= max(lastShare, graceStart) + 5 is the
        # holders index's inactivity test. Actively mining (on-chain): h + 1 = 9 < lastShare + 5 with lastShare > 0,
        # for an eligible record only (graceStart never counts).
        cases = {   # record changes, holders index (active, inactive), shared recently
            'last share exactly at the boundary': ({'lastShare': 4}, (True, True), False),
            'last share one block short': ({'lastShare': 5}, (True, False), True),
            'recent last share': ({'lastShare': 8}, (True, False), True),
            'grace start exactly at the boundary': ({'lastShare': 0, 'graceStart': 4}, (True, True), False),
            'grace start one block short': ({'lastShare': 0, 'graceStart': 5}, (True, False), False),
            'accruing bond, old last share': ({'bondState': 4, 'lastShare': 0}, (True, True), False),
            'accruing bond, recent last share': ({'bondState': 4, 'lastShare': 7}, (True, False), True),
            'bond state 2, old last share': ({'bondState': 2, 'lastShare': 0}, (False, False), False),
            'bond state 3, recent last share': ({'bondState': 3, 'lastShare': 8}, (False, False), False),
            'exited, recent last share': ({'status': 2, 'lastShare': 8}, (False, False), False),
            'status 0, old last share': ({'status': 0, 'lastShare': 0}, (False, False), False),
            'punished (tomb), recent last share': ({'tomb': True, 'lastShare': 8}, (False, False), False),
            'punished and exited, old last share': ({'tomb': True, 'status': 2, 'lastShare': 0}, (False, False), False),
        }
        members = [('0x' + f'{i + 1:040x}', '0x' + f'{i + 0x100:040x}') for i in range(len(cases) + 1)]
        ids = dict(zip(cases, (m for m, _ in members[1:])))   # members[0] stays a live miner that mines every block
        chain = HF.FakeHolderChain(members=members, cp={25: 5})

        def setup(state, n):
            for name, (changes, _, _) in cases.items():
                state.records[ids[name]].update(changes)
        chain.mine_many(6)
        chain.mine(mutate=setup)
        chain.mine()
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        index = H.HolderIndex(Path(folder.name) / 'holders.sqlite3', chain.query, chain.network, rewards=chain.rewards,
                              pace=0, slowdown=0)
        self.addCleanup(index.close)   # before the folder goes (Windows cannot delete an open SQLite file)
        for _ in range(4):
            index.step()
        registry = index.registry()
        self.assertEqual((registry['height'], registry['thetaInact']), (8, 5))
        flags = {r['id']: (r['active'], r['inactive']) for r in registry['records']}

        class One:
            """A holders index of one registry record, adapted as gateway.HolderMapInputs adapts it."""
            def __init__(self, r):
                self.record = {**r, 'tomb': int(r['tomb']), 'graceStart': r['graceStart'] or 0}

            def registry(self):
                return {**registry, 'records': [self.record]}
        for name, (_, expected, shared) in cases.items():
            with self.subTest(name):
                r = next(r for r in registry['records'] if r['id'] == ids[name])
                miners = geo.Geography(None, None, NET, One(r), None, Clock()).answer()['miners']
                self.assertEqual(flags[ids[name]], expected, 'the holders index flags')
                self.assertEqual(miners['eligible'], int(expected[0]), 'eligible is the holders index active flag')
                self.assertEqual(miners['sharedRecently'], int(shared), 'actively mining (on-chain)')
                self.assertNotIn('inactive', miners)


if __name__ == '__main__':
    unittest.main()
