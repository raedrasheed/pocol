# Owner decisions (2026-12-03): Stage 4 PR B3 (chain beacon reader) review and approved improvements

Status: **decisions given by the owner on 2026-12-03**, in two messages of the working session. The first came after
the owner verified the B3 branch (`claude/presence-beacon-reader`, VA-SPEC §8.19). The second approved the three
proposals that answered it.

This record states what the owner decided and where each decision lives. It records no approval the owner has not
given. In particular, none of the following is approved here:
- merging B3, or starting B4 or any later stage;
- generating production keys;
- deploying, restarting services, or publishing a release.

The decisions are numbered D1 to D10 within this record. Cite them with the date ("owner decision 2026-12-03 D7"),
because other records also number theirs from D1. The specification is [VA-SPEC §8](../VA-SPEC.md), in particular
§8.18 (B2) and §8.19 (B3). The operator procedures are in
[KEYS.md](../public-network/KEYS.md).

## The owner's words (verbatim)

After verifying the B3 branch:

> I independently verified the B3 branch on GitHub, including VA-SPEC §8.19. Owner decisions:
> 1. Manual import may end the configuration hold only through an explicit authorized administrative action, after
>    full cryptographic, network, epoch, rotation, expiry, anti-rollback and revocation checks. A valid signature
>    alone does not prove configuration freshness. This must also support non-mining and non-consenting observer
>    nodes without requiring them to disclose their IP through miner check-ins.
> 2. Retain the approved 16 MiB state-file bound for now. However, 256 MiB of additional memory is undesirable for
>    Android and low-resource devices. Investigate whether memory consumption can be reduced through bounded or
>    incremental processing without reducing security guarantees or discarding revocation history. Provide measured
>    alternatives before proposing changes. Do not reduce the file bound yet.
> 3. Keeping pocol-presence-state-v1 is approved, provided no production release has used the previous format.
> 4. Keep beacon-carried root rotations and privilege expansion prohibited.
> 5. Review the re-check floor mechanism for potential resource-exhaustion risks, particularly during long catch-up
>    periods on Android. Do not silently discard candidates or delay emergency revocations.
> 6. Keep the G1 power-loss and full-pool emergency revocation drills mandatory before production enablement.
>
> Provide recommendations and measurements for the memory issue before making additional architectural changes. Do
> not start B4, merge B3, deploy, restart services, generate production keys or publish releases without my explicit
> approval.

After the measured proposals:

> I approve all three B3 proposals, with the following requirements.
>
> **1. Memory optimization**
> - Implement A+B: streaming state serialization/deserialization and single-pass unfinished-write recovery.
> - Retain the 16 MiB state-file bound and the existing schema.
> - Reduce the A13 state memory term from 256 MiB to 64 MiB, subject to measured validation.
> - Preserve byte-identical canonical encoding, acceptance rules, error codes, revocations, rotation position and
>   anti-rollback guarantees.
> - Ensure the memory measurement covers the complete worst-case recovery path.
> - Validate memory consumption on actual Android devices during G2.
> - Do not implement the additional estimated optimizations unless measurements justify them.
>
> **2. Beacon re-check optimization**
>
> Approve recommendations 1–3:
> - Re-check candidates only when the relevant acceptance conditions change.
> - Prioritize recent emergency revocation notices during catch-up.
> - Expose bounded progress statistics through status.
>
> Requirements:
> - Preserve all potentially valid candidates.
> - Recent notices must undergo full verification against the currently trusted roots and canonical chain.
> - Do not advance the persistent cursor past unprocessed blocks.
> - Keep configuration adoption in strict order.
> - Ensure reorgs, restarts and interrupted writes cannot lose revocations.
> - Keep CPU, memory, queue sizes and consensus-thread workload bounded.
>
> **3. Administrative import**
>
> Approve the local, OS-authorized administrative import design and the 100-day issuedAt freshness rule.
>
> Require:
> - An explicit --end-hold action.
> - Full cryptographic and state verification.
> - Expiry and future-timestamp validation.
> - No rollback of roots, rotation position, sequence or revocations.
> - No conflicting document replacement at an already accepted sequence.
> - The freshness floor must use only fully verified, applicable configurations, never untrusted or merely parsed
>   beacon candidates.
> - One-time, atomic request processing with replay protection.
> - No remote RPC endpoint.
> - No automatic miner check-in or miner IP disclosure.
> - Audit the result using the document SHA-256 without exposing secrets.
>
> Document that the 100-day rule and administrator acknowledgement do not independently prove that the imported
> document is the latest publication.
>
> **4. General requirements**
>
> Record these decisions in the owner decision record.
>
> Keep the mandatory G1 power-loss and full-pool emergency revocation drills and G2 Android measurements.
>
> Implement only these approved improvements within B3. Perform targeted regression tests, differential checks and
> independent security review.
>
> Avoid unnecessary architectural changes and dependencies.
>
> Do not merge B3, start B4, generate production keys, deploy, restart services or publish releases without my
> explicit approval.
>
> Push the final branch and provide the updated commit hash and consolidated technical and security report.

## The decisions and where they live

| # | Decision | Where |
|---|---|---|
| D1 | Manual import ends the hold only through an explicit, authorized, local administrative action (`pocold presence-import --end-hold`). It runs after full verification and needs no check-in, so observer and non-mining nodes can use it without disclosing an address. There is no RPC endpoint. | VA-SPEC §8.19 item 11; KEYS.md "Ending the hold by hand"; `node/presence/admin.rs`, `State::end_hold` |
| D2 | The administrative import requires: full cryptographic and state verification, expiry and future-time checks, no rollback, no other document at an accepted sequence, an `issuedAt` at most 100 days old, a freshness floor from fully verified held configurations only, one-time atomic processing with replay protection, and an audit record by document SHA-256. | VA-SPEC §8.19 item 11 |
| D3 | The 100-day rule and the administrator's acknowledgement do not, even together, prove that the imported document is the latest publication. | VA-SPEC §8.19 item 11; KEYS.md; `store::ADMIN_MAX_AGE` |
| D4 | The 16 MiB state-file bound and the `pocol-presence-state-v1` schema are kept. The schema is kept only on the condition that no production release has used the previous format, and none has, since B2 and B3 ran in no release. | VA-SPEC §8.19 items 8 and 9 |
| D5 | The streaming codec and single-pass recovery (A and B) are implemented, with byte-identical encoding and unchanged acceptance rules, error codes and guarantees. The A13 state term drops from 256 MiB to 64 MiB, validated by a measurement that covers every recovery path. Further optimizations wait until measurements justify them. | VA-SPEC §8.19 item 8; `beacon::STATE_PEAK` |
| D6 | Re-checks are scoped to the condition each candidate waits for. Recent notices are verified in full and applied ahead of a catch-up, without moving the cursor and without adopting configurations out of order. Bounded progress figures appear in the status. | VA-SPEC §8.19 items 4 and 12 |
| D7 | Beacon-carried root rotations and any expansion of observer privileges through the beacon stay prohibited. | VA-SPEC §8.7, §8.19 (unchanged) |
| D8 | The G1 power-loss drill and the full-pool emergency revocation drill stay mandatory before production enablement. | VA-SPEC §8.19 item 13 |
| D9 | G2 validates the memory figures on actual Android devices. | VA-SPEC §8.19 items 8 and 13 |
| D10 | Only these improvements are made within B3, with no new dependency. Nothing is merged, deployed, restarted or released, and no production key is generated without explicit approval. | this record |
