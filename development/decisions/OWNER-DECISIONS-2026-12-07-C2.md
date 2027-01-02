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
  metering needed `ACCESS_NETWORK_STATE`, then not added (approved and implemented below).
- **A5** — `HttpsURLConnection`, platform trust and hostname verification, TLS 1.2/1.3 only on every socket, the C1
  request contract.
- **A6** — pinned private directory (`/proc/self/fd`), exclusive no-follow 0600 temporary file, synced, path re-check,
  publication that must never replace a name, directory sync. **At `fd438de4`, not met on Android** (resolved below): AOSP SELinux forbids hard links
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


## Decisions of 2026-12-07 (second message, after `fd438de4`)

> ## Decision A6 — Android file publication
>
> A narrow native helper through the existing JNI bridge is approved.
>
> Mandatory conditions:
>
> - Preserve Android API 26 and later compatibility.
> - Do not require root, elevated permissions, SELinux modifications or seccomp exemptions.
> - Remove the dependency on hard-link publication for Android.
> - Do not blindly probe a syscall that may terminate the node process under seccomp.
> - Use descriptor-relative operations and verified private directory ownership and permissions.
> - Preserve exclusive temporary-file creation, no-follow protection, bounded file sizes, atomic publication and synchronization.
> - Never overwrite unrelated files.
>
> Use `renameat2(RENAME_NOREPLACE)` only where its availability and safety are established.
>
> For older Android versions, a descriptor-relative rename fallback is acceptable only if you demonstrate and enforce the exclusive-writer invariant across all automatic and manual publication paths. The fallback must not introduce an uncontrolled check-then-rename race.
>
> If this cannot be established safely, prefer a narrow, bounded, in-process JNI submission mechanism to the existing B3 worker instead of file publication.
>
> (The conditions for such a submission mechanism follow in the owner's message; it was not needed.)
>
> Do not introduce a network-accessible or privileged configuration API.
>
> The chosen solution must never interrupt mining, consensus, wallet operations or synchronization.
>
> Add actual Android runtime tests on API 26 and a current API level, including SELinux-enforcing publication, collision handling, cancellation, directory replacement and manual-import hold enforcement.
>
> Do not skip or weaken the currently failing A6 test.
>
> ## Decision A4 — Network-state permission
>
> Approved:
>
> `android.permission.ACCESS_NETWORK_STATE`
>
> Use it only for determining network availability, metering and applicable data restrictions.
>
> Requirements:
>
> - Defer downloads when no usable network is available.
> - Respect Data Saver, Battery Saver and Doze.
> - A deferred attempt must not count as a failed download.
> - Avoid recurring polling and unnecessary wake-ups.
> - Reuse bounded event-driven scheduling.
> - No GPS, Wi-Fi identifiers, SSIDs, precise location or additional location permissions.
> - No additional Wake Locks or battery exemptions.
> - Do not persist or transmit network-identifying information.
>
> ## Wallet UX plan approval (separate PR after C2 is merged)
>
> UX-01 thousands separators (Android and Windows), UX-02 the `{"method":"max_send","to":"0x…"}` command with the
> listed safeguards, and UX-03 the Android bottom navigation are approved for a separate branch from the main that
> results from merging C2. Execution order: complete C2; push and obtain approval to open the PR; pass the emulator
> and all applicable CI; obtain explicit approval to merge C2; then start the Wallet UX branch. Do not mix UX financial
> changes with C2.

### How they are implemented

- **A6** — `bridge.c` `pocol_publish_noreplace` / `Native.publishNoReplace`: descriptor-relative on the pinned private
  directory; `renameat2(RENAME_NOREPLACE)` only on API 30 and later and only when bionic exports it (`dlsym`; the
  system call is never issued to find out); otherwise, and on a filesystem without the flag, an exclusive `flock` on
  the directory, `fstatat` (no link followed) and `renameat`. Every creator of `observers.<n>.json` and
  `import.<n>.json` is `OsIncoming` (downloads and manual imports; the engine only reads and removes them), each
  publication on its own descriptor, so the lock enforces the exclusive-writer invariant; the host test shows 0 of 320
  documents lost under eight-process contention with the lock and most of them lost without it. Hard links are gone.
  The in-process submission alternative was not needed. The emulator job runs on API 26 and API 35: publication
  under enforcing SELinux on both paths, collisions (a taken name, a dangling link), concurrent publishers, the gate
  closing just before publication, a swapped directory, shared, read-only, linked and missing directories; and the
  engine's B3 hold enforcement (`presence_client` tests) as an x86_64 Android executable. The A6 test was not skipped
  or weakened: it now requires publication to succeed.
- **A4** — `ACCESS_NETWORK_STATE` declared; `DeviceEnergy.network()` reads only the default network's internet,
  validated and not-metered capabilities and the Data Saver status. Deferred before any reservation; a pass cut by a
  restriction before any server answered gives its reservation back. A default-network callback reduced to
  (usable, metered) changes wakes the downloader; nothing polls.
- **Final focused review** (independent reviewers, each finding checked by two skeptics). Five findings were confirmed
  and fixed before the push: a change arriving while a pass ran could be dropped after a deferral (now remembered and
  checked when the pass ends; host test, verified to fail without the fix); a failure after the server's response
  status (body cut by the network, deadline or cancellation) was treated as unreached (now `body-…`, counted; host
  and emulator tests); the network callback queried the platform from inside the callback and ignored the blocked
  status (now derived from the callback's arguments, `onBlockedStatusChanged` checks); the emulator job asserted the
  engine tests before saving its evidence (all evidence is now saved first, assertions last); the host contention test
  counted a failing publisher as a lost document (successes are now reported per process; failures and losses are
  separate, and the no-lock control requires losses with no failures). Five other candidate findings were refuted.

## Open items for the owner

1. Approval to open the C2 pull request, then the emulator (API 26 and 35) and all applicable CI, then approval to
   merge C2; the Wallet UX branch starts from the resulting main.
2. Unchanged open follow-ups: Dependabot (one high, two low, pending independent verification), B6's intermittent
   equal-work convergence failure, the isolated-mining / network-partition investigation, C1's intermittent Observer
   sustained-load test failure; and, found while porting, the C1 Windows downloader test advances its clock 13 h past
   a 12 h wait that can carry up to 10 % jitter (13.2 h), so its last backoff check can fail about one run in six
   (the C2 port steps 14 h). Resolved on main by PR #142 (commit `cf504093`): the C1 test now steps 14 h too
   (test-only). PR #138 carried the same correction first; see OWNER-DECISIONS-2026-12-08-WALLET-UX.md.
3. Separate discovery and network-partition investigation (recorded 2026-12-08, not part of C2): on PR #137 at
   `21f90ae4` the native Linux job failed once in `tests/discovery.rs:124`,
   `a_node_asks_its_configured_peer_and_answers_inbound_peers` (expected 3 entries with 1 verified, got 2 entries with
   1 verified; run 48026150147). C2 changes neither discovery nor that test; the next CI runs establish whether it
   recurs. To be investigated with the isolated-mining / partition item above, without weakening the test.
4. Separate Observer performance investigation (recorded 2026-12-08, not part of C2; nothing changed):
   `tests/observer.rs:1831` `sustained_load_and_floods_at_the_production_limits` needs 76.8 Challenges/s sustained
   (0.6 x CHALLENGE_RATE 128) and measured 75.88, then 54.35 on the native Linux release job (run 48074013175). Alone
   on a 4-vCPU Linux host it sustained exactly 128.0/s (44 105 Hellos/s offered, process CPU 40 s in 20 s, listener
   loop at most 8.7 ms). In CI (`five-device-build.yml`) the observer test binary runs its 23 tests in parallel in one
   process, so the 16 flooding client threads and the observer's listener compete with 22 other tests on the runner:
   the falling, variable rate fits CPU starvation of the measurement rather than the rate limiter (which is exact when
   alone). Next step, for separate approval: read the run's "B5 SUSTAINED" line (Hellos offered per second, CPU, loop
   maximum) and, if confirmed, run this test by itself (`--exact`, one test thread) in CI. The threshold, the observer
   and consensus stay unchanged.

## Emulator CI corrections (2026-12-08, PR #137)

- Infrastructure: bounded device steps with evidence (`android-emulator-ci.sh`), `libpulse0` for the emulator's
  QEMU, a job-local `ANDROID_AVD_HOME`. Both API 26 and API 35 then booted; A6 publication passed under enforcing
  SELinux on both (API 35: `renameat2` and the forced locked path).
- Arabic dialogs were left to right: the direction was set on the dialog window only after `show()`, and the window's
  first layout pass replaces a direction still unset when it was added with the configuration's (LTR). It is now set
  before `show()` as well (`PresenceUi.ask` and `review`); the test's assertion is unchanged.
- Android 8 wide screenshots: Android 8 refuses a capture larger than the physical panel, which the 2560x1600 override
  is on the phone-sized emulator. The test retries (bounded), then on Android 8 only renders the same windows at the
  display's full size from their view hierarchies (no system bars, said in the output). Every screenshot is now
  checked to have the display's size, and the wide run's display to be landscape with at least 600 dp on its short side.
- Engine FIFO case on Android: `mkfifo` failed in the shell test domain under `/data/local/tmp`. On Android only, an
  EACCES or EPERM there is reported with its errno as a platform restriction of the test fixture and the symlink,
  oversized, malformed and unsafe-directory cases still run; any other failure, and any failure off Android, fails the
  test, and the FIFO rejection runs in full on Linux. The CI shows the test output (`--show-output`).
