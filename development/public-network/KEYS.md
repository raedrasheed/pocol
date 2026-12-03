# Independent keys and public-input genesis — experimental foundation

These commands remove the dependence on public label-derived signing secrets.
They do not close the [public launch gates](PLAN.md). Run the integration on loopback
until network acceptance is complete. Linux/Unix key files retain strict ownership and mode checks. The later
[standalone launcher](../../deploy/standalone/README.md) also supports Windows
through user-bound DPAPI ciphertext; it never treats a raw Unix key as a safe
Windows file. Android uses its app-private Unix storage with the same key checks.

## Generate keys at their owner

Build the release binaries from the exact reviewed source:

```sh
cargo +1.99.1 build --locked --release --bins --manifest-path prototypes/pocold/Cargo.toml
mkdir -m 700 /absolute/private/key-directory
prototypes/pocold/target/release/pocol-key generate \
  --out /absolute/private/key-directory/miner.pocol-key
prototypes/pocold/target/release/pocol-key generate \
  --out /absolute/private/key-directory/reward.pocol-key
```

On Unix, each command prints **only the public address**. The secret is 32 binary bytes,
generated through OS randomness, created exclusively with mode 0600 and fsynced.
Existing paths are never overwritten. Read the address again with:

```sh
prototypes/pocold/target/release/pocol-key address \
  --key-file /absolute/private/key-directory/miner.pocol-key
```

Files must be regular, have one link, be owned by the running user, have no group/
other permissions and contain a valid scalar. Final-component symlinks are refused.
The parent directory and host must also be protected. These files are **plaintext**
at rest, not encrypted keystores (for a standalone server's miner key, see the
encrypted systemd credential below). A file whose key controls real value, such as an
offline reward key, is held only on an offline device or in encrypted form. Temporary
secret input buffers are zeroized; no claim of complete process-memory erasure or
protection against a compromised operating system is made. Keep a controlled offline
backup, test recovery to the same address and retain access to reward keys.

### Encrypted backup of a key file

An offline key can be backed up encrypted, in the same 98-byte passphrase-encrypted
format as `pocol export-key` (PBKDF2-HMAC-SHA256, 600,000 iterations, AES-256-GCM):

```sh
prototypes/pocold/target/release/pocol-key export \
  --key-file /absolute/private/key-directory/reward.pocol-key --out reward.pocol-backup
prototypes/pocold/target/release/pocol-key import \
  --backup reward.pocol-backup --out /absolute/private/key-directory/restored.pocol-key
```

Both print only the public address. The passphrase is read from stdin, never from an
argument: on a terminal it is typed with echo off (a terminal whose echo cannot be
switched off is refused), otherwise it is one line on a pipe. `export` reads it twice
and refuses a passphrase shorter than 12 characters or one that guessing tools try
first. Neither command replaces an existing path: the backup is created with mode
0600, the restored key file like a generated one. A wrong passphrase or a damaged
backup is refused and writes nothing. To check that the backup restores the same
address without writing a second plaintext copy, run
`pocol-sign --chain-id ID --address --backup reward.pocol-backup`: it decrypts in memory and
prints the address. `import` writes a plaintext key file; delete it when it is not needed. `pocol-sign --backup FILE` signs straight
from the backup (the same transactions as `--key-file`), so the plaintext key need not
stay on the signing device. The backup is as strong as its passphrase: store it apart
from the passphrase. This is a portable backup, not a keystore or an HSM.

For a service, generate the miner key as the service user in a separate private key
directory. The node must run as that same user. Do not copy every miner's secret to
every host.

A standalone Linux server (`install-linux.sh`) can keep its miner key encrypted at rest
instead: `deploy/standalone/encrypt-server-key.sh` seals the key file into a systemd
credential with `systemd-creds encrypt`, bound to the host key and, where present, a
TPM2 (with systemd's default TPM2 policy, which systemd-creds(1) documents as PCR 7, so
firmware or Secure Boot changes can make it undecryptable). It writes a drop-in that
passes the credential through `LoadCredentialEncrypted=` and starts `pocol start
--key-credential pocol-identity`. Once the restarted service reports the same address,
and only when a passphrase-encrypted backup (`--backup FILE`) was checked to open to that
address, the script removes the plaintext file. The credential's plaintext is the same
32-byte key file and gets the same checks, except that a root owner as systemd places it
is accepted. With the option, the node reads only `$CREDENTIALS_DIRECTORY/NAME` and
refuses to start without it; it never falls back to the key file. Afterwards no plaintext
key file remains in the live state directory and later backups hold only the credential;
earlier backups, old disk blocks (journaling, copy-on-write, SSD) and any
`identity.pocol-key.replaced-*` files may still hold the plaintext. It does not protect
against root or a compromised running host, and it is no HSM. A credential sealed to one
machine is no backup either: keep the passphrase-encrypted backup. The standalone README,
"Encrypted server key", has the procedure, its limits and recovery. The script is tested
against fakes, not yet on the servers. The `pocold run --miner-key-file` path has no
credential option. No shared private-key list is needed to construct genesis. `*.pocol-key`
is ignored by Git, but that does not replace checking release and artifact contents.

### Recovery runbook

[RECOVERY.md](RECOVERY.md) is the key recovery runbook for the fresh network (gate K1):
backing up and restoring a server's miner key as the `pocol-standalone` user with
`pocol-key export`/`import` (and `pocol import-key` for a re-provisioned home), the
owner-held offline reward keys, a lost miner key (a new identity registers again; when
the old bond is refunded under the v3 Registry rules) and the faucet operator key.

## Construct a candidate using public information only

Create `public-genesis.json` with actual public addresses:

```json
{
  "chainId": 777912,
  "genesisTime": 1793275200,
  "registrationPerBlock": 1,
  "miners": [{"id": "0x1111111111111111111111111111111111111111", "reward": "0x2222222222222222222222222222222222222222"}],
  "accounts": [{"address": "0x3333333333333333333333333333333333333333", "wei": "1000000000000000000000000"}]
}
```

The addresses and time above are placeholders, **not usable signing identities or
a launch schedule**. Use fresh unique chainId/time and distribute one generated
network directory; do not independently regenerate genesis on different hosts.

```sh
prototypes/pocold/target/release/pocold init-testnet \
  --config public-genesis.json --out new-network-directory
```

The schema rejects unknown/duplicate fields, duplicate allocation/miner addresses,
reserved identities, invalid amounts and the production chainId. It preserves an
explicit reward allocation while setting its required durable nonce. It then derives
the roots and runs the existing full experimental admission before creating output.
Output contains `genesis.spec.hex`, `alloc.json`, `devnet.json` and public identities;
no private keys. R_max is explicitly bounded by the requested value and the gate.
No miner count/caps/gas policy is inferred from a hostname.

Candidate timing is P11's timing with the existing small-state experimental limits;
synthetic difficulty, retentionStress and admission waivers remain visible. This
does not constitute a production calibration or the complete normative P11 profile.

## Run/sign without labels

For a local test, with each process using a different data directory and ports:

```sh
prototypes/pocold/target/release/pocold run --network new-network-directory \
  --data node-data --name node1 --miner-key-file /absolute/private/key-directory/miner.pocol-key \
  --listen 127.0.0.1:30300 --rpc 127.0.0.1:8540 --state-store \
  --delta 1 --phi 1 --t-exec 1 --delta-rel 8 --gamma 5
```

Use `--peer IP:PORT` for known peers. `pocol-sign --key-file FILE` and
`pocol-site publish --key-file FILE` accept independent account keys instead of
`--account LABEL`; `pocol-sign --backup FILE` takes an encrypted backup instead.
Never supply more than one. `--miner-key-file` is mutually exclusive with
`--miner LABEL`; missing or duplicate key selectors fail. The old label switches
remain solely for existing disposable devnet fixtures.

The first private-testnet bundler in `deploy/private-testnet/` still uses disposable
labels. The later [public operations candidate](../../deploy/public-testnet/README.md)
uses independent public addresses and per-service local keys. It has its own launch
limitations and does not turn the private label-based bundle into a public release.

## Enrollment exercise

The local integration starts three genesis miners and a fourth key that is absent
from genesis. A funded reward account first sends a transaction so it has a durable
nonce. The fourth key signs `register(address)` to registry
`0x0000000000000000000000000000000000c0c001`, deposits the configured bond, enters
membership through normal execution and mines. A repeated registration must revert.
This proves the exercised path only, not unrestricted capacity, economic incentives
or resistance to Sybil/denial-of-service attacks.

```sh
python3 prototypes/pocold/tests/independent_keys.py -v
python3 prototypes/pocold/tests/e2e_independent_keys.py --work /tmp/pocol-key-test-new
```

The work directory contains real test secrets under `secrets/`; **never upload it**.
Only `public-evidence/` is eligible for review/artifacts. Tests check generation,
permissions, symlink/hardlink rejection, conflicting options, genesis validation,
signed transfers, enrollment, duplicate rejection, site publication/fetch and restart.

## Observer configuration root keys (Stage 4 presence, PR B2)

**Status: procedure and tools only.** No production root key, observer key, publisher key or revocation notice
exists yet, and nothing below may be run against Mainnet before the owner's decision record for gate G0 (the
ceremony) and the release that compiles the root set (G3). B3 adds the chain beacon reader, but it runs only in a
release that compiles presence anchors and a start height (G3). No release does yet, so nothing reads the beacon on
Mainnet; B5 and B6 add the rest. Sources: revision 4 §6.4 and revision 5 §2 in `development/decisions/`, and VA-SPEC
§8.4–§8.9, which win over this summary where they differ.

The root keys sign `observers.pocol.json` (the observers clients may check in with), rotation statements and
revocation notices. They are not miner, reward, account, release or publisher keys and are never used for anything
else.

- **2 of 3.** Three root keys, any two of which sign. One lost or stolen key never stops the owner and never lets an
  attacker sign.
- **Plaintext only in RAM.** A root exists only as 98-byte passphrase-encrypted backups (PBKDF2-HMAC-SHA256 with
  600,000 iterations, AES-256-GCM). Its plaintext appears only in RAM on an offline device, and only while signing.
- **Validity and renewal** (revision 5 §2.5). A configuration is valid for 180 days (the compiled bound is 200) and is
  renewed every 90 days, about four two-root sessions a year. The yearly root rotation is folded into one of them.
  Monitoring alerts from 30 days before expiry, daily until renewed. A missed renewal stops every client's check-ins
  when the file expires.

### Tools

| Tool | Where it comes from | Use |
|---|---|---|
| `pocol-key generate`, `pocol-key export` | the double-built release artifacts, checked against the published SHA-256 sums | creates a root key and its backups |
| `pocol-sign --address --backup` | same | opens a backup in memory and prints its address (`--chain-id` is required but unused) |
| `pocol-observer-config` | built by the owner from the reviewed tag on a trusted machine, with `cargo +1.99.1 build --locked --release --bins --manifest-path prototypes/pocold/Cargo.toml`; its SHA-256 is recorded in the decision record and checked on the offline device | `canonical`, `digest`, `sign`, `combine`, `verify`, `revoke-notice`, `beacon` |

`pocol-observer-config` is never in the miner packages (`package.py` and `double_build.py` list the shipped binaries,
and a test checks that it is absent). Its verification is the node's own code (`pocold::node::presence`), checked
against every B1 golden vector.

Its safety rules:
- It hashes the exact canonical body bytes under the domain its schema names, and never accepts a digest.
- It takes keys only from `--backup`; `--account`, `--key-file` and every unknown option are refused.
- It shows the summary, the body SHA-256 and the digest before it asks for the passphrase.
- It refuses to sign a configuration with a key that is not among the configuration's roots.
- It never replaces an existing output file.
- It refuses IP-literal endpoints unless `--allow-ip-literal-endpoints` is passed. Any signed configuration can be
  copied onto the public chain beacon, where an IP address stays public for good; use hostnames.
- Signed bodies are ASCII only. Arabic and other user-facing texts (consent, disclosure, display names) belong to the
  apps' translated disclosure (PR D5; owner decision 2026-11-29 D8), never to the signed file.

### Root-key ceremony (revision 4 §6.4, steps 1–5)

1. **Prepare.**
   - Use a dedicated offline device: never a server, and never a machine with a repo checkout. A Linux live USB
     system is simplest.
   - Keep networking physically off and, preferably, the internal disk disconnected.
   - Boot without swap (`swapoff -a`), and check that `swapon --show` prints nothing.
   - Carry over `pocol-key`, `pocol-sign` and `pocol-observer-config`, and check each SHA-256.
2. **Generate**, for root N in 1–3, in a RAM-only directory:
   ```sh
   mkdir -m 700 /dev/shm/r
   pocol-key generate --out /dev/shm/r/root-N.pocol-key   # write down the printed address
   ```
   Never let the plaintext reach a USB stick or an SSD.
3. **Back up.**
   - Write the backup straight to the first removable medium:
     ```sh
     pocol-key export --key-file /dev/shm/r/root-N.pocol-key --out /media/<stick-1>/root-N.pocol-backup
     ```
     The passphrase is dedicated, at least six random diceware words.
   - Copy it to a second medium.
   - On each copy, run `pocol-sign --chain-id 1 --address --backup <copy>` and compare the address with step 2.
   - Only then `rm -r /dev/shm/r` and power off.
4. **Store** in three places, P1 to P3:
   - Root N's two backup copies go to place N.
   - Its passphrase is written twice on paper and kept in the *other* two places.
   - Losing any one place leaves two usable roots, and stealing one place yields no complete root.
   - A paper copy of a backup can be its 196 hexadecimal characters, restorable with `xxd -r -p`; test that restore
     once.
5. **Publish.**
   - Record the three addresses in a dated owner-decision record and compile them into the release.
   - Publish them on pocol.net next to the release fingerprint, and compare them on several devices.

### Signing a configuration (step 6) and renewing it (step 6a)

- **Online, prepare the body.** Edit JSON, then convert it to its exact canonical bytes and review the printed
  summary:
  ```sh
  pocol-observer-config canonical --in observers-draft.json --out observers.body
  ```
- **Offline, two holders sign.** Each runs the following, checks the summary, the body SHA-256 and the digest against
  the online copy, then types the passphrase:
  ```sh
  pocol-observer-config sign --body observers.body --backup root-N.pocol-backup --out sig-N
  ```
- **Online, combine and verify against the published anchors.**
  ```sh
  pocol-observer-config combine --body observers.body --sig sig-1 --sig sig-2 --out observers.pocol.json
  pocol-observer-config verify --doc observers.pocol.json --chain-id <MAINNET_CHAIN_ID> \
    --genesis-hash <GENESIS_HASH> --root-epoch <EPOCH> --root <ROOT_1> --root <ROOT_2> --root <ROOT_3> \
    --threshold 2 --sequence <CURRENTLY_PUBLISHED_SEQUENCE>
  ```
  Publish to every configuration URL with the printed document SHA-256.
- **Renew every 90 days.** Each renewal is a new body with a higher `sequence`, `issuedAt` close to the session and
  `notAfter` 180 days later, signed the same way. Raise `geoip.minRelease` at each renewal: revision 5 §2.6 makes it
  replace the old monthly DB-IP pin.

### The release's compiled default (revision 4 §6.3)

Every client release compiles three anchors: the root epoch, the root set, and a signed default configuration. Before
a node adopts anything, the default is its list of observer keys and, when its rotation leads from the node's stored
root set (below), the beacon's baseline. Without one, the beacon adopts no configuration on a fresh install.

- **Re-sign the default just before each release**, in the same way as above. Its `rotation` lists every statement
  since the epoch's first compiled set, and its `roots` is the set the release compiles. The node refuses to start
  the presence store (`roots-mismatch`) with a default whose rotation leads away from the compiled roots.
- **Verify it** against the anchors the release compiles: `verify` with `--root-epoch`, `--root` and `--threshold`
  of the release, and `--sequence 0`.
- **Verify it again from every root set compiled earlier in the epoch** (`--root`/`--threshold` of each). Verified
  from the release's own set, the rotation needs no walk, so a missing or under-signed statement passes there.
  - From an earlier set, the statements after that set's last appearance in the chain are walked and their
    signatures checked. Together, these runs check every statement that a node on one of those sets can walk.
  - Statements inside a loop back to an earlier set are walked by no node, so the tool cannot check them either.
- **After a rotation,** the release compiles the new set and a default carrying the rotation. On a node that has
  adopted nothing, loading the state walks that rotation from the stored set and stores the new set. It walks only
  forward from the node's recorded position in the chain, so an older release never moves it back. A node that has
  adopted a configuration follows the rotation of the configurations it adopts.
- **When the default does not lead from a node's stored set,** the node keeps its set, and the default is not its
  beacon baseline: the node reports this. Its keys stay listed, and HTTPS, check-ins and import still work.
- **For a root-epoch release** (below), the default carries the new `rootEpoch`, no rotation, and the new root set,
  and is signed by that set.
- **Never ship a release without a default after a rotation.** A node records how far along the epoch's rotation
  chain its root set is, so that a retired set can never move it back. A release without a default tells it nothing,
  so it records position 0. Such a release may compile only the epoch's first root set, before any rotation.

### Rotation, test, revocation and recovery of root keys (steps 7–10)

- **Test, every 6 months.** On the offline device, run `pocol-sign --chain-id 1 --address --backup <copy>` for every
  copy, and compare each result with the published address.
- **Rotate,** when a holder or a place changes, and yearly.
  1. Create the new root as in steps 1–4.
  2. Write the rotation statement body (schema `pocol-observer-rotation-v1`; `index` counts from 1 since the epoch's
     compiled set; `oldRootSetHash` is the current set's hash, which `digest` prints for a configuration body). Convert
     it with `pocol-observer-config canonical`, as for a configuration.
  3. Two old roots and two new roots sign it; a root in both sets counts for both.
  4. Combine with the old set named:
     ```sh
     pocol-observer-config combine --body rotation.body --sig ... --out rotation.json \
       --old-root <OLD_1> --old-root <OLD_2> --old-root <OLD_3> --old-threshold 2
     ```
  5. Append `rotation.json` to the configuration's `rotation` list and set `roots` to the new set. The configuration
     itself is then signed by the new set.
  6. Re-sign every observer key's revocation notice under the new set (below).
  7. Retire the old keys (next item).
- **Retire the old keys** (owner decision 2026-12-01). A retired root threshold keeps full authority over every node
  that has not yet learned of the rotation, and configuration expiry does not stop it: its holder can sign fresh
  dates. So once, and only once, the rotation is in place:
  1. **Publish and verify the new full-chain configuration.** Publish it to every configuration URL and check that a
     node on the old set adopts it: `verify` with the old `--root`/`--threshold` walks the new statement and passes.
  2. **Publish the release carrying the chain.** Its default carries every statement since the epoch's first compiled
     set and ends at the new set. Verify it from every earlier set of the epoch (above). Nodes running it refuse
     anything that does not extend that chain (`rotation-behind`).
  3. **Securely destroy each retired key**, only after steps 1 and 2 are verified:
     - every backup copy (overwrite the removable media, or destroy them physically);
     - every paper copy of the backup;
     - both written copies of its passphrase.
  4. **Never destroy a key that stays in the new set.** A root in both sets keeps all its copies and its passphrase,
     at its place.
  5. **Keep the superseded revocation notices indefinitely** (below). They are what still reaches a node that has not
     learned of the rotation.
  6. **Record the retirement ceremony** in a dated owner-decision record. Record:
     - the retired addresses;
     - the new set and its hash;
     - the configuration's sequence and SHA-256, and the release that carries the chain;
     - what was destroyed, where, how and by whom, with two witnesses where possible;
     - the keys that were kept because they stay in the new set.
- **One root lost or exposed.** Rotate it out with the other two, and publish a dated notice.
- **Two roots compromised or lost.** Ship a client release with a higher root epoch and a new root set.
  1. Run the ceremony (steps 1–5) for three new roots, and record and publish them.
  2. Sign, with the new set, a default configuration of the new epoch (above) and compile it into the release with
     the new roots and epoch.
  3. Re-sign every enrolled key's revocation notice under the new epoch and set (below).

  A higher compiled epoch replaces the stored roots and resets the stored sequence to 0, so an attacker who pushed
  the sequence to its maximum cannot freeze clients. The revoked set is kept. That release rests on the release
  signing key and, for Android, the APK signing key.

  Clients that have not installed it stay on the old epoch. They refuse every file of the new epoch, so when their
  last file expires they show no presence until they install the release (revision 4 §6.4 step 10).

### Observer keys and sealed revocation notices (revision 5 §2.4)

- **At enrollment,** in the same two-root session that signs the configuration listing the key, sign a revocation
  notice for the active key and one for the standby key:
  ```sh
  pocol-observer-config revoke-notice --chain-id <MAINNET_CHAIN_ID> --genesis-hash <GENESIS_HASH> \
    --root-epoch <EPOCH> --root <ROOT_1> --root <ROOT_2> --root <ROOT_3> --threshold 2 \
    --key <OBSERVER_KEY> --out revoke-<id>-active.body
  pocol-observer-config sign --body revoke-<id>-active.body --backup root-N.pocol-backup --out rsig-N  # two roots
  pocol-observer-config combine --body revoke-<id>-active.body --sig rsig-1 --sig rsig-2 \
    --root <ROOT_1> --root <ROOT_2> --root <ROOT_3> --threshold 2 --out revoke-<id>-active.notice
  pocol-observer-config verify --kind revocation --doc revoke-<id>-active.notice ...   # the same anchors as above
  ```
  A notice names the hash of the root set that signs it. It is accepted only while that set is the adopted one. The
  tool refuses a notice for a root key, since a root leaves by rotation.
- **Sealed storage.**
  - The active key's notice and the standby key's notice are kept in **different** places, so one theft cannot
    revoke both.
  - Each notice is a file on a removable medium inside a tamper-evident sealed envelope, with a paper printout of
    its hexadecimal form.
  - The SHA-256 of each notice is written in the owner decision record, so a copy can be checked before it is
    published.
  - A notice is not secret in the cryptographic sense: it can only remove trust. But whoever publishes it ends that
    observer's service (in model A, all presence) until a new key is enrolled. Copies are therefore limited to the
    owner by default, and each additional holder is a decision of the owner.
  - The 98-byte backup format holds only a 32-byte key, so it cannot hold a notice. Encrypting notices would need
    another format, and none is added here.
- **Renewal.** At every root rotation and every root-epoch release, re-sign a notice for every enrolled key under
  the new set. **Keep every superseded notice indefinitely**, stored apart in the same way (owner decision
  2026-12-01). A node that never learned of the rotation accepts only the notice signed by the set it holds, however
  old.
- **Emergency.** Publish the current notice **and** every superseded notice for that key (revision 5 §2.4: "in an
  emergency both are published"). A client that has not yet adopted the latest root
  rotation accepts only the notice signed by the set it holds. Publish them through the beacon (below), and also
  through the configuration URLs and check-ins once B3, B5 and B6 serve them. No signing session is needed.
- **Never re-admitted.** A revoked key is never accepted again. A replacement observer uses a new key, enrolled with a
  new configuration through check-ins, HTTPS or manual import, never through the beacon.

### Publisher account and beacon publication runbook (revision 5 §2.2–§2.3)

**The publisher account.**
- It is a dedicated key, generated and backed up like any other key with `pocol-key generate` and `pocol-key
  export`. It is never a root, observer, miner or reward key.
- It is funded once with about 0.5 PCOL. The pool admits a transaction only if the balance covers the gas limit at
  `--max-fee` (its overdraft rule): the intrinsic gas that `beacon` prints, times `--max-fee`.
  - A document of 3–6 KB costs about 0.0001 PCOL at a base fee near the floor.
  - The largest document (64 KiB) needs about 1.07 million gas. At `pocol-sign`'s default `--max-fee` of 100 gwei,
    the balance must cover about 0.107 PCOL for that one transaction, even though far less is charged.
- The faucet cannot send calldata, so it cannot be used.
- Its key grants nothing: authority comes only from the root signatures. Anyone holding a validly signed document
  may publish it from any account, so the owner never has to be online in an emergency.
- Losing the publisher key costs only its balance.

**The procedure.** This applies once a release with the beacon reader (B3) and its anchors is out (G3). Until then no
node reads the beacon, and nothing is published.
- A node reads the beacon from its release's start height on (below), in chain order.
- A node whose beacon configurations are held (a first installation, a lost state, or offline longer than
  `configFetchSec`) applies notices at once. It keeps a configuration, verified, until a successful HTTPS or check-in
  round (B6) or an administrative end of the hold (below), then verifies it again before adopting it.
- While a node catches up, the notices in the newest blocks that revoke a key its configuration lists apply at once,
  fully verified, before the walk reaches them.
1. **Verify the document** against the published anchors with `pocol-observer-config verify`.
   - For a notice, pass `--kind revocation`. A notice reaches every client that holds the set which signed it.
   - For a configuration, also pass `--beacon-baseline <BASELINE> --sequence <SEQUENCE>`.
     - Each node applies the rules against its own baseline: the configuration it adopted in this epoch, or else
       its release's compiled default when that default leads from the node's stored root set. Clients that missed
       an update still hold an older one.
     - So run `verify` once for **every baseline still in circulation**: the compiled default of each supported
       release of this epoch, with `--sequence 0`, and each configuration published in this epoch that clients may
       still hold as adopted, **expired or not**, with its own sequence. An adopted configuration stays a node's
       baseline after it expires.
     - A beacon configuration reaches only the clients whose baseline passes. The others need HTTPS, a check-in or
       a manual import, or a notice if the aim is to stop a key.
     - The tool refuses a baseline that is not signed by the given roots for this network and epoch. It also needs
       `--sequence` to be the baseline's own sequence or 0, the only values a node holding it can store, because the
       node skips a document at or below its stored sequence.
   - It then applies all ten rules of VA-SPEC §8.7, and the beacon adopts the configuration only if it:
     - carries no new rotation and keeps the root set;
     - lists only keys the baseline lists under the same observer id;
     - keeps revoked every entry the baseline marks revoked;
     - lowers no `activeFrom`;
     - adds no endpoint;
     - turns no entry from federated to trusted;
     - keeps each entry's operator and label;
     - does not switch `federatedInDraw` on;
     - adds no configuration URL or aggregator;
     - does not lower `geoip.minRelease`.
   - A configuration that fails these rules is published only through HTTPS, check-ins or manual import.
2. **Build the calldata:**
   ```sh
   pocol-observer-config beacon --doc <DOC> --out calldata.hex
   ```
   It prints the beacon address (`--to`), the calldata size and the intrinsic gas (`--gas`, which is what a call to
   the code-less beacon address uses: 21,000 + 16 per non-zero byte + 4 per zero byte).
3. **Sign the transaction** on the publisher's device. Value is 0. The nonce comes from `eth_getTransactionCount` of
   the publisher address on the operator's own node. `pocol-sign` takes `--nonce`, `--gas` and `--count` in decimal or
   `0x` hexadecimal, as that call answers, and refuses anything else. It also refuses:
   - an option given without a value or with an empty one (an unset shell variable);
   - an option given twice: an appended `--tip` is refused, not ignored;
   - empty calldata and `--count 0`.

   Every option is checked before the passphrase is asked for.
   ```sh
   pocol-sign --chain-id <MAINNET_CHAIN_ID> --backup publisher.pocol-backup \
     --to <BEACON_ADDRESS> --data-file calldata.hex --gas <INTRINSIC_GAS> \
     --nonce <NONCE> --max-fee <WEI_PER_GAS> --tip <WEI_PER_GAS>
   ```
   - The tip defaults to 1 gwei. For an emergency notice in a full pool, raise it: the node's pool evicts its
     lowest-priority transaction for a new one of strictly higher priority (the exact rules are in `node.rs`,
     `admit_tx`).
   - The publisher's balance must cover `--gas` × `--max-fee` (the pool's overdraft rule). Check this before
     signing: the largest document at the default `--max-fee` needs about 0.107 PCOL.
   - The tip can never exceed `--max-fee`.
   - `--data-file` takes the hex from a file, because a 64 KiB document is longer than one command-line argument may
     be.
4. **Submit** the printed envelope with `eth_sendRawTransaction` to the operator's own node (loopback RPC).
5. **Confirm** it with `eth_getTransactionReceipt`.
   - Waiting K_SAFE = 6 blocks (about 60 s) is optional, because adoption is monotone and a reorg needs no undo.
   - A stuck transaction is replaced with the same nonce, raising both `--max-fee` and `--tip` by at least 10 %
     (the pool's replacement rule).
6. **Record** the transaction hash, block and document SHA-256 in the operations log, and publish the same document
   on pocol.net and the explorer.

**The release's start height (B3, VA-SPEC §8.19 item 6).** Each release that compiles presence anchors also
compiles the height its beacon reader starts at.
- It must be at or below the first block that could carry a document signed by the compiled roots and not reflected
  in the compiled default. In practice, take the head height before the ceremony that signed the default.
- Every key revoked on the chain before it must be marked `revoked` (or removed) in the default.
- A node keeps its own cursor: a later release never moves the cursor forward.

**Ending the hold by hand (owner decision 2026-12-03, VA-SPEC §8.19 item 11).** A node whose beacon configurations
are held normally waits for a successful HTTPS or check-in round. An administrator of the node's own machine can end
the hold instead. This also works for an observer node, a node that does not mine, and a miner that does not consent
to check-ins. Nothing is sent over the network and no miner address is disclosed.
1. Obtain the current signed configuration of the node's network and epoch: the file published on pocol.net, the same
   bytes the beacon carries. Check it with `pocol-observer-config verify` against the published anchors, and compare
   its SHA-256 with the one in the operations log.
2. As the user the node runs as, with the node running:
   ```sh
   pocold presence-import --home <ENGINE_HOME> --end-hold <CONFIG_FILE> [--wait 60]
   ```
   - `<ENGINE_HOME>` is the directory that holds `observers-state.json`.
   - The command writes a one-time request into `<ENGINE_HOME>/presence-admin/`. The directory is created with mode
     0700, and the request file is 0600.
   - The node refuses a request whose directory or file belongs to another user, that others can read or write, or
     that is a symbolic link. On Windows, the engine home's access control list protects it.
3. The running node verifies the document in full: network, epoch, rotation walk and position, signatures and
   threshold, expiry, an issue time in the future, and the store's adoption rules. It also requires:
   - an `issuedAt` at most 100 days old;
   - a sequence at or above the stored one, and at or above that of a held beacon configuration that still verifies
     in full. A candidate that does not verify never counts.
   - At the stored sequence, only the adopted document itself is accepted. At the held configuration's sequence,
     only that held document is accepted.
   - a request newer than the last one processed, created at most 10 minutes earlier. If the node stops between
     applying a request and removing it, the request is answered `ok` again after the restart, with the recorded
     sequence and SHA-256. It is answered `processed-but-held` instead if a recovery has held configurations
     again; then submit a new request.

   On success, one atomic write does all of the following:
   - adopts the configuration, if it is newer;
   - ends the hold;
   - drops the superseded held configuration;
   - records the request.

   The command prints the result, including `documentSha256`. The same record is in `pocol_status` (`beacon.admin`)
   and in `presence-admin/end-hold.result`. Copy it to the operations log. A refusal prints its code and changes
   nothing.
4. **What this does not prove.** A valid signature, the 100-day rule and the administrator's acknowledgement do not,
   even together, show that the document is the latest publication: a newer configuration may exist. Taking the
   current one from the published sources is the administrator's responsibility. A later HTTPS or check-in round, or
   the beacon, brings in a newer one when it exists.

### Presence state: filesystem, durability and recovery (owner decision 2026-12-01)

**Where it lives.**
- The node's presence state is `observers-state.json` in the engine home, next to `observers-state.created`, the
  marker that says a state existed.
- The engine home must be on a local journaled or copy-on-write filesystem: ext4, XFS, btrfs, ZFS, APFS, NTFS, or
  f2fs on Android.
- It must not be on FAT or exFAT (USB sticks, some SD cards), nor on a network share (NFS, SMB). The node does not
  check this.

**What the node does by itself** (VA-SPEC §8.18 item 2).
- Every change is written to a new temporary file, flushed, and renamed into place. A rename whose durability could
  not be confirmed is shown as a status note.
- After a crash or a power loss, a leftover temporary file is merged at the next start, but only if it validates as a
  successor: same network, no higher root epoch, no lower sequence or rotation position, and root sets reached by
  signed rotation statements. Revocations are only ever added.
- Anything doubtful stops presence alone. Mining, consensus, transactions, wallets and chain synchronization carry
  on.

**When presence reports `state`.** The detail names the file that was refused. Never delete anything.
1. Stop the node, and copy every `observers-state.*` file of the engine home aside, for the record.
2. **If the refused file is an unfinished write** (`observers-state.json.tmp` or `.merge`, "unfinished write not
   recovered"):
   - Keep `observers-state.json`: it is current.
   - Move only the file named in the detail out of the home, and start the node again.
   - If another file is then named, repeat one file at a time.
   - Never restore an older backup in this case: it would roll back the revocations and the rotation position the
     current file holds.
3. **If the refused file is `observers-state.json` itself:**
   - Restore the most recent good copy from your backups, then start the node.
   - Then import the latest signed configuration, followed by every sealed notice issued since the epoch's first
     compiled set, current and superseded.
   - A backup is older than the lost file, so anything accepted after it is back only once those imports are done.
4. If no good copy exists, follow the next case.

**When presence reports `state-lost`** (the state file is missing although the marker shows one existed).
- First restore the file as above, if a copy exists.
- Otherwise reset it explicitly, which a later B5 tool will expose. This forgets every revocation and the rotation
  position.
- Then, in this order:
  1. import the latest signed configuration, so that a rotation is followed first;
  2. import every sealed notice issued since the epoch's first compiled set, current and superseded;
  3. let the beacon reader deliver the notices published on the chain. A reset state has no cursor, so it walks
     again from the release's start height.

**First installation.**
- A home with no state file, no unfinished write and no marker is a first installation.
- So is a wiped home or a new device: losing every presence file together cannot be told apart. Such a node starts
  from its release's anchors. Install the current release, whose default carries the current chain, then import the
  sealed notices.

**Drills before release (gate G1, on a devnet only).**
- A pre-signed notice is published from sealed storage, after which every client and the aggregator stop using the
  key.
- A beacon configuration removes an entry, after which every client and the aggregator stop using that key.
- A notice is published into a full pool with `--tip`.
- A notice is published in a side branch.
- A node restarts.
- **Windows power-cut test (scheduled under G1).** On a Windows VM:
  1. Hard-reset the VM (power off, no shutdown) immediately after the node acknowledges each of these: a revocation,
     an adoption of a newer root set, and a recovery.
  2. Repeat at least 20 times each.
  3. After each restart, check that the acknowledged change is present, or that presence reports `state` or
     `state-lost`. A silently older state is a failure.
  4. Record the results in the G1 evidence.
- **The same power-cut test on a Linux machine** (ext4) and on an Android device (f2fs).
