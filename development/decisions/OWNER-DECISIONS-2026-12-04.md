# Owner decisions (2026-12-04): Stage 4 PR B5 (observer mode)

Status: **decisions given by the owner on 2026-12-04**, in the working session that started B5 after PR #133 (B4) was
merged at `82e24981`. The owner approved the seven proposals that B5 needed beyond the approved documents, with
requirements, and chose a Unix-only observer for this PR when asked about Windows ACLs.

This record states what the owner decided and where each decision lives. It records no approval the owner has not
given. In particular, none of the following is approved here:
- merging B5, or starting B6 or any later stage;
- enabling observer mode on any production node (gate G5 and the owner's approval come first; G1 and G2 stay
  mandatory before production enablement);
- generating production keys, deploying, restarting services, or publishing a release.

The decisions are numbered D1 to D7 within this record, plus the admission constants (C) and the platform choice (P).
Cite them with the date ("owner decision 2026-12-04 D3"), because other records also number theirs from D1. The
specification is [VA-SPEC §8](../VA-SPEC.md), §8.10–§8.12 (the protocol) and §8.21 (the B5 implementation). Stage 4
implementation status when B5 started: 7 of 17 planned PRs merged (41.2%).

## The owner's words (verbatim)

> **D1 — Production activation.** Approve option B. Require compiled presence anchors and an explicit Mainnet
> activation guard. Observer mode remains disabled by default. The Mainnet guard must not be lifted before G5 and
> explicit owner approval.
>
> **D2 — Batch acknowledgement.** Approve the proposed pocol_presence interface with ackThrough.
> - Keep the interface loopback-only and outside all public RPC and gateway allowlists.
> - Preserve the approved one-outstanding-batch transport rule.
> - Never acknowledge or delete batches that have not been sent.
> - D2 must acknowledge only after successful durable storage.
> - Repeated acknowledgements must be idempotent.
> - Reject invalid or out-of-range acknowledgement sequences.
> - Preserve all existing batch freshness, retry and replay rules.
>
> **D3 — Verification responsibility.** Approve option A. The node performs all cryptographic, configuration,
> revocation, eligibility and canonical-anchor checks. D2 owns persistent batch replay and nonce deduplication state.
> The gateway must atomically persist accepted evidence, replay state and nonce consumption before acknowledging a
> batch. Concurrent requests must not bypass deduplication. The verifier must not be publicly accessible.
>
> **D4 — Observer public endpoints.** Approve --checkin-public IP:PORT, repeatable up to four times. Apply the approved
> endpoint and address normalization rules. Include the required NAT64 representation without weakening the
> public-address filter. Bind the challenge to the exact approved endpoint and reject unauthorized address
> substitution.
>
> **D5 — GeoIP provenance.** Approve option A without a mandatory command-line hash pin. However:
> - A non-zero embedded source SHA-256 is not proof of authenticity.
> - The installation/update procedure must verify the trusted source and the resulting binary artifact before atomic
>   publication.
> - Accept appropriately protected files owned by the node user or a trusted system administrator, including
>   root-owned read-only installations.
> - Check permissions and the opened descriptor safely.
> - Apply equivalent Windows ACL requirements.
> - Report the release and source digest without exposing miner addresses.
>
> **D6 — GeoIP reload.** Approve the ten-minute reload check and atomic replacement after full validation.
> - Detect atomic file replacement reliably, not only changes in size and modification time.
> - Keep serving the old database only while it remains eligible.
> - Re-evaluate release eligibility even when the file has not changed and whenever the adopted configuration
>   changes.
> - If no eligible database remains, return Result 1 (retry) and expose the refusal reason in status.
> - Include both simultaneous database buffers, validation overhead and all other observer allocations in A13.
> - Do not allocate GeoIP resources on ordinary miners or nodes with observer mode disabled.
> - Failed reloads must not interrupt mining, synchronization, consensus or other RPC.
>
> **D7 — Notice archive.** Approve observer-notices.json, limited to 16 verified documents and 1 MiB.
> - Archive only fully verified notices.
> - Use bounded and atomic writes.
> - Revalidate archived documents before serving them.
> - Revocations must take effect independently of archive-write success.
> - A missing or corrupted archive must never restore revoked keys.
> - Document recovery and notice-selection behavior.
> - Keep observers-state.json authoritative.
>
> **Admission and resource constants.** Provisionally approve the proposed 16 connections per source group, 25%
> reserved ticket share, 24-hour ticket lifetime and 32,768 remembered ticket IDs. Validate these constants under
> adversarial load. Do not evict unexpired consumed ticket IDs in a way that permits replay. Ticket exhaustion or
> restart must not bypass authentication or indefinitely exclude new miners. Use the existing dependencies and the
> proposed bounded event-driven listener.
>
> **General requirements.** Record these decisions in the owner decision record and update VA-SPEC. Preserve all prior
> B2–B4 security guarantees and the approved protocol vectors. Test floods, replay, revocation races, database
> reloads, stale databases, acknowledgement failures, resource exhaustion and privacy leakage. Measure CPU, memory,
> threads, admission fairness and latency. Confirm isolation from consensus and mining. Keep G1 and G2 mandatory
> before production enablement. Proceed with B5 only. Do not start B6, merge, deploy, restart production services,
> generate production keys or publish releases without explicit owner approval. Push the completed branch after
> targeted testing and independent security review, and provide the consolidated report.

Asked how D5's "equivalent Windows ACL requirements" should be met in B5 (a Windows ACL check needs Win32 security
features that `pocold/Cargo.toml`, a consensus-pinned file, does not enable), the owner chose:

> **Unix-only observer (Recommended).**

## Where each decision lives

| Decision | What B5 does | Where |
|---|---|---|
| D1 | `pocold run` validates the observer options, then refuses them: no build has compiled presence anchors (G3), and the Mainnet identity is refused before G5 even with anchors. Observer mode needs the B3 beacon reader (`Limits::beacon`), which no release sets. | `node::observer::cli_check`, `mainnet_guard`, `RELEASE_HAS_ANCHORS`; `main.rs` `run` |
| D2 | `pocol_presence {"ackThrough"?}` on the loopback work port only, answered on the connection thread; one outstanding batch; batchSeq persisted atomically before a batch is handed out; an ack above the last batch handed out in this run is refused (-32602); an ack at or below the acknowledged or superseded one is a no-op; stale batches are re-signed under a new batchSeq. | `node::observer::rpc`, `presence`; `rpc::presence_call`; VA-SPEC §8.21 item 6 |
| D3 | `pocol_presenceVerify {"batch","lastBatchSeq","acceptedSNonces"?}`: every §8.12 check against the node's adopted configuration, revoked set and canonical anchors; replay and duplicate state comes from the caller. | `node::observer::verify`; VA-SPEC §8.21 item 7 |
| D4 | `--checkin-public IP:PORT` (1 to 4) under the §8.9 endpoint filter; NAT64 literals refused as input and the `64:ff9b::/96` form of each IPv4 address added to S; a Hello whose X is not in S gets Result 4. | `public_ok`, `s_set`; listener `on_hello` |
| D5 | Every directory on the path, walked from the root, owned by the node's user or root and writable by neither group nor others (or sticky with such an owner); every symlink on the path owned by them, its target walked the same way; then the opened descriptor itself; release and source SHA-256 in status. | `trusted`, `trusted_dirs`, `walk_trusted`, `geoip::Database::open_checked` |
| D6 | Ten-minute check (and on every change of the adopted configuration); replacement seen by device, inode, size, mtime and ctime; full validation before the swap; eligibility re-evaluated at every check and at every Presence; no eligible database: Result 1 and the reason in status; two databases counted in A13. | `geo_manager`, `geo_check`, `geo_for`; `resources::observer_memory` |
| D7 | `observer-notices.json`: notices the beacon reader verified and applied, at most 16 and 1 MiB, written atomically; served only after verifying again under the adopted state and only if that state holds the key as revoked; missing or corrupt means empty. | `Archive`, `validated_notices`, `beacon::Link::set_notice_sink` |
| C | 16 places per group, 25% of the challenge budget reserved for ticket holders, 24-hour tickets, 32,768 remembered ids (a full table honours no new ticket; nothing unexpired is forgotten; an id is consumed only when its Challenge is granted). Exercised under adversarial load in `tests/observer.rs` with scaled-down values (a 4-place group, a 20-deep budget, a 2-id ticket table) and measured at the full defaults (`measurements_under_load`); the full 24 h, 32,768-id table is not exercised at size. VA-SPEC §8.21 item 14 gives the table's capacity under honest load (about 227 miners per observer), which is for the owner to decide. | `PER_GROUP`, `TICKET_SHARE_PCT`, `TICKET_LIFETIME`, `TICKET_IDS`; listener `Tickets` |
| P | Observer mode is Unix only in B5 (Linux, Android); on Windows the options are refused and `Link::start` reports `platform`. No dependency or feature change. | `cli_check`; `Link::start` |
