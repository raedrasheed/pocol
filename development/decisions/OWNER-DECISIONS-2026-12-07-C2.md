# Owner decisions 2026-12-07 — Stage 4 PR C2 (Android presence integration)

C1 was merged into `main` through PR #136 (verified `main` `77b52c25f207a802df0686ecf55ec9d489f72d99`, all 15
workflows green). Stage 4: 10 of 17 PRs merged (58.8 %), unchanged until C2 is independently reviewed and merged.

## Authorization

The owner approved starting C2 only, on an isolated branch from the verified `main` (`claude/presence-android`), and
after reviewing the C2 implementation plan approved it subject to the decisions A1–A8 below (with their amendments).
Not authorized: C3, any D-series implementation, opening or merging a PR, deploying, publishing an APK, updating
Google Play, restarting production services, production keys, production Presence activation. The Wallet UX request
(Part 2) is a separate PR, not part of C2; UX-02 needs its wallet-engine API design approved before implementation.

## Decisions and requests (verbatim)

> ## Part 1: Continue Stage 4 C2 — Android
>
> The owner approves proceeding with C2 under the following decisions.
>
> ### A1 — Command and response correlation
>
> Approved, with amendments:
>
> - Assign unique request IDs when commands are accepted.
> - Keep request IDs independent of execution order.
> - Use a unique engine-run identifier and monotonic status publication counter.
> - Preserve backward compatibility.
> - Never silently lose a withdrawal result when the bounded response history fills.
> - Reject stale responses from previous engine runs.
>
> ### A2 — Priority withdrawal
>
> Approved, with mandatory safeguards:
>
> - Withdrawal must take priority even when the command queue is full.
> - Cancel or invalidate all earlier pending consent-enable commands.
> - A previously queued On command must never execute after a newer Off command and restore sharing.
> - Only a newer, explicit affirmative consent may enable sharing again.
> - Do not cancel unrelated financial transactions or wallet commands.
> - Preserve structured withdrawal outcomes and immediate downloader cancellation.
>
> ### A3 — Service-owned status mechanism
>
> Approved.
>
> Use FileObserver and the existing NodeService to avoid continuous polling.
>
> - No recurring presence polling while mining or consent is off.
> - Check existing markers at service startup.
> - Handle missed file events and stale markers safely.
> - Require fresh engine status before every download.
> - Distinguish marker removal after successful configuration adoption from removal caused by gate closure.
> - Preserve the requirement to fetch every authorized URL in an authorized pass.
> - Keep all network and filesystem work off the UI thread.
>
> ### A4 — Battery and data restrictions
>
> Approved.
>
> Respect Battery Saver, Data Saver, network availability and Doze.
>
> Do not add Wake Locks, exact alarms, battery exemptions or unnecessary permissions.
>
> If checking network restrictions requires an additional permission, identify it and obtain approval before introducing it.
>
> ### A5 — TLS
>
> Approved.
>
> Use the Android platform TLS stack, permitting TLS 1.2 and 1.3 only.
>
> Preserve standard certificate and hostname validation.
>
> No redirects, cookies, identifiers, insecure trust managers or production certificate-validation exceptions.
>
> ### A6 — Private file publication
>
> Approved subject to verification of safe publication.
>
> Use app-private storage, restrictive permissions, exclusive creation, no-follow protection, atomic publication without overwrite and directory synchronization.
>
> Ensure the directory cannot be replaced unnoticed during publication.
>
> If the proposed path-based checks cannot satisfy the approved file-safety requirements, propose a narrow native helper before implementation.
>
> ### A7 — Emulator testing
>
> Approved.
>
> Add Android emulator tests to CI using a test-only x86_64 build.
>
> - Production APK remains arm64-only.
> - Test certificates and test anchors must never enter production packages.
> - Test consent, lifecycle, TLS, cancellation, file permissions, RTL and downloader scheduling.
> - Produce English and Arabic screenshots.
> - Preserve G1 and G2 physical-device testing before production release.
>
> ### A8 — RTL
>
> Approved.
>
> Enable RTL support while preserving the existing layout of unrelated screens.
>
> New Presence interfaces must support English and Arabic.
>
> ### C2 general requirements
>
> Preserve all B6 and C1 decisions.
>
> Complete implementation, targeted tests, regression gates and independent security review.
>
> Update VA-SPEC §8.24 and the owner decision record.
>
> Push the isolated C2 branch and report the final commit hash.
>
> Do not open or merge the PR without explicit approval.
>
> ## Part 2: Wallet UX improvements
>
> The owner has requested three additional usability improvements.
>
> Implement these in a separate Wallet UX PR, without mixing financial wallet changes into the C2 Presence PR.
>
> ### UX-01 — Thousands separators
>
> Display PCOL amounts with thousands separators.
>
> Example:
>
> 12500.6987765896 → 12,500.6987765896
>
> Requirements:
>
> - Preserve all decimal digits, up to 18 decimal places.
> - No floating-point arithmetic, rounding or truncation.
> - Apply consistently to balances, transactions, mining rewards and bond amounts.
> - Preserve canonical engine values and blockchain data.
> - Handle copying and pasting formatted amounts safely.
> - Maintain readability on small screens and with very large balances.
>
> Apply to Android and Windows.
>
> ### UX-02 — MAX button
>
> Add an optional MAX button beside the Amount in PCOL field in the Send PCOL dialog.
>
> The maximum transferable amount must be calculated by the wallet engine using the current spendable balance, pending transactions and maximum transaction fee.
>
> MAX = Spendable balance − Maximum transaction fee
>
> Requirements:
>
> - Exact integer arithmetic in wei.
> - No locked or otherwise unavailable funds.
> - No reliance on stale displayed balances.
> - Revalidate balance and fees during transaction review.
> - Allow editing after pressing MAX.
> - Never automatically sign or broadcast a transaction.
> - Preserve explicit transaction confirmation.
>
> Present the required wallet-engine API design for approval before implementation.
>
> Apply consistently to Android and Windows.
>
> ### UX-03 — Bottom navigation alignment
>
> Center every Android bottom-navigation icon and label horizontally and vertically.
>
> - Equal item dimensions.
> - Consistent spacing.
> - Support Wallet-only and Wallet-and-Miner roles.
> - Preserve accessibility and selected-state styling.
> - Verify narrow screens and larger system font sizes.
>
> ### UX verification
>
> Provide targeted tests and before-and-after screenshots.
>
> Preserve PoCol's existing visual identity.
>
> ## Part 3: Execution boundaries
>
> Continue C2 without waiting for the separate UX implementation.
>
> Prepare the UX plan independently and identify any shared-engine changes or branch conflicts.
>
> Do not modify consensus, genesis, network identity, mining rewards, existing balances or private keys.
>
> Do not deploy, publish an APK, update Google Play, restart production services, generate production keys or activate production Presence.
>
> Do not start C3.
>
> No PR opening or merging without explicit owner approval.
>
> Stage 4 remains at 10 of 17 merged (58.8%) until C2 is independently reviewed and merged. The separate Wallet UX PR does not change the Stage 4 denominator.

## How C2 implements them

See VA-SPEC §8.24 (items 1–10). In short:

- **A1/A2** — `prototypes/pocold/src/mobile.rs`: request ids at acceptance, a per-process `run`, `statusSeq`,
  `responses` / `presenceResponses` / `lastWithdrawal` with `accepted` and `queued`; a withdrawal goes first even
  with the queue full, cancels every earlier queued consent (answered `superseded`), and touches nothing else. The
  app matches answers by id and run only (`Replies.java`).
- **A3** — `FileObserver` on the engine home, a start-delayed check for a marker left from before, a 250 ms status
  watchdog only while a pass runs, freshness from the advancing `statusSeq`, adoption told from closure by a fresh
  status when the marker goes.
- **A4** — Battery Saver, Doze and Data Saver hold and cancel passes (no permission). Network availability and
  metering need `ACCESS_NETWORK_STATE`: **not added; for the owner's decision.**
- **A5** — `HttpsURLConnection`, platform trust and hostname verification, TLS 1.2/1.3 only on every socket, the C1
  request contract.
- **A6** — pinned private directory (`/proc/self/fd`), exclusive no-follow 0600 temporary file, synced, path re-check,
  publication that must never replace a name, directory sync. **Not met on Android:** AOSP SELinux forbids hard links
  to all untrusted apps (`neverallow all_untrusted_apps file_type:file link;`), so the `link(2)` publication fails
  closed (nothing published). As A6 requires, a narrow native helper is proposed and not implemented:
  `renameat2(RENAME_NOREPLACE)` on the pinned directory fd through the JNI bridge (API 30+ in bionic; on API 26-29
  the seccomp filter may refuse it, leaving only an lstat-then-rename under the process lock).
- **A7** — `.github/workflows/android-emulator.yml`: test-only x86_64 debug build (`-Ppocol.emulatorTest`, refused for
  any release task), a test CA generated per run and trusted for `localhost` only in the debug build, EN/AR
  screenshots at phone and wide sizes. The release APK stays arm64-v8a with no test anchor. G1/G2 physical-device
  testing remains required.
- **A8** — `supportsRtl` declared; existing screens and dialogs pinned left to right; the presence card and dialogs
  follow the chosen language (EN/AR).

## Open items for the owner

1. `ACCESS_NETWORK_STATE` (a normal, install-time permission) for network-availability and metered-network checks (A4).
2. The A6 native helper (required: publication into `incoming/` does not work on Android without it), and how to
   treat API 26-29 (see above).
3. The Wallet UX plan and the UX-02 wallet-engine API design (separate PR; presented for approval, not implemented).
4. Unchanged open follow-ups: Dependabot (one high, two low, pending independent verification), B6's intermittent
   equal-work convergence failure, the isolated-mining / network-partition investigation, C1's intermittent Observer
   sustained-load test failure.
