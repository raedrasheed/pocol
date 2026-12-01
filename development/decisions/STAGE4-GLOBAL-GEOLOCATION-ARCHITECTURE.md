# Automatic global miner geolocation: revised architecture (revision 4)

**Status: a proposal for the owner's decision. Nothing here has been implemented, released or deployed.**

- **Code basis.** Main at `ce4b9e6de47706134ea22a5d2b52e78310bf5d2f`, which has been running on PoCol Mainnet since
  Stage 3 (2026-11-27).
- **Measurements.** Taken in a sandbox. No production host was contacted.
- **What this revision answers.** It builds on revision 3 (the owner's 13 refinements and the comparison of three
  observer models) and adds the owner's 12 follow-up points of 2026-11-27:
  - HTTPS for the configuration download;
  - precise wording on what three observers can and cannot establish;
  - a root-key procedure;
  - registration for Linux miners;
  - a recommended default for each of the 15 decisions (§18).
- **How it was checked.** Every fact comes from investigations of the code, each finding checked by a second agent.
  Revision 3 went through a review round (46 confirmed findings, all corrected). Revision 4 adds a new investigation
  and a further review round (§19).

## 1. Summary

**Decision so far.** The owner agreed in principle to replace the HMAC Operator Reporters with cryptographically
authenticated miner presence check-ins. The Operator Reporters stay disabled for miner geolocation (refinement 13).

**The design in ten points:**

1. **Multi-observer from the start.** Every message, file and table names its observer. Clients, observers and the
   explorer handle any number of observers. On day one there is one; adding more is configuration plus deploy work on
   the server side, never a client redesign.
2. **No observer is permanently trusted by a release.**
   - **The signed configuration.** Observers are listed in a separate **signed observer configuration**, with a
     sequence number, expiry, observer key rotation and revocation. Clients refresh it automatically through two
     independent channels: their check-ins, and a daily **HTTPS** download made with the platform's own TLS. Plain
     HTTP is not used.
   - **What a release ships.** The owner's *root* keys, which can themselves be rotated, and a signed default
     configuration. That default names the initial observer and is replaced by the first newer file.
3. **Proof of identity and location.** A miner's node connects to its assigned observers. It checks each observer's
   signature, and then signs a fresh, single-use challenge with its existing miner key. The observer checks the
   signature against the on-chain registry and resolves the country from the connection's public IP, in-process.
4. **No raw IP kept in the geolocation subsystem.** The observer drops the IP within the connection, at most about
   3 s. Only signed country attestations leave the observer, and the explorer never receives an IP.
5. **No raw IPs and no identifiable per-miner location history.**
   - **Memory only.** The explorer keeps each miner's current evidence in memory for at most 30 minutes.
   - **Attribution at mining time.** Blocks and rewards are attributed when they are indexed, using the evidence valid
     at the block's time, into per-country counters with no miner ids. Nothing is assigned retroactively.
   - **Daily publication.** Only closed UTC days are published, with small countries merged. The live map applies
     the same threshold.
   - **A limit.** Combined with the public block winners, the daily figures can still reveal a located miner's
     country (§10).
6. **10-minute check-ins, 30-minute freshness**, with per-node random scheduling. This is affordable on paper: about
   0.1–0.25 % of an Android node's estimated traffic and about 2 ms of CPU an hour. It must be confirmed by device
   measurements before the values are final (§11).
7. **Explicit consent.**
   - **Apps.** The user must actively choose *On* or *Off* when switching a device to *Wallet and miner*. Nothing is
     pre-selected.
   - **Linux.** The operator runs `pocol presence on` or `pocol presence off`, which shows the disclosure. The
     installer requires that choice, and there is no default.
   - **No administrator.** No approval and no credential is needed per miner.
8. **Untouched.** Consensus, mining, rewards and the P2P protocol are not changed.
   - **No crate, no pinned file.** All new `pocold` code goes into node-local modules, with no new crate and no pinned
     file.
   - **Check-ins** use their own port and protocol.
   - **One system prerequisite:** `curl` on Linux, which the installer checks.
   - **New components:** `pocol register`, `pocol presence`, the owner-only `pocol-observer-config`, a
     standard-library push agent for remote observers, and a sandboxed Linux download unit.
9. **Recommended start.** One owner-operated observer, model A, with everything multi-observer in place.
   - **A second trusted observer** (model B) follows as configuration and deploy steps.
   - **A third** enables majority decisions.
   - **Independent federated observers** (model C) can come later without a new client release, as long as phase 1
     ships the policy switch and the disclosure for them (§13).
10. **Public mining on every platform.** A small `pocol register` command gives headless Linux miners the
    registration path that the Windows and Android apps already have (§12.3).

**Limits that cannot be designed away:**
- **Network location only.** The country is that of the public IP, which VPNs, proxies, Tor, cloud hosts and carrier
  gateways decide.
- **Misplacement is possible.** An observer, or an attacker who controls the route, can put a miner in the wrong
  country, though it cannot impersonate it.
  - **With two observers,** a disagreement is detected, but neither side can be preferred.
  - **With three,** conflicting reports are detected and a 2-of-3 majority decides, under a stated trust assumption
    (§9.2). Three observers still cannot necessarily identify which observer was dishonest, and cannot establish the
    miner's true country.
  - **An attacker on the miner's own access path** produces a consistent wrong country that no observer can tell
    apart from a VPN.
- **Countries are linkable.** Published per-country figures, combined with the public block winners, link a located
  miner to its country.
- **Adoption needs a release.** There is no auto-update, so only miners who install the new release appear.

## 2. Why the Operator Reporters are not used (unchanged conclusion)

| # | Limitation of today's reporters | Effect |
|---|---|---|
| L1 | No miner proof. Any reporter key places *any* registered miner, with its blocks and rewards, in its own country (reproduced in the sandbox). It can also inflate node counts by about 4,600 per report. | Disqualifying |
| L2 | Manual HMAC keys, 1 to 16 reporters. Every key change needs a gateway restart and a Caddy reload. | Disqualifying |
| L3 | Servers only: they need systemd, `LoadCredential` and a loopback RPC. Windows and Android have no RPC. | Disqualifying |
| L4 | Built around the three founder servers. | Conflicts with the goal |
| L5–L9 | Replay after a restart; no scaling beyond about 63 sources; a reversible keyed-id salt; the current country applied backwards; an incomplete privacy page. | All fixed by this design |

Production today: reporters disabled (503), 5 registered miners all Unknown, and 2 network nodes in the US. The
reporter code stays dormant until it is removed in phase 4.

## 3. Facts that constrain the design

Verified in the code at `ce4b9e6d` unless marked.

1. **The P2P protocol cannot carry check-ins.**
   - **Transport.** It is plaintext TCP with a frozen, unsigned 11-item Hello. Version 2 is both the current and the
     minimum version.
   - **Unknown messages.** An unknown message type closes the connection.
   - **Accept-time limits.** Accepting a connection reserves inbound, handshake and per-/16 places before a byte is
     read, and a full node evicts a peer.
   - **Pinned.** The protocol version is in the pinned `identity.rs`. Check-ins therefore use their own port and
     protocol.
2. **The consensus lock.**
   - **Pinned:** `lib.rs`, `identity.rs`, `members.rs`, `hashes.rs`, `Cargo.toml`, the dependency closure and the wire
     golden file.
   - **Free:** the node-local modules `net`, `node` (with its sub-modules declared in `node.rs`), `rpc`, `launcher`,
     `wallet`, `mobile` and `resources`. `main.rs` and `bin/pocol.rs` are not pinned either.
   - **Consequence.** A new crate-root module or any new crate (TLS or Ed25519, for example) would force a re-pin.
   - **Crypto at hand.** secp256k1 signing and recovery are available without a new dependency.
3. **Clients and TLS.**
   - **pocold.** It has no TLS client and does no DNS resolution today. Its only HTTP client is the plain loopback
     JSON-RPC client in `site.rs`. There is no auto-update.
   - **The platforms.** Each already has TLS:
     - Android (minSdk 26) has `HttpsURLConnection` and blocks cleartext by default.
     - The Windows app is built against .NET Framework 4, whose `System.dll` (already referenced) has
       `HttpWebRequest`.
     - Linux servers normally have `curl`, but the installer does not check for it today.
   - **Hosting.** pocol.net (cPanel behind Cloudflare) and explorer.pocol.net (Caddy) both serve HTTPS and redirect
     HTTP to it.
4. **Keys.** Each miner installation holds one secp256k1 key whose address is its registry record.
   - **Storage.** Linux uses a 0600 file or an encrypted systemd credential, Windows uses DPAPI, and Android an
     app-private file.
   - **When the node holds it.** In the apps, the node holds it only while mining is on, although the launcher has it
     on every path. Linux `pocol start` always mines and takes no wallet path.
   - **The observer.** The explorer's observer (`pocold run`) holds no key today; its installer refuses one.
5. **Network configuration.** `network.pocol.json` is unsigned, parsed with `deny_unknown_fields`, and has no version
   or expiry. Changing it needs a manual `pocol upgrade` with the node stopped. No client verifies any configuration
   signature. Release signatures (SSH Ed25519, one key) are checked only by users with `ssh-keygen`.
6. **No setup wizard on any platform.**
   - **The device role** (*Wallet only* or *Wallet and miner*) is a Settings choice stored in `app-mode.json`.
   - **Windows** starts the engine at launch.
   - **Android** starts the node only through *Connect wallet*.
   - **Linux** uses a non-interactive installer.
   - **Languages.** The native apps have no Arabic or localization mechanism yet.
7. **Eligibility.** In consensus terms an eligible miner is on the active list: status 1, not punished, bond HELD or
   ACCRUING. The wallet and the gateway use the same test. Contract-registered records have no private key.
8. **Caps and timing.** At most 24,576 records and 10,000 active members. Block time is 10 s, and a settlement is paid
   D = 4 blocks after its pot.
9. **Holders index.**
   - **Recent blocks.** It keeps per-block winners for 20,000 blocks.
   - **Reward flows.** It keeps them for only 4,096 blocks, merged and keyed by payment height.
   - **Gaps.** An indexing outage longer than about 28 blocks skips those blocks' rewards for good: a rewards *gap*
     that lasts until an operator reset.
   - **Persistence.** Its tip and its rewards high-water mark are persistent.
   - **Gateway network access.** The gateway may reach only localhost, so remote data must be pushed in through
     Caddy.
10. **Measured costs, on x86.**
    - **k256:** signing takes 37–57 µs and recovery 80–121 µs.
    - **Pure Python:** secp256k1 recovery takes about 5 ms per signature.
    - **GeoIP lookups:** 8–13 µs in Python. A Rust reader of the same file format needs no new crate.
    - **ARM:** not measured.
11. **Android today.**
    - **Service and wake lock.** A foreground service with a permanent partial wake lock.
    - **Links.** About 3 links, carrying an estimated 7–14 MB an hour (not measured).
    - **Wake-ups.** About 40 timer wake-ups a second, and one core hashing while mining.
    - **Existing short connection.** A short feeler connection every 10 minutes.
    - **Power and network settings.** No Doze, battery or metered-network handling, and no location permission.
    - **Device checks.** Real-device behaviour has never been measured (F-65).

## 4. What can and cannot be proven

| Claim | Provable? | How |
|---|---|---|
| "This connection is controlled by registry record R" | **Yes** | R's key signs a fresh, observer-issued nonce |
| "This connection's public IP is in country C" | **Yes, as an observation** | The observer sees the TCP source IP and resolves it with DB-IP |
| "Record R mines from country C" | **Network location only** | The two rows above combined |
| "The miner is physically in C" | **No** | VPN, proxy, Tor, cloud host, roaming or a carrier gateway decide the egress IP |

- **NAT, CGNAT, dynamic and mobile IPs.** These work naturally: each check-in is observed afresh, and CGNAT shows the
  carrier gateway's country.
- **IPv6 and NAT64.** Both are supported (§7.6).

## 5. Architecture overview

```
 signed observer configuration ── roots (2 of 3, offline) sign: sequence, expiry, observers, policy, rotation
        │ refreshed by (1) check-in connections and (2) a daily HTTPS download via the platform's TLS
        ▼
 Miner node ──► its 2 assigned observers: header ▸ nonce ▸ miner signature
 (any OS)        observer: resolves the country in-process, drops the IP, signs an attestation
                       │ local observer: loopback │ remote observer: push agent ▸ HTTPS ▸ Caddy
                       ▼
                 Aggregator (explorer gateway): current evidence (≤ 30 min, memory)
                 ▸ attribution when blocks are indexed ▸ per-country counters (no ids) ▸ closed buckets on the map
```

| Role | Who | Holds | Never holds |
|---|---|---|---|
| Config root | The owner: 2 of 3 offline secp256k1 keys (§6.4) | Root keys, offline, as encrypted backups | Observer keys, miner data |
| Observer | A `pocold run` node in observer mode, plus a push agent if remote | The observer key; an IP only within a connection; unsent attestations for ≤ 1 min (≤ 30 min while the aggregator is unreachable) | Any stored IP; attestations after they are acknowledged |
| Miner client | Every miner installation | Its key, the adopted roots and configuration, its consent | Other miners' data |
| Aggregator | The explorer gateway | Current evidence (≤ 30 min, memory); counters with no ids | IPs; per-miner history |

## 6. Signed observer configuration (refinement 2)

### 6.1 Options compared

| | (a) A field in `network.pocol.json` | (b) **A separate signed observer configuration** | (c) An ordinary on-chain registry contract |
|---|---|---|---|
| Old clients | Refuse the file (`deny_unknown_fields`) | Not affected | Not affected |
| Authenticity | Unsigned | 2 of 3 root signatures | The admin key's transactions; no multisig exists in the repo |
| Update | Manual `pocol upgrade`, node stopped | Automatic: check-ins and a daily HTTPS download; manual import as a fallback | Automatic, through chain sync |
| Revocation reaches clients | Manually | Within about one day through the HTTPS download while a host that is not compromised serves the newer file (in model A, pocol.net once enabled, §6.5), or sooner at a check-in with an honest observer; otherwise at expiry (≤ 45 days) | At the next block, once the node is in sync |
| Works while syncing | n/a | Yes | Stale or absent until synced |
| Upgradability | n/a | Format version | Immutable code under Cancun, so a successor pointer is needed |
| Lock and consensus | Ties observers to the network binding | None | None |
| Verdict | **Reject** | **Recommend** | Optional later mirror, never the authority |

### 6.2 Format (draft)

The file `observers.pocol.json` is kept to a few KiB; its hard cap is 64 KiB.

```
{ "body": "<canonical JSON string>", "signatures": [ { "root": "0x…", "sig": "0x…65 bytes" } ] }
body = { schema "pocol-observers-v1", chainId, genesisHash, rootEpoch, sequence (u64), issuedAt, notAfter,
         roots: { threshold 2, keys: [3 addresses] },
         rotation: [ … chain of root-rotation statements since the releases' compiled root set … ],
         policy: { intervalSec 600, jitterSec 120, freshSec 1800, observersPerCheckin 2,
                   retryCapSec 300, federatedInDraw false, majorityAt 3, configFetchSec 86400 },
         geoip: { release "YYYY-MM", sha256, changeoverUntil },
         configUrls: [ "https://explorer.pocol.net/observers.pocol.json" ],
                       ← "https://pocol.net/downloads/observers.pocol.json" is added once enabled (§6.5, §18 #3)
         observers: [ { id, operator, tier "trusted"|"federated", keys: [active, standby],
                        endpoints: ["IP:port"], label "host name, for display only",
                        activeFrom, notAfter, revoked } ],
         aggregators: [ { id, url } ] }
```

- **What is signed.** Each signature covers `keccak256(0x19 ‖ "PoCol observer config v1" ‖ 0x0a ‖ body bytes)`.
- **Verification order.**
  1. **Rotation chain.** First the rotation chain is verified from the adopted root set. Each rotation statement is
     signed by the threshold of its old set and of its new set. It contains chainId, genesisHash, rootEpoch, the
     hash of the old set, the new set and its threshold, and a statement index, under the configuration domain with
     its own schema tag.
  2. **Before any configuration signature is recovered.** Every `root` entry must be in the resulting set, with no
     duplicates and no more entries than that set has. High-s signatures are refused.
  3. **Root epoch.** The stored root epoch is never lowered. A binary with a lower compiled epoch keeps using the
     stored roots.
- **Compiled bounds in the client.** The configuration can tune the schedule and the observers, but cannot make a
  phone flood or keep a file alive indefinitely:
  - interval 5 to 60 minutes;
  - freshness at most 3 intervals plus jitter;
  - `notAfter − issuedAt` at most 45 days;
  - root threshold at least 2;
  - `sequence` at most the stored sequence plus 2^32;
  - file size at most 64 KiB, on every path (check-in, download and import).
- **Endpoints are IP literals.** Clients connect only to signed IP literals, and a host name is a display label only.
  The IPs are those of dedicated observer services, never of founder servers. Every endpoint in a published or shipped
  file becomes public.

### 6.3 Trust anchors, distribution, rotation and revocation

- **What a release carries.**
  - A compiled root epoch with its root set (3 addresses, threshold 2).
  - A signed default `observers.pocol.json`, re-signed just before each release and valid for at most 45 days.

  A device installed after the default has expired gets the current file through the HTTPS download (or manual
  import) before its first check-in.

  On Android it is compiled into the binary or placed in the APK resources.
- **Two automatic channels.** The file authenticates itself, so its integrity never depends on the transport or the
  server.
  1. **Check-ins.** The observer header advertises its configuration sequence. A miner with a lower sequence fetches
     the newer file in a separate exchange on the same connection.
     - **Rate limits.** It fetches at most once per advertised sequence per observer, and waits 24 hours after a
       failed verification.
     - **Expired files.** A client whose file has expired may still connect to the endpoints of its last adopted file
       for this fetch only.
       - **Header check on this path.** It ignores the expiry of the file and of the entry (but not revocation), and
         accepts the entry's active or standby key.
       - **Nothing else is sent.** It never sends a record or a signature, and makes no check-in until it holds an
         unexpired file.
       - **Fallback.** A failed header check ends this path, and the client falls back to the HTTPS download.
  2. **HTTPS download** from **every** URL in `configUrls`, in random order with a short random gap, once a day with
     jitter, and also when the file has expired.
     - **Separate results.** Each response goes to its own incoming file, and the engine adopts the valid file with
       the highest sequence.
     - **Why every URL.** A valid but older answer from one host does not end the attempt, so a host that withholds a
       newer file delays no client by more than a day while another host serves it.
     - **The request.** It sends a fixed `User-Agent: PoCol`, no cookies and no identifier, and accepts at most 64 KiB
       (65,537 bytes read, then refused).
     - **Who does the download.** The platform layer, with TLS it already has (§6.5):
       - Android: `NodeService`;
       - Windows: the wallet app;
       - Linux: a small systemd timer running `curl`.

       It writes the bytes atomically (temp file and rename in the same directory) to
       `<home>/incoming/observers.<n>.json`.
     - **What the engine does.** At its next tick, it opens each file without following symlinks and requires a
       regular file of at most 64 KiB. It verifies each one exactly as in the acceptance rules below, adopts the best
       and deletes them all.
     - **Linux scheduling.** The engine writes `<home>/incoming/fetch-wanted` only while presence is active (consent
       on, record eligible) and a refresh is due (daily, or the file has expired). The Linux download unit runs every
       6 hours with random delay, but only when that marker exists (`ConditionPathExists=`). So it never runs without
       consent, and an expired file is refreshed within about 6 hours.
     - **What pocold needs.** No TLS code and no new crate.
- **Consent gating.** Both automatic channels, including the expired path, run only under the same conditions as
  check-ins (§12.1: miner role and consent on). An installation without consent never contacts `configUrls` or
  observers.
- **Further channels.**
  - **Manual import** in Settings, through a review-then-apply flow like the apps' *Upgrade network*.
  - **Publication** of the file and its SHA-256 on pocol.net and the explorer, for transparency.
- **Acceptance rules.** All of the following must hold:
  - the chain and genesis match, and the root epoch equals the adopted one;
  - it is signed by the threshold of the root set that results from walking the rotation chain from the adopted roots
    (§6.2);
  - `sequence` is higher than the stored one, within the compiled jump bound;
  - `issuedAt < notAfter`, and `notAfter > now`;
  - `issuedAt ≤ now + 10 min`;
  - the compiled bounds of §6.2 hold.

  `now = max(wall clock, timestamp of the synced chain head)`, so moving the clock back cannot extend a file's
  validity. The adopted roots, epoch and highest sequence are stored atomically in the home.
- **Observer key rotation and revocation.**
  - **Routine.** Each observer has an active and a standby key. Rotating means a new file that swaps them or adds a
    standby.
  - **Emergency.** `revoked: true`, or the entry removed.
  - **On clients.** The change reaches them at their next check-in with an honest observer, or at their next HTTPS
    download (≤ 1 day, while a URL on a host that is not compromised is enabled, §6.5), and at the latest when their
    file expires (≤ 45 days).
  - **On the map.** It takes effect once the owner installs the new file on each aggregator host, or pushes it to the
    aggregator's root-signed configuration route (§15).
  - **If the aggregator's own host is compromised,** the revocation is installed out of band and the host is treated
    as compromised (§14).
- **Root rotation.**
  - **Signatures.** A file that changes `roots` carries a rotation statement signed by the threshold of the old set
    *and* by the threshold of the new set.
  - **Validation.** The new set must have distinct addresses and a threshold of at least 2.
  - **Missed rotations.** Each file carries the chain of rotation statements since the compiled root set, and
    observers serve that chain on request, so a client that missed a rotation walks the chain.
  - **Releases.** Each release compiles the current set.
- **Root compromise.**
  - **One root key** lost or compromised: rotate with the other two.
  - **Two root keys:** recovery is a client release with a higher root epoch. A higher compiled epoch replaces the
    stored roots and resets the stored sequence, so an attacker who pushed the sequence to its maximum cannot freeze
    clients.
- **Honest statement.** A release must ship some anchor of trust. Here it is rotatable owner root keys, plus a
  replaceable default file naming the initial observer. No observer is permanently trusted.

### 6.4 Root keys: operational procedure

**Principles.**
- **Dedicated keys.** Root keys are dedicated keys, never miner, reward, account or release keys.
- **Plaintext only in RAM.** Each root exists only as passphrase-encrypted backups. Its plaintext appears only in RAM
  on an offline device, and only while signing.
- **Two of three.** Any two of the three keys sign. One lost or compromised key never stops the owner and never lets
  an attacker sign.

**Tools.** Everything reuses existing tools except one small owner tool:
- **`pocol-key generate` and `export`.** Already used for the reward keys. They write the key with mode 0600 and print
  only its address. The encrypted backup uses the existing 98-byte PBKDF2 and AES-256-GCM format, and the tool enforces
  passphrase quality.
- **`pocol-sign --address --backup`.** Opens a backup in memory and prints its address.
- **New: `pocol-observer-config`**, with `digest`, `sign`, `combine` and `verify`.
  - **Where it lives.** A new file in `src/bin/`, discovered automatically. The verification code goes in a `node/`
    sub-module, so clients and the tool run the same code.
  - **What it uses.** Existing secp256k1 signing and recovery. No new crate, no pinned file.
  - **Safety rules.** It always hashes the exact body bytes with the configuration domain, and never accepts a raw
    digest from the user. It refuses the devnet `--account` keys.
  - **Distribution.** It is not shipped in the miner packages.

| Step | Procedure |
|---|---|
| 1. Prepare | Use a dedicated offline device, never a server and never a machine with a repo checkout. A Linux live USB system is simplest, because nothing persists. Keep networking physically off, and preferably disconnect the internal disk. Boot with swap disabled (`noswap`, or `swapoff -a`), and check that `swapon --show` prints nothing. Carry over `pocol-key` and `pocol-sign` from the double-built release artifacts, checked against the published SHA-256 sums. `pocol-observer-config` is built by the owner from the reviewed tag on a trusted machine, and its SHA-256 is recorded in the decision record and checked on the offline device. |
| 2. Generate | In a RAM-only directory (`mkdir -m 700 /dev/shm/r`), run `pocol-key generate --out /dev/shm/r/root-N.pocol-key` and write down the printed address. Never let the plaintext reach a USB stick or an SSD: deleting it from flash storage is not reliable. |
| 3. Back up | Write the backup straight to the first removable medium: `pocol-key export --key-file /dev/shm/r/root-N.pocol-key --out /media/<stick-1>/root-N.pocol-backup`. Use a dedicated passphrase of at least six random diceware words. Copy it to a second medium. On each copy, run `pocol-sign --chain-id 1 --address --backup <copy>` (the chain id is required but unused) and compare the address with step 2. Only then delete `/dev/shm/r` and power off. |
| 4. Store | Use three places, P1 to P3. Root N's two backup copies go to place N. Its passphrase is written on paper twice, and kept in the *other* two places. As a result: losing any one place still leaves two usable roots; stealing one place yields no complete root; only two places together expose two roots. A paper copy of a backup can be its 196 hexadecimal characters, restorable with `xxd -r -p`, and that restore is tested once. |
| 5. Publish | Record the three addresses in a dated owner-decision record and compile them into the release. Publish them on pocol.net next to the release fingerprint, and compare them on several devices, as at genesis. |
| 6. Sign a configuration | Prepare the body online and carry it to the offline device. Holder N runs `pocol-observer-config sign --body F --backup root-N.pocol-backup --out sig-N`, which shows a summary, the body SHA-256 and the digest before asking for the passphrase. Repeat with a second root. Online, run `combine` and `verify` against the published roots, then publish to both URLs. |
| 6a. Renew | Every 4 weeks, re-sign a prepared body with a 45-day validity, folding in that month's DB-IP pin: about 13 two-root sessions a year. Monitoring alerts when fewer than 14 days of validity remain on the published file. **A missed renewal stops every client's check-ins when the file expires.** |
| 7. Test | Every 6 months, on the offline device prepared as in step 1, run `pocol-sign --chain-id 1 --address --backup <copy>` for every copy, and compare the result with the published address. |
| 8. Rotate | When a holder or storage place changes, or on a fixed schedule (proposed: yearly). Create the new root as in steps 1–4, then sign a rotation statement with 2 old and 2 new roots (§6.3). |
| 9. Revoke | **One root** lost or exposed: rotate it out with the other two, and publish a dated notice. **Two roots compromised:** ship a client release with a higher root epoch (§6.3). That release path rests on the release signing key and, for Android, the APK signing key. |
| 10. Recover | **One root lost** (passphrase or every copy): rotate it out with the other two (step 9). **Two roots lost:** no configuration can be signed any more. Ship a release with a higher root epoch and a new root set, as for two compromised roots. Until miners install it, their files expire within 45 days and they show as *no presence*. |

**Honest limit.** While the owner holds all three roots, 2 of 3 protects against the loss or theft of one device or
place, not against coercion of the owner. Giving one root to a second trusted person or a bank safe-deposit box
strengthens this (§18).

### 6.5 Why HTTPS, and what it costs

- **Is plain HTTP technically necessary?** No.
  - **Integrity.** It comes from the 2-of-3 signatures and anti-rollback, not from the transport.
  - **The primary channel** is the check-in connection, which uses no HTTP at all.
- **What HTTPS adds.**
  - Confidentiality of the request.
  - Protection against injected or stale responses (which anti-rollback would refuse anyway).
  - No conflict with the hosts' existing HTTP-to-HTTPS redirects.

  It cannot stop a server from withholding the file. That is what the second channel and the expiry are for.
- **Cost in pocold: none, by design.** TLS comes from the platforms.
- **Rust TLS was considered and rejected.**
  - **What it adds.** rustls with ring and webpki-roots adds 16 crates. That was measured in a scratch copy, where the
    dependency closure pinned by the consensus lock stayed byte-identical.
  - **The lock.** It would still edit the pinned `Cargo.toml` and need a lock history line.
  - **Maintenance.** It adds a network-facing TLS parser, a root store to refresh every release, and security
    advisories to track.
  - **Size.** About 1.5 MiB more binary (UNVERIFIED).
- **Cost per platform.**

| Platform | Mechanism | New code | Runtime cost |
|---|---|---|---|
| Android | `HttpsURLConnection` in `NodeService`, cleartext blocked by default | ~50 lines of Java | One TLS handshake a day: a few KB, milliseconds of CPU |
| Windows | `HttpWebRequest` from `System.dll`, with `Tls12` set explicitly | ~50 lines of C# | The same |
| Linux | A sandboxed oneshot service and timer (§12.2). It runs `curl --fail --proto =https --tlsv1.2 --max-time 60 --max-filesize 65536 -A PoCol URL \| head -c 65537` into a temporary file, refuses anything over 65,536 bytes, and renames it in the same directory. The unit runs as the service user with `ProtectSystem=strict`, `ReadWritePaths=` only for `<home>/incoming/`, `InaccessiblePaths=` for the miner key, its restore file, the credential stores and the chain data, and `PrivateTmp`, `PrivateDevices`, `NoNewPrivileges`, `RestrictAddressFamilies=AF_INET AF_INET6`, `MemoryMax` and `TimeoutStartSec`. curl never sees the key or the database | A unit, a timer and an installer check that `curl` exists | The same |

- **Hosting.** Two URLs. Every URL listed in `configUrls` is fetched each day:
  - **`https://explorer.pocol.net/observers.pocol.json`.** It is owner-run Caddy, with no CDN and no access-log
    directive in the generated configuration. It needs one explicit route, because the site's hidden-file rule blocks
    `.json` today.
  - **`https://pocol.net/downloads/observers.pocol.json`.** It is a separate host, which keeps revocation independent
    of the explorer host in model A. But it is cPanel behind Cloudflare: both see the requesting IP, and only
    consenting miners make this request. It is therefore enabled **only after** the owner has disabled raw access
    logging for `/downloads/` on the cPanel origin and recorded Cloudflare's retention (§18 #3). Until then, the
    pocol.net copy is published for transparency only.
  - **Consequence for model A until then.** A revocation after a compromise of the explorer host reaches clients only
    at expiry (≤ 45 days). After a leak of the observer key alone, the honest explorer host still serves the newer
    file within a day.
- **Disclosure.** "The daily download is an HTTPS request with no account or miner identifier. The web host and, for
  pocol.net, its CDN (Cloudflare) see this device's IP address and may log it under their own retention." 

## 7. Check-in protocol (refinement 9)

### 7.1 Discovery and assignment

- **Who is eligible as an observer.** Those in the valid configuration that are active, not revoked and not expired.
  That means trusted observers only, unless `federatedInDraw` is set.
- **A fixed set per record.** Each record uses a **sticky set** of observers, chosen by rendezvous hashing of
  (record, observer id) over the eligible observers.
  - **Size.** Two observers, and three once `majorityAt` (3) trusted observers are configured, so that a majority can
    decide (§9.2).
  - **New configurations.** A new file moves only the records whose set gained or lost an observer.
  - **Failover.** On failure, the client fails over to the next observer in the hash order, and returns to its own
    set once the failed observer answers again.
  - **One observer:** it uses that one.
- **Why sticky.** Each observer then sees only the miners assigned to it (about 2/N or 3/N), and a lying observer
  affects only its own share. Tickets keep working, and cross-checks are stable.

### 7.2 Messages

These run on the observer's check-in port, separate from P2P. Frames are length-prefixed RLP, capped at 512 bytes for
protocol messages and 64 KiB plus framing for a requested configuration.

| Step | Direction | Content and checks |
|---|---|---|
| 1 | Observer → miner, at TCP accept | `Header {v1, chainId, genesisHash, observer id, observer key address, configSequence, anchor (hash and time of a recent block), notAfter ≤ anchor time + 4 min, obsSig}`, signed **once per anchor**. The observer moves to a new anchor at least once a minute. A bare connect therefore costs no signing. |
| 2 | Miner checks | Chain and genesis match. The observer and key are in its configuration, active and not revoked. `obsSig` recovers to that key. `notAfter` has not passed, within ±5 min of `now`. The IP:port it dialed is one of the observer's signed endpoints, or the NAT64 form of one under `64:ff9b::/96` or a locally configured prefix, never one learned through DNS. Otherwise it closes without sending anything. |
| 3 | Miner ↔ observer, optional | `GetConfig {fromRootsHash}` → configuration and rotation chain, as a separate exchange (§6.3) |
| 4 | Miner → observer | `Hello {ticket?}`. An expired-configuration client stops after step 3. |
| 5 | Observer → miner | `Nonce {32 random bytes}` |
| 6 | Miner → observer | `Presence {record, sig}`, where `sig` signs `keccak(0x19 ‖ "PoCol presence v1" ‖ 0x0a ‖ chainId ‖ genesisHash ‖ observer id ‖ nonce ‖ anchor ‖ record)` |
| 7 | Observer checks | The answer arrives within 2 s of the nonce. The nonce is from this connection and unused. `recover(sig) = record`. The record is eligible in the observer's eligibility snapshot (§12.1). The country is resolved in-process (§8). |
| 8 | Observer → miner | `Result {accepted with a ticket, or a reason and a retry-after}`, then close |

### 7.3 Signing domains

All use the `0x19 ‖ tag ‖ 0x0a` prefix, and each binds `chainId ‖ genesisHash`.

| Tag | Signed by | Purpose |
|---|---|---|
| `PoCol observer config v1` | Root keys | The configuration and rotation statements |
| `PoCol presence header v1` | Observer key | Proves the observer; binds the anchor and the expiry |
| `PoCol presence v1` | Miner key | Proves the record for one nonce at one observer |
| `PoCol presence attestation v1` | Observer key | A batch of attestations for an aggregator, including empty heartbeat batches |
| `PoCol presence ticket v1` | HMAC with the observer's local secret: `MAC(record ‖ expiry ‖ ticketId)` | Admission priority for recently verified miners |

All differ from the transaction, template and winner digests. The code is node-local, and `hashes.rs` is unchanged.

### 7.4 Replay protection and time

- **Nonces.** Single-use, bound to the connection, answered within 2 s.
- **Observer binding.** The miner's signature binds the observer id and the anchor, so a proof made for one observer
  is useless to another.
- **Headers.** They expire at most 4 minutes after their anchor, so every accepted Presence produces an attestation
  inside the aggregator's window.
- **Tickets.** Single-use: each observer keeps used ticket ids until they expire.
- **Anchors.** Aggregators accept an attestation, from the local observer as well, only if its anchor is a canonical
  block and `anchor time − 1 min ≤ observedAt ≤ anchor time + 5 min`. The 1-minute tolerance for block-timestamp
  drift is the only allowance before evidence existed, so an observer cannot pass off old proofs or backdate new ones.
- **Configuration files.** Protected by the root epoch, the sequence, the expiry and the clock rule (§6.3).

### 7.5 Rate limiting and scheduling

- **Observer.**
  - **Admission.** Places and recoveries are shared per source group (IPv4 /16, IPv6 /32) under global ceilings.
    Source groups are counted under an hourly-keyed hash, a pseudonym never linked to a record and never written.
  - **Ticket holders.** A pre-ticket stage of 500 ms comes first. A valid ticket then gives admission priority and a
    reserved share of recoveries. An attacker can delay check-ins, and can starve first check-ins, but cannot starve
    miners with valid tickets at their sticky observers.
  - **Failures.** A failed recovery is charged to the source group, never to the record it names.
- **Client.**
  - **Schedule.** A random phase per node, with each interval drawn from 8 to 12 minutes. The first check-in comes
    within 0 to 2 minutes of start; after a reconnect, only if the last success is older than one interval.
  - **Failures.** Failover to the next observer after 30 to 90 s, with backoff capped at 5 minutes.
  - **Retry-after.** Honoured only after a verified header, and capped at 5 minutes.
  - **Configuration fetches.** Limited as in §6.3.
- **Aggregator.**
  - **Senders.** Batches are accepted only from configured observers, at a per-observer rate and size cap.
  - **Heartbeats.** Each observer sends at least one batch per interval, possibly empty, as a heartbeat.

### 7.6 Relays, proxies and NAT64

- **Off-path parties.** Ordinary peers, crawlers and DNS redirectors cannot relay: the endpoint and the signatures
  fail. Endpoints are IP literals, and NAT64 prefixes are never taken from DNS.
- **An attacker on the route to one observer** can relay, misplace the miner and learn its record and IP.
  - **With two observers,** the result is *conflicting*.
  - **With three,** the other two outvote it.
- **An attacker on the miner's own access path** (its ISP, a national gateway, its router) can relay to every
  observer and produce a consistent, even *corroborated*, wrong country. This cannot be detected, and is
  indistinguishable from the miner's own egress choice.
- **VPNs, SOCKS and transparent proxies, and 464XLAT** do not break the check, because the miner checks the address it
  *asked* for. The egress country is what is shown, and is labelled so.

## 8. Observer: country resolution without retaining IPs (refinement 6)

- **In-process lookup.** The observer reads the `POCOLGEO` file with a small Rust reader in a node-local module (no
  new crate). The DB-IP release must equal the one pinned in the configuration, except during its changeover window.
- **The IP's lifetime.** The IP exists only in the open socket and the check-in code, for at most about 3 s. After
  step 7 the observer keeps `(record, country or not-locatable, dbRelease, observedAt, anchor, nonce, minerSig)` and
  drops the IP.
  - It never writes the IP to a table, an attestation, a log line (even with `--log`) or the address book.
  - Phase-1 tests check this for successful, refused and malformed check-ins.
- **Attestation buffering.** Attestations leave the observer within 1 minute in signed batches, and are deleted once
  the aggregator acknowledges them.
  - **Unacknowledged ones** are deleted unsent after 30 minutes (the freshness window, after which they are useless).
  - **Retention** is therefore ≤ 1 minute normally, and ≤ 30 minutes while the aggregator is unreachable. An observer
    holds no per-miner history.
- **The local observer.** It hands batches to the gateway through a loopback RPC, `pocol_presence`, which is never on
  a public allowlist.
- **Remote observers.** A small standard-library **push agent** on each observer host reads the loopback RPC and POSTs
  the batches over HTTPS through Caddy to the aggregator route `/api/presence-batch`. The batch signature is the
  authentication. `pocold` itself gets no TLS.
- **Verification.** Remote batch and miner signatures are verified by the explorer host's own observer node (k256, in
  Rust). A new dispatch lane in `rpc.rs` hands `pocol_presence` and `pocol_presenceVerify` to the observer module's
  worker thread, so they never enter the consensus thread. The gateway stays standard-library Python.
- **Outside this subsystem.** Two existing behaviours are documented as such:
  - every node's P2P address book stores peer IP:port entries;
  - the Stage 3 "network nodes" layer reads the observer's peer IPs in memory and drops them.

  The check-in path feeds neither.
- **No precise location.** No GPS and no location permission are used, ever.

## 9. Aggregation, conflicts and unknown categories (refinements 9 and 11)

### 9.1 Current evidence

- **What is held.** For each (record, observer), the newest 2 attestations inside the 30-minute window. It is stored decoded (observer, country, dbRelease, observedAt)
  after verification, in memory only, and dropped once older than the window.
- **Size.** Only the newest 2 attestations per (record, observer) are kept, which is enough for the move and
  conflict rules. That is at most 6 per record in majority mode, plus failovers, capped at 8. At 24,576 records and
  about 120 B raw, that is at most about 24 MB raw, with more in Python. It is capped, and measured against the
  gateway's 256 MB limit in phase 1.

### 9.2 Placement rules

The window is 30 minutes. "Located evidence" means attestations that carry a country.

- **Which DB-IP releases count.** Aggregators accept only attestations whose `dbRelease` is the release pinned in the
  configuration, or the previous release until `changeoverUntil`. Any other `dbRelease` is rejected and counted
  against that observer.
- **When releases disagree.** If located attestations from the two accepted releases disagree, only those from the
  pinned release are used, and the disagreement is not counted.

**Trust assumption for majority decisions.**
- **The bound.** A 2-of-3 majority shows the correct *network* (egress) country only if at most one of the record's
  three reports is wrong, for any reason: a dishonest or faulty observer, an attacker on the route to one observer,
  or a database lag.
- **When it fails.** Two wrong reports can outvote the honest one, for example one dishonest observer plus an attacked
  route to another.
- **The miner's own access path.** An attacker there changes the egress that all three see. The majority then shows
  that attacker's country, and this cannot be detected.
- **VPNs are not a fault.** All three correctly show the VPN's egress country, labelled as network location.

Under this assumption, three observers can:
- **detect** conflicting reports;
- **decide** by majority which country to show.

Three observers **cannot**:
- **Identify the dishonest observer.** A minority report may come from an honest observer whose route was attacked,
  from a split-tunnel VPN, or from a database lag. Repeated minority reports are only grounds for investigation.
- **Establish the miner's true country.** All observers see only the egress IP.

The rules apply in order.
- **Comparing observers.** Rules 3a, 3 and 4m use each assigned observer's newest fresh attestation.
- **Comparing within one observer.** Rules 4 and 5 also compare that attestation with the same observer's previous
  fresh one. Countries alternating at one observer then give *conflicting*, and a stable change gives a move.
- **Minority reports.** One is counted against an observer only if that observer is still in the minority one
  interval later, so the first observer to see a real move is never counted.

| # | Situation | Result |
|---|---|---|
| 0 | No trusted observer has sent a batch, even an empty heartbeat, within the window | Unknown: *observer unavailable* (all records) |
| 1 | No fresh attestation for the record | Unknown: *no presence* |
| 2 | Fresh attestations exist, but all are *not locatable* | Unknown: *not locatable* |
| 3a | With ≥ 2 trusted observers configured, fresh located evidence for the record comes from only one of its assigned observers, and none of the others has a fresh attestation for this record, **whether or not they send heartbeats** | **Located (single observer)**, shown apart from verified; a change of country is not accepted from it |
| 3 | All located trusted evidence agrees | **Located (verified)**; *corroborated* when ≥ 2 distinct trusted observers agree |
| 4m | Majority mode (the record's set has 3 trusted observers): at least 2 of the 3 have fresh located evidence for the same country, and the third disagrees | **Located (majority)**. The minority report is counted against that observer, as a signal for investigation only |
| 4 | Located evidence disagrees, at the same observer or across observers, less than one interval apart, and no majority exists | Unknown: *conflicting* (two devices with one key, a relay, or a lying observer); counted per observer pair |
| 5 | Located evidence disagrees, and the newest is ≥ one interval newer than every disagreeing one | **One trusted observer configured:** located at the newest (a move). **Two or more:** a move needs the new country from two observers; otherwise *conflicting* |
| 6 | Only federated evidence, and ≥ 2 distinct federated observers agree | **Located (corroborated, federated)** |
| 7 | Only one federated observer | Unknown: *uncorroborated* |
| 8 | Federated evidence disagrees with trusted evidence | Trusted wins; the disagreement is counted |

### 9.3 Unknown and unverifiable, clearly separated

The map shows each category separately, in English and Arabic:

| Category | Meaning |
|---|---|
| Not eligible | Exited or punished records, shown outside the denominator |
| Cannot prove | Records without a private key (contract-registered) |
| No presence | Older client, consent off, device set to *Wallet only*, node not running, a raw `pocold run` miner, or check-ins refused by limits |
| Conflicting | Rules 4 and 5 (no majority) |
| Uncorroborated | A single federated observer |
| Not locatable | Rule 2 |
| Observer unavailable | Rule 0 |
| Not attributable (blocks and rewards) | No valid evidence at the block's time, including heights skipped by a gateway restart |
| Rewards not indexed | Payment heights inside a holders rewards gap; amount unknown |
| Before presence evidence (blocks and rewards) | Mined before presence went live; never reassigned |

**Live map threshold.** The live map applies the same *k* as the daily figures. A country with fewer than *k* located
miners is shown only within "other", and per-country live counts refresh at most every 30 minutes.

**Adoption line.** "N of M eligible registered miners proved their network location."

**Activity.** "Active" comes from the registry's last-share field (Theta_inact = 360 blocks), not from any
self-report.

## 10. Attribution of blocks and rewards at mining time (refinements 7 and 8)

**Feasibility: yes, with no stored per-miner history.** What is held:

| What | Where | How long | Identifiable? |
|---|---|---|---|
| Current evidence (§9.1) | Gateway memory | ≤ 30 min | Yes; current state only, never written |
| The *k* set: per open (day, country), the records that won blocks or received rewards there, kept as hashes under a random key made each day | Gateway memory | Until the day is published (about 25 h), then discarded with its key | Yes, while it exists: a day-long, in-memory membership list, disclosed as such. Only the resulting integer is stored |
| Pending per-height deltas: country → (blocks, wei), keyed by the height whose ingestion produced them | Gateway memory | Until that height is K = 60 blocks deep (10 min) | Yes: combined with that height's public winner and amounts, a delta places the records involved. Memory only, never written or published |
| Day counters: (UTC day, country) → (blocks, total wei), with the high-water height and day flags | A new SQLite file, separate from the holders DB | Retention limit per owner decision (§18) | No ids, but with the public per-block winners they can reveal a located miner's country **per day**. Mitigated by the *k* rule below. Each cell holds only its block count and total wei, with no breakdown by kind |

**Ingestion rules**, run as hooks in the holders index's follower thread:

- **Block h** (time ts(h), winner W). It counts for W's country if the evidence valid at ts(h) places W by §9.2, with
  `observedAt ≤ ts(h) + 1 min` (the drift tolerance of §7.4) and `ts(h) − observedAt ≤ 30 min`. Otherwise it counts
  as *not attributable*.
- **The settlement of pot j**, paid in block j + 4. Each beneficiary's amount (winner part, proposer part and share
  distribution) goes to that beneficiary's country valid at ts(j).
  - **Capture.** The breakdown is taken from the snapshot answer before the index merges it.
  - **Keying.** The delta is keyed by the payment height j + 4, so the existing reorg undo covers it.
- **The tip share and reporter cut of block h** go to the proposer's country at ts(h). Bond accruals count as paid,
  as today.
- **Late evidence.** Evidence that no longer covers ts gives *not attributable*, never a guess.
- **Gateway restart.** Pending deltas are memory-only. At startup, every height between the counters' high-water mark
  and the holders tip goes to *not attributable*: blocks from `recent`, and rewards from reward flows, which are kept
  for 4,096 heights. The high-water mark then advances.
  - **What is lost.** Attribution for up to K pending blocks, and for blocks whose records have no evidence until
    their next check-in, about one interval, because acknowledged attestations are not re-sent.
  - **Long downtime.** More than about 28 blocks also puts the holders index into a rewards gap. Reward attribution
    then stops for every later height until an operator runs `reset-rewards`, and those heights are recorded as
    *rewards not indexed*, with their days flagged *incomplete*. Block counts from `recent` continue.
  - **Alert.** Phase 1 adds an alert for the gap state.
- **Rewards gaps.** An indexing outage, or a reorg deeper than about 28 blocks, means those heights' rewards are never
  read. The counters record the skipped payment heights as *rewards not indexed* and flag the days *incomplete*.
  Blocks are still counted from `recent`.
- **Reorgs.**
  - **Above the high-water mark.** The undo hook runs from the index's truncate and reward-undo paths for heights above
    the fork, and subtracts the pending deltas.
  - **Below the high-water mark.** Heights at or below the mark are never counted again. A fork below it leaves the
    old counts and flags every day from the fork's day as *adjusted*.
  - **Full reindex.** A holders reindex from genesis therefore neither wipes nor double-counts the counters.
- **Never retroactive.** Nothing mined before presence evidence existed is ever assigned to a country. The network
  total since block 42911 stays as it is, unsplit.

**Publication: privacy-preserving daily aggregation.**
- **Closed UTC days only.** A day is published after it closes, for example 1 hour after midnight UTC. The day in
  progress is never published, because a live counter would reveal each block's country to anyone polling it.
- **Only valid evidence.** Every published country figure comes from evidence valid at mining time. Everything else is
  in the separate *not attributable*, *rewards not indexed* and *before presence evidence* figures.
- **Small countries.** A cell is published only if at least *k* distinct records won blocks or received rewards in
  it that day; otherwise it is merged into "other". A restart that loses the in-memory *k* set flags the day, and its
  small cells are merged.
- **What is not a privacy measure.** Block counts are exact, and figures are permanent once published, so rounding
  and retention protect nothing. Retention applies only to unpublished internal state.
- **What remains.** Closed buckets plus public winners can still link a located miner to its country, most easily
  where few miners are located.

**What changes from revision 2.** No per-record country history, and no dependency on keeping reward flows for 8,640
heights.

## 11. Interval and battery evaluation (refinement 3)

### 11.1 The two candidate settings

| | 10 min / 30 min (owner's proposal) | 30 min / 75 min (revision 2) |
|---|---|---|
| Typical evidence age | ~5 min | ~15 min |
| Disconnect visible after | ≤ 30 min | ≤ 75 min |
| Missed check-ins tolerated | 1, with failover after 30–90 s and retries capped at 5 min keeping evidence fresh | 1–2 |
| Client traffic, 2 observers | ~17 KB/h (12 × ~1.4 KB), about 0.1–0.25 % of an Android node's estimated 7–14 MB/h | ~6 KB/h |
| Client CPU, 2 observers, x86 | 12 × (1 header recovery + 1 signing) ≈ 1.4–2.1 ms/h, about 4–6 × 10⁻⁷ of one core | ~0.5–0.7 ms/h |
| Radio | Gossip already keeps the radio active (about 20 packets a second), so no extra radio promotion is expected; about 15 packets per check-in. Not measured. | Same |
| Load on one observer, 10,000 active miners (N = 1) | ~17 check-ins/s, ~2–3 ms/s CPU, ~23 KB/s (≈ 2 GB/day) | ~6/s |
| Upper bound, 24,576 records (N = 1) | ~41/s | ~14/s |
| N observers, 2 per record (3 in majority mode) | Per observer × 2/N (× 3/N); a miner in majority mode makes ~25 KB/h | Same |
| Configuration renewal | One file per client (a few KiB) at its next check-in, spread over one interval | Same |

Today's Mainnet has 5 registered miners, so the real load is negligible. The table sizes the design for the consensus
maximum.

### 11.2 Assessment

- **Affordable on paper.** 10 minutes with a 30-minute window is affordable, and matches the existing 10-minute feeler.
- **Scheduling.** Random per-node phases and 8–12 minute intervals avoid synchronized waves.
- **Observer sizing.** A place is held for at most about 3 s (the pre-ticket stage, the 2 s answer deadline and the
  round trips), so 256 places handle about 85 connections a second, about 2× the upper bound. The listener must be
  event-driven or a small fixed pool, never one thread per connection, within the A13 headroom (about 119 MiB and
  about 112 free tasks).

### 11.3 Validation before the values are fixed (phase-1 gates)

- **Android.** One low-end and one mid-range arm64 device, on Android 8 and a current version.
  - **Conditions:** Wi-Fi and LTE, screen off, Doze, Battery Saver and Data Saver.
  - **Runs:** **mining on and mining off**, each with presence off, at 10 min and at 30 min. Runs are interleaved and
    repeated at least 3 times per condition.
- **Measures:** from `batterystats`, the app's per-UID radio-active time, wake-ups and CPU time; `TrafficStats` bytes;
  the check-in success rate under Doze and OEM battery managers. Windows and Linux: CPU, bytes and success rate over
  24 hours.
- **Acceptance.**
  - **Cost.** In both mining states, the radio-active time and CPU time that presence adds stay under 1 % of the
    presence-off baseline, and the difference exceeds the spread between repeats (otherwise it is reported as not
    measurable).
  - **Freshness.** At least 99 % of intervals are fresh while the node runs.
  - **Mining.** No change in the hash rate or share production (measured A/B).
- **If a gate fails,** use 15 / 45 minutes. The values are configuration policy, so no release is needed to change
  them.

## 12. Consent and eligibility on every platform (refinements 4 and 5)

### 12.1 Eligibility

- **Who.** Every eligible registered miner (status 1, not punished, bond HELD or ACCRUING), on Linux, Windows, Android
  and any future client that implements the protocol.
- **When a client checks in.** When its record is eligible at its head, it is in the miner role (the `pocol start`
  service on Linux), and consent is on. This happens **whether or not mining is switched on**. Activity is shown
  separately, from the registry.
- **Engine plumbing.**
  - **The key.** The launcher hands the home key to the node as a separate presence key on every `run_mode` path,
    independently of mining.
  - **The switch.** The wallet sets presence on or off from the role and the consent: at start, on a role change and
    on a consent change. Switching to *Wallet only* or withdrawing consent stops check-ins at once.
- **What the observer checks.** Eligibility, against a snapshot that its consensus thread publishes on each new head.
  The listener never reads chain state directly.
- **Out of scope.**
  - *Cannot prove*: contract-registered records.
  - *No presence*: raw `pocold run --miner-key-file` miners.
- **Registration.** Every platform must be able to register; Linux gets `pocol register` (§12.3).

### 12.2 Consent

- **What it is.** An explicit choice, stored per installation in a new fail-safe `presence.json` in the engine home:
  `{consent: on|off, disclosureVersion}`.
  - **Fail-safe.** A missing or invalid file means off.
  - **No administrator.** No approval and no credential is needed.
  - **Revocable** at any time.
  - **Re-asked** when the disclosure version changes.
- **Engine.** A new `set_presence` wallet command and status fields. The Android bridge already passes any wallet
  command.

| Platform | Where consent is asked | Notes |
|---|---|---|
| Windows | There is no setup flow. A device becomes a miner when the user switches to *Wallet and miner* in Settings, and that switch cannot complete until the user picks *On* or *Off* | Homes already in the miner role: off until the user answers a one-time prompt at the first start after the update |
| Android | The same, in Settings → *Device role* | The same one-time prompt. The choice lives in the engine home (the `:node` process); it is asked again on a new phone, because backup is disabled |
| Linux | A node-local command, `pocol presence on\|off`. It prints the disclosure, requires an explicit `on` or `off` argument with no default, and writes the same `presence.json` with its disclosure version. The engine re-reads it while running, so there is no restart, no environment variable and no `ExecStart=` change. `install-linux.sh` requires `--presence on\|off`, with no default, and calls that command. It also installs the sandboxed download unit and timer, after checking for `curl` | Existing operators, the founder servers included, take part only after they run `pocol presence on` themselves. A documented root step (phase 1b) installs the download unit and timer. After an upgrade that changes the disclosure version, presence stays off until the operator runs the command again |

- **Default.** No pre-selection. A pre-selected *on* would not be clear consent, so it is not offered.
- **Disclosure** in English and Arabic, which is new localization work in both apps:
  - While the device is set to *Wallet and miner* and the app is running, **even with mining switched off**, it
    connects about every 10 minutes to the observers listed in the signed configuration. During each connection they
    see this account's **miner address together with this device's public IP**. They keep only the country, and never
    the IP.
  - Only country-level *network* location is used; VPNs and carriers change it.
  - Per-country blocks and rewards make a located miner's country linkable.
  - Which kinds of operators may run observers. If federated observers are planned, this is said from phase 1.
  - That the daily configuration download is an HTTPS request with no account or miner identifier, and that the web
    host and, for pocol.net, its CDN see the device's IP and may log it under their own retention.
  - That the live map shows a country only once at least *k* miners are located there, and refreshes per-country
    counts at most every 30 minutes; the privacy page says the same.
  - How to turn it off.
- **Privacy page.** pocol.net's privacy page (EN/AR) gains a section on the native apps and the Linux node. Its tests
  and the explorer texts change with the code.

### 12.3 Registration for Linux miners (public mining on every platform)

**Finding: a real gap.**
- **No public path.** No documented and safe registration path exists for non-founder Linux miners today. The
  founders were registered from genesis.
- **The Windows and Android apps** register through the shared wallet engine: *Review mining registration*, then a
  60-second quote, then confirm.
- **Linux servers** have only two unsuitable paths:
  - **`pocol wallet`.** The running service's lock blocks it, so the service must be stopped first. It does not accept
    `--key-credential`.
  - **The founders' recovery procedure** (`pocol-sign` plus `curl`). Its default fee cap of 100 gwei reserves
    0.04 PCOL, about 20 times the faucet's 0.002 PCOL, and it runs none of the apps' safety checks.

**Recommended fix: `pocol register`**, in node-local code only (`bin/pocol.rs`, shared helpers in `wallet.rs`, a
key accessor in `launcher.rs`, and `pendingVictims` in `rpc.rs`). It needs no new module, no pinned file and no dependency, and changes nothing in
consensus, mining, rewards or P2P.

| Command | What it does |
|---|---|
| `pocol register status` | Read-only: the miner address, balance, record status, eligibility, the peer count (never the peer addresses) and head age |
| `pocol register quote [--bond PCOL] [--reward-address ADDR]` | A dry run. It builds the apps' quote (`register`, or `registerReplacing` with a removable victim when the set is full), with the same fee rule: maximum fee 2 × next base fee + 1 gwei. It signs nothing |
| `pocol register confirm [--bond PCOL] [--reward-address ADDR]` | It builds a fresh quote from the same inputs and shows it in full: the call, the victim if any, the bond, the reward address, the maximum fee and the total. It asks the operator to type `yes`, with no default, and signs only the quote it has just shown. It re-checks the nonce, runs a preflight `eth_call` with `from` and `value`, and submits through the running service's loopback RPC. The service is never stopped |

- **Refusals.**
  - **As in the apps:**
    - the identity already has a registry record;
    - the bond is above `B_reg`;
    - the balance cannot cover the value plus the maximum fee;
    - there are no peers, or the head is more than 180 s old;
    - at a full set, no member is removable, every removable member is already named by a pending replacement, or
      the registry's `removalStatus` refuses the chosen victim.
  - **Added for the CLI:**
    - a transaction from this account is pending (the pending nonce differs from the latest);
    - the preflight reverts.
- **Pending replacements.** For parity with the apps, the loopback `pocol_getRemovable` answer gains a
  `pendingVictims` field, a node-local change in `rpc.rs` and `wallet.rs`.
- **Remaining risk.** The confirm text warns that a per-block registration limit, or a lost race for the victim,
  reverts the transaction and spends the fee.
- **The key.**
  - **Sources.** The home's key file, read as the service user through a lock-free, read-only accessor that refuses an
    unfinished restore. Or `--backup FILE`, whose decrypted address must equal the home's `identity.address` (the
    address the running service mines with); a different address is refused before anything is signed.
  - **Encrypted credentials.** Hosts using an encrypted systemd credential use `--backup` for now. The credential route
    is added once `systemd-run` behaviour is verified.
- **Funding.** The faucet's 0.002 PCOL covers `register` (400,000 gas) while the base fee is below about 2 gwei, and
  `registerReplacing` (500,000 gas) only below about 1.5 gwei. Anyone can also send the fee.
- **Reward address.** An optional `--reward-address`, recommended for servers: a durable address held offline. The
  default is the miner key, as in the apps, with a warning that rewards then accumulate on the server's key.
- **Consent texts.**
  - **Registration.** The confirm text says that on Linux the service then mines automatically as soon as the record
    is eligible; the apps instead have a separate mining switch.
  - **Presence** remains a separate, explicit choice (§12.2).
- **Docs and tests.** A new Linux mining section in the README and on pocol.net, the installer's closing message, and
  a devnet end-to-end test.
- **Other platforms.** Windows (x64) and Android (ARM64) already register through the apps. No Apple client exists.

## 13. Observer models compared (requested comparison)

| | A. One observer, signed dynamic configuration | B. Several trusted observers with failover | C. Federated independent observers |
|---|---|---|---|
| Operators | The owner | The owner and vetted partners (`trusted`) | Curated third parties (`federated`), not individually trusted |
| Availability | One point of failure: an outage turns every miner *observer unavailable* | Survives the loss of any observer; clients fail over in 30–90 s | Highest, with enough observers |
| Misplacement by a compromised observer | Undetectable; affects every miner until revoked | Limited to the miners assigned to it. **Two observers:** detected as *conflicting*, but no side can be preferred. **Three** (majority mode): outvoted under the trust assumption of §9.2, and its minority reports are counted as a signal, not as proof of dishonesty. A lone liar cannot move a miner while the miner's check-ins reach its other assigned observers; otherwise the record is shown only as *single observer* (§9.2) | Needs a quorum of ≥ 2; a single federated observer places no one |
| Record ↔ IP exposure | One observer sees every consenting miner | Each observer sees ≈ 2/N (3/N in majority mode), plus failovers | Each observer sees its share; more parties overall |
| Revocation reaches clients | The daily download from pocol.net (≤ 1 day, once enabled, §6.5; a host separate from the explorer), otherwise at expiry. The revoked observer itself will not serve the newer file | Check-ins with the other observers, or the HTTPS download | Same as B |
| Cost per miner | 1 check-in per interval | 2, or 3 in majority mode | 2 or more |
| Admin effort | Lowest | One config entry, a host, key backups and data-processing terms per partner | Vetting, monitoring, consent, data-processing terms |
| Server-side work beyond A | — | Push agent, Caddy route, a generic observer installer (no client code) | Same as B |
| Client release beyond A | — | None | None, **if** phase 1 ships `federatedInDraw` and a disclosure that covers federated observers; otherwise one release |

**Recommendation.**
- **Phase 1:** build everything for all three models. The push agent and remote intake can be finished and tested
  before they are first used.
- **Phase 2:** deploy **A**.
- **Phase 3:** move to **B** with a second trusted observer as soon as a second host exists, for failover. Add a
  **third** for majority decisions under the stated trust assumption. The third enables decisions, not proof of who
  lied.
- **Later:** add **C** only after a separate owner decision on operators and consent.
- **Result.** Each step is configuration and server-side deploy work. No architectural redesign and, with the phase-1
  provisions, no client release.

## 14. Trust model (refinement 10)

| Actor | Can | Cannot | Effect on the map | Detection and response |
|---|---|---|---|---|
| Honest miner | Prove its record from any network | Choose its country except by choosing its egress | Correct network country | — |
| Miner with a VPN or proxy | Appear in the egress country | Appear where it has no egress | Network country, labelled | Later option: flag hosting and VPN ranges with DB-IP ASN Lite |
| Two devices with one key | Alternate between countries at one observer or across observers | — | *Conflicting* | Shown; the apps already warn |
| Attacker on the route to one observer | Relay; misplace; learn record and IP | Impersonate; forge an observer | Wrong country for victims of that observer | Two observers: *conflicting*. Three: outvoted |
| Attacker on the miner's own access path | Relay to every observer | Impersonate | Consistent wrong country, even *corroborated* | **Not detectable**; indistinguishable from a VPN |
| Off-path attacker or DNS redirector | Delay check-ins | Obtain a proof or a header that passes | More *no presence* | Rate-limit metrics |
| Compromised trusted observer | Misplace its assigned miners; harvest their record ↔ IP; refuse service; withhold the newer configuration | Invent presence for a miner that never checked in to it; backdate or replay (anchor rule); move a miner alone while the miner's check-ins reach its other assigned observers | A: wrong for all miners. Two: its share becomes *conflicting*. Three: outvoted | A: revoke, effective at the next daily download from pocol.net (once enabled, §6.5) or at expiry. B: minority statistics justify an investigation, not a verdict; revoke on evidence |
| Compromised federated observer | The same, for its share | Place anyone without a second agreeing observer | *Uncorroborated* or *conflicting* | Quorum, revocation |
| Compromised gateway process | Publish a false map | See IPs | Arbitrary | None in the initial deployment |
| Compromised explorer host (the observer and the aggregator together, as in A) | A false map; misplacement; the IPs of miners checking in to its observer | Sign configurations | Arbitrary | None in the initial deployment. An independent aggregator would need the identifiable attestation stream, which is a separate privacy decision |
| One root key compromised | Nothing alone | Sign a configuration | None | Rotate the roots with the other two |
| Two root keys compromised | List rogue observers; rotate the roots; push the sequence to its maximum | — | Rogue observers harvest and misplace | A client release with a higher root epoch, which overrides the stored roots and sequence |

**What the map can claim:**
- **Verified.** "Verified network location (country of the public IP) of N eligible miners."
- **Corroborated,** where two observers agree, or **majority** where two of three agree.
- **Never** physical location.

## 15. Required changes, by component

All changes are node-local or outside `prototypes/pocold`. Consensus, mining, rewards and the P2P protocol stay as
they are.

| Component | Change | Size |
|---|---|---|
| `node/presence.rs` (client) | Configuration verifier and store (root epoch, rotation chain, anti-rollback, expiry, clock rule, bounds), shared with the owner tool; pick-up of `<home>/incoming/observers.<n>.json` (opened without following symlinks, regular file ≤ 64 KiB, deleted after verification); the Linux `fetch-wanted` marker; sticky assignment and majority sets; the check-in client (schedule, jitter, failover, backoff, tickets, configuration fetch) | Medium |
| `node/observer.rs`, `node/geoip.rs` | Check-in listener (event-driven or small pool); pre-signed headers; nonces; recovery; the eligibility snapshot; in-process GeoIP; attestations, heartbeats and a ≤ 1 min buffer; verification of remote batches; no-IP rules | Medium |
| `rpc.rs` | A new dispatch lane to the observer worker; loopback-only `pocol_presence` and `pocol_presenceVerify`; `pendingVictims` in `pocol_getRemovable` | Medium |
| `launcher.rs`, `bin/pocol.rs` | The presence key on every `run_mode` path; `pocol presence on\|off`; configuration import and inspect commands; `pocol register` (status, quote, confirm) with a lock-free, read-only key accessor | Small–medium |
| `main.rs` (`pocold run`) | Observer options: `--observer-key-credential`, `--checkin-listen`, `--geoip`, `--observer-id`; refused together with `--miner*` | Small |
| `wallet.rs` | `presence.json`, `set_presence`, status fields; presence follows role and consent; registration helpers shared with `pocol register` | Small |
| `resources.rs` | A13 terms for the listener, its tables and the client connection | Small |
| Tests | Golden vectors for every message and domain; adversarial tests (replay, wrong, revoked or expired keys, rollback, rotation chains, the root epoch, the clock rule, DNS redirection, NAT64, floods, configuration-fetch abuse, a forged retry-after); no IP in tables, logs or the address book; old and new nodes together; the existing network-budget and installer tests updated; the consensus guard showing no lock change | Medium |
| Windows app (C#) | The consent choice in the role switch; Settings toggle; configuration import (review flow); the daily HTTPS download (`HttpWebRequest`, TLS 1.2) into the home; EN/AR localization | Medium |
| Android app (Java) | The same, with the download in `NodeService` (`HttpsURLConnection`) and EN/AR resources | Medium |
| Linux | `install-linux.sh --presence on\|off` (required, calls `pocol presence`); the sandboxed download service and timer, and the `curl` check; README upgrade steps for existing installs; the new Linux mining section | Small |
| Observer installer | `install_observer_node.py` generalized for any observer host: observer mode, the check-in port (IPv4 and IPv6), the observer key as an encrypted credential with an offline backup and a standby, firewall steps, `check_args` and its tests | Small |
| Push agent (remote observers) | Standard-library Python: reads the loopback `pocol_presence` and POSTs over HTTPS through Caddy, with acknowledgement-based deletion | Small |
| Explorer gateway | `pocol_geoip.py`: the evidence store, tiers, the placement rules, categories. `pocol_holders.py`: ingestion and undo hooks, settlement capture, the startup rule, gap flags, a separate counters DB. `gateway.py`: loopback intake, `/api/presence-batch`, a root-signed configuration route. `explorer_api.py`: the new key sets. Reporter placement retired | Medium |
| Caddy (explorer host) | The routes `/api/presence-batch`, the configuration push, and an explicit route serving `/observers.pocol.json` | Small |
| pocol.net | `downloads/observers.pocol.json` and its SHA-256 in the website package; a Linux mining section | Small |
| Explorer site | Labels, categories, the adoption line, corroboration marks, closed buckets (EN/AR) | Small |
| Owner tooling | `bin/pocol-observer-config` (`digest`, `sign`, `combine`, `verify`), not shipped to miners; the root-key procedure (§6.4) in KEYS.md | Small |
| Docs and policy | Owner decision records; the privacy page (EN/AR); app disclosures; partner data-processing terms; MINERS-MAP-HOLDERS; a VA-SPEC section for the check-in protocol | Small |

**Consensus lock.** No pinned file and no dependency change, so the expected result is no re-pin. The guard confirms
this in CI.

## 16. Compatibility and deployment strategy

- **Consensus, fork, mining and rewards:** no change.
- **P2P:** no change. The protocol stays at version 2, and check-ins never use the P2P port.
- **Old clients:** keep mining and show as *no presence*.
- **Old configuration files:** `network.pocol.json` is untouched.

| Phase | What | Client release? | Owner gates | Rollback |
|---|---|---|---|---|
| 0 | Explorer only: the new labels and categories (all *no presence*). Reporters stay disabled. | No | PR, CI, deploy approval | The explorer installer's rollback |
| Gate | Root keys generated offline (2 of 3, §6.4); observer host, IP endpoint and keys with backups; the explorer route for the configuration (and pocol.net once its logging is settled, §6.5); the first `observers.pocol.json` signed close to the release date; renewal monitoring | — | Decision record, key ceremony | — |
| 0b | `pocol register` for Linux miners (§12.3), with docs. Independent of geolocation, and can ship in the next release | Yes, a small one, or folded into phase 1 | PR, CI, devnet test | The previous package |
| 1 | One signed `pocold` release for Linux, Windows and Android: client, observer mode, consent, configuration and its HTTPS download, `federatedInDraw`, majority mode, the disclosure. Device and soak tests (§11.3) | **Yes** | PR, CI, guard, signing ceremony, publication | The previous package; peering unaffected |
| 1b | Founder servers, one at a time: install the phase-1 binary using the README upgrade steps, then the download unit and timer, then `pocol presence on` if the owner consents for that server. The other seeds stay live throughout | No | Approval per server; service and peering checked before the next | The previous binary; `pocol presence off`; remove the units |
| 2 | Model A live, within the default file's validity: observer mode on the explorer host, the gateway intake, attribution on ingest. Consenting upgraded miners appear | No | Host and firewall change, deploy approval | Observer off (*observer unavailable*); the gateway rolls back; counters kept |
| 3 | Model B: a second trusted observer (failover), then a third (majority mode): host, push agent, Caddy route, a new configuration | No | Configuration signing, host approval, partner terms | Revoke by configuration |
| 4 | Model C (optional): federated observers; reporter code removed | No, given the phase-1 provisions | Separate design and consent approval | Revoke by configuration |

**Mining continuity.** The explorer's observer node is non-mining by construction. Only step 1b restarts mining nodes,
each founder once, one at a time and with its own approval.

## 17. Coverage

### 17.1 The owner's 13 refinements

| # | Refinement | How it is met |
|---|---|---|
| 1 | Multi-observer from the beginning | Observer ids everywhere; sticky sets, majority mode, tiers, placement rules and remote intake built in phase 1; deployment starts with N = 1 (§13) |
| 2 | No hardcoded observer addresses or keys; signed configuration, rotation, revocation | `observers.pocol.json` with 2-of-3 roots, root epochs, rotation chains, sequence, expiry, standby keys and revocation; check-in and HTTPS refresh channels; the root-key procedure. Releases ship only root anchors and a replaceable default (§6) |
| 3 | 10 / 30 minutes with randomized scheduling; validate first | Evaluated and affordable on paper; random phases and 8–12 minute intervals; device gates for mining on and off, with a 15 / 45 fallback set by configuration (§11) |
| 4 | Clear consent at setup, no administrator | An explicit *On*/*Off* choice with nothing pre-selected, in the miner-role switch; on Linux, `pocol presence on\|off`, required by the installer; no approval (§12.2) |
| 5 | All eligible registered miners on all platforms | Every eligible record on every run path, whether or not mining is on; contract records shown as *cannot prove*. Linux registration through `pocol register` (§12.3) |
| 6 | No raw IPs or precise locations retained | The IP is dropped within the connection; no IP in attestations, tables, logs or the address book; the explorer never receives IPs; no GPS (§8) |
| 7 | No per-miner location history by default | **Partly met.** No stored per-miner history: current evidence ≤ 30 min in memory; observer buffers ≤ 1 min, or ≤ 30 min while the aggregator is unreachable; the *k* set exists in memory for about a day and is never written. **Caveat:** published daily figures, combined with public winners, can still reveal a located miner's country; *k*-merging reduces this (§10) |
| 8 | Attribution valid at mining time, never retroactive; feasible without history? | Yes: attribution on ingest, with only a stated 1-minute drift tolerance; restarts, gaps and reorgs handled visibly (§10) |
| 9 | Discovery, authentication, challenge-response, replay, domains, rate limits, conflicts | §7 and §9.2 |
| 10 | Trust model: compromised observers, VPNs, proxies, manipulation | §14, including the undetectable access-path case |
| 11 | Unknown and unverifiable clearly distinguished | Ten categories and an adoption line (§9.3) |
| 12 | No change to consensus, mining performance, rewards or P2P compatibility | §15 and §16: a separate port, node-local code, the A/B mining gate, founder restarts gated per server |
| 13 | No Operator Reporters for miner geolocation | They stay disabled; removed in phase 4 (§2) |

### 17.2 The original 12 requirements

| # | Requirement | Status |
|---|---|---|
| 1 | Country from the public IP | Met (§8) |
| 2 | Linked to the verified miner identity | Met (§7.2) |
| 3 | NAT, dynamic and mobile IPs | Met; CGNAT shows the carrier's country (§4) |
| 4 | Automatic updates on connect, disconnect and move | Met with delay for consenting miners: a connect or move at the next check-in, a disconnect within 30 min (§9.2, §11) |
| 5 | Against false location, impersonation, replay and manipulation | Met for impersonation and replay. **Partly met** for location and manipulation: VPN egress, relays and compromised observers can misplace, and floods or outages can make miners Unknown, all with labels (§14) |
| 6 | No raw IP disclosure | Met (§8) |
| 7 | Country level only | Met |
| 8 | No manual approval | Met |
| 9 | No unnecessary founder or central dependency | Met for the founders and for external services. **Partly met** for centralization: model A has one owner-operated observer and one aggregator, and model B reduces this (§13) |
| 10 | Minimal overhead, especially on Android | Expected, but **to be measured** (§11.3) |
| 11 | Accurate statistics, unknown clearly separate | Met by design; accuracy grows with adoption (§9.3, §10) |
| 12 | No impact on consensus, mining, rewards or compatibility | Met (§16) |

**Additional limits introduced or made explicit:**
- In model A, a revocation or replacement of the only observer reaches clients through the pocol.net download once it
  is enabled (§6.5); otherwise, after a compromise of the explorer host, only at expiry (≤ 45 days).
- Every observer can harvest the record ↔ IP of the miners assigned to it.
- With two observers, a lie is detected but no side can be preferred.
- With three, a majority decides under the stated trust assumption, without identifying the liar or the true country.
- The daily HTTPS download carries no account or miner identifier, but the web host (and, for pocol.net, its CDN)
  sees the device's IP address and may log it.

### 17.3 The owner's 12 follow-up points (revision 4)

| # | Point | Where |
|---|---|---|
| 1 | HTTPS with a signed configuration; is plain HTTP necessary; cost | HTTPS through the platforms' TLS; plain HTTP not necessary; costs in §6.5 |
| 2 | What three observers can and cannot do | §9.2 trust assumption, §13, §14 |
| 3 | Root-key procedure | §6.4 |
| 4 | Linux registration | Gap confirmed; `pocol register` (§12.3) |
| 5 | Explicit consent, no pre-selection | §12.2, including the required Linux installer option |
| 6 | One observer first, multi-observer and federation supported | §13 and §16 |
| 7 | 10 / 30 minutes subject to Android measurements | §11 |
| 8 | No raw IPs, no identifiable per-miner history | No raw IP anywhere in the subsystem (§8). **Partly met** for history: nothing per-miner is stored; the *k* set lives about a day in memory; published figures stay linkable (§10). The pocol.net download is enabled only once its logging is settled (§6.5) |
| 9 | Daily privacy-preserving statistics from valid evidence, never retroactive | §10 |
| 10 | Consensus, mining, rewards and compatibility unchanged | §15 and §16 |
| 11 | Operator Reporters stay disabled | §2 |
| 12 | No unnecessary complexity or dependencies | No new crate and no pinned file; platform TLS; existing key tools. One new Linux prerequisite: `curl`, checked by the installer. New components: `pocol register`, `pocol presence`, `pocol-observer-config` (owner only), the push agent for remote observers, and the Linux download unit and timer |

## 18. Decisions the owner needs to make, with recommended defaults

Each decision can be approved on its own. **Recommended** is the default proposed for approval.

| # | Decision | Recommended default | Alternatives |
|---|---|---|---|
| 1 | **The architecture**: signed observer configuration (option b), presence check-ins, attribution at ingestion | **Approve**, as in §5–§10 | Signed HTTPS check-ins to the explorer only (a simpler but more central design) |
| 2 | **Root keys**: a 2-of-3 threshold, who holds them, the configuration's validity | **2 of 3 offline secp256k1 keys**, generated and stored as in §6.4: three places, each holding one root's two backup copies and the other roots' passphrases. **Validity 45 days, renewed every 4 weeks** (about 13 two-root sessions a year), with an alert at 14 days left and a yearly root rotation. A missed renewal stops every client's check-ins at expiry | Give one place to a second trusted person or a bank safe-deposit box (stronger against coercion, more coordination). Raise the compiled validity bound to 90 days before phase 1 (fewer sessions, slower revocation by expiry) |
| 3 | **The second configuration channel** | **HTTPS through the platforms' own TLS, fetching every listed URL daily** (fixed `User-Agent: PoCol`, no identifier). Start with `https://explorer.pocol.net/observers.pocol.json`. Add `https://pocol.net/downloads/observers.pocol.json` (a separate host, for revocation independence) once raw access logging for `/downloads/` is disabled on cPanel and Cloudflare's retention is recorded. Linux uses the sandboxed `curl` unit. No Rust TLS | The explorer URL only, permanently (no CDN, but in model A a revocation then reaches clients only through check-ins or expiry); add Rust TLS (rejected in §6.5) |
| 4 | **Endpoints** | **IP literals only**, signed in the configuration. In model A, the explorer host's existing public address on a dedicated check-in port. Never a founder server address | Host names with DNS (rejected: allows redirection, §7.6) |
| 5 | **Observer models** | **A now.** Then **B** with a second trusted observer once a second owner-controlled host exists (failover). Then a **third** for majority mode | Stay on A (cheapest, single point of failure) |
| 6 | **Partner observers** | **No partners until written data-processing terms exist.** The disclosure uses generic wording, "observers run by PoCol or by partners under written terms", and the current list is published with the configuration | Name each partner in the app disclosure (needs a release per change) |
| 7 | **Federated observers** | **Ship `federatedInDraw = false` and the federated disclosure in phase 1**, so model C needs no client release later. Using C is a **separate, later decision** | Leave C out entirely (a later client release if it is ever wanted) |
| 8 | **Consent** | **An explicit *On* / *Off* choice with nothing pre-selected**, in the miner-role switch on Windows and Android. On Linux, `pocol presence on\|off` with the disclosure, required by the installer. Existing homes and servers stay off until they answer; a changed disclosure version asks again. Legal review of the disclosure (IP-derived country as personal data) before release | None recommended: pre-selected options are not clear consent |
| 9 | **Intervals** | **10-minute check-ins (8–12 min random) and a 30-minute freshness window** as initial targets, final only after the Android, Windows and Linux measurements of §11.3 pass. Fallback **15 / 45 minutes**, by configuration | Start at 15 / 45 |
| 10 | **Eligibility** | **The consensus definition**: status 1, not punished, bond HELD or ACCRUING, including ACCRUING below a quarter of the bond. Check-ins also **while mining is switched off** (disclosed), so every eligible miner can be located | Check in only while mining is on (fewer contacts, fewer located miners) |
| 11 | **Publication of blocks and rewards by country** | **Closed UTC days only**, published 1 hour after day close: the block count and total wei per country, with no breakdown by kind. **k = 3 distinct records** that won blocks or received rewards in the cell that day; below that, merged into "other". The same *k* applies to the live map, refreshed at most every 30 minutes. Internal day counters kept **365 days**; published days are permanent | k = 5 (more private, fewer countries shown) |
| 12 | **Attribution details** | **K = 60 blocks** confirmation depth before folding. The labels *adjusted*, *incomplete* and *rewards not indexed* are shown. Reporter cuts and bond accruals **count** as mining rewards, as they do today | Exclude reporter cuts (changes today's reward definition) |
| 13 | **Observer buffering** | **At most 1 minute**, deleted on acknowledgement; **at most 30 minutes** while the aggregator is unreachable, then deleted unsent | — |
| 14 | **DB-IP changeovers** | **Monthly DB-IP Lite release, pinned by SHA-256 in the configuration**, with a **7-day changeover window** for all observers | A quarterly update (less work, staler data) |
| 15 | **Linux registration** | **Approve `pocol register`** (status, quote, and confirm with a typed `yes`) as in §12.3, including `pendingVictims` and an optional `--reward-address`, recommended for servers. The default reward address is the miner key, with a warning. It ships independently of geolocation (phase 0b), with the Linux mining docs on the README and pocol.net | A documented stop-the-service path with `pocol wallet` (not recommended: manual and error-prone) |

## 19. Limits of this analysis

- **Unmeasured device costs.** Android and ARM costs, Doze behaviour and real traffic are estimates. §11.3 lists the
  gates that must be passed before the values are fixed.
- **No production checks beyond public probes.** The hosts were probed read-only: pocol.net is served by cPanel behind
  Cloudflare, explorer.pocol.net by Caddy, and both redirect HTTP to HTTPS. Not checked:
  - the live CP values;
  - the explorer host's firewall and Caddy logging;
  - Cloudflare's log retention for pocol.net;
  - whether `curl` is present on every Linux target.
- **Unmeasured Rust TLS costs.** Those figures (§6.5) come from a scratch dependency resolution; the binary size is
  UNVERIFIED.
- **Untested systemd path.** The `systemd-run` route for encrypted-credential keys in `pocol register` is not yet
  verified, so `--backup` is the first-version path on such hosts.
- **Unrun guard.** "No lock change" follows from the boundary file. The consensus guard was not run.
- **Draft formats.** The message and file formats are drafts, to be fixed with test vectors.
- **Physical location.** It cannot be established by any network method. The design reports network location and
  labels it so.
