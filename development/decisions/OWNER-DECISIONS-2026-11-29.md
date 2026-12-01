# Owner decisions (2026-11-29): live map, Stage 4 PR B1 and its security rules

Status: **decisions given by the owner on 2026-11-29**, in two messages of the working session of that day: one after
PR #129 (D1, the live-map contract) was merged, and one after the final report on PR #130 (B1, presence specification
and golden vectors). This record states what the owner decided and where each decision lives. It records no approval
the owner has not given: no deployment, release, production restart or consensus change is approved here, and B2
starts only after the owner confirms the merge of B1 (D9).

The decisions are numbered D1 to D9 within this record; cite them with the date ("owner decision 2026-11-29 D7"),
since other records number theirs D1 to D7. The presence specification is
[VA-SPEC §8](../VA-SPEC.md); the approved architecture it implements is revision 4,
[STAGE4-GLOBAL-GEOLOCATION-ARCHITECTURE.md](STAGE4-GLOBAL-GEOLOCATION-ARCHITECTURE.md), as amended by revision 5,
[STAGE4-REVISION5-AND-IMPLEMENTATION-PLAN.md](STAGE4-REVISION5-AND-IMPLEMENTATION-PLAN.md), both kept byte for byte with
[SHA256SUMS.txt](SHA256SUMS.txt).

## The owner's words (verbatim)

After the merge of PR #129:

> Owner decisions:
> * D1 deployment is deferred.
> * Keep network node counts without two-epoch confirmation.
> * Allow a single consenting miner to appear on the country map.
> * Accept the residual geographic re-identification risk, provided it is explicitly disclosed and the miner gives
>   informed consent.
> * Keep the old Operator Reporters disabled.

During the review of PR #130:

> I also approve preserving the original Revision 4 and Revision 5 documents under development/decisions/, with a
> SHA256SUMS.txt file, subject to checking that they contain no secrets or sensitive operational information.
> Preserve their original bytes and hashes.

After the final B1 report:

> I approve all six B1 security and architectural decisions A–F, including the explicit restriction of the Revision 5
> beacon to prevent expansion of observer privileges and federation.
>
> Additional implementation requirements:
> * Measure actual memory consumption at peak load in B5 and D2, including all nonce storage and container overhead.
> * Ensure bounded memory and persistent replay protection across restarts.
> * Never weaken replay protection silently when resource limits are reached.
> * Verify that listed observer keys remain revocable when the unlisted revocation limit is exhausted.
> * Test recovery, key rotation and revocation under adversarial conditions.
> * Keep Arabic user-facing consent and disclosure texts supported, regardless of the ASCII-only signed configuration
>   format.
>
> Record these approvals in the owner decision record.
> B1 is approved for merging, subject to preserving the reviewed specification, vectors and original architecture
> documents.
> Do not start B2 until I confirm the merge. Do not deploy, publish releases, restart production services or modify
> consensus.

## Decisions

1. **D1: the D1 deployment (live-map contract, PR #129) is deferred.** The merged code is not installed on the
   explorer host until the owner approves a deployment. Consequence recorded in VA-SPEC §8.14: no observer may be
   enabled and no miner located (gate G5) before D1 is deployed (revision 5 §5.2 item 6).
2. **D2: network-node counts stay without two-epoch confirmation.** Only located-miner appearances and rises wait for
   two consecutive 30-minute epochs (revision 5 §5.2 item 3); the network-node layer keeps today's rules.
3. **D3: a single consenting miner may appear on the country map** (revision 5 decision 11), under the live-map
   contract: located-miner counts only, fixed 30-minute epochs, no per-country blocks, rewards, activity or
   "connected" (VA-SPEC §8.14).
4. **D4: the residual geographic re-identification risk is accepted, provided it is disclosed explicitly and the miner
   gives informed consent.** The risk: for a country with one located miner, the published counts together with
   public chain data let third parties infer that miner's country and keep their own history of it (revision 5 §5.2
   item 5). The disclosure is revision 5 §5.3 (PR D5); consent is explicit, never pre-selected, and asked again when
   the disclosure version changes (VA-SPEC §8.13).
5. **D5: the old Operator Reporters stay disabled** (revision 4 §2; removed in phase 4).
6. **D6: the approved revision 4 and revision 5 documents are kept byte for byte in `development/decisions/` with
   `SHA256SUMS.txt`.** Before they were added they were checked: no secrets, keys, passphrases, tokens, credentials,
   server IP addresses or personal data; the only host names are public ones. The vector self-check
   (`prototypes/pocold/tests/presence_vectors.py --check`, run in CI) refuses any change to either document, to
   `SHA256SUMS.txt`, or to the hashes VA-SPEC §8 cites:
   - revision 4: `eade432f64c17e7dddcdc14bfa0b9606175cfc63fbebad6827433e02fd2be16e`;
   - revision 5: `d36e8510688982318479b4efba0c50eb2e9801013094d99f6eb293251c17eeb3`.
7. **D7: the six B1 security and architectural decisions A to F are approved** (VA-SPEC §8.17), including the
   explicit restriction of the revision 5 beacon so that it cannot expand observer privileges or federation:
   - **A. Beacon non-expansion beyond revision 5's text** (§8.17 items 8 and 21; VA-SPEC §8.7 rules 3 to 10): a
     configuration from the beacon may not un-revoke an entry, lower `activeFrom`, add an endpoint, raise a tier from
     federated to trusted, change an entry's operator or label, switch `federatedInDraw` on (this overrides revision
     5's "change policy within the compiled bounds"), add a configuration URL or aggregator, or lower
     `geoip.minRelease`. With no baseline the beacon adopts nothing.
   - **B. Batch delivery and replay protection** (items 11 and 23; §8.12): `batch-stale`, `batch-replay` with
     `batchSeq` increasing per (observer, key) across restarts, one unacknowledged batch at a time, `duplicate`,
     `observed-stale`, and sNonces kept until `notAfter` + the compiled maximum `freshSec`.
   - **C. The bound of 1,024 unlisted revoked keys per root epoch** (item 18; §8.6): notices for listed keys are
     always accepted.
   - **D. An observer key belongs to one entry only** (item 6; §8.4).
   - **E. The new compiled bounds** (item 5; §8.4): jitter, freshness, retry cap, the 6-hour to 7-day configuration
     fetch, and the counts of observers, URLs, aggregators and rotation statements.
   - **F. Strict formats** (items 2, 4, 7, 9 and 19): one envelope byte form with every entry verifying, at most 7
     root keys, no port, IP host, user information, query or fragment in URLs, whole-file refusal of a refused IP
     endpoint, at most 16 notices per fetch, and hostnames whose last label starts with a letter.
8. **D8: additional implementation requirements**, binding on the PRs named:
   1. *Memory at peak load* (B5, D2): measure actual memory consumption at the design's peak load, including all
      nonce storage (the sNonce set of about `notAfter` + 11,700 s, ticket ids, batch sequence state) and container
      and interpreter overhead, against the gateway's 256 MB limit and the node's A13 headroom; record the
      measurements in the PR.
   2. *Bounded memory and persistent replay protection* (B5, D2, D4): every replay set and sequence state has a
      stated bound and an A13 term, and survives restarts: the observer's `batchSeq`, the aggregator's last accepted
      `batchSeq` per (observer, key) and its accepted sNonces within their retention window.
   3. *No silent weakening* (B5, D2, D4): when a replay or nonce store reaches its bound, the component refuses new
      input (or stops accepting from the source concerned) and reports it in its status and metrics; it never
      evicts entries early, skips the check, or accepts unverified input to stay within the bound.
   4. *Listed keys stay revocable* (B2, B3): tests show that a notice for a key listed in the adopted configuration
      is accepted and applied when the unlisted-revocation bound of the epoch is exhausted (B1 vector
      `valid-listed-key-when-full`), through every channel, the beacon included.
   5. *Adversarial recovery, rotation and revocation tests* (B2, B3, B5, B6, gate G1): root rotations walked from
      every point of the chain, root-epoch recovery after two compromised roots, revocation through the beacon in a
      side branch, across a reorg and a restart and in a full pool, revoked keys never re-admitted, superseded
      notices, and a compromised observer key, with the drills of revision 5 §8 G1.
   6. *Arabic consent and disclosure texts* (C1, C2, C3, D5): the user-facing consent choice, the disclosure
      (revision 5 §5.3) and the privacy page stay available in Arabic and English. The signed configuration's
      ASCII-only fields (operator and label) are never the user-facing consent or disclosure text; Arabic text
      comes from the apps' and sites' own localized resources.
9. **D9: PR #130 (B1) is approved for merging**, subject to preserving the reviewed specification (VA-SPEC §8), the
   vectors (`prototypes/pocold/tests/data/presence-vectors.json` and its generator and checks) and the original
   architecture documents. B2 starts only after the owner confirms the merge. No deployment, release, production
   service restart or consensus change is approved.

## Still the owner's to decide

- The D1 deployment on the explorer host (D1), and every later deployment and release.
- Confirmation of the B1 merge before B2 starts (D9).
- The ceremonies and gates of revision 5 §8 (G0 to G5): root keys, observer enrollment with pre-signed revocations,
  DNS records, the publisher account, measurements, the release and the observer enablement.
