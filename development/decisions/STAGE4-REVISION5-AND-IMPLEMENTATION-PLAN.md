# Automatic global miner geolocation: revision 5 and phased implementation plan

**Status: a proposal for the owner's approval. Nothing here has been implemented, released or deployed.**

- **Relation to revision 4.** This document complements the approved-in-principle architecture (revision 4,
  `STAGE4-GLOBAL-GEOLOCATION-ARCHITECTURE.md`, SHA-256 `eade432f…be16e`). Where it differs, this document supersedes
  revision 4; every such change is listed in §7. A consolidated specification is produced in the first
  implementation PR (B1, §9).
- **Code basis.** Main at `ce4b9e6de47706134ea22a5d2b52e78310bf5d2f`, the deployed Mainnet code. No production host was
  contacted.
- **How it was checked.** Every fact comes from an investigation of the code, with each finding checked by a second
  agent. The document itself went through an adversarial review (§12).

## 1. Summary

The owner accepted decisions 1, 3, 5, 6, 7, 8, 9, 12, 13, 14 and 15, and asked for decisions 2, 4, 10 and 11 to be
revised. The assessment of each:

| # | Owner's revision | Assessment | Recommended final form |
|---|---|---|---|
| 2 | 180-day validity, renewal every 90 days, alerts from 30 days before expiry, with a secure, independent emergency channel first | **Feasible, with an on-chain emergency channel.** Signed documents are carried in ordinary transactions, and every node already processes every block. A revocation then normally reaches every synced client within seconds to minutes, not at expiry. Expiry remains the bound only for eclipsed clients (§2.5). | 180 / 90 / 30 days, plus the chain beacon (§2) and revocation notices pre-signed at enrollment. **One knock-on effect:** accepted decision 14 (monthly DB-IP pin) would force monthly signing, so the configuration should pin only a *minimum* DB-IP release (§2.6) |
| 4 | DNS hostnames as well as IP addresses; DNS never establishes trust | **Feasible and simple.** The observer signs a fresh challenge on every connection, covering the miner's nonce and the address the miner actually dialed, and it refuses addresses that are not its own. A DNS redirect then fails. | Hostnames (and IPs) in the signed configuration, a per-connection signed challenge, a strict answer filter, DNS-only records (§3) |
| 10 | Distinguish registered, eligible, actively mining, and online with mining disabled; a check-in must not mean mining; evaluate check-ins with mining off | **Check in only while mining is switched on** (option A). "Actively mining" comes only from on-chain evidence (a share credited within about the last hour), never from presence. "Online with mining disabled" is not observable on the network without extra check-ins, so it is shown only in the device's own wallet. | Option A; four categories with exact definitions (§4); today's misleading "Active, sharing" label is corrected |
| 11 | Show singleton countries on the live map; explicit re-identification disclosure; k = 3 kept for daily block and reward statistics | **Acceptable**, provided the live map shows only located-miner counts in fixed 30-minute epochs, and never per-country blocks, rewards or activity. Those fields identify a lone miner directly. The count of 1 still allows inference with public chain data, a residual risk to be accepted explicitly (§5.2 item 5). | The live-map contract (§5), disclosure text (§5.3), daily statistics with k = 3 unchanged |

The additional requirements are met by the plan in §9: simplicity, no new dependency, the visual identity,
compatibility, preserving wallets, balances, transactions and rewards, a separate Linux registration PR, small PRs, and
Android measurements first (§8).

## 2. Decision 2: long validity with an independent emergency channel

### 2.1 Why a long validity alone is not acceptable

In revision 4, revocation reached clients through two channels: their check-ins with honest observers, and the daily
HTTPS download. A compromised explorer host in model A can withhold both. Until pocol.net is enabled (decision 3), the
only remaining bound is the file's expiry. Raising validity from 45 to 180 days would therefore stretch the worst-case
revocation delay from 45 to 180 days. An independent channel is needed first.

### 2.2 The chain beacon

- **What it is.** A signed document (a configuration or a revocation notice) carried in the calldata of an ordinary
  value-0 transaction.
  - **Destination.** It is sent to a fixed *beacon address* that has no code and no known key, for example the last 20
    bytes of `keccak("PoCol observer beacon v1")`.
  - **Calldata.** A magic prefix, then the document, capped at 64 KiB.
- **Valid today, with no change.** Mainnet accepts it as it is: a transaction may be up to 131,072 bytes, the block
  gas limit is 8,000,000, the pool applies no recipient or calldata filter, and P2P relays it as an ordinary
  transaction.
  - **Gas.** A 3–6 KB document costs about 70,000–120,000 gas under Cancun rules (21,000 + 16 per non-zero byte),
    about 1–1.5 % of a block.
  - **Cost.** About **0.0001 PCOL** per document at a base fee near the floor. A dedicated publisher account funded
    once with about 0.1 PCOL covers hundreds of documents. The faucet cannot send calldata, so it is not used.
- **Authority comes only from the signatures.** The publisher key grants nothing. A forged or replayed document fails
  verification, so anyone may publish a validly signed document, and the owner never has to be online in an
  emergency.
- **What the beacon may change (deliberately narrow).** Nodes adopt from the beacon only:
  - **revocation notices** (§2.4);
  - **configurations that add no observer key** absent from the adopted configuration **and carry no root rotation.**
    Such a configuration may revoke or remove entries, swap active and standby, change policy within the compiled
    bounds, or extend `notAfter`.

  A configuration that adds a key or rotates roots is adopted only through check-ins, the HTTPS download or manual
  import. Two stolen root keys can therefore, through the beacon, revoke (denial of service) or extend existing
  entries, but never introduce a new observer to every node at once.
- **Emergency tip.** `pocol-sign` gains a `--tip` option (it fixes 1 gwei today), so an emergency notice can outbid
  spam in a full pool. This is a small change to a node-local tool.
- **Why not a contract.**
  - **Pointer only:** a contract holding only the latest hash does not distribute the document.
  - **Storage:** storing it would cost about 4.2 million gas per document, permanently consume slot capacity, and need
    Solidity, a deployment, a successor pointer and an on-chain 2-of-3 check.
  - **Calldata:** needs no code and no state.

### 2.3 How nodes read it (node-local, no consensus change)

- **Where.** A new node-local module, `node/beacon.rs`, with small hooks in `node.rs`. No pinned file, no crate, no P2P
  change.
- **A walk, not a peek.**
  - **The problem.** Every block enters through the node's import path. But after a reorg, the blocks of the newly
    canonical branch were imported earlier, while they were not canonical. A scanner that looks only at the newly
    imported block would miss beacon transactions in them.
  - **The walk.** On every new head, and at startup, the module walks the canonical chain from a stored
    (height, hash) cursor to the head. It rewinds the cursor to the fork point when the stored hash is no longer
    canonical.
- **A cheap pre-filter, and nothing is ever dropped.** Only transactions to the beacon address with the right
  prefix and size are parsed. Before any signature is recovered, the reader skips:
  - a revocation for a key that is already revoked. A verified revocation for a key not in the adopted
    configuration is still added to the revoked set, so a later configuration cannot bring it back;
  - a configuration whose sequence is at most the stored one, above the jump bound, or under another epoch;
  - any document whose root entries are not in the current root set.

  Every remaining candidate is verified; no candidate is skipped for budget reasons. An 8M-gas block holds at most a
  few hundred small documents, so this costs an estimated tens of milliseconds, to be measured in G2. On Android the walk may pause at a block
  and resume there, but the cursor never moves past an unverified candidate.
- **Monotone adoption.** A configuration is adopted only with a higher sequence, and a revocation only adds to the
  revoked set. Documents authenticate themselves, so a reorg needs no undo.
- **Start height.** Every node processes every block from genesis; checkpoints only skip re-execution. Each release
  compiles a start height for the scan, and the shipped default configuration covers everything before it.
- **Synced before check-in.** A due check-in requires all three of:
  - the head is less than 180 s old, as the wallet already requires for fees;
  - the beacon walk has reached the head;
  - at least one signed (non-fallback) block lies within the last N blocks, with N set from the measured Mainnet
    signed-block rate (§11). A head reached only through fallback blocks counts as not synced.
- **Map side.** The explorer node's `pocol_presenceVerify` and its local `pocol_presence` lane check observer keys
  against that node's adopted configuration and revoked set, including beacon adoptions. The gateway refuses any
  batch or attestation from a key that node reports as revoked or absent. A beacon revocation therefore takes effect
  on the map within one block of adoption, with no manual install.

### 2.4 Pre-signed revocation notices

- **What is signed at enrollment.** When an observer key is enrolled, the same 2-of-3 signing session also signs a
  **revocation notice** for that key.
  - **Format.** Schema `pocol-observer-revocation-v1`, under its own domain tag `PoCol observer revocation v1`,
    covering chainId, genesisHash, rootEpoch, the hash of the signing root set and the key address.
  - **Acceptance.** It is valid when signed by the threshold of the currently adopted root set: the same epoch, and
    the set reached through the rotation chain.
  - **Renewal.** At every root rotation and every root-epoch release, the ceremony re-signs a notice for every
    enrolled key. The superseded notices are kept, stored apart in the same way, until every configuration signed
    under the previous root set or epoch has expired (≤ 200 days). In an emergency both are published.
  - **Storage.** The notices for an observer's **active** and **standby** keys are stored in **different** places
    (revision 4 §6.4 step 4), so that one theft cannot revoke both. Optionally, each notice is kept in the existing
    98-byte passphrase backup format, with the passphrase at another place.
- **Revoked state.** It is stored atomically with the roots, the epoch and the sequence, and it survives a root-epoch
  reset. A later configuration that still lists a revoked key is adopted, with that entry treated as revoked.
- **Emergency.** The owner, or any trusted person holding a copy, publishes the notice through the beacon. No signing
  ceremony is needed.
- **A notice can only remove trust.** If one leaks, an attacker can only revoke an observer early (denial of service),
  never grant trust. A revoked key is never re-admitted; a replacement observer uses a new key.
  - **In model A**, if both notices of the only observer leak, presence stops until a 2-of-3 ceremony enrolls new keys.
  - **Each extra holder** of a copy can cause that outage alone, so copies are limited to the owner by default
    (§11).
- **Also published** on the explorer and on pocol.net, and served through check-ins, as with revision 4's channels.

### 2.5 Resulting intervals and latencies

| Item | Revision 4 | Revision 5 |
|---|---|---|
| Configuration validity | 45 days | **180 days** (compiled bound 200 days) |
| Routine renewal | Every 4 weeks (~13 sessions a year) | **Every 90 days** (~4 sessions a year, with the yearly root rotation folded into one of them) |
| Expiry alerts | 14 days before | **From 30 days before, daily until renewed** |
| Revocation of an observer key, synced client | ≤ 1 day if pocol.net is enabled, otherwise up to 45 days | Included in the next signed block whose winner does not censor it: normally **seconds to minutes** after it enters the pool (to be confirmed by the signed-block-rate measurement). The delay grows with censoring winners, congestion and runs of fallback blocks. Waiting K_SAFE = 6 blocks (~60 s) is optional |
| Revocation, client not yet synced | Expiry | Once the beacon walk reaches the head, before any check-in (§2.3) |
| Revocation, eclipsed client (and, in model A, also cut off from HTTPS and check-ins by a compromised explorer host) | Expiry (45 days) | Expiry: **180 days**. This is the price of the longer validity |
| Emergency distribution of a replacement configuration | Check-ins and HTTPS | The beacon only for a configuration that adds no key and rotates no roots (for example removing an entry or switching to the standby key). A new observer key or a root rotation still goes only through check-ins, HTTPS or manual import. Either needs a 2-of-3 signing session (unlike the pre-signed revocations) |

**Residual limits.**
- **Fallback blocks.** Unsigned fallback blocks carry no transactions, so inclusion waits for the next signed block.
  How often Mainnet produces signed blocks must be measured.
- **Eclipse attacks.** A node fully cut off from the honest chain cannot learn of a revocation. HTTPS and check-ins
  remain parallel channels, and otherwise the 180-day expiry is the bound.
- **Public and permanent.** The beacon history is public for good, and anyone can copy any signed configuration onto
  it. Any IP-literal endpoint in any signed configuration can therefore become permanently public.
  `pocol-observer-config` refuses IP literals unless the owner passes an explicit flag acknowledging this. Observer
  IPs remain public anyway through their DNS records; hostnames avoid a permanent on-chain history of them.

### 2.6 Knock-on effect on decision 14 (DB-IP updates)

- **The conflict.** Accepted decision 14 pins the monthly DB-IP release by SHA-256 *inside* the root-signed
  configuration. That would force a signing session every month and defeat decision 2.
- **Recommended amendment.** The configuration pins only a **minimum** DB-IP release, `geoip.minRelease`.
  - **Observers** update monthly on their own: any DB-IP Lite release at or above the minimum, and at most two months
    old.
  - **Accepted attestations.** Aggregators accept an attestation only if its `dbRelease` is at least `minRelease`,
    no more than two months older than `observedAt`, and not later than the current month. Any other release is
    rejected and counted against the observer.
  - **Disagreements.** Located attestations that disagree are handled by the normal rules (*conflicting*, or a move),
    whatever their `dbRelease` labels.
  - **Owner work.** No monthly signing session; the minimum is raised at the 90-day renewals. But each observer
    operator (in model A, the owner on the explorer host) still runs the Stage 3 DB-IP update procedure every month,
    and at least every two months to stay within the age limit. This changes only if a separate, reviewed PR adds an
    automated, sandboxed updater.
- **Trade-off.** The release is no longer pinned to a specific file hash. Observers are trusted parties, and each file
  is still checked against its own published hash by the existing Stage 3 tools.

## 3. Decision 4: authenticated DNS hostnames

### 3.1 Why revision 4's protection does not carry over by itself

Revision 4 protected against DNS redirection by allowing only signed IP literals, never addresses learned through DNS.
With hostnames, a DNS redirector can send the miner to its own address R, relay the traffic to the real observer, and
replay the observer's header, which revision 4 signed once per anchor rather than per connection. The protocol must
therefore bind each connection to the observer's key and to the address the miner dialed.

### 3.2 The rule set (replaces revision 4 §7.2 steps 1–7, the presence row of its §7.3, and §7.6)

1. **Endpoints.** Each observer entry lists up to 4 endpoints, each `hostname:port` or `IP:port`.
   - **Names.** ASCII letters, digits and hyphens, at most 253 characters, with no IDN and no trailing dot.
   - **Port.** Always the signed one. No SRV records.
   - **Trust.** DNS is only a routing hint.
   - **Recommended:** hostnames only, so that the signed file and the beacon never publish an IP address.
2. **Resolution on the miner.** The Rust standard library's resolver (`ToSocketAddrs`, already used inside the crate
   by `site.rs`; no new crate), run only on the check-in thread, under one deadline for the whole round.
   - **Accepted answers:**
     - IPv4 public unicast;
     - IPv6 native unicast in 2000::/3 for which `net::group_of` returns a group, excluding 6to4 (2002::/16) and
       Teredo (2001::/32). This also refuses documentation ranges and the non-global parts of 2001::/23;
     - `64:ff9b::/96` only when the embedded IPv4 is public.
   - **Refused answers:** everything else, including private, loopback and SIIT forms and 200::/7.
   - **Dialing.** At most 4 addresses, each with a 5 s connect timeout.
   - **Lookups.** Only while a check-in is due (§4.2). The address that last produced a verified challenge is cached,
     and the name is re-resolved only after a failure, a "not my address" answer, or 24 hours.
3. **Per-connection key proof, bound to the dialed address X.**
   1. **Miner:** `Hello {v, cNonce, X, opaque ticket?}`.
   2. **Observer:** after admission, it checks X against **S**, its *local* list of its own public IP:port values
      (plus the `64:ff9b::/96` form of its IPv4). A mismatch is refused with no signature, and charged to the source
      group.
   3. **Observer:** `Challenge {chainId, genesisHash, observer id, key address, configSequence, anchor, notAfter,
      sNonce, sig}`, signed under a **new tag**, `PoCol presence challenge v1`, over cNonce, X, sNonce and the other
      fields.
   4. **Miner:** checks that the id and key match the configuration entry whose name it resolved, that cNonce and X
      are echoed, that the signature is valid, and that the challenge is fresh. Otherwise it closes without revealing
      anything.
   5. **Miner:** `Presence {record, sig}`, followed by an unsigned `Result`.
      - **The signature.** `sig` signs `keccak(0x19 ‖ "PoCol presence v1" ‖ 0x0a ‖ chainId ‖ genesisHash ‖
        challengeDigest ‖ record)`, where challengeDigest is the digest the observer signed.
      - **What it replaces.** Revision 4 §7.2 steps 1–7 and the presence row of its §7.3.
      - **Observer check.** It accepts Presence only for the sNonce it issued on this connection, once, within 2 s.
      - **Attestations** carry the fields needed to recompute challengeDigest. X is the observer's own address, never
        the miner's.
4. **Why a relay fails.** A relay R that forwards X unchanged is refused, because X (R's own address) is not in S. A
   relay that rewrites X breaks the echo, so the miner closes before sending Presence. Only a party on the route to
   the observer's real address can still relay, which is the limit already stated in revision 4.
5. **Observer deployment.**
   - **Addressing.** A direct public IP, or a 1:1 cloud NAT with S configured locally. Only pass-through layer-4 load
     balancing that preserves the client's source IP; no proxying balancer, PROXY protocol or Cloudflare Spectrum.
   - **One instance per observer id.** It has a static IPv6 address and a native AAAA record next to the A record, so
     that DNS64 does not synthesize addresses.
   - **Startup check.** The observer resolves its own name and warns if no answer is in S.
6. **DNS hosting.**
   - **Records.** `observer1.pocol.net` and the others are **DNS-only** A and AAAA records, never proxied by
     Cloudflare, because check-ins are raw TCP. They point only at dedicated observer addresses, never at a founder
     server or the cPanel origin.
   - **Account.** 2FA on the DNS account.
   - **What a DNS compromise can do.**
     - **Alone,** it can only deny check-ins. It can neither misplace a miner nor learn its record.
     - **Combined with one dishonest observer,** selective denial can leave that observer's report as the only one.
     - **Mitigations.** Evidence from failover observers never counts towards corroboration or a majority. Once there
       is more than one observer, the observer names are spread over at least two independent DNS zones or
       providers.
7. **Simpler operations.** Moving an observer to a new IP becomes a DNS change plus a local S change, with no signing
   session. That fits decision 2's long validity.

### 3.3 Cost

- **CPU.** One signature per Hello that passes the X check, tens of microseconds (to be measured), within revision 4's
  per-group budgets. A Hello needs a completed TCP handshake, so spoofed-source floods cannot force signatures.
- **Ticket.** The ticket in Hello is an opaque id with an expiry and a MAC, so an impersonator learns no record from
  it.
- **Disclosure.** It adds one line: the DNS resolver sees lookups of the observer names.

## 4. Decision 10: eligibility, activity and check-ins while mining is off

### 4.1 Facts that decide it

- **Today's label is wrong.** The explorer's "Active, sharing" figure is `active − inactive`: eligible records
  (status 1, not punished, bond HELD or ACCRUING) with a credited share or a (re)activation within Theta_inact. The
  registration grace period alone keeps a record in it for up to an hour. It is not a mining signal.
- **On Mainnet v3, membership never means activity.** Membership counts every live member (`all_live = true`), so the
  wallet's "in the membership" proves nothing either. The only on-chain proof that a key mined is a **credited share**,
  the registry's `lastShare`.
- **Block wins are not a short-window signal.** A small miner can mine for hours without winning a block.
- **"Online, mining disabled" leaves no trace** on chain or at the gateway. It is observable only if devices check in
  while mining is off, and then only as their own self-report.
- **Engines keep running with mining off.** On Windows and Android every start begins with mining off. Linux
  `pocol start` always mines.
- **Battery.** An Android node with mining off still holds its wake lock and its P2P links. A check-in therefore adds
  little energy, but it is the only network activity that reveals the device's record and IP.

### 4.2 Recommendation: option A, check in only while mining is switched on

A due check-in requires all four of:
- the record is eligible at head;
- the device is in the miner role (on Linux, the `pocol start` service);
- consent is on;
- the node's mining key is armed (`cfg.miner` is set). This covers the apps' mining switch, a completed rejoin, and
  Linux `pocol start`, which sets the key at startup and never calls the apps' switch.

**Why not check in with mining off:**
- **Privacy.** It would send the record and IP of a device that contributes nothing.
- **Battery.** It adds radio activity to an idle node.
- **Purpose.** It adds nothing to a *miner* map.

**The gate covers all network activity.** The daily configuration download, DNS lookups and check-ins all run only
while this gate holds. A device with mining off therefore makes no presence-related contact at all.

**Simplicity.**
- **No second key.** Revision 4's separate "presence key" plumbing is no longer needed: the client uses the armed
  mining key.
- **Messages.** Presence carries no flag (unlike option B); its signature is the one defined in §3.2 item 3.5.
- **Battery gate.** With mining off, presence must add exactly zero.

**Option B, if the owner wants category 4 counted publicly.**
- **What it does.** Check in regardless of the mining state, with a signed one-byte flag (a new tag
  `PoCol presence v2`), labelled "online, reports mining off (self-reported)".
- **Conditions.** In G2, its mining-off cost must stay under 1 %.
- **Not recommended.**

### 4.3 The four categories (gateway and explorer, EN/AR)

| Category | Definition | Source | Shown |
|---|---|---|---|
| **Registered** | Every record (status ≠ 0), broken down into exited and punished | Registry | Network-wide |
| **Eligible** | Status 1, not punished, bond HELD or ACCRUING. Shown as `miners.active`. Today's "Active, sharing" figure (`active − inactive`) is removed or relabelled | Registry | Network-wide |
| **Actively mining (on-chain)** | Eligible, with `lastShare > 0` and `height + 1 < lastShare + thetaInact` (Theta_inact = 360 blocks on Mainnet, about one hour). graceStart is not used, so this is a subset of "eligible and not inactive" by construction. Never derived from presence or block wins | Registry `lastShare` | Network-wide |
| **Located (mining switched on, self-reported)** | A fresh verified presence. Official clients check in only while mining is switched on; the network does not verify this, and it does not show that the device is hashing | Presence | Per country (live map, §5) and network-wide |
| **Online, mining disabled** | Not observable on the network under option A | The device's own wallet only | Not published |

- **Presence never means mining.** A located miner is "located (mining switched on, self-reported)". Only the
  on-chain category is called "actively mining".
- **No separate per-country activity split.** But under option A the located count is itself a signal that mining is
  switched on. For a country with one located miner, its appearances and disappearances show when that miner has
  mining switched on, at 30-minute resolution, and can be matched with its public `lastShare` (§5).
- **Format changes.**
  - **A2 is compatible.** The schema name and existing keys stay, and `eligible` and `sharedRecently` are added
    network-wide. The explorer then shows "Eligible" = `miners.active` and "Actively mining (on-chain)" =
    `sharedRecently`, and drops or relabels the `active − inactive` figure in the marker, panel, table and legend (EN
    and AR).
  - **D1 is not.** It bumps the schema and removes per-country keys, so the gateway and the explorer page ship
    together in one installer run.
- **Window choice.** A window shorter than one hour for "actively mining" is added only after the holders data show
  that single-thread phones earn credited shares often enough.

## 5. Decision 11: singleton countries on the live map

### 5.1 What actually identifies a lone miner

Today's map answer has no miner addresses or ids. But for a country with one located miner, its other figures each
point straight to that miner:
- **Blocks.** The per-country block count over a published 8,640-block window equals that miner's public win count.
- **Rewards.** The per-country cumulative rewards can be compared directly with the public per-address rewards.
- **Activity.** The per-country "inactive" and "connected" values follow its public `lastShare` and its online times.

The count of 1 alone reveals much less.

### 5.2 Live-map contract

1. **Countries shown with any number of located miners, including 1**, with exact counts (decision 11). A "1–2" band
   would add little, because identification comes from correlation with public chain data, not from the count.
2. **No per-country blocks, block share, rewards, activity split or "connected" on the live map.** Blocks and rewards
   by country appear only in the daily closed-day statistics with **k = 3** (unchanged), subject to further privacy
   validation.
3. **Fixed, aligned 30-minute epochs.**
   - **One answer per epoch.** It is computed once and served to every client until the next epoch; the time stamp is
     rounded to the epoch; sources show only their kind, name and freshness.
   - **Stable appearances.** A country appears, or a count rises, only after two consecutive epochs agree. A decrease
     is shown at the first epoch that computes it. Only the previous epoch is needed, and no per-miner history.
4. **Nodes stay separate.** Network-node counts remain a separate layer, under today's rules.
5. **Prohibited, as before.** PoCol never stores or publishes raw IPs, precise locations, miner-to-country lists or
   per-miner location histories. The answer contains counts only.
   - **The residual risk.** For a country with one located miner, the published per-epoch counts together with public
     chain data let any third party infer that miner's country and keep its own history of it.
   - **The owner's choice.** Accept this explicitly in the decision record (recommended, since decision 11 asks for
     singleton countries), or choose a mitigation such as a longer membership window for small counts (§11).
6. **Order of work.** These field removals ship **before** any miner can be located (PR D1, §9).
   - **Today's state.** Mainnet runs with reporters disabled, so no miner is located now. This is UNVERIFIED on the
     host. If a reporter is in fact installed, this PR is urgent.
   - **Deployment.** The answer's schema changes, so the gateway and the explorer page ship together in one installer
     run.

### 5.3 Consent disclosure (draft, English; Arabic translation reviewed with the texts PR)

> **Share your miner's network country (optional).** If you turn this on, while mining is switched on, this device
> connects about every 10 minutes to observers listed in PoCol's signed configuration. Each time, they see this
> account's miner address together with this device's public IP address. They keep only the country, and never store
> the IP address. Your DNS resolver also sees the observer names this device looks up.
>
> The explorer map then counts your miner in that country, **even if it is the only miner there**. Block winners and
> mining rewards are public on the blockchain. So anyone may be able to work out that your miner address, and the
> wallet that receives its rewards, is in that country, especially where few miners are located. They could also keep
> their own record of when it appears on and disappears from the map.
>
> About once a day, while this is on and mining is switched on, this device also downloads PoCol's observer list
> over HTTPS with no account or miner identifier. That web host (and, for pocol.net, its CDN) sees your IP address and
> may log it under its own retention. Observers are run by PoCol, or by partners under written terms; [federated
> observers only if later enabled].
>
> For each closed UTC day, PoCol permanently publishes blocks and rewards per country for countries with at least 3
> contributing miners. With the public block winners, these totals can still help link your miner to its country. To
> compute them, the explorer keeps in memory, for about a day, which miners contributed in each country.
>
> The country is that of your internet connection, which a VPN, proxy or mobile carrier can change. It is not
> necessarily where you are. No GPS or precise location is ever used. The map's appearances also show when your miner
> has mining switched on.
>
> You can turn this off at any time. Your miner then stops being counted on the live map within about one hour with
> the 10 / 30 setting (about 75 minutes with 15 / 45). Daily statistics already published, and copies others have made
> of earlier maps, are not removed.

The same points go on pocol.net's privacy page, in English and Arabic. The page's current sentence "the map shows only
the number of miners per country" is already inaccurate today, because the code also publishes per-country blocks and
rewards, so it is corrected in D1, which can be deployed early. D5 adds the §5.3 points, published no earlier than G5.

## 6. Additional requirements

| Requirement | How it is met |
|---|---|
| As simple as possible | Option A removes the separate presence key and mining-off check-ins. The beacon is plain calldata with no contract. Hostnames need only the standard library. The live map loses fields rather than gaining a threshold. The DB-IP pin becomes a minimum |
| No unnecessary dependencies | No new crate and no pinned file. Platform TLS (decision 3). Only system prerequisite: `curl` on Linux, which the installer checks |
| Visual identity | Explorer and app changes reuse the existing CSS, components, colours and fonts. Every UI PR attaches English and Arabic screenshots at 1440 px and 360 px |
| No raw IPs, precise locations, miner-to-country lists or identifiable location histories | None are stored or published. The live map publishes counts only. **Residual:** for a country with one located miner, third parties can infer its country and keep their own history from the counts and public chain data. This is accepted explicitly, or mitigated (§5.2 item 5) |
| Consensus and network compatibility | No consensus, mining, reward or P2P change. The consensus guard must show no lock change in every PR. Beacon transactions are ordinary valid transactions. Old clients keep working |
| Wallets, balances, transactions and mining rewards preserved | No state migration. New files only (`presence.json`, `incoming/`, the configuration, revoked set and beacon cursor). The holders database schema and contents are unchanged. D3's hooks run after the holders transaction commits, or catch every exception and mark the day *incomplete*; they never abort or delay a holders transaction. D3's tests show identical holders answers (balances, rewardsWei, history since block 42911) with the hooks enabled, disabled and failing, across reorgs, restarts and gaps. Every deployment runbook backs up the holders and transaction databases and checks the rewards history since block 42911 |
| Linux registration as a separate PR | PR A1 (§9), independent of geolocation |
| Small, independently reviewed and tested PRs | 17 PRs (§9), each with its own tests and review, and each mergeable without enabling any user-visible behaviour |
| Android measurement before production rollout | Gate G2 (§8) blocks the release |

## 7. Changes to revision 4, consolidated

| Revision 4 | Revision 5 |
|---|---|
| §6.2 bound `notAfter − issuedAt ≤ 45 days`; §18 #2: 45-day validity renewed every 4 weeks | ≤ 200 days compiled; 180-day validity, renewal every 90 days, alerts from 30 days before expiry (§2.5) |
| Two refresh channels (check-ins, HTTPS) | Three: check-ins, HTTPS and the **chain beacon** (§2.2–2.3); plus pre-signed revocation notices (§2.4); clients check in only when synced |
| §6.2 `geoip: {release, sha256}`, decision 14 monthly pin | `geoip.minRelease`, raised at renewals; observers keep running the monthly DB-IP update procedure, with no signing session (§2.6). Decision 14 needs the owner's amendment |
| §7.2 steps 1–7, §7.3 presence row | Per-connection challenge; Presence signed over the challenge digest; new tag `PoCol presence challenge v1`; tag `PoCol observer revocation v1` (§2.4, §3.2) |
| §6.2 endpoints IP literals only; §7.2 steps 1–5; §7.6 "Endpoints are IP literals" | Hostnames or IPs; per-connection signed challenge bound to X; tag `PoCol presence challenge v1`; answer filter; NAT64 only under `64:ff9b::/96` (§3) |
| §12.1 check-ins whether or not mining is switched on; separate presence key | Check-ins only while the mining key is armed; no separate key (§4.2) |
| §9.3 activity from presence or "Active, sharing" | Four categories; "actively mining" only from `lastShare` (§4.3) |
| §9.3 and §18 #11: live map k = 3, refreshed at most every 30 min | Live map with no k threshold, 30-minute epochs with two-epoch confirmation for appearances and rises (decreases shown at once), no per-country blocks, rewards or activity; daily statistics keep k = 3 (§5) |
| §14 threat row, two compromised roots | Through the beacon they can revoke (denial of service) or extend existing entries, never introduce a new observer (§2.2) |
| §6.3 map-side revocation needs an owner install | Beacon-fed: `pocol_presenceVerify` uses the explorer node's adopted configuration and revoked set (§2.3, D6) |
| §9.2 pinned and previous DB-IP release with `changeoverUntil` | The `minRelease`, age and month rule (§2.6) |
| §11.3 measurement runs | Gate G2 (§8) |
| §15 observer installer | D6; D4 only for remote hosts |
| §12.2 disclosure | §5.3 text: only while mining is switched on; singleton re-identification; DNS; and revision 4 §12.2's items on the HTTPS download, observer operators, daily statistics and the in-memory *k* set |

## 8. Gates before production

| Gate | Content | Blocks |
|---|---|---|
| G0 Decisions and ceremonies | Owner decision record for the final values; root-key ceremony (§6.4 of revision 4); observer-key enrollment with pre-signed revocations; DNS-only records for `observer1.pocol.net`; publisher account funded | The release (G3) |
| G-early | A2 and then D1 deployed on the explorer independently of the client release, each with owner approval. At once if an operator reporter is found installed on Mainnet | — |
| G1 Devnet integration | All PRs merged except D4, which is required only before model B. A multi-node devnet with Linux, Windows and Android devices. Drills: a pre-signed notice published from sealed storage, after which every client and the aggregator stop using the key; a beacon configuration that removes an entry, after which clients and the aggregator stop using that key; a notice published into a full pool (with `--tip`); a beacon in a side branch; a restart. DNS redirection and replay tests; a restart and rewards-gap drill for attribution | G2 |
| G2 Measurements | **Android:** a low-end and a mid-range arm64 device, Android 8 and a current version; Wi-Fi and LTE; screen off, Doze, Battery Saver and Data Saver. **Runs:** mining on with presence off (the baseline) against presence on at 10 / 30 and at 15 / 45; mining off with presence on against presence off, which must show no added traffic or wake-ups under option A, or stay under 1 % under option B. Runs are interleaved, with at least 3 repeats per condition. **Measures:** per-UID radio, CPU, wake-ups, bytes, and the beacon catch-up time. **Windows and Linux:** 24-hour soak. **Acceptance** as in revision 4 §11.3. The final interval is chosen here | The release (G3) |
| G3 Release | One signed client release for Linux, Windows and Android, with the default configuration and the beacon start height; the usual signing ceremony | G4 |
| G4 Explorer deployment | Owner-run installer with backups of the holders and transaction databases and a check of the rewards history | G5 |
| G5 Observer enablement | The explorer host's observer on and its firewall opened; founder servers opt in one at a time (`pocol presence on`), each with its own approval | Model B later |

## 9. Phased implementation plan

Every PR is node-local, or limited to the gateway, explorer, apps or deployment. Every PR has:
- CI green, including the consensus guard showing **no lock change**;
- its own tests;
- an independent review;
- the owner's approval to merge;
- no user-visible behaviour enabled by merging alone.

Nothing is deployed until the owner approves each deployment.

| PR | Scope | Main files | Tests | Depends on |
|---|---|---|---|---|
| **A1** | **Linux miner registration (separate PR):** `pocol register status / quote / confirm`; `pendingVictims` in `pocol_getRemovable`; optional `--reward-address`; README and pocol.net Linux mining section | `bin/pocol.rs`, `wallet.rs`, `launcher.rs`, `rpc.rs`, docs | Unit tests; a devnet end-to-end registration while the service runs; refusal cases | — |
| **A2** | Explorer activity labels (decision 10): "Eligible" = `miners.active`, "Actively mining (on-chain)" = `sharedRecently`; the `active − inactive` figure removed or relabelled in the marker, panel, table and legend (EN/AR); new `eligible` and `sharedRecently` fields, network-wide | `pocol_geoip.py`, `explorer_api.py`, `pocol-insights.js` | Gateway tests, browser tests in EN and AR, screenshots | — |
| **D1** | Live-map contract (decision 11): drop per-country blocks, rewards, activity and "connected"; 30-minute epochs with two-epoch confirmation for appearances and rises (decreases shown at once); schema bump; privacy page correction | Gateway, `explorer_api.py`, `pocol-insights.js`, `privacy.js`/`.html` | Schema tests, privacy page tests, screenshots | A2 |
| **B1** | Specification and test vectors only: check-in protocol, configuration, revocation notice, beacon calldata prefix, signing domains, golden vectors (including challengeDigest) | VA-SPEC, `tests/data` | Vector self-checks | — |
| **B2** | Signed configuration and revocation-notice library (parse, verify, rotation chain, anti-rollback, expiry, clock rule, bounds, revoked set) and the owner tool `pocol-observer-config` (`sign`, `combine`, `verify`, `revoke-notice`; refuses IP literals without an explicit flag); `pocol-sign --tip`; KEYS.md root-key procedure, beacon publication runbook, publisher account, sealed notice storage | `node/presence/config.rs`, `bin/pocol-observer-config.rs`, `bin/pocol-sign.rs` | Unit tests against the B1 vectors | B1 |
| **B3** | Chain beacon reader: cursor, reorg rewind, catch-up at startup, monotone adoption | `node/beacon.rs`, `node.rs` hooks | Unit tests; devnet tests with a beacon in a side branch and a restart; a test that a value-0 call to a codeless address creates no account | B2 |
| **B4** | Rust GeoIP reader for the existing `POCOLGEO` format | `node/geoip.rs` | Cross-checks against the Python reader's vectors | — |
| **B5** | Observer mode, off by default: listener, per-connection challenge, X check, eligibility snapshot, attestations, dispatch lane, `pocol_presence`/`pocol_presenceVerify` checked against the node's adopted configuration and revoked set (a test shows a beacon revocation is honoured), A13 terms, `pocold run` options | `node/observer.rs`, `rpc.rs`, `resources.rs`, `main.rs` | Adversarial tests: replay, relay with X kept and rewritten, wrong or revoked keys, floods. No IP in tables, logs or the address book | B2, B3, B4 |
| **B6** | Check-in client, off unless consent is given: scheduler gated as in §2.3 (synced) and §4.2, sticky sets, DNS resolution and filter, failover, tickets, configuration fetch, incoming-file pickup; `presence.json`, `set_presence`, `pocol presence on\|off` | `node/presence/client.rs`, `wallet.rs`, `launcher.rs`, `bin/pocol.rs` | Unit tests; devnet tests against a B5 observer; a test that nothing is sent with mining off | B3, B5 |
| **C1** | Windows app: consent choice in the role switch, Settings toggle, configuration import, daily HTTPS download only while the §4.2 gate holds; EN/AR string infrastructure | `prototypes/pocol-windows` | UI tests, screenshots; a test that nothing is fetched with mining off | B6 |
| **C2** | Android app: the same, with the HTTPS download in `NodeService` (only while the §4.2 gate holds) and EN/AR resources | `prototypes/pocol-android` | Host-JVM tests, screenshots; a test that nothing is fetched with mining off | B6 |
| **C3** | Linux: `install-linux.sh --presence on\|off`, the sandboxed download unit and timer, run only while the engine's `fetch-wanted` marker exists (written only while the §4.2 gate holds), the `curl` check, README upgrade steps | `deploy/standalone` | Installer tests; a test that nothing is fetched with the service stopped, mining off or presence off | B6 |
| **D2** | Gateway evidence store, placement rules, unknown categories, loopback intake | `pocol_geoip.py`, `gateway.py`, `explorer_api.py` | Gateway tests with recorded attestations | D1, B5 |
| **D3** | Attribution on ingest; separate counters database; daily closed-day statistics with k = 3; restart, gap and reorg handling | `pocol_holders.py` hooks, a new counters module | Tests for reorgs, restarts and gaps; preservation of the holders database | D2 |
| **D6** | **Explorer-host observer setup (model A).** `install_observer_node.py`: observer mode, the check-in port (IPv4 and IPv6), the observer key as an encrypted credential, firewall steps, `check_args` and its tests. Publication of `/observers.pocol.json` on explorer.pocol.net. The gateway takes the adopted configuration and revocations from its local `pocold` over loopback and drops attestations from revoked or unknown keys. Operator-reporter placement removed | `deploy/explorer`, gateway | Installer tests, gateway tests | B3, B5, D2 |
| **D4** | Remote intake `/api/presence-batch`, the push agent and the installer for remote observer hosts. Needed only for model B, so it can follow later | Gateway, `deploy/explorer` | Intake tests | D6 |
| **D5** | Texts: explorer EN/AR, privacy page, app disclosure strings (§5.3); MINERS-MAP-HOLDERS | Websites, apps | Text tests, screenshots | D2, C1, C2, C3 |

**Suggested order.**
1. A1, B1 and A2 in parallel; D1 after A2. A2 and D1 can be deployed early (G-early).
2. B2 → B3; B4; then B5 → B6.
3. C1, C2 and C3 in parallel.
4. D2 → D3 and D6; then D5.
5. D4 when model B is planned.

Then gates G0 to G5.

**Releases.** A1 can ship in the next client release on its own. All B and C PRs, and D5's app and CLI disclosure
strings, ship together in the single signed release of G3.

## 10. Final decision values for approval

| # | Decision | Status | Final recommended value |
|---|---|---|---|
| 1 | Architecture | Accepted | As revision 4, amended by this document |
| 2 | Root keys and validity | **Revised** | 2 of 3 offline keys (revision 4 §6.4); **180-day validity, renewal every 90 days, alerts from 30 days before expiry**. Adopted only together with: the chain beacon, which adopts only revocations and non-expanding configurations (§2.2–2.3); pre-signed revocation notices, re-signed at every root rotation, with active and standby stored apart (§2.4); and the synced-before-check-in rule. Accepted residual: eclipsed clients are bounded by the 180-day expiry |
| 3 | Configuration download | Accepted | HTTPS through the platforms' TLS; explorer URL first, pocol.net once its logging is settled |
| 4 | Observer endpoints | **Revised** | Signed `hostname:port` or `IP:port`. Recommended: hostnames only (`observerN.pocol.net`, DNS-only records); IP literals only with an explicit acknowledgement that they may become permanently public on chain. Trust comes only from the per-connection signed challenge bound to the dialed address (§3) |
| 5 | Observer models | Accepted | One observer now; then a second; then a third |
| 6 | Partner observers | Accepted | None until written terms exist |
| 7 | Federated observers | Accepted | Switch off and disclosure in phase 1 |
| 8 | Consent | Accepted | Explicit, nothing pre-selected; the text updated per §5.3 |
| 9 | Intervals | Accepted | 10 / 30 minutes as initial targets, final after G2 |
| 10 | Eligibility and activity | **Revised** | Check-ins **only while mining is switched on** (option A); the four categories of §4.3; "actively mining" from on-chain `lastShare` only |
| 11 | Geographic publication | **Revised** | Live map shows any country with ≥ 1 located miner (exact counts, 30-minute epochs, no per-country blocks, rewards or activity); daily block and reward statistics keep k = 3; the disclosure of §5.3; the singleton residual risk (§5.2 item 5) accepted explicitly in the decision record |
| 12 | Attribution details | Accepted | K = 60, labels shown, reporter cuts and bond accruals count |
| 13 | Observer buffering | Accepted | ≤ 1 min, ≤ 30 min while the explorer is unreachable |
| 14 | DB-IP updates | **Amendment needed** | Configuration pins `geoip.minRelease`, raised at renewals. Observer operators keep running the monthly DB-IP update procedure, with no monthly signing session (§2.6) |
| 15 | Linux registration | Accepted | `pocol register`, separate PR A1 |

## 11. Open items and limits

**Not yet verified:**
- How often Mainnet produces signed blocks rather than fallback blocks, which sets the real beacon inclusion delay.
- How long the beacon's one-time catch-up takes on Android, and the Android radio and battery cost of check-ins.
  Gate G2 measures both.
- Whether the pocol.net DNS zone is hosted at Cloudflare (the repository only implies it); whether the observer host
  has static native IPv6; how Android's Private DNS behaves for the native library.
- Whether any operator reporter is installed on Mainnet. If one is, PR D1 becomes urgent.
- Whether any consumer other than the explorer page reads `/api/miner-geography.php`; D1 changes its schema.
- How often single-thread phones earn credited shares, which decides whether "actively mining" can use a window
  shorter than an hour.

**Owner choices that remain:**
- Option B for publicly counting "online, mining disabled".
- Exact counts or a "1–2" band on the live map.
- Who, besides the owner, may hold a copy of the pre-signed revocation notices. By default, only the owner, because
  each extra holder can cause an outage alone.
- A longer membership window (for example 24 hours) for countries with few located miners, to blur their online
  times.

**Physical location.** It cannot be established by any network method. The design shows network location and labels
it so.

## 12. Review record

The draft went through an adversarial review against the code. Three reviewers raised 34 findings, and an independent
verifier confirmed 29. All 29 are corrected in this version.
