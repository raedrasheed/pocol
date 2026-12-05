# Owner decisions (2026-12-05): Stage 4 PR B5 corrections

Status: **decisions and corrections given by the owner on 2026-12-05**, after reviewing the B5 report and
independently verifying the pushed branch (`claude/presence-observer` at `389c73b4`) and VA-SPEC §8.21. They amend
the admission constants of [OWNER-DECISIONS-2026-12-04.md](OWNER-DECISIONS-2026-12-04.md) (C) and settle the B5
residuals that §8.21 left to the owner. Cite them with the date ("owner decision 2026-12-05 item 4"), because other
records also number theirs from 1.

This record states what the owner decided and where each decision lives. It records no approval the owner has not
given. In particular, none of the following is approved here: opening or merging the B5 pull request, starting B6,
deploying, restarting production services, generating production keys, or publishing releases. Observer mode stays
off by default, and the Mainnet activation guard (2026-12-04 D1) stays in place.

## The owner's words (verbatim)

> I reviewed the B5 report and independently verified the pushed branch and VA-SPEC §8.21 on GitHub.
> Approve the following decisions and targeted corrections before opening the B5 PR.
>
> **1. Ticket lifetime and capacity**
> - Reduce ticket lifetime from 24 hours to 2 hours.
> - Retain the 32,768 consumed-ticket ID bound.
> - Retain the 25% reserved share.
> - Limit ticket issuance per authenticated eligible record to at most one every 5 minutes, independently of
>   attestation acceptance.
> - Do not reject an otherwise valid miner presence simply because a new ticket cannot be issued.
> - Validate that normal check-ins, failover, retries and configuration fetches continue to work with this policy.
> - Never evict an unexpired consumed ticket ID in a way that permits replay.
>
> Measure both honest capacity and adversarial table exhaustion.
>
> **2. Eligibility verdicts**
> Keep recordEligibleAtHead and entryActive informational.
> Do not reject historical attestations solely because the record's eligibility or the observer's active window
> changed after the attestation was created.
> Continue enforcing every existing B1 verification rule, including revocations.
> If historical eligibility verification at the attestation anchor is required, present a separate specification
> proposal. Do not silently change the B1 verdict contract.
>
> **3. Ticket reuse residual**
> Address repeated use of reserved admission capacity while an observer can answer Hellos but cannot attest.
> Preserve legitimate retry and configuration-fetch behavior without enabling unlimited priority reuse or penalizing
> miners for observer-local failures.
>
> **4. Batch sequence durability**
> Investigate the lost-state and clock-rollback scenario.
> Reuse the B2/B3 durable-state and initialization-marker approach where appropriate.
> Never silently reset a previously initialized sequence state. If safe monotonic continuation cannot be established,
> fail closed for batching only and provide a documented recovery procedure.
> Retain D2's persistent replay protection.
>
> **5. B6 obligations**
> Record both mandatory B6 requirements:
> - Skip the observer active-window check only on the approved expired-configuration fetch path.
> - A Result 1 response must not consume the miner's single configuration-fetch opportunity.
>
> Do not implement B6 yet.
>
> **6. Accepted limitations**
> - Unix-only observer mode.
> - Ticket expiration on restart.
> - Loss of unbatched attestations on restart, provided outstanding batches and their sequence state remain
>   protected.
> - Trusted filesystem administration remains part of GeoIP provenance.
>
> **7. Final validation**
> Perform sustained-load and adversarial tests that exercise the real production admission buckets and limits.
> Distinguish short-burst benchmark throughput from sustainable production throughput.
> Measure the maximum supported eligibility snapshot, not only the 256-member case.
> Keep observer mode disabled by default and the Mainnet activation guard intact.
> Record the decisions and update VA-SPEC.
> Keep all corrections inside B5. Avoid unrelated changes, new dependencies and unnecessary architectural expansion.
> Do not open or merge the PR, start B6, deploy, restart production services, generate production keys or publish
> releases without explicit owner approval.
> Push the corrected branch and provide the final report and commit hash.

## Where each decision lives

| Item | What B5 does | Where |
|---|---|---|
| 1 | `TICKET_LIFETIME` 7,200 s; `TICKET_IDS` 32,768 and `TICKET_SHARE_PCT` 25 unchanged; at most one ticket per eligible record per `TICKET_GAP` (300 s, monotonic clock), counted at issuance whatever the record's attestations; an accepted Presence within the gap (or with the bounded issuance table full) gets Result 0 without a ticket. Consumed ids are forgotten only after their expiry (a full table honours no new ticket). Validated end to end: a normal check-in, a retry, a configuration fetch, a check-in within the gap, the stored ticket presented again, and a restart standing for failover. Measured at the full table size: honest capacity and adversarial exhaustion (below). | `observer::TICKET_LIFETIME`, `TICKET_GAP`, `Tune::ticket_gap`; listener `Tickets`, `Issued`, `on_presence`; `tests/observer.rs` `the_ticket_policy_keeps_check_ins_retries_failover_and_config_fetches_working`; `listen.rs` unit tests; VA-SPEC §8.21 items 3, 4, 12 |
| 2 | Unchanged contract: `recordEligibleAtHead` and `entryActive` stay informational; `pocol_presenceVerify` refuses no attestation because the record's eligibility or the entry's window changed after it was made; every §8.12 rule, revocations included, still applies. No historical-eligibility proposal is made here. | `observer::verify`; VA-SPEC §8.21 item 7 |
| 3 | A ticket is looked at only while the observer can attest (key active and inside its window under an unexpired configuration, an eligible GeoIP database, batching on, room in the record table). Otherwise the Hello is served as one without a ticket: no reserved share, the ticket neither checked nor consumed (`ticketsDeferred`), the Presence answered without charge (Result 3 for the key's standing, window or configuration; Result 1 for the database, batching or the record table), configuration fetches served. A ticket is given back (a configuration fetch, served or refused for slots, or the observer's state changing between its Hello and the Presence) at most twice per ticket id, so one ticket claims the reserved share at most three times; ticket times run on a process-monotonic clock, so a wall-clock step cannot free an unexpired id. | listener `on_hello`, `on_presence`; `tests/observer.rs` `tickets_are_not_used_while_the_observer_cannot_attest`; VA-SPEC §8.21 items 3, 4 |
| 4 | `observer-batches.created` is written once, before the first batch state is persisted, and no batch is handed out while it cannot be written (the B2/B3 marker approach). A missing batch file with the marker (`batch-state-lost`), or an unreadable or malformed one (`batch-state`), fails closed for batching only, across restarts, and is never reset; the documented recovery writes the aggregator's last accepted batchSeq back. With the file present the sequence only grows whatever the clock does. D2's replay protection at the aggregator is unchanged. | `observer::Batches`, `FILE_BATCHES_MARKER`, `BATCH_RECOVERY`; `tests/observer.rs` `the_batch_sequence_state_is_never_reset_silently`; VA-SPEC §8.21 item 6 |
| 5 | Recorded as mandatory B6 requirements; not implemented. | VA-SPEC §8.21 item 15 |
| 6 | Recorded as accepted limitations. | VA-SPEC §8.21 item 15 |
| 7 | Sustained load and a flood at `Tune::default()` (the production buckets and limits; only loopback addresses allowed), 256 eligible records; the short-burst benchmark (raised test budgets) reported apart from the sustainable rate; the head hook measured at 10,000 members (the Mainnet profile's M_max) besides 256. Observer mode off by default and the Mainnet guard unchanged (tests `observer_mode_is_off_by_default_and_costs_nothing`, `observer_config_cli`). | `tests/observer.rs` `sustained_load_and_floods_at_the_production_limits`, `measurements_under_load`, `the_head_hook_at_the_largest_eligibility_snapshot` (run on request); VA-SPEC §8.21 item 12 |

## Measurements behind items 1 and 7

The figures are in VA-SPEC §8.21 item 12 (one 4-core host, release build). In short:
- **Ticket table, honest load** (simulated clocks, the real table at 32,768 ids, 1,000 miners from random phases, 4 h):
  at the default policy (intervalSec 600 ± 120) about 11 unexpired ids per miner, so one observer keeps every ticket
  honoured for about 2,960 miners; at intervalSec 300 ± 75 about 16 per miner (about 2,100 miners; check-ins under
  5 minutes apart get no new ticket); at 1,800 ± 450 about 10,800; at 3,600 ± 900 about 31,500.
- **Ticket table, adversarial load**: a record holds at most 24 unexpired ids (one per 5 minutes for 2 hours), so
  filling the table takes at least 1,366 eligible (bonded) records each checking in twice per 5 minutes; 1,350 such
  records left it short (32,160 ids) and 1,380 filled it (893 otherwise valid tickets then not honoured). While full, new tickets are not honoured (their holders are
  served as miners without a ticket); nothing is replayed and no unexpired id is forgotten (checked at every step).
  Under the 24-hour lifetime about 23 records sufficed.
- **Admission at the production limits**: the sustainable rate is the global bucket's, 128 Challenges a second
  (measured 128.0 a second over 17 s of overload from 64 source groups), after a first-second burst of about 320 (the
  bucket's 192 unreserved tokens plus the rate). The earlier figure of about 7,000 check-ins a second was a short-burst benchmark
  with the budgets raised for the test; it measures CPU per check-in, not production throughput.
- **The largest eligibility snapshot**: at the Mainnet profile's M_max (10,000 members, all eligible, store mode) the
  head hook takes 47 ms on average and 115 ms at most per new head, on the consensus thread (256 members: about
  0.2 ms). The observer's bound, 65,536 records, is above any admissible M_max.
- **Memory budget (found while measuring)**: on the Mainnet profile a node with observer mode needs a memory budget of
  at least 6,600,161,263 B (its A13 bound with the 1/8 reserve), above the default 6 GiB; `Node::open` refuses observer
  mode until `--memory-budget-bytes` is raised. The same node without observer mode fits the default.

## Follow-up on PR #134 (owner review of `a3096dc2`)

The owner verified CI and two Codex findings on PR #134 and asked for these corrections inside the PR (no new
approval is recorded here; merging, B6, deployment and releases still wait for the owner):
1. **Windows test.** `observer_options_are_validated_then_refused_in_this_build` expected the anchors refusal, but on
   Windows observer mode is refused earlier (Unix only, decision P). The test is platform-aware: validation errors are
   the same everywhere; after validation it expects the platform refusal on Windows and the miner, Mainnet and anchors
   refusals on Unix; the Mainnet guard and `RELEASE_HAS_ANCHORS` are asserted directly on every platform, and every
   complete command line is refused everywhere. No guard changed.
2. **Browser memory-mode job.** Not a B5 defect: `node --test` runs the extension's suites in parallel processes,
   and `account_test.mjs` and `wallet_lifecycle_test.mjs` both built into the shared `dist/` (each build removes it
   first). A rebuild by one while the other read it removed `dist/manifest.json` (and the module loader then kept the
   failed import), so every later account test failed. Shown with timestamps of both processes' builds overlapping the
   account suite, and reproduced with a concurrent rebuild. Both suites now build into their own temporary
   directories, like the other six; no extension code changed.
3. **Outstanding batch of an old key.** The outstanding batch is judged by its own signer against the adopted
   configuration and revoked set (VA-SPEC §8.21 item 6); tests cover a restart after rotation with the previous key
   still listed, a missing view, the key removed, and the key revoked.
4. **GeoIP candidates.** A refused candidate is retried at every check (VA-SPEC §8.21 item 8); tests cover a
   corrected directory and a `db-future` release retried while the eligible database serves.
5. **Batch sequence recovery.** VA-SPEC §8.21 items 6 and 14 now separate the highest batchSeq accepted by the
   aggregator from the highest issued by the observer, list where N comes from, and state what is and is not
   guaranteed after a loss (no absolute non-reuse of a batchSeq; D2 still accepts no attestation twice).
