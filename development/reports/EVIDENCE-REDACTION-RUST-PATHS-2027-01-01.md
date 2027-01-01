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

After `ipaddress` accepts a run, the new `rust_path(address, before, after)` decides whether the run is a piece of a path instead. The run is kept only if all of these hold:

1. An identifier continues past the run: the character before it or after it is a word character. A token that is an address on its own, with non-word characters on both sides, stays redacted. So `abc::def`, `cafe::Face`, `(fe80::)` and `=abc::def;` are still redacted (ambiguous, so privacy wins).
2. It has the shape `L::R`, with no other `:` and no `.` or `%`. So `::ffff:192.0.2.1`, `64:ff9b::192.0.2.33`, `fe80::abcd%eth0` and `id_2001:db8::8` stay redacted even next to a word character.
3. R is empty or starts with a letter, as an identifier after `::` does. L must also be empty or start with a letter, unless it continues an identifier on its left. So `id_fe80::1`, `2001::beef_x` and `2001::Thing` stay redacted.

The rule does **not** exempt every token that contains `::`. The loopback and unspecified exemptions are unchanged, and so are the IPv4 matcher and the secret, key-file, pair, bearer, cookie and URL redaction. The allowlist, the denylist, symlink handling and the size bounds are also unchanged.

Privacy check: a differential run compared the old and new collectors on 200,000 random addresses. The addresses included compressed, mapped and `x::y` forms, with or without a port or trailing punctuation, and with random non-word characters on both sides. The outputs were identical. They differ only when a word character touches the address and the shape is an identifier pair (rules 1-3).

## 3. Tests

The self-test cases were committed first, and three checks failed on the old code. They compare whole lines exactly:

- Rust paths kept verbatim: `pocold::wallet::register`, `core::result::Result`, `std::io::Error`, `latency::`, `Key::devnet`, `Vec::<u8>`, `std::{io, fmt}`, and hex-letter names inside identifiers (`Abc::define`, `dead::beef_t`, `my_dead::beef`, `cafe::Facet`, `x_cafe::Face`, `link_fe80::scope`, `fe80::Thing`).
- A path and an address on one line: the address is redacted and the path is kept.
- IPv6 forms: compressed, bracketed with a port (`[2001:db8::1]:30303`), trailing punctuation (`2001:db8::1,`, `(2001:db8::1)`) and embedded IPv4. Word-adjacent addresses that are not identifier pairs are redacted too.
- IPv4 with ports is redacted. Loopback and the unspecified address (`127.0.0.1:8540`, `[::1]:8545`, `::1`, `::`, `0.0.0.0`) are kept.
- An ambiguous token that is an address on its own is redacted.
- A copied log, run through `collect`, keeps its paths and redacts the address beside them.

Each clause of `rust_path` was mutated in turn, and every mutant fails at least one of these checks.

## 5. A second, older gap: an address right after a colon-terminated label (fixed)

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
  redacted, no other difference, no address left in the clear.
- Earlier evidence (`evidence-2026-12-09-frozen-split`, `evidence-2026-12-18-frozen-split-main`) holds no such
  labelled address: its logs print peers as `127.0.0.1:port` and `[::1]:port` only.

## 6. Check F in `e2e_devnet.py --self-test` (same branch)

- The live work re-check after mining resumes moved verbatim into `check_resumed_work(ok, tips, work_of, clock, sleep)`,
  which `main()` calls at the same place. The 47 live checks keep their names, conditions and order; the 60 s
  `RESUMED_WORK_WAIT` and the three-node totalWork diagnostic are unchanged.
- Self-test: 17 → 20 cases.

  | Before | After |
  |---|---|
  | 10 frozen and convergence cases, work A–E, work G | unchanged |
  | work F (structural: one unguarded call in `main`) | **F1**, stricter: the call is a plain statement directly in the body of main's top-level `try`, before `return 0`; no other `try` around it may catch AssertionError, Exception, BaseException or everything; no local redefinition; no inline wait text in `main` |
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

## 7. Runtime (same host, same binary, runs interleaved with the base)

| Tree | Runs | Mainnet-style `e2e_devnet.py` total, median (range) | Sum of its bounded waits, median | 47 checks |
|---|---|---|---|---|
| main `d4dd6e53` | 3 | 312 s (290–324) | 174 s | 3/3 PASS |
| this branch `f507ea2e` | 2 | 307 s (299–315) | 172 s | 2/2 PASS |

- Every run performed the same 86 bounded waits; their sum varies with block timing (a wait ends when the condition
  holds). No timeout was shortened and no step removed.
- The self-tests (5 runs each, median): `e2e_devnet.py --self-test` 0.163 s → 0.175 s (17 → 20 cases);
  `e2e_evidence.py --self-test` 0.226 s → 0.299 s (14 → 21 cases).
- The node binary is unchanged by this branch (no Rust source changes), so it adds no build time.
