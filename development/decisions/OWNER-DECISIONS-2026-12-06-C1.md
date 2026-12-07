# Owner decisions 2026-12-06 — Stage 4 PR C1 (Windows presence integration)

B6 was merged into `main` through PR #135 (merge commit `d35ca93fb06943de2f240c7a4e9ca808ca194368`, all 12 CI
workflows green, the three Codex threads resolved). Stage 4: 9 of 17 PRs merged (52.9 %), unchanged until C1 is
independently reviewed and merged.

## Authorization

The owner approved starting C1 only, on an isolated branch from the verified `main` (`claude/presence-windows`), and
after reviewing the implementation plan approved it subject to the decisions below. Not authorized: C2, C3, any
D-series implementation, merging, deploying, releasing, production keys, production Presence activation, opening a PR
without approval.

## Decisions (verbatim)

> **D1 — Manual configuration import**
>
> Approve option (b) only with additional safeguards.
>
> - The review must clearly identify unverified information and show the SHA-256 of the exact bytes subsequently
>   submitted.
> - The engine must distinguish manual import from automatic HTTPS pickup.
> - Manual import must never release the beacon hold or bypass the approved administrative procedure.
> - The hold restriction must be enforced by the B3 state owner at processing time, not merely checked by the Windows
>   UI.
> - Do not accept the proposed timing window.
> - Preserve all signature, root rotation, sequence, expiry and revocation checks.
> - If this cannot be implemented through a narrow, safe extension without reopening B10, defer manual import
>   explicitly and report it as incomplete. Do not introduce an unsafe substitute.
>
> **D2 — Structured withdrawal outcomes**
>
> Approved.
>
> Add the local stdio response field:
>
> `withdrawal: saved | partly | unconfirmed | not-saved`
>
> Preserve backward compatibility with existing Windows and Android clients and existing error messages.
>
> Do not infer security outcomes by matching English text.
>
> The UI must distinguish persisted consent, effective consent, client availability and actual check-in status. An
> active gate alone does not prove successful location sharing.
>
> **D3 — Downloader retry policy**
>
> Approved.
>
> Retain the proposed 1, 2, 4, 8 and 12-hour capped backoff with jitter and randomized startup delay.
>
> Approve `presence-download.json`, containing only the version, next permitted time and bounded failure count.
>
> Additional conditions:
>
> - Private, bounded and atomic storage.
> - Persist the next permitted attempt before initiating network activity.
> - If persistence cannot be safely maintained, suspend automatic downloading rather than allowing restart-based retry
>   abuse.
> - Handle clock rollback, corrupt files and future timestamps safely.
> - Never treat a successful HTTP response as successful configuration adoption.
> - B3/B6 remains the authority for configuration adoption and refresh state.
>
> **D4 — HTTPS parameters**
>
> Approved.
>
> Use the existing Windows TLS infrastructure, TLS 1.2 or later where supported, no redirects, a hard 60-second total
> request deadline and randomized gaps of 5–30 seconds.
>
> Preserve normal certificate validation.
>
> No cookies, automatic origin-server credentials, wallet identifiers or miner information.
>
> The system proxy may be used without weakening TLS validation.
>
> Additional mandatory safeguards:
>
> - Use monotonic time for snapshot freshness.
> - Abort active requests when the last valid snapshot becomes older than 5 seconds, even when no new snapshot arrives.
> - Missing, malformed or incomplete status must close the downloader gate.
> - Do not block withdrawal behind an ongoing download or an unrelated pending wallet command.
> - Revalidate the gate and incoming-directory safety before publication.
> - Address reparse-point replacement races, not just static path checks.
> - Prefer the private incoming directory already created and checked by the B6 engine.
>
> Do not claim instantaneous cancellation for eligibility changes that the app has not yet received. Measure and
> document the actual worst-case detection and cancellation latency.
>
> **D5 — Disclosure and localization**
>
> Approved.
>
> Use the exact approved DISCLOSURE_EN v1 and a faithful Arabic translation.
>
> The missing disclosure points identified in the plan must remain recorded for D5 and legal review before G3.
>
> Any material disclosure change requires a new disclosure version and renewed explicit consent.
>
> The proposed Windows language selection, session-only EN/AR switch and RTL layout for new screens are approved.
>
> Malformed, missing or obsolete consent data must never be interpreted as a valid affirmative answer.
>
> **D6 — Screenshots and Windows verification**
>
> Approved.
>
> Provide EN and AR screenshots at 1440 px and 860 px, preserving the existing minimum window width and visual
> identity.
>
> Local compilation and simulated tests are useful but do not replace actual Windows runtime verification.
>
> Push the completed branch and request authorization for the Windows workflow dispatch or PR opening.

Plan defaults the owner accepted: closing the existing-miner question means "ask again", never "on"; the EN/AR switch
lasts for the session; language follows Windows' display language.

## How they are implemented

| Decision | Where | VA-SPEC |
|---|---|---|
| D1 | `incoming/import.<n>.json` submitted as `Channel::Import` (checkin.rs); refused with `import-held` by the B3 worker while held (beacon.rs, in the step that would adopt); never `round_succeeded`, never the refresh; status `manualImport` (SHA-256, result). App: review with the SHA-256 and claims labelled *not verified*, exact bytes submitted, only while the gate holds. No CLI command: B10 unchanged. | §8.23 item 5 |
| D2 | `wallet.rs` `withdrawal_field`; `presence` and `error` replies keep their types and messages. App words outcomes from the field only. | §8.23 items 2–3 |
| D3 | `presence-download.json` (`PresenceSchedule`); saved before any request; unsavable suspends; corrupt and future-dated handled and written back; reset only when the engine stops wanting a refresh. | §8.23 item 4 |
| D4 | `PresenceHttps`, `PresenceIncomingWindows` (pinned directory handle, handle-relative rename), monotonic freshness and watchdog, strict snapshot parsing, immediate withdrawal. | §8.23 item 4 |
| D5 | `PresenceText.cs`; `test_windows_presence_text.py` checks the English text and the version. | §8.23 item 6 |
| D6 | `PresenceUiTests.cs` renders EN/AR at 1440 and 860 px on the Windows runner. | §8.23 item 7 |

## Independent review

A five-lens security review (engine, downloader logic, Windows specifics, UI and consent, build and CI) with an
adversarial verifier per finding confirmed 11 of 16 findings; all were fixed, and a second verification of the fixes
found 6 more, also fixed:

- the handle rename resolved a bare name against the process's current directory (now the pinned directory's full
  path, checked after the rename);
- the role-switch answer was followed by a second startup question (an answer now ends questions for the run; the
  latest explicit answer replaces a pending switch answer; a failed switch drops it);
- the watchdog timer could use a disposed token source (it now acts only on its own pass and is stopped before
  disposal, with no timed wait);
- the B3 worker now evaluates the hold for the current time before judging a manual import (D1: no window);
- import verdicts are matched by SHA-256 and time (a stale verdict for the same bytes is not reported); a failed
  import task reports itself;
- the test root is trusted only on CI (`CI=true`), and cleared otherwise;
- screenshots are laid out at exactly 1440 and 860 px and checked (a hosted runner's desktop is smaller);
- test expectations corrected.

## Final verification before merge (owner request after PR #136 CI)

The owner asked for a narrow final check of consent command and response ordering, and of the downloader schedule's
persistence. Confirmed and corrected:

- A reset of the failure count queued when the engine said "nothing wanted" could run after a following pass had
  reserved its next time and overwrite that reservation (failures back to 0, next time now), so a later restart or
  failure would wait less than the approved backoff. All schedule reads and writes are now serialized; a reset
  carries the reservation count it was requested at and is dropped if a pass reserved since or is running; one reset
  at a time. On Windows the schedule file is renamed with write-through, so a reservation saved before a request
  survives a power loss. Regression tests: stale reset, concurrent resets, reset during a pass, crash between write
  and rename (verified to fail without the correction).
- With rapid On/Off, a single pending-answer slot worded the first answer for the second command. Answers are now
  matched in order (a bounded queue, cleared when the engine restarts). This affected wording only: the engine
  applies commands in order and stays the authority, and the downloader needs the engine's open gate and the consent
  file; sharing could not resume without valid consent. Regression test: On then Off, and Off then On.

## Recorded for later (not part of C1)

- Disclosure points missing from `DISCLOSURE_EN` against revision 5 §5.3 (partner or federated observers, the
  explorer's memory of about a day, that the map shows when mining is on, the 15/45 timing): D5 and legal review
  before G3; a material change raises the disclosure version.
- The Dependabot alerts on the default branch (1 high, 2 low): separate verification and security review before any
  production release; no dependency is updated in C1.
- The B6 CI convergence failure (equal-work branches diverged by three blocks before a successful retry): the
  successful rerun does not show it is resolved; to be investigated separately, with no weakening of consensus tests
  and no silent fork-choice change.
- The isolated-mining and network-partition investigation.
- G1 integration drills and the G2 24-hour Windows/Linux soaks before any release.

## Not decided here

- Merging C1, starting C2, C3 or any D-series PR, any production activation (G1, G2, G3, G5) or release.
