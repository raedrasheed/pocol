# Owner decisions (2026-12-05): Stage 4 PR B6, the presence check-in client

Status: **decisions given by the owner on 2026-12-05** after PR #134 (B5) was merged (merge commit `5ff503c0`). The
owner asked for B6 only, strictly under Revision 4, Revision 5, VA-SPEC and the recorded decisions, then approved the
implementation choices A1–A9 and B1–B11 put before them, with the amendments quoted below. Cite them with the date and
the group ("owner decision 2026-12-05 B6 A2"), because other records of the same day number theirs from 1.

Stage 4 status recorded by the owner: **8 of 17 planned PRs merged (47.1%)**.

This record states what the owner decided and where each decision lives. It records no approval the owner has not
given. In particular, none of the following is approved here: starting C1, C2, C3 or any later PR, merging B6,
deploying, restarting production services, generating production keys, or publishing releases. Presence stays off by
default and requires explicit consent; no build sets `Limits::beacon` (no compiled presence anchors, gate G3), so the
client never starts in a release; the B5 Mainnet observer activation guard is unchanged.

## The owner's words (verbatim)

The B6 request:

> PR #134 (B5) has been successfully merged into main by ChatGPT following owner approval. Merge commit:
> 5ff503c06a244737d986563cc6da752a92cf56c8 … Update Stage 4 implementation status to 8 of 17 planned PRs merged
> (47.1%). Proceed with B6 only: Presence Check-in Client, strictly following the approved Revision 4, Revision 5,
> VA-SPEC and all recorded owner decisions.
> Requirements: Presence must remain disabled by default and require explicit miner consent. No presence check-in or
> presence-specific network request without consent and the approved mining/synchronization gates. Implement
> authenticated check-ins using the approved B1 protocol and B5 observer interfaces. Verify observer signatures,
> identity, active keys, revocations, challenge freshness, canonical anchors and endpoint binding. Implement
> deterministic observer selection, sticky assignment, bounded failover, DNS answer filtering and the approved
> retry/jitter policy. Implement signed configuration retrieval using the approved HTTPS and authenticated check-in
> channels. Preserve B2/B3 root rotation, emergency revocation, anti-rollback and recovery guarantees. Keep the
> persistent presence settings private, bounded and safely written. Implement the approved local presence controls and
> status interfaces. Do not expose raw miner IP addresses in logs or persistent location records. Account for all
> additional resources in A13, with particular attention to Android and low-resource devices.
> Mandatory B5 follow-up requirements: 1. Skip the observer active-window check only on the approved
> expired-configuration fetch path. 2. A Result 1 response must not consume the miner's single configuration-fetch
> opportunity. 3. A Result without a replacement ticket must preserve the existing stored ticket, subject to its
> validity and the approved retry rules. 4. Respect the two-hour ticket lifetime, five-minute issuance gap and bounded
> priority reuse.
> Isolation and compatibility: Presence failures must never interrupt mining, consensus, synchronization,
> transactions, rewards or wallet operations. Old clients must remain compatible with the network. Preserve genesis,
> chain identity, consensus lock, existing balances and blockchain data. Keep the Mainnet observer activation guard
> intact. Do not implement platform-specific UI or installation changes belonging to C1, C2 or C3.
> Perform targeted protocol, privacy, failover, DNS, revocation, replay, restart and adversarial tests. Measure
> resource consumption and network overhead. Perform an independent security review and verify the fixes. If
> decisions beyond the approved architecture are required, present them for owner approval before implementing them.
> Avoid unnecessary dependencies, unrelated changes and redundant work. Do not start C1 or any subsequent PR, merge
> B6, deploy, restart production services, generate production keys or publish releases without explicit owner
> approval. Push the completed B6 branch and provide the consolidated technical and security report, commit hash,
> measurements, test results and remaining limitations.

The approval of the implementation choices:

> Approve A1–A9 and Group B implementation choices, subject to the following amendments and requirements.
>
> **A1 — Bootstrap** Approve using the verified, unexpired compiled default as a read-only bootstrap source for
> configuration retrieval. - Never treat it as an adopted configuration. - Do not send a Presence attestation until an
> eligible configuration is adopted. - Apply all known revocations, root epoch, known-chain and anti-rollback
> restrictions. - Never use bootstrap to bypass a refused, lost or corrupted security state. - An expired or
> disqualified compiled default must not silently restore trust. - Amend VA-SPEC accordingly.
>
> **A2 — Ending the hold** Approve authenticated configuration refresh rounds. - An HTTPS round succeeds only after
> full verification and successful processing of the signed configuration by the B3 state owner. - A check-in-based
> refresh must authenticate the observer and establish a valid configuration outcome under the approved protocol. - An
> unsigned Result 0 or a transport-level success alone must not establish configuration freshness or end the hold. - A
> clean close without a newer configuration must not be treated as proof that no newer configuration exists. - Apply
> received revocations before releasing held beacon configurations. - Failed, timed-out, refused or unauthenticated
> attempts never end the hold. - If the existing protocol cannot support this safely, present the precise limitation
> before extending it.
>
> **A3 — Synchronization window** Approve 60 blocks provisionally. Record it as a G2 measurement-dependent constant,
> not a consensus parameter.
>
> **A4 — Head facts** Approve the small panic-guarded publication hook. No networking, signature generation, blocking
> waits or additional disk writes on the consensus thread. Publish coherent head and eligibility snapshots, including
> correct reorg handling. Measure overhead at startup, during synchronization and during reorgs.
>
> **A5 — DNS** Approve exactly one bounded resolver helper with one outstanding lookup. A stuck resolver must not block
> mining, the scheduler or shutdown. Do not create replacement threads without a bound. Discard late results after
> consent, mining role, key or configuration changes. Apply the approved DNS answer filter to every returned address
> and every new connection.
>
> **A6 — Status and fetch-wanted** Approve the proposed status fields and platform-neutral marker. No raw miner IP
> addresses, mining private keys or ticket contents in status or logs. Remove or invalidate fetch-wanted when the
> activity gate closes. C1–C3 must independently recheck the gate before performing HTTPS downloads.
>
> **A7 — Incoming configuration files** Approve the proposed bounded incoming directory and file format. - Private
> directory and files, with equivalent Windows ACL protection. - Safe descriptor-based opening, no symlink following,
> regular files only, no FIFO blocking and a hard 64 KiB limit. - Atomic publication by the downloader. - Only the B3
> worker may adopt configurations or update the authoritative security state. - Preserve all existing B2/B3
> verification and durability guarantees. - Bound directory scanning, processing and cleanup. - Do not delete
> unrelated files. HTTPS notice downloads remain out of scope.
>
> **A8 — Restart state** Approve memory-only tickets, sticky assignments, retry state and observer selection. Persist
> only the approved consent settings, security state and minimal HTTPS refresh metadata. A restart must not become a
> way to bypass the approved fetch limits or create excessive network traffic. If preserving those limits requires
> additional minimal non-location metadata, document it before implementation. Handle missing, corrupt and
> future-dated refresh timestamps safely.
>
> **A9 — Disclosure** Approve DISCLOSURE_VERSION = 1 for the engine implementation. Require explicit informed consent.
> Never preselect consent. The disclosure must clearly state: - Location sharing is optional. - An observer sees the
> connection's IP to determine its network country. - No raw miner IP is retained in PoCol presence records. -
> Refusing or withdrawing consent does not affect mining, rewards, balances or wallet operation. C1–C3 and D5 will
> deliver the final EN/AR presentation. A material disclosure change requires renewed consent.
>
> **Group B** Approve B1–B11, with these conditions: - B3: a clean close with nothing newer may consume the fetch
> opportunity under the approved retry policy, but does not by itself prove freshness or end the security hold. - B7:
> preserve the B1 anchor checks; reject an anchor known locally to be noncanonical. An unknown anchor must not be
> represented as locally verified. - B9: keep the current compiled-anchor activation gate and the B5 Mainnet observer
> guard. No production activation is authorized. - B11: minimize mining-key copies and lifetime. Clear sensitive
> memory using the existing safe key-handling facilities. Never persist or log an additional key copy. Revalidate the
> activity gate immediately before signing and sending Presence.
>
> **Mandatory decentralization and isolation requirement** Observer, DNS, HTTPS, configuration services and presence
> consent must never become prerequisites for mining, block production, consensus, rewards, transactions, wallet
> access or chain synchronization. Test complete observer unavailability, DNS failure, HTTPS failure, expired
> configuration, revoked observer keys, consent withdrawal and client failure while mining continues. All
> presence-specific network activity must remain gated. Cancel or close ongoing presence operations promptly when the
> gate closes, and discard late responses. Measure CPU, memory, threads, network overhead, cancellation latency and
> consensus-hook impact. Count all added resources in A13. Preserve the approved B1–B5 security guarantees and
> protocol vectors. Record the decisions and implement B6 only. Avoid unnecessary dependencies and unrelated
> architectural changes. Perform targeted adversarial tests and an independent security review. Do not start C1, C2,
> C3 or any other subsequent PR, merge B6, deploy, restart production services, generate production keys or publish
> releases without explicit owner approval. Push the completed B6 branch and provide the consolidated technical and
> security report.

## Where each decision lives

All of B6 is described in VA-SPEC §8.22; the code is `pocold::node::presence::client` (pure rules),
`pocold::node::presence::checkin` (the runtime), `pocold::node::presence::winacl` (Windows), the B3 submit path in
`pocold::node::beacon`, and the wiring in `node.rs`, `wallet.rs`, `launcher.rs`, `bin/pocol.rs` and `resources.rs`.
Tests: `tests/presence_client.rs` and the unit tests of `client.rs` and `checkin.rs`.

| Decision | What B6 does | VA-SPEC §8.22 item |
|---|---|---|
| A1 | The compiled default is a read-only fetch source only while the state loaded, nothing is adopted, the stored epoch is the compiled one and the default's, the stored root set is the default's (known chain), no stored sequence is above the default's, and the default is unexpired; never adopted, never a Presence; the stored revoked set applies; a refused, lost or corrupt state publishes no view, so no source. | 3 |
| A2 | The hold ends only when the B3 worker adopted a configuration fetched over a check-in (after a verified Challenge) or picked up from `incoming/`; the fetch's notices are applied before `round_succeeded`; Result 0, a clean close, an equal sequence, failures and unauthenticated answers never end it. No protocol extension was needed (residual in item 16). | 4 |
| A3 | `SYNC_WINDOW_BLOCKS = 60`, node-local, a G2 measurement-dependent constant. | 2 |
| A4 | `Link::on_head` on the consensus thread: head, signed-block window, the window's canonical (hash, time) pairs and the armed record's eligibility; panic-guarded; no I/O, signing or waiting; recomputed from the canonical chain at every head (reorgs included). Measured at startup, during a 200-block synchronization and across a reorganization. | 2, 13 |
| A5 | One `presence-dns` thread, started on the first name, one lookup at a time under a deadline; a hung lookup makes later ones `dns-busy`, never a second thread; answers of abandoned lookups are discarded by id; results after a gate, key or configuration change are dropped; the answer filter applies to every answer, literal and dial. | 6 |
| A6 | Status `presence` (no address, key or ticket); the marker `presence-fetch-wanted` is written only while the gate holds and a refresh is due, and removed when the gate closes. | 9, 11 |
| A7 | `incoming/` private (0700; Windows protected DACL for the current user only), `observers.<n>.json`, no-follow non-blocking regular files ≤ 65,536 bytes, at most 256 entries scanned and 8 files per pass, only matching names removed, only the B3 worker adopts. | 10 |
| A8 | Tickets, assignments, retry state and addresses in memory only. Persisted: consent, the B3 state, `presence-refresh.json`, and (documented here before it was used, as A8 asks) `presence-limits.json`: per observer id only the consumed advertised sequence, a fetch ban's end and the last equal-sequence fetch time, so that a restart cannot bypass the fetch limits. Missing, corrupt or future-dated values are handled safely. | 11 |
| A9 | `DISCLOSURE_VERSION = 1`; `client::DISCLOSURE_EN` states the four required points; `set_presence` and `pocol presence on` accept consent only for the current version, after the disclosure was shown and an explicit yes; nothing is preselected. | 8 |
| B1 | `MinerContext::accept_standby` and `skip_window` replace `config_fetch_only`; `skip_window` is set only on the expired path (mandatory item 1). | 5 |
| B2–B4 | The expired path, the fetch opportunity (Result 1 never consumes it, mandatory item 2), the Result reactions. | 5, 7 |
| B5 | The approved timeouts and backoff. | 6, 7 |
| B6 | Tickets per observer, memory only, dropped 7,200 s after receipt, kept when a Result carries none (mandatory item 3), never presented to another observer. | 7 |
| B7 | The B1 checks plus: an anchor whose time lies inside this node's canonical window but is not one of its blocks is refused (`anchor-not-canonical`); one outside the window is counted `anchorUnknown`, never as verified. | 5 |
| B8 | Fetch-only connections only on the expired path, the equal-sequence notice fetch and hold release. | 5 |
| B9 | No new guard: the compiled-anchor gate (no `Limits::beacon` in any build) and the B5 Mainnet guard are unchanged. | 1 |
| B10 | No `pocol presence import` or `inspect`. | 8 |
| B11 | One key copy (an `Arc<Key>`, zeroized on drop by k256) while armed, dropped on disarm; never logged or persisted; the gate (consent re-read from the file) is checked again immediately before signing. | 12 |

## PR #135 follow-ups (owner review of `e0f4ddfb` and `7f7c8390`)

The owner verified CI on `e0f4ddfb`, confirmed three Codex P2 findings (scheduler wake-ups, per-endpoint addresses,
the busy configuration-fetch retry), approved retaining `presence-limits.json`, and then, after verifying `7f7c8390`
and resolving the Codex threads, asked that a withdrawal fail closed when the consent state cannot be kept: a durable
withdrawal marker or another trusted local mechanism, no automatic re-enabling by an immutable consent file after a
restart, the CLI withdrawal stopping the running client through an existing local mechanism where available, an
explicit report when nothing is writable (never claiming a permanent save), no absolute guarantee where no durable
record exists, and mining and the wallet never stopped by consent storage failures. VA-SPEC §8.22 items 6–8, 11 and
13 describe what B6 does; no protocol, dependency or unrelated change.

After verifying `13b480c5` (all 12 CI workflows green), the owner accepted the withdrawal-marker design and asked for a
narrow durability correction: distinguish a withdrawal confirmed on disk from one whose flush or directory sync
failed (`store::write_atomic`'s unconfirmed reason was being dropped), never report an unconfirmed withdrawal as
saved, keep the immediate in-memory withdrawal and fail-closed behaviour, review the directory sync after
`presence.json` is removed, and add targeted tests. The owner accepted the documented limit when no persistent storage
is writable as a physical limitation, not a guarantee of permanent withdrawal, which C1–C3 must present clearly.
VA-SPEC §8.22 item 8 describes the result (`Withdrawn::Unconfirmed`). The Dependabot alerts GitHub reports on the
default branch (1 high, 2 low) go to a separate security review before any production release, outside B6; B6
updates no dependency.

## Not decided here

- Starting C1–C3 (the platform UI, the HTTPS downloader, installers) and D5 (the final EN/AR disclosure presentation).
- Any production activation (G1, G2, G3, G5), any release with compiled presence anchors.
