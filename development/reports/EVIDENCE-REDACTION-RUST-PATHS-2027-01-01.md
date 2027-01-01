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

After `ipaddress` accepts a run, the new `rust_path(address, before, after)` decides whether the run is a piece of a path instead. The run is kept only if all of these hold (this first rule is superseded by the stricter one in §7, after an independent review found it kept some real addresses in the clear):

1. An identifier continues past the run: the character before it or after it is a word character. A token that is an address on its own, with non-word characters on both sides, stays redacted. So `abc::def`, `cafe::Face`, `(fe80::)` and `=abc::def;` are still redacted (ambiguous, so privacy wins).
2. It has the shape `L::R`, with no other `:` and no `.` or `%`. So `::ffff:192.0.2.1`, `64:ff9b::192.0.2.33`, `fe80::abcd%eth0` and `id_2001:db8::8` stay redacted even next to a word character.
3. R is empty or starts with a letter, as an identifier after `::` does. L must also be empty or start with a letter, unless it continues an identifier on its left. So `id_fe80::1`, `2001::beef_x` and `2001::Thing` stay redacted.

The rule does **not** exempt every token that contains `::`. The loopback and unspecified exemptions are unchanged, and so are the IPv4 matcher and the secret, key-file, pair, bearer, cookie and URL redaction. The allowlist, the denylist, symlink handling and the size bounds are also unchanged.

Privacy check: a differential run compared the old and new collectors on 200,000 random addresses. The addresses included compressed, mapped and `x::y` forms, with or without a port or trailing punctuation, and with random non-word characters on both sides. The outputs were identical. They differ only when a word character touches the address and the shape is an identifier pair (rules 1-3). That is exactly where this rule was too lenient: an address glued to `_` or a letter (`id_fe80::beef`, `fd00::beefx`) was kept although main redacted it, and the differential, with non-word neighbours only, could not see it (§7).

## 3. Tests

The self-test cases were committed first, and three checks failed on the old code. They compare whole lines exactly:

- Rust paths kept verbatim: `pocold::wallet::register`, `core::result::Result`, `std::io::Error`, `latency::`, `Key::devnet`, `Vec::<u8>`, `std::{io, fmt}`, and hex-letter names inside identifiers (`Abc::define`, `dead::beef_t`, `my_dead::beef`, `cafe::Facet`, `x_cafe::Face`, `link_fe80::scope`, `fe80::Thing`).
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

**The Rust-path rule now** (`rust_path(address, text, start, end)`): a candidate `L::R` (no other `:`, no `.` or `%`,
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
  In the corpus below, every one of the 3,044 distinct tokens the rule keeps is a Rust path.
- A run with leading dots, a short hex label and 8 or 9 `:` groups (`...a:2001:db8:0:1:2:3:4:5`) is now read as a
  whole address with a `:port`, so its last group stays visible, as it does without the dots on main and on
  `ff8f1feb`. At most one 16-bit group; the previous head redacted all of it. Not in the corpus.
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
  hex blob cannot hold them.
- Corrections to earlier statements: the commit message of `3e4a9a68` counted "22" mutants and `c332942f` "15 of 15
  plus 2 equivalent"; `ec17fe80` listed `addr:fe80::beefx` among the addresses main redacted, which main does not. The
  figures above are the right ones.

| Self-test (5 runs each, interleaved, same host) | main `d4dd6e53`, median | this branch `1e5c3ad3`, median | Cases |
|---|---|---|---|
| `e2e_devnet.py --self-test` | 0.120 s | 3.375 s | 17 → 22 |
| `e2e_evidence.py --self-test` | 0.254 s | 0.253 s | 14 → 24 |

The `e2e_devnet` self-test is slower because each of the 34 F1 mutants re-parses `main`. The raw runs are in the
delivered `selftest-times-after-review.json`. The live `e2e_devnet.py` run is unchanged by these commits.
