# Owner decisions 2026-12-08 — Wallet UX improvements (UX-01, UX-02, UX-03)

C2 was merged into `main` through PR #137 (verified `main` `adc74c606df72f874e4224bd508068ddb5429e8f`). Stage 4: 11 of
17 PRs merged (64.7 %). This separate Wallet UX pull request does not change the Stage 4 denominator.

## Authorization

The owner authorized implementing the three previously approved Wallet UX improvements on a separate branch from the
verified `main` (`claude/wallet-ux-improvements`), under the approved design (the `max_send` API included). Not
authorized: C3; opening or merging a pull request without explicit approval; deploying, publishing an APK, updating
Google Play, creating a release, restarting production services, production keys or Presence activation.

## Requirements (summary of the owner's message)

Historical requirements of 2026-12-08, kept as they were given. For PR #144 the owner decisions of 2027-01 (below,
"Owner decisions on PR #144") replace the input and MAX-fill parts of UX-01 and UX-02 (marked here) and isolate the
revalidation test hook; everything else stands.

- **UX-01**: thousands separators for every displayed PCOL amount on Android and Windows (balance, transactions,
  rewards, bonds, fees, maximum totals, reviews, other amounts); every decimal digit kept up to 18; no floating point,
  rounding, truncation or scientific notation; canonical engine values, blockchain data and stored balances unchanged;
  only amounts (never addresses, hashes or identifiers); correctly grouped pasted amounts accepted and normalised,
  malformed grouping and ambiguous input refused (input part superseded by decision 5.1: the field now takes digits and
  '.' only, a grouped amount is refused with a correction); readable on narrow screens; the visual identity kept.
- **UX-02**: a MAX button beside "Amount in PCOL" on both apps; the local command `{"method":"max_send","to":"0x…"}`
  returning type, amount, amountWei, maximumFee, balance, basisHeight as exact decimal strings; maximum = spendable
  balance − maximum total fee in exact U256 wei; the existing fee rule, 21,000-gas policy for ordinary transfers only, and
  recipient validation reused. Financial safety: the latest engine balance; pending outgoing transactions conservatively;
  no locked bonds or unavailable funds; no unconfirmed incoming funds; connectivity and synchronization requirements kept;
  insufficient funds, zero and overflow handled; invalid and unsupported recipients refused; never the UI's balance;
  no quote created, replaced or invalidated; nothing signed, submitted or broadcast; no fee, consensus or execution
  change. UX: editable after MAX; the reserved fee explained; MAX disabled without the engine or with an invalid
  destination; a clear insufficient-funds message; Review and explicit confirmation kept and revalidated with the latest
  state; never a silent change of the amount. Async: on Android the C2 request ids and engine run; on Windows the answer
  tied to the right request and window; a delayed answer never overwrites an edited amount, a changed recipient, a newer
  MAX, a newly opened dialog, another account or another engine session; closing the dialog invalidates its requests.
- **UX-03**: Android bottom navigation items of equal width with icon and label centred horizontally and the pair
  centred vertically, consistent height and spacing, no clipping, selected styling and accessibility unchanged, in both
  roles, on narrow and wide screens and at larger font sizes; no redesign.
- Regression: C1 and C2 presence, request correlation, priority withdrawal, privacy, mining, registration, top-up,
  reactivation, key backup and restore, history, network import and upgrade, synchronization, balances and rewards
  preserved; no new dependencies, background services, network requests, timers, wake locks or permissions; minSdk 26,
  targetSdk 35, the application identity and the arm64 production build kept; no consensus-pinned change.
- Verification: before-and-after screenshots on the Android emulator (API 26 and 35) and the real Windows WPF workflow;
  no host-only substitute for platform UI; the Android 8 wide rendering fallback kept and labelled.

## How it is implemented

VA-SPEC §9 is the specification. In short:

- **Engine** (`prototypes/pocold/src/wallet.rs`, `wallet/register.rs`, `node.rs`; none consensus-pinned): `MaxSend`,
  the shared `transfer_recipient` rule, `max_transfer` (exact wei; "Not enough PCOL to send …" when nothing is left;
  "Fee overflow"), `Wallet::max_send` (read only) on the conservative basis `min(pending-state balance,
  Node::spendable)` — the head-state balance less this account's pooled and parked transactions at gas limit × maximum
  fee + value, which is what the pool's overdraft rule admits. `wallet::grouped` for the engine's human texts.
- **Review revalidation (a finding while testing)**: `quote_send` checked only the pending-state balance, which counts
  unconfirmed incoming funds, so a stale MAX passed Review and only the pool's overdraft rule refused it after signing.
  `Wallet::quote` now checks the same conservative basis, so such an amount is refused at Review with the existing
  "Insufficient available balance for the amount and maximum fee". This matches the pool's admission rule; it changes no
  fee, consensus or execution rule.
- **Android**: `WalletText.grouped`/`typedAmount`/`fullAddress` and the MAX texts; `SendMax` (which MAX answer may fill
  the dialog); `MainActivity.send()` with MAX beside the amount, `maxAnswer`, the "max" request kind through `Replies`;
  grouped amounts at every display site; the centred bottom navigation.
- **Windows**: `Wallet.Group`/`Typed`/`FullAddress` and the same texts; `SendWindow` (MAX beside the amount),
  `MaxAnswer`, the in-flight MAX routing in `Response`, output of a replaced engine process dropped, `ReviewWindow`
  (the review built apart from its modal loop, so it can be tested); grouped amounts at every display site; the balance
  in a down-only Viewbox.

## Tests and evidence

Local: engine lib 343, `tests/v3_execution` 43 (two new MAX tests), `rejoin`, `v3_earnin`, `v3_reward_gateway`,
`consensus_guard`; `test_android_jni.py` (19, new `amounts` and `send-max` cases), `test_android_presence.py`,
`test_windows_presence_text.py`, `test_launch_decisions.py`, `test_release_package.py`, `test_register.py`; Android
release (arm64, unsigned) and emulator (x86_64) Gradle builds; the Windows sources compiled as C# 5 against .NET
Framework 4.8 reference assemblies. In CI only (no KVM or Windows here): the emulator `walletUx` test on API 26 and 35
(phone and wide), the WPF `WalletUxTests`, and the screenshots: after (`nav-*`, `wallet-balance`, `activity-amounts`,
`send-open`, `send-max`, `review-transfer`; Windows `wallet-ux-*` and `after-*`) and before, from the pull request's
base build (`before-*`, evidence only; a failure there never fails a job).

## Focused independent review

Four reviewers (engine financial safety, Android, Windows, CI and evidence), each finding checked by two skeptics.
Confirmed and corrected:
1. (2/2) After a new head the node revalidates its pool in slices; meanwhile this account's own unmined transaction can
   be in neither the pool nor the pending state, so MAX (and Review) could offer an amount that ignores it. MAX and
   Review now refuse with a retryable message while `Node::pool_pending()`; tested on a v3 node.
2. (2/2) Android `SendMax`: a MAX command the service never accepted (it went away) would shift every later mapping, and
   ids can repeat after an engine run change. It now resets on disconnect and forgets ids when the run changes; answers
   given up on a run change are delivered before a new acceptance is mapped. Host cases added.
3. (2/2) Android: MAX stayed disabled after the service reconnected until a field changed; now refreshed on connect.
4. (2/2, blocking) Windows WPF test: setting the recipient to the same text raises no TextChanged, so the "no engine"
   check would have failed falsely; it now uses the refresh hook the app itself uses.
5. (2/2) Windows: MAX stayed disabled when the engine started with the Send window open; now refreshed on start.
6. (1/2) The baseline (before screenshots) step could leave the emulator with a larger font scale or a running app;
   it now force-stops the app, removes its screenshots and restores the font scale, with its own small time bounds.
Refuted but taken because they are cheap and make things safer or clearer (the locale part superseded by decision 5.1,
which accepts no comma in any language): in a locale or culture that writes decimals
with a comma, no comma is accepted in the amount (the review found "1,500" could be meant as 1.5 there; the skeptics
noted the old field never accepted a comma, which is exactly why the new unfiltered field must refuse it there); the
emulator checks that a label or the balance is whole (its last character on the one line); Windows shows why Review did
not send (no engine, a pending request) in the Send window. Refuted and left: a stale MAX answer clearing the
one-request guard while a quote is outstanding (the answer still never fills anything and the engine keeps one quote);
the baseline step's share of the run step's time (now bounded to about 11 minutes, within the 50-minute step).

## Owner decisions on PR #138 (2026-12-08, at `08cb5e06`)

- **The conservative balance basis for MAX and quote_send is approved.** The owner asked to confirm that it, and the
  pool-revalidation wait, preserve the other `Wallet::quote` callers: mining registration (earn-in and by replacement)
  and bond top-up. Confirmed:
  - In code: the wallet's Confirm submits through `Node::submit_tx`, which admits it as a new submission (`fresh`), so
    the pool's overdraft rule already requires gas limit × maximum fee + value ≤ the head-state balance less this
    account's pooled and parked transactions. Review now applies that same rule before signing (and the pending-state
    balance as before), so it refuses only quotes the pool would have refused at Confirm. The revalidation wait is
    momentary: `submit_tx` itself settles the backlog first, and the quote works once it is settled.
  - In a test on a v3 node (`registration_and_top_up_keep_working_on_the_conservative_review_basis`): registration with
    a bond and a top-up are quoted, confirmed and included with this account's own transfer pending; a top-up of exactly
    the balance less the maximum fee is quoted and one wei more is refused; an amount covered only by an unconfirmed
    incoming transfer is refused at Review and the same signed top-up is refused by the pool (`POOL_OVERDRAFT`); during
    revalidation both ask to try again and then work. The existing registration, top-up, rejoin and earn-in tests pass.
  - No consensus, fee policy or transaction execution change.
- **C1 Windows retry-schedule test timing (resolved).** `PresenceDownloaderTests.ScheduleBoundsRetriesAcrossRestarts`
  advanced its simulated clock 13 h between passes, short of the longest approved wait (12 h + up to 10 % jitter =
  13.2 h), so it failed about one run in six (it did on PR #138's Windows run). Test-only correction: 14 h, as the
  Android port steps. Backoff bounds, assertions, security checks and the production downloader are unchanged.
  The correction reached main separately, in PR #142 (commit `cf504093`). This refreshed branch starts from that main
  and leaves `PresenceDownloaderTests.cs` as main has it, so it does not make this change itself.
- **API 26 emulator network control (resolved, test harness only).** The energy test's no-network check failed on API 26
  because Wi-Fi never turned off, not because of DeviceEnergy.
  - First cause: without the emulator's Wi-Fi feature, the image's default network is an Ethernet one that nothing can
    turn off. CI now starts API levels below 30 with `-feature Wifi`.
  - Second cause, with Wi-Fi present: on Android 8.0 the shell (uid 2000) does not hold `CHANGE_WIFI_STATE`. The image's
    Shell package declares 86 permissions without it, and `WifiServiceImpl.setWifiEnabled` enforces it first, so
    `svc wifi disable` is refused and validated Wi-Fi stays connected.
  - Correction: below API 29 the test switches Wi-Fi through `WifiManager.setWifiEnabled` in its own process. The
    emulator test build (`src/emulatorTest`, never a release) declares `CHANGE_WIFI_STATE` and `ACCESS_WIFI_STATE`.
    From API 29 the shell's `svc wifi` is used, as before.
  - The test now checks that Wi-Fi actually reached the disabled state, a failure of the harness reported as such,
    before it judges DeviceEnergy. The no-network assertion, its 20 s bound and DeviceEnergy are unchanged.
  - Verified in CI at `ff48347e`: API 26 passed, including the actual disconnection and every Wallet UX test.
- **API 35 emulator Battery Saver step (test harness only).** On API 35 `Battery Saver not seen: null`: the test asked
  for Battery Saver (`cmd power set-mode 1`) right after `dumpsys battery unplug`, which reaches the power manager
  asynchronously; while the device still counts as powered, Battery Saver stays off.
  - The test now records the plug state, unplugs, and waits until the sticky battery broadcast, `BatteryManager` and
    the power manager's own state (`dumpsys power`: `mIsPowered=false`) all report battery power. A harness failure
    is reported as such.
  - Only then does it ask for Battery Saver, with the command's answer and the full battery and power state in the
    evidence and in the failure message.
  - `dumpsys battery reset` restores the emulator's battery, and the restored state is logged.
  - The Battery Saver assertion, its 5 s bound and DeviceEnergy are unchanged.

## Owner decisions on PR #144 (2027-01)

PR #144 (`claude/wallet-138-refresh`) is #138's wallet UX reapplied on main `d4dd6e53` with the review follow-ups, and
is to become the proposed functional replacement of #138 (which stays as it is). Two decisions for it, apart from the
historical requirements above:

### 5.1 One number format, identical on Android and Windows

| place | rule |
|---|---|
| digits | `0123456789` in every language (no locale digits) |
| input field and MAX | digits without thousands separators and `.` as the decimal point when needed: `1234567.5` |
| balance, activity/history, review, confirmation | `,` thousands separator and `.` decimal point: `1,234,567.5 PCOL` |
| precision | up to 18 decimals, no silent rounding, no floating point for money |
| review screen | amount, maximum fee and total by the same rule, plus a short explanation, in the UI language, of `,` and `.` |

The MAX value placed in the field must pass Review as it is in every language; no decimal comma is inferred from the
device language (this replaces the comma-decimal locale logic of the 2027-01 review); an ambiguous value such as
`1,500` is never silently converted (typing and pasting follow the ungrouped rule, with a clear correction in the UI
languages); the displayed text is kept apart from the exact value the engine receives, with wei equality proven from
the max_send answer to the confirmed amount; MAX stays read only, and Review plus explicit confirmation stay before any
signing.

How it is implemented (VA-SPEC §9 items 2, 5 and 7):
- One rule per app, the same vectors and texts: `WalletText.typedAmount`/`amountProblem`/`typingProblem`/`wei`/
  `fieldAmount`/`amountMessage`/`inputRule`/`formatNote`/`maxInconsistent` and the Windows `Wallet.Typed`/
  `AmountProblem`/`TypingProblem`/`Wei`/`FieldAmount`/`AmountMessage`/`InputRule`/`FormatNote`/`MaxInconsistent`
  (English and Arabic, the languages the apps have; the host test checks that every Android text is in Wallet.cs).
  Removed: `WalletText.commaDecimal`/`maxField`/`AMOUNT_FORMAT`/`AMOUNT_FORMAT_PLAIN` and `Wallet.CommaDecimal`/
  `MaxField`/`AmountFormat`/`AmountFormatPlain`, and the grouped input form. Neither app reads the locale or culture
  for an amount; WPF windows render European digits (`NumberSubstitution`).
- The Send dialog states the rule under the field and shows the correction while typing, after a paste and at Review
  (which then sends nothing); the field reads left to right in every layout direction. MAX fills the engine's canonical
  `amount` only when its wei is the answer's `amountWei`. The review (transfer, registration, top-up, rejoin) adds the
  explanation of `,` and `.` in the UI language.
- The stale-answer protection is unchanged (SendMax on Android, the in-flight MAX on Windows); a language change
  between a MAX press and its answer changes nothing in what is filled or sent.
- The engine is unchanged by 5.1; `max_send` stays read only (no quote, signature or pool entry).

Why earlier tests changed: the tests that expected MAX to fill `1,234,566.123456789012345678` (Android `walletUx`,
Windows `WalletUxTests`) and Review to send a grouped `1,000.5` as `1000.5` (both, and the host 'amounts' round trip of
the grouped form) now expect the canonical digits in the field and a comma refused with the correction, as 5.1
requires; the 2027-01 review's de-DE round trip and `maxField` source pin were replaced by the four-language checks
and a pin that MainActivity reads no locale.

Examples (both apps, every language; the engine's canonical `amount` and its `amountWei`):

| input or MAX answer | field | Review sends | review shows | wei |
|---|---|---|---|---|
| MAX `1234566.123456789012345678` | `1234566.123456789012345678` | same | `1,234,566.123456789012345678 PCOL` | 1234566123456789012345678 |
| typed `1234567.5` | as typed | `1234567.5` | `1,234,567.5 PCOL` | 1234567500000000000000000 |
| MAX `0.000000000000000001` | as is | same | `0.000000000000000001 PCOL` | 1 |
| pasted `1,500` or `1,000.5` | as pasted | nothing (comma correction) | — | — |
| typed `١٢٣` / `1٫5` / `1 000` | as typed | nothing (digits / format) | — | — |
| `0.0000000000000000001` / `0` | as typed | nothing (18 decimals / zero) | — | — |

### 5.2 The revalidation test hook is not in the library

`Node::requeue_unsettled` (a `pub #[doc(hidden)]` test hook) was compiled into every build of the library. It is now
a private method under `#[cfg(test)]` in `prototypes/pocold/src/node.rs`, used only by the library's own unit test
`node::wallet_revalidation_tests` (MAX and Review wait while a requeued transaction is unsettled; the hook keeps
POOL_MAX_BYTES, one byte over refused, exactly at it queued). The integration tests (`tests/v3_execution.rs`) no
longer use it: they reach the same waits through public behaviour, a new head while the pool holds more than one
revalidation slice (`Limits::pool_slice` zero for that head, restored after), which is what a running node sees between
its background steps. No production API, RPC path or cargo feature was added (`pocold/Cargo.toml` is consensus-pinned
and unchanged). Proof: a `compile_fail` example on `Node::pool_pending` (`cargo test --doc pool_pending`, in the
consensus rules workflow) and a scratch crate with a path dependency that calls the hook: it built before (dev and
release) and fails after with `error[E0599]: no method named requeue_unsettled found for mutable reference &mut Node`
in both. `Node::spendable` and the pool's limits and rules are unchanged. (`Node::requeue_for_revalidation`, a
doc-hidden test helper that settles at once, comes from main and is left as main has it.)

### #138's functions on PR #144

Every change of #138 (`adc74c60..ef64048f`) is on this branch (the reapplied patch matches #138's per file), except
`PresenceDownloaderTests.cs`, whose 13 h to 14 h step main already has from PR #142 (the file stays as main has it).

| #138 function | on #144 |
|---|---|
| UX-01 grouped display (balance, activity, mining card, reviews, engine texts) | covered, unchanged |
| UX-01 input: strict grouped form accepted and normalised | changed (5.1): digits and `.` only, a comma refused with a correction |
| UX-01 ASCII-only trimming, identical on both apps | covered |
| UX-02 `max_send` engine API, conservative basis, exact wei, read only | covered, unchanged (more tests) |
| UX-02 Review revalidation on the conservative basis; pool-revalidation wait | covered, unchanged |
| UX-02 MAX button, note, enablement, errors | covered |
| UX-02 MAX fill grouped (later: canonical in comma-decimal locales) | changed (5.1): the canonical amount in every language, checked against amountWei |
| UX-02 stale-answer protection (Android SendMax, Windows in-flight MAX) | covered, unchanged |
| UX-02 review: grouped amounts, explicit Confirm & sign | covered; the review adds the `,`/`.` explanation (5.1) |
| UX-03 centred bottom navigation | covered, unchanged |
| test hook `Node::requeue_unsettled` (pub, doc-hidden) | changed (5.2): test-only, public behaviour covered by the integration tests |
| emulator, WPF and screenshot CI; API 26 Wi-Fi and API 35 Battery Saver harness fixes | covered; screenshots extended (5.1) |

CI only (no KVM or Windows here): the Android emulator job (API 26 and 35: `walletUx` with `numberFormat`, phone and
wide, font scales 1.3 and 2.0), the Windows WPF job (`WalletUxTests` with `NumberFormat`), and their screenshots
(VA-SPEC §9 item 7). Locally, each seen failing first where the requirement changed: engine `--lib` 344, `--test
v3_execution` 45, `--doc pool_pending` 2; `test_android_jni.py` 20, `test_android_presence.py` 15,
`test_windows_presence_text.py` 3; `WalletUxTests.Amounts` under Mono from the real sources; the Windows sources, WPF
tests and screenshot program compiled as C# 5 against .NET Framework 4.8; the app and emulator tests compiled against
android.jar.

## Open items for the owner

1. Approval to open the Wallet UX pull request; then the emulator (API 26 and 35), Windows WPF and all applicable CI;
   then approval to merge. After the merge, the Stage 4 plan resumes.
2. Separate investigations, unchanged by this work: Observer sustained-load performance, the intermittent discovery
   test, B6's equal-work convergence, isolated mining and network partitioning, the Dependabot alerts, the D5
   disclosure review, and G1/G2 production-readiness testing. (The C1 Windows retry-schedule test timing is resolved
   above.)
