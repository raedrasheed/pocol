# Evidence collector: Rust `::` paths were redacted as IP addresses

| | |
|---|---|
| Date | 2027-01-01 |
| Tool | `prototypes/pocold/scripts/e2e_evidence.py` (self-test: `python3 -B -I prototypes/pocold/scripts/e2e_evidence.py --self-test`) |
| Scope | Test tooling only. No production code, and no committed evidence is rewritten. |

## 1. Defect

The IPv6 candidate matcher (`IPV6_CANDIDATE`) takes a maximal run of hex digits, `:` and `.`, and `ipaddress` confirms each run. Inside a Rust path, the letters a-f around a `::` form such a run, and the run parses as a compressed IPv6 address:

| Text | Run | Parsed as | Written |
|---|---|---|---|
| `txsign::Key::devnet` | `::de` | `::de` | `txsign::Key[REDACTED-IP]vnet` |
| `pocold::wallet::register` | `d::` | `d::` | `pocol[REDACTED-IP]wallet::register` |
| `core::result::Result` | `e::` | `e::` | `cor[REDACTED-IP]result::Result` |
| `std::io::Error` | `d::`, `::E` | `d::`, `::e` | `st[REDACTED-IP]io[REDACTED-IP]rror` |
| `latency::BOUND_BYTES` | `::B` | `::b` | `latency[REDACTED-IP]OUND_BYTES` |

Committed evidence that carries these false markers:

- `development/reports/evidence-2026-12-18-frozen-split-main/` has 353 `[REDACTED-IP]` markers. All 353 have a word character on both sides, for example `No[REDACTED-IP]open` (`Node::open`) and `state_stor[REDACTED-IP]HE_ENTRY` (`state_store::CACHE_ENTRY`). The markers are in the node logs `a.log` to `f.log` and in `net/devnet.json` (`txsign::Key[REDACTED-IP]vnet`). The only IPv4 address that appears in the directory is `127.0.0.1`. Every marker sits inside an identifier pair, which a printed address would not, so none of the 353 markers appears to hide a real address.
- `development/reports/evidence-2026-12-09-frozen-split/` has no markers.

These files are **not** rewritten. Their `INDEX.json` SHA-256 values still match, and that was checked for both directories. To read a marker in these files: `X[REDACTED-IP]Y`, with an identifier on both sides, is a Rust path. The text between X and Y was a hex-letter run and a `::`.

## 2. Fix

After `ipaddress` accepts a run, the new `rust_path(address, before, after)` decides whether the run is a piece of a path instead. The run is kept only if all of these hold (this first rule is superseded by the stricter one in §7, after an independent review found it kept some real addresses in the clear; §7's rule is in turn superseded by §8):

1. An identifier continues past the run: the character before it or after it is a word character. A token that is an address on its own, with non-word characters on both sides, stays redacted. So `abc::def`, `cafe::Face`, `(fe80::)` and `=abc::def;` are still redacted (ambiguous, so privacy wins).
2. It has the shape `L::R`, with no other `:` and no `.` or `%`. So `::ffff:192.0.2.1`, `64:ff9b::192.0.2.33`, `fe80::abcd%eth0` and `id_2001:db8::8` stay redacted even next to a word character.
3. R is empty or starts with a letter, as an identifier after `::` does. L must also be empty or start with a letter, unless it continues an identifier on its left. So `id_fe80::1`, `2001::beef_x` and `2001::Thing` stay redacted.

The rule does **not** exempt every token that contains `::`. The loopback and unspecified exemptions are unchanged, and so are the IPv4 matcher and the secret, key-file, pair, bearer, cookie and URL redaction. The allowlist, the denylist, symlink handling and the size bounds are also unchanged.

Privacy check: a differential run compared the old and new collectors on 200,000 random addresses. The addresses included compressed, mapped and `x::y` forms, with or without a port or trailing punctuation, and with random non-word characters on both sides. The outputs were identical. They differ only when a word character touches the address and the shape is an identifier pair (rules 1-3). That is exactly where this rule was too lenient: an address glued to `_` or a letter (`id_fe80::beef`, `fd00::beefx`) was kept although main redacted it, and the differential, with non-word neighbours only, could not see it (§7).

## 3. Tests

The self-test cases were committed first, and three checks failed on the old code. They compare whole lines exactly:

- Rust paths kept verbatim: `pocold::wallet::register`, `core::result::Result`, `std::io::Error`, `latency::`, `Key::devnet`, `Vec::<u8>`, `std::{io, fmt}`, and hex-letter names inside identifiers (`Abc::define`, `dead::beef_t`, `my_dead::beef`, `cafe::Facet`, `x_cafe::Face`, `link_fe80::scope`, `fe80::Thing`). (Corrected: since §7 the hex-letter names are redacted, and since §8 `link_fe80::scope` is too.)
- A path and an address on one line: the address is redacted and the path is kept.
- IPv6 forms: compressed, bracketed with a port (`[2001:db8::1]:30303`), trailing punctuation (`2001:db8::1,`, `(2001:db8::1)`) and embedded IPv4. Word-adjacent addresses that are not identifier pairs are redacted too.
- IPv4 with ports is redacted. Loopback and the unspecified address (`127.0.0.1:8540`, `[::1]:8545`, `::1`, `::`, `0.0.0.0`) are kept.
- An ambiguous token that is an address on its own is redacted.
- A copied log, run through `collect`, keeps its paths and redacts the address beside them.

Each clause of `rust_path` was mutated in turn, and every mutant failed at least one of these checks in that run. The independent review then found three clause mutants that survive (the `word(before)` clause, the label starts `[:2]` and the label lead), so that statement was wrong; §7 has the new cases and a full mutant run of the new code.

## 4. A second, older gap: an address right after a colon-terminated label (fixed)

Found while reviewing the fix above; main `d4dd6e53` has it too. An address written straight after a label that ends in
`:` was kept in the clear, because the candidate run starts at that colon and the run `:fe80::1` parses as no address.

| Text (main `d4dd6e53` and `decf4051`) | Written before | Written now |
|---|---|---|
| `addr:fe80::1` | `addr:fe80::1` | `addr:[REDACTED-IP]` |
| `peer:2001:db8::8a2e:370:7334 x` | unchanged | `peer:[REDACTED-IP] x` |
| `ip:2001:db8::1,` | unchanged | `ip:[REDACTED-IP],` |
| `from:2001:db8::5:30300` | unchanged | `from:[REDACTED-IP]:30300` |

- Fix (`f507ea2e`): when a run holds no address as a whole, the address that starts after one of its first two single
  colons is redacted and the label kept (`ipv6_after_label`). A run that parses whole is handled exactly as before.
- `id:fe80::1%eth0` stays `i[REDACTED-IP]`: `d:fe80::1` is itself a valid address, so the run is redacted whole
  (privacy first), as before.
- Self-test: the new case failed before the fix (20/21) and passes after (21/21).
- Differential on 20,000 random address-bearing lines against the previous collector (`decf4051`): 4,324 lines newly
  redacted, no other difference, and no address of those lines left in the clear. Other forms still were: an address
  after `.`, `..` or `...`, after a label colon right before `::`, or glued to an identifier (§7).
- Earlier evidence (`evidence-2026-12-09-frozen-split`, `evidence-2026-12-18-frozen-split-main`) holds no such
  labelled address: its logs print peers as `127.0.0.1:port` and `[::1]:port` only.

## 5. Check F in `e2e_devnet.py --self-test` (same branch)

- The live work re-check after mining resumes moved verbatim into `check_resumed_work(ok, tips, work_of, clock, sleep)`,
  which `main()` calls at the same place. The 47 live checks keep their names, conditions and order; the 60 s
  `RESUMED_WORK_WAIT` and the three-node totalWork diagnostic are unchanged.
- Self-test: 17 → 20 cases.

  | Before | After |
  |---|---|
  | 10 frozen and convergence cases, work A–E, work G | unchanged |
  | work F (structural: one unguarded call in `main`) | **F1**, stricter, still a static check of main's parsed code (F2-F4 are the cases that run under the controlled clock): the call is a plain statement directly in the body of main's top-level `try`, before `return 0`; no other `try` around it may catch AssertionError, Exception, BaseException or everything; no local redefinition; no inline wait text in `main`; since §7, nothing in `main` may rebind what the call reads |
  | — | **F2** a timeout fails the live fragment at the 60 s bound, with no check recorded |
  | — | **F3** a per-head failure on node a, b or c records the check as failed and raises |
  | — | **F4** it passes only on the snapshot that met the wait (reads before and after it are unequal and off their W; the recorded detail names exactly that snapshot) |

- New mutants, run on temporary copies only: 18 of 18 caught, each by the check that targets it. Among them are the
  call deleted, commented out or behind `if False:`/`while False:`, the exception caught (AssertionError, Exception,
  bare, a tuple, `contextlib.suppress`) and success continued, a negative result ignored (`ok(..., True)`,
  `work_ok or True`), the first or a later read used, and `waited` in place of `wait`. Three extra structural mutants
  were caught too.
- The historical 19-mutant battery (PR #143) was re-run unchanged on the base (19/19) and, with three anchors adapted to
  the moved call, on the new code (19/19). It was not run unchanged on the new code.

## 6. Runtime (same host, same binary)

| Tree | Runs | Mainnet-style `e2e_devnet.py` total, median (range) | Sum of its bounded waits, median | 47 checks |
|---|---|---|---|---|
| main `d4dd6e53` | 3 | 312 s (290–324) | 174 s | 3/3 PASS |
| this branch `f507ea2e` | 2 | 307 s (299–315) | 172 s | 2/2 PASS |

- Base runs 1 and 2 were interleaved with the wallet branch's runs; base run 3 ran between this branch's two runs. With
  three runs against two, the 5 s difference of the medians is within the noise: the measurement shows no slowdown,
  not a speed-up.

- Every run performed the same 86 bounded waits; their sum varies with block timing (a wait ends when the condition
  holds). No timeout was shortened and no step removed.
- The self-tests (5 runs each; the median, with the minimum and maximum kept in the delivered `selftest-times.json`):
  `e2e_devnet.py --self-test` 0.163 s → 0.175 s (17 → 20 cases); `e2e_evidence.py --self-test` 0.226 s → 0.299 s
  (14 → 21 cases). After §7, see the table there.
- The node binary is unchanged by this branch (no Rust source changes), so it adds no build time.

## 7. Independent review follow-up (2027-01-01)

Two independent reviews re-ran this branch's evidence and tried to break it. Each confirmed finding was fixed test
first: the cases went in failing (`ec17fe80`: e2e_evidence 20/24, e2e_devnet 20/21; `c332942f`: e2e_evidence 23/24;
`a6e032c6`: e2e_devnet 21/22), and the fixes made them pass (`3e4a9a68`, `95db9c8c`, `1e5c3ad3`).

| Finding | Before | Now |
|---|---|---|
| An address glued to an identifier stayed in the clear, although main redacted it | `id_fe80::beef`, `peer_fd00::beef:30303`, `conn_2001::beef`, `fd00::beefx`, `fe80::abcd_peer`, `x_fd00::`, `ip6_::beef` kept | redacted |
| An address after a label colon with a letter after it (main too: it never handled labels) | `addr:fe80::beefx` kept | redacted |
| An address after `.`, `..` or `...` (main too) | `failed.192.168.1.7`, `dialing...10.0.0.1:30303`, `host.fe80::1`, `retry.fe80::1:2:3:4` kept | redacted; `1.2.3.4.5` is still no address |
| A label colon right before `::` | `addr:::abcd`, `addr:::ffff:a00:1` kept | redacted; `loop:::1` stays (loopback) |
| Three clause mutants survived (§3) | "every mutant caught" was false | new cases; see the mutant run below |
| F1 accepted `main` rebinding the checker, its `ok` or its inputs just before the live call | e.g. `ok = lambda *a, **k: None` passed F1 | refused |
| F1 accepted `main` leaving early or with status 0, patching a module attribute, or an `ok` that cannot fail (second review) | a bare `return`, `return` in the `finally` or handler, `os._exit(0)`, `sys.exit(0)`, a signal handler, `dn.rpc = ...`, `__main__.resumed_work = ...`, `global st`, an `ok` that skips a check or never raises | refused |
| The secret-pair pattern was quadratic on long word runs (main too; found while timing this fix) | 16,000 characters: about 5 s, 4x per doubling | linear for word runs and hex blobs |

**The Rust-path rule now** (corrected 2027-01-02: superseded by §8, under which `Node::fee_ranks`, `tests::a_store`,
`secp256k1::ec_recover`, `bls12_381::map_fp` and `link_fe80::scope` are redacted) (`rust_path(address, text, start, end)`): a candidate `L::R` (no other `:`, no `.` or `%`,
R empty or letter-led) is a path only if the identifiers it would belong to carry it: the left one (L with the ASCII
identifier characters before it) and the right one (R with those after it) each hold a letter no IPv6 group can hold
(g–z), unless empty, and an ASCII letter touches the candidate. Kept: `Key::devnet`, `u8::MAX`, `Sha256::digest`,
`Node::fee_ranks`, `tests::a_store`, `secp256k1::ec_recover`, `bls12_381::map_fp`, `Vec::<u8>`, `std::{io}`,
`<T as ::core::fmt>`, `link_fe80::scope`.
- Trade-off, privacy first: names made of hex letters and digits only are redacted (`cafe::Facet`, `dead::beef_t`,
  `Abc::define`, `B256::ZERO`, `f::raw`). The self-test's "hex-letter names" line moved from kept to redacted, all
  but `link_fe80::scope`, and the copied-log check uses `Sha256::digest` in place of `cafe::Facet`.
- Residual, stated exactly (second review): the rule still reads as a path a one-group address `L::` or `::R` glued
  on its group's side to identifier text that holds g–z letters (`peerfd00:: up`, `dial to2001::, ok`,
  `via ::beefy`), and `L::R` glued on both sides to such text (`link_fe80::abcscope`). Main redacted these. A one-group
  `L::` is a /16 prefix with every other bit zero and `::R` lies in the reserved ::/96 block, so neither is a host
  address as node logs print them; closing this would redact `Vec::<u8>`, `std::{io}`, `latency::` and `::core` again.
  In the corpus below, every one of the 3,044 distinct tokens the rule keeps is a Rust path. (Corrected 2027-01-02:
  the residual is closed in §8 by the owner's decision, and closing it does not redact `Vec::<u8>`, `std::{io}`,
  `latency::` or `::core`, which Rust syntax, a path chain or the unspecified address keep; that statement was wrong.)
- A run with leading dots, a short hex label and 8 or 9 `:` groups (`...a:2001:db8:0:1:2:3:4:5`) is now read as a
  whole address with a `:port`, so its last group stays visible, as it does without the dots on main and on
  `ff8f1feb`. At most one 16-bit group; the previous head redacted all of it. Not in the corpus. (Corrected
  2027-01-02: hidden since §8; a `:N` is a port only when N has 5 digits or more.)
- The IPv4 candidate may now follow a `.` that follows no digit, and a run's leading dots are punctuation.
- The secret-pair pattern's `\w*`-led names (`secret`, `private key`, `token`) start at a word boundary. A match inside a
  word also matches from the word's start, so the matches are unchanged: identical output on 598,862 distinct lines of
  the repository (364 with a pair) and on 300,000 random strings built around the key words.

**F1 now** (still a static check of `main`'s own code; module-level code and the functions `main` calls are not
read): besides the rules of §5, nothing in `main` may rebind a name the live call reads, call globals(), locals(),
vars(), setattr(), delattr(), exec(), eval(), compile() or __import__(), touch __dict__, __globals__ or __builtins__,
return anything but an integer constant, call an exit or signal function (os._exit, sys.exit, exit, quit, os.abort,
signal.signal, signal.alarm, signal.setitimer, atexit.register), import, set or delete an attribute, or declare a name
`global` or `nonlocal`; and its `def ok` must end in `if not cond: raise AssertionError(name)` with no return, try or
yield in it and no store to its parameters. `main` as it is passes with no reason given.

**Checks** (temporary copies only; nothing committed was rewritten):
- Differential on 71,756 distinct lines of the repository's source, documents and committed evidence that hold `::`, a
  dotted quad or a hex colon pair, counted by redacted position:
  - against the previous head `ff8f1feb`: 0 lines where the previous head redacts text this head keeps; 501 lines
    where this head redacts more;
  - against main `d4dd6e53`: 17,351 lines where main broke Rust paths this head keeps, and 66 lines where this head
    redacts text main keeps. All 66 are hex-only names, such as `prevrandao:B256::ZERO`: false markers, no text
    revealed. (Counted by markers per line instead, as the first version of this section did: 0 and 553 against
    `ff8f1feb`, 18,510 and 13 against main.)
- Mutants, on temporary copies, of the code both reviews changed: 33 in all, 32 caught. Redaction code: 16 of 16
  non-equivalent caught, including the non-ASCII glue letter, which the second review showed is not equivalent (now
  pinned by `\u00e9::cafe_id`). The one survivor is equivalent: `':::'` widened to `'::'`, because `run[limit + 1:]`
  then starts with a lone `:`, which no address does. F1: 16 of 16. Dropping any one of the pattern's three `\b` fails
  the self-test.
- F1 mutants in the self-test: 19 rebinding edits (assignment, `+=`, `del`, a `for`, `with` or `except` target, an
  import alias, a nested `def` and a second `def ok`, an attribute set on the module or `builtins`, `globals()`,
  `vars()`, `setattr()`, `exec()`, `pywork.__code__`) and 15 exit, patching and `ok` edits, all refused.
- Linear: 100,000-character runs of dots, `:::`, labels, paths and `_` take under 0.4 s each; a 1,000,000-character
  word run 0.15 s and a 1,000,000-digit hex blob 0.17 s (both were quadratic before); a 40,000-character word run and
  hex blob are in the self-test. Residual, documented: one word made of a key word repeated stays quadratic, for
  `secret`, `private key`, `api key` and `passw(or)d` (200,000 characters of `secret`: about 160 s; of `passwd`,
  120,000: 40 to 55 s, host-dependent), because each occurrence rescans the rest of the word. Making that linear would
  need possessive quantifiers (Python 3.11 or later) or a different matcher; node logs do not print such words, and a
  hex blob cannot hold them. (Corrected 2027-01-02: made linear in §8 by a different matcher, with the same output.
  These linearity figures also missed letters joined by `.`, `-` or `+`, on which the URL-credential pattern was
  quadratic, on main too: 80,000 characters of `a.` took 15 s. Fixed in §8.)
- Corrections to earlier statements: the commit message of `3e4a9a68` counted "22" mutants and `c332942f` "15 of 15
  plus 2 equivalent"; `ec17fe80` listed `addr:fe80::beefx` among the addresses main redacted, which main does not. The
  figures above are the right ones.

| Self-test (5 runs each, interleaved, same host) | main `d4dd6e53`, median | this branch `1e5c3ad3`, median | Cases |
|---|---|---|---|
| `e2e_devnet.py --self-test` | 0.120 s | 3.375 s | 17 → 22 |
| `e2e_evidence.py --self-test` | 0.254 s | 0.253 s | 14 → 24 |

The `e2e_devnet` self-test is slower because each of the 34 F1 mutants re-parses `main`. The raw runs are in the
delivered `selftest-times-after-review.json`. The live `e2e_devnet.py` run is unchanged by these commits.

## 8. Second round (owner decisions, 2027-01-02)

The owner decided four points: redact what cannot be told apart from part of an address, remove the remaining
quadratic growth of the secret-pair pattern, keep every earlier check, and strengthen the behavioural evidence of check
F. Each reproducible defect went in as a failing test first (`f6337c24`: e2e_evidence 23/29; `0dc61503`: 29/30), then
the fix (`dc1a1c6b`, `988d5f48`). F5 (`c7a73aa4`) and the clause cases (`eb13c807`) pass on the code they test.

| Commit | What |
|---|---|
| `f6337c24` | failing: the residual cases, the `:N` ambiguity, proven paths, intended over-redaction, the zipped artifact scan |
| `dc1a1c6b` | fix: a path only where the context proves one; every address reading hidden; `:N` a port only with 5+ digits |
| `0dc61503` | failing: growth test for a key word repeated in one word and for dotted letter runs |
| `988d5f48` | fix: `redact_pairs` and `redact_userinfo`, linear, with the same output as PAIR and USERINFO |
| `c7a73aa4` | check F5: main's own failure path, behaviourally |
| `eb13c807` | one case for each clause of the proof (from the mutation run); the name-end searches read only the word's tail |

### 8.1 The rule

`rust_path` keeps a reading of a candidate run only where the context proves a Rust path. The 2027-01-01 conditions
still hold: `L::R` with no other `:` and no `.` or `%`, R empty or letter-led, and the left and right identifiers each
hold a g-z letter unless empty. So nothing that 6a3e27aa redacted is kept now. One proof is then needed:

- an ASCII letter touches the candidate on both sides. Because the candidate run is maximal over hex, such a letter is
  g-z: `Key::devnet`, `Sha256::digest`, `u8::MAX`, `pocold::wallet`, `state_store::CACHE_ENTRY` (`H` is no hex digit);
- a letter on its left, R empty, and `<`, `{` or `*` right after it: `Vec::<u8>`, `std::{io}`, `glob::*`;
- (removed in review, §8.8) a mirror rule kept a letter on the right after `>` with L empty (`<T as Trait>::call_once`).
  A `>` can close a tag or end an arrow before an address (`<td>::beefy`, `=>::beefy`), so it proves nothing, and
  those paths are now redacted on purpose;
- a letter on one side whose identifier text goes on to another `::` (a path chain): `<T as ::core::fmt::Debug>`,
  `Self::Node::`, `::beefy::run`.

`latency::` stays because `::` is the unspecified address; no proof is needed. There is no exemption for text that
merely contains `::`.

Every reading of a run (the whole run, and the address after one of its first two label colons) that is an address and
no proven path is hidden, together with what lies between the readings. Before, only the first reading found was
hidden. An unbracketed `:N` is a port only when N cannot be a group (5 digits or more); otherwise it is hidden with the
address. Loopback and the unspecified address are kept as before. The IPv4 matcher and the key, secret, pair, bearer,
cookie and URL redaction are unchanged.

| Input | main `d4dd6e53` | `6a3e27aa` | now | Reason |
|---|---|---|---|---|
| `peerfd00:: up` | `peer[R] up` | `peerfd00:: up` | `peer[R] up` | one-group address, a letter on one side only |
| `dial to2001::, ok` | `dial to[R], ok` | kept | `dial to[R], ok` | same |
| `{"v6":"hostfd00:::30303"}` | `{"v6":"host[R]:30303"}` | kept | `{"v6":"host[R]:30303"}` | same; `:30303` cannot be a group, so it stays a port |
| `via ::beefy`, ` ::cafez` | `via [R]y`, ` [R]z` | kept | `via [R]y`, ` [R]z` | same |
| `link_fe80::abcscope` | `link_[R]scope` | kept | `link_[R]scope` | `_` is no letter: glued on one side only |
| `x ...a:2001:db8:0:1:2:3:4:5 y` | kept whole | `x ...[R]:5 y` | `x ...[R] y` | `a:` + address, or address + `:5`: neither `a` nor `5` may show |
| `_.a:1:2:3:4:5:6:7:8...` | kept whole | `_.[R]:8...` | `_.[R]...` | same |
| `ab:2001:db8:0:1:2:3:4:5 end` | `[R]:5 end` | `[R]:5 end` | `[R] end` | same |
| `fe80::1:2:3:4:5:6:9`, `...:8080` | `[R]:9`, `[R]:8080` | same as main | `[R]` | a `:N` of at most 4 digits could be a group |
| `2001:db8:0:0:1:2:3:4:65535` | `[R]:65535` | same | `[R]:65535` | 5 digits: a port |
| `1:2:3:4:5:6:7:8:: x` | `[R]:: x` | same | `[R] x` | the label reading `2:3:4:5:6:7:8::` ends past the bare one |
| `Vec::<u8>`, `std::{io}`, `use crate::glob::*` | `V[R]<u8>`, `st[R]{io}`, broken | kept | kept | Rust syntax after a letter |
| `<T as ::core::fmt::Debug>`, `Self::Node::`, `::beefy::run` | broken | kept | kept | path chain |
| `<T as Trait>::call_once`, `Vec<u8>::from`, `<_>::deserialize` | as now | kept | `<T as Trait>[R]ll_once`, `Vec<u8>[R]rom`, `<_>[R]serialize` | intended: a `>` proves nothing (§8.8) |
| `<td>::beefy`, `peer=>::beef`, `<peerfd00::>` | `<td>[R]y`, `peer=>[R]`, `<peer[R]>` | kept, redacted, kept | `<td>[R]y`, `peer=>[R]`, `<peer[R]>` | an address after a tag or an arrow, or before `>` |
| `Key::devnet`, `state_store::CACHE_ENTRY`, `latency::` | broken, broken, kept | kept | kept | letters on both sides; `::` unspecified |
| `Node::fee_ranks`, `tests::a_store`, `super::F_OFF` | `No[R]_ranks`, ... | kept | `No[R]_ranks`, `tests[R]_store`, `super[R]_OFF` | intended over-redaction: `_` on the right, not a letter |
| `secp256k1::ec_recover`, `bls12_381::map_fp`, `libc::c_int` | broken | kept | `secp256k[R]_recover`, `bls12_[R]map_fp`, `li[R]_int` | intended: `_` on one side |
| `link_fe80::scope`, `state_store::FEE_CAP` | broken | kept | `link_[R]scope`, `state_stor[R]_CAP` | intended: `_` on one side |
| `see Node::, or`, `use crate::` | broken | kept | `see No[R], or`, `use crat[R]` | intended: a path that ends in `::` proves nothing |
| `crate::a::*`, `allow x_fd00::*` | `crat[R]::*`, `allow x_[R]*` | same | same | hex-only name; no letter before `::*` |

([R] = `[REDACTED-IP]`; "broken" = main redacted a piece of the path, as in §1.)

The self-test now also runs `collect()` on a synthetic keep tree holding these cases. It zips the output directory as
the CI artifact is zipped (deflated; and stored, so the archive's own bytes can be scanned) and checks every packaged
byte. No address fragment remains, and the proven paths are kept. Not covered: file and directory names are copied
as they are (INDEX.json lists them); the e2e tests name them after the test and the node, not after addresses.

### 8.2 Differential (71,756 distinct corpus lines, as in §7; counted by redacted position)

| Against | Lines / positions the new head redacts and the other keeps | Lines / positions the other redacts and the new head keeps |
|---|---|---|
| `6a3e27aa` | 148 / 686: all Rust paths (intended over-redaction, 101 distinct tokens) | **0 / 0** |
| main `d4dd6e53` | 66 / 439: the same hex-only names as in §7 (`prevrandao:B256::ZERO`, `:f::balance`) | 17,241 / 106,726: Rust paths restored (5,362 distinct tokens) |

- Addresses newly hidden: none in the corpus, which holds no ambiguous address. The must-redact cases are in the
  self-test (§8.1).
- Addresses still or newly revealed: 0 for every must-redact case, and no position that 6a3e27aa redacted is visible.
- The 101 newly redacted tokens: 91 where an identifier runs on through `_` or a digit on the right (test names such as
  `consensus::a13_bound_breakdown`, `node::f5f6_tests::...`, `libc::c_int`, `super::F_OFF`, `Node::fee_order_and_big`,
  `secp256k1::ec_recover_run`), 6 paths that end in `::` (`crate::`, `self::`, `Self::`, `rpc::`, `R29::`, `R30::`),
  and 4 with `_` on the left (`bls12_381::precompiles`, `g1_add::PRECOMPILE`, `g2_add::PRECOMPILE`,
  `self::bytes_::Bytes`).
- Every candidate the new rule keeps, by proof (5,976 distinct tokens, all Rust paths; checked by listing the ones with
  digits or address-like prefixes, such as `Sha256`, `StateDiff`, `Ripemd160`, `rust_2021`, `eip7702`): letters on both
  sides 5,446 (`U256::from`, `Vec::new`, `Default::default`); a letter and `::<`, `::{` or `::*` 448 (`size_of::<`,
  `std::sync::{Arc`); `>` and a letter 45 (`i_struct>::BITS`, `<_>::deserialize`: no longer kept, §8.8); chain on the left 34
  (`apply::tests::e4_...`, `crate::private::`); chain on the right 3 (`::core::result::Result::Err`).

### 8.3 Performance (same host, `nice -n 19`, each length in its own child process)

PAIR's `\w*` after a key word rescanned the rest of the word at each occurrence of the key word, so `'secret' * N` was
quadratic. `redact_pairs` judges each word once. What follows a name (a quote, blank, `:` or `=`) is never a word
character, so a name ends where its word ends, or, for `private key` and `api key` written with ` ` or `-`, where the
next word ends. The separator and the value depend on that end alone. The URL-credential pattern had the same flaw on
letters joined by `.`, `-` or `+`, on main too. I found it while measuring; it was not in the owner's list. `redact_userinfo`
judges each maximal `[a-z0-9+.-]` run once. Neither uses possessive quantifiers or a new dependency, and nothing is
skipped or truncated. PAIR and USERINFO stay in the module as the reference definitions.

Same output, against the 6a3e27aa patterns:
- 453,441 distinct lines of `prototypes`, `development` and `deploy` (every text file; 362 with a pair, 9 with a URL
  credential): no difference;
- 600,000 random strings around the key words, mid-word and at word starts, in upper, lower, title and mixed case and
  with the characters that fold to them (long s, Kelvin sign), two seeds: no difference;
- 2,000,718 exhaustive token sequences for the pairs and 12,204,240 for the URL pattern, plus 300,000 structured URL
  strings (5,938 with a credential): no difference.

The self-test also compares scanner and pattern on 9,016 short texts.

Median (worst) in seconds; old 3 attempts, new 5; growth per doubling; an old attempt over 20 s stopped the row.

| Input (one word unless noted) | 10k old → new | 40k old → new | 80k old → new | 160k old → new | Growth old / new |
|---|---|---|---|---|---|
| `secret` * N (PAIR) | 0.266 → 0.00003 | 4.73 → 0.0001 | 19.1 (20.1) → 0.0002 | not run → 0.0004 | 4.0x / 2.0x |
| `privatekey` * N | 0.279 → 0.00003 | 2.87 → 0.0001 | 11.7 (13.6) → 0.0002 | >20 s → 0.0004 | 4.1x / 2.0x |
| `apikey` * N | 0.308 → 0.00003 | 4.72 → 0.0001 | 19.0 (19.1) → 0.0002 | >20 s → 0.0004 | 4.0x / 2.0x |
| `passwd` * N | 0.294 → 0.00003 | 3.93 → 0.0001 | 18.8 (19.0) → 0.0002 | >20 s → 0.0004 | 4.8x / 2.0x |
| `password` * N | 0.203 → 0.00004 | 3.40 → 0.0001 | 14.2 (14.3) → 0.0002 | >20 s → 0.0004 | 4.2x / 2.0x |
| `private_key` * N | 0.174 → 0.00005 | 2.51 → 0.0002 | 11.0 (11.0) → 0.0004 | >20 s → 0.0007 | 4.4x / 1.9x |
| mixture `secretPASSWDapikeyPrivateKeytoken` * N | 0.219 → 0.00003 | 3.45 → 0.0001 | 13.6 (13.8) → 0.0002 | >20 s → 0.0003 | 4.0x / 1.6x |
| `secret` * 100 words, repeated | 0.019 → 0.00004 | 0.063 → 0.0001 | 0.125 → 0.0003 | 0.305 → 0.0005 | 2.4x / 1.5x |
| normal words (PAIR) | 0.0011 → 0.0012 | 0.0047 → 0.0050 | 0.0092 → 0.0099 | 0.0180 → 0.0202 | 2.0x / 2.0x |
| hex blob `0xabab...` (PAIR) | 0.0008 → 0.0003 | 0.0036 → 0.0017 | 0.0063 → 0.0036 | 0.0125 → 0.0071 | 2.0x / 2.0x |
| valid fields `secret=abc token=xyz api_key: "q v"` (PAIR) | 0.0006 → 0.0009 | 0.0025 → 0.0038 | 0.0047 → 0.0076 | 0.0084 → 0.0156 | 1.8x / 2.1x |
| `a.` * N, whole redact() | 0.189 → 0.0035 | 3.32 → 0.014 | 14.6 (15.9) → 0.029 | >20 s → 0.057 | 4.4x / 2.0x |
| `x-` * N, whole redact() | 0.213 → 0.0039 | 3.58 → 0.015 | 13.3 (13.5) → 0.026 | >20 s → 0.050 | 3.7x / 2.0x |
| `passwd` * N, whole redact() | 0.307 → 0.0040 | 4.45 → 0.016 | 20.1 (20.4) → 0.032 | not run → 0.063 | 4.5x / 2.0x |
| normal words / hex blob / fields, whole redact() at 160k | | | | 0.056 → 0.066 / 0.028 → 0.022 / 0.083 → 0.100 | 2.0x / 2.0x |

- The redaction output (SHA-256 of the result) is the same at every length both versions finished. On ordinary input,
  the new whole `redact()` is within -20 % to +20 % of the old one, about 0.4 to 0.6 s per million characters, linear.
- The self-test check: for ten inputs (the six key words, the mixture, `a.`, `x-`, `k+`), the best of 5 timings at
  32,000 characters, taken in turn with those at 4,000, must stay under 24 times the best at 4,000 (linear about 8,
  quadratic 64), and under 2 s. An attempt over 2 s fails at once. On `6a3e27aa` all ten fail; now all pass. Only the
  ratio matters, so the speed of a CI machine does not.

### 8.4 Check F

F1 stays a static check of `main`'s own code, unchanged. F2-F4 are unchanged. **F5** (new, behavioural) runs `main`'s
own code, compiled from its source. Its top-level try body is reduced to the live call statement and `return 0`, both
verbatim. What comes before the try (the port check, `def ok`, the node helpers), the handlers, the `finally` and the
failure tail run as written. They run in a copy of the module namespace, with these stand-ins:
- a stub devnet layer: `dn.rpc` answers `pocol_status` from the synthetic heads, one snapshot per poll, and no
  process, port or file is touched;
- the synthetic work of F2-F4;
- `st`, `tip`, `resumed_work` and `check_resumed_work` compiled from their source, so the live call's own `tip` reads
  the stub and the real 60 s wait runs on the controlled clock, unshortened.

The module's own `if __name__ == "__main__":` statement starts it, so the status checked is the one `sys.exit` gets.

| Case | Result |
|---|---|
| F5a the wait times out (odd node a, b or c; also equal only after the bound) | exit 1; the final line `{"result": "FAIL"}` with the exact timeout error and the three totalWork values; the evidence kept, the nodes stopped; no check printed; the clock at 60 s |
| F5b equal totalWork, one node off its target or its W | exit 1; `FAIL mining resumed: ...` with the node's mismatch, then the FAIL result with that check as the error |
| F5c changing reads: the snapshot that met the wait (at 20 s) has one totalWork but not its W, every later read would pass | exit 1 on the met snapshot's verdict; with F4's reads (the met snapshot right) exit 0 and `PASS mining resumed: ...` |
| F5d a cancel (KeyboardInterrupt) during the wait | the interrupt evidence kept first, then the status, the stop and the evidence, exit 1 |

What the checks still cannot see:
- F1 reads `main`'s source only, not module-level code, so a later rebinding or a decorator of `main` goes unseen.
- F5 compiles `main` from that same source, so it does not see such a rebinding either.
- F5 does not run the rest of the try body (the 46 other checks, the node steps). F1 covers that structure: the call
  is a plain statement directly in the try, before the only `return 0`, with nothing rebound.
- Neither check runs a real node or the pocold binary's own reporting.

### 8.5 Mutants (temporary copies only; a mutant is caught when the self-test exits non-zero or prints FAIL)

- **e2e_evidence: 59 mutants, 50 caught, 9 equivalent.** The previous rounds' rules (adapted to the new code) and this
  round's proof, readings, port rule, pair scanner and URL scanner were all covered. The first run left 15
  non-equivalent survivors; `eb13c807` added a case for each.
- **e2e_devnet: 37 mutants, 36 caught, 1 equivalent.** The F1 rules of the previous rounds, and 20 mutants of
  `main`'s failure path and the live fragment: FAIL printed as PASS, the guard's exit status dropped or replaced by
  0, `except Exception` in place of `BaseException`, no interrupt evidence, no stop in `finally`, no evidence kept,
  no status snapshot, the error replaced, failed checks listed as passed, `ok` recording or printing a failure as a
  pass, the verdict ignored, a fresh read after the wait, the timeout swallowed, the wait halved.
  - Of the 16 mutants of `main` and its guard, F1 refuses 2 (`return 0` in the failure tail, an `ok` that never
    raises) and F5 catches the other 12 distinct ones. F2-F4 or G catch the 4 mutants of the fragment.
  - Three first-run mutants (`dn.stop` removed, `error = None`, an `ok` that never raises) were caught only because
    they broke an anchor of F1's own mutant list. The first two were run again in anchor-keeping form, and F5 catches
    them. F1's own check refuses the third (`def ok does not end in ...`).
- Controls (no change) pass in both.

Equivalent, with the reason:
1. `':::'` widened to `'::'`: `run[limit + 1:]` then starts with a lone `:`, which no address does (§7).
2. PAIR's `\b` dropped in the reference pattern: the matches are the same (§7). The pattern now only serves the
   self-test's short-text comparison, where its speed is not measured.
3. Rust syntax with a non-empty R: after `<`, `{` or `*`, the right identifier is R alone, which is hex-only, so
   `safe(fr)` is false anyway.
4. (The `>` rule with a non-empty L. The rule itself is gone, §8.8.)
5. The chain-left `i >= 2` dropped: for `i < 2`, `text[i - 2:i]` is empty or one character, never `::`.
6. `rust_path` given the address end, not the reading end: they differ only for a short `:N` hidden with its head.
   That head is never `L::R`, because `L::R:N` with N of at most 4 digits parses whole, so that reading is taken
   first.
7. The pair split also on `_`: the character after a maximal `\w` run is never `_`.
8. The pair's `m is None` dropped: a match ending at the word (the separator right after it) and one through
   ` key`/`-key` exclude each other, since a blank followed by `k` is no separator.
9. The URL scanner's `s < pos` dropped: inside a replaced credential, no run is followed by `://` (the user:password
   part holds no `/`).
10. F1's nested-`try` check dropped: F1's other rules (one reference; the call directly in the top-level try body)
    already leave no other `try` around the call.

Coverage limits: the mutants are hand-written single edits of the code this round and the earlier rounds changed.
The collector's file handling (allowlist, denylist, bounds, symlinks) and the secret, bearer and cookie patterns were
not mutated this round, and neither was `main`'s code before the try.

### 8.6 Errors hit during the work (all fixed before the commit that followed)

- `f6337c24` (the failing tests) held two wrong expectations, corrected in `dc1a1c6b`:
  - it listed `state_store::CACHE_ENTRY` as over-redaction, but `H` is no hex digit, so letters touch `e::CAC` on
    both sides and the path is proven; the example is now `state_store::FEE_CAP`;
  - it required the plaintext lines in the deflated archive's raw bytes, which are compressed; only the stored
    archive must hold them.
- The first draft of F5 left the live call's `tip` bound to the real devnet module, and F5a passed for the wrong
  reason:
  - the self-test repeatedly tried loopback RPC on 127.0.0.1:8540, and every attempt was refused because no node was
    listening;
  - `st` and `tip` are now compiled into the stubbed namespace, and F5a requires the synthetic totalWork values in the
    error;
  - a run with socket connect patched to refuse records no attempt, and neither did the code before this round.
- In F5, the name `live` was rebound by F2-F4's driver, so the first draft found no live call. Also, the stub first
  advanced the changing-reads sequence once per node, not once per poll.
- My first `redact()` benchmark of the old code reloaded the module on every call. The rows of ordinary input were
  measured again with the module loaded once (the table above); the quadratic rows are seconds, and the loading time
  (a few ms) does not change them.
- I once ran `git stash` / `git stash pop` in this worktree to compare a run against the previous state. It restored
  cleanly (the worktree was clean before each commit), but it was not a copy; every other experiment ran on copies.

### 8.7 Counts and timing

| Self-test (5 runs each, interleaved, `nice -n 19`) | main `d4dd6e53`, median | this branch `eb13c807`, median | Cases |
|---|---|---|---|
| `e2e_devnet.py --self-test` | 0.113 s | 3.835 s | 17 → 26 (22 at `6a3e27aa`) |
| `e2e_evidence.py --self-test` | 0.228 s | 1.022 s | 14 → 32 (24 at `6a3e27aa`) |

- e2e_evidence takes longer because of the growth check (100 timed `redact()` calls on texts of at most 32,000
  characters) and the 9,016-text scanner comparison.
- The live `e2e_devnet.py` run was not executed in this round; its 47 checks and their order are unchanged.

### 8.8 Review of the `>` rule (2027-01-02): removed

The owner's rule: what cannot reliably be told apart from part of an address is redacted. The `>` mirror rule of §8.1
fails that test. A `>` right before `::` can close a tag or end an arrow in front of an address: `<td>::beefy`,
`peer=>::beefy`. With a letter on the right it kept those, as it kept `Trait>::call_once`. The rule is removed, and
no other rule took its place. `rust_path` now keeps a reading only when a letter touches the candidate on both sides,
or Rust syntax (`<`, `{`, `*`) follows an empty R after a letter, or a `::` chain runs through a letter's identifier.

Self-test changes: the `>` paths moved from "kept" to "intended over-redaction", with the exact output
(`<T as Trait>[R]ll_once Vec<u8>[R]rom <_>[R]serialize Option::<Address>[R]ult`). `<td>::beefy` joined the arrow
case. `<peerfd00::>` is new: the focused mutant run below showed that adding `>` to the Rust-syntax characters
survived without it. e2e_evidence: 32 of 32 checks pass. e2e_devnet: 26 of 26.

Differential, recounted by redacted position over 71,741 distinct corpus lines. This is the same collection as §8.2,
rebuilt from main's tree at this time. A token is the identifier text around the differing positions.

| Against | The new head redacts, the other keeps | The other redacts, the new head keeps |
|---|---|---|
| `e05a0e93` (with the `>` rule) | 125 lines / 474 positions, 40 tokens: all `>::` paths (`i_struct>::BITS`, `<_>::deserialize`, `Default>::default`, `From<_>>::from`) | **0 / 0** |
| `6a3e27aa` | 259 / 1,160, 139 tokens: the §8.2 over-redaction plus the `>` paths | **0 / 0** |
| main `d4dd6e53` | 66 / 439, 12 tokens: the hex-only names of §7 | 17,163 / 106,137: Rust paths restored |

The token counts here use a wider token window than §8.2, so the two sets of figures do not compare one to one.
Against every reference the new head reveals no position that the reference redacted.

Focused mutants of `rust_path` (temporary copies, the module's own self-test): 14 mutants and a control. After the
`<peerfd00::>` case, 13 are caught and 1 is equivalent (Rust syntax with any R, equivalent 3 in §8.5). The caught
ones include each proof clause dropped or stripped of its letter, either `safe` dropped, non-ASCII letters that
glue, `>` added to the Rust-syntax characters, and the `>` rule restored, with or without its letter. The control
passes.
