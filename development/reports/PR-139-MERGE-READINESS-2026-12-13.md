# PR #139 — final review and merge readiness (2026-12-13)

PR #139 (`claude/network-convergence-hardening`) — the orphan-release state pin (B3), fixed-depth agreement (B2), CI failure evidence (B1) — after the owner's CI verification of `44d8a960`.

Scope:
- Not merged, not deployed, no production service touched.
- No consensus rule changed. No test weakened. C3 not started. PR #138 untouched.

The investigation itself is `NETWORK-CONVERGENCE-INVESTIGATION-2026-12-09.md`; this report covers only this review.

## 1. Commits

| Commit | Content |
|---|---|
| `ca28dd84065ab83a31c047cfe67be3a320bb9029` | Orphan-release state pin (`node.rs`), fixed-kSafe agreement (`e2e_public_genesis.py`), failure-evidence collector, report |
| `ab28fa4efee3823e8ada3b54cefa444f8c846248` | CI: the Observer sustained-load test alone; orphan-release tests and measurements in CI |
| `44d8a960abfaf1639e7db56258e8ee95173e0cf8` | Observer load-test diagnostics; report wording; frozen-tips proposal — **the head the owner's CI verified** |
| (this commit, on top of `44d8a960`) | This review: the findings' fixes (§3), the wallet and mining measurement (§4), this report |

Base: `adc74c60` (main, PR #137 merged).

## 2. How the review was done

Four independent read-only reviewers, each followed by an independent verifier that tried to refute every finding:
1. the pin invariant and session protection;
2. CPU, memory, recursion and orphan-processing bounds;
3. the evidence collector and the job log;
4. consensus, fork choice, identity and test strength.

They had the code and the questions, not this author's conclusions. Each verdict below states its evidence.

The wallet and mining measurement (§4) is new code: a real `pocol wallet` process, measured from outside.

## 3. Findings

### 3.1 Confirmed and fixed in this review

| # | Finding (verifier's severity) | Fix | Regression test |
|---|---|---|---|
| F1 | **The tip-split gap (minor; a weakening against base, confirmed).** `e2e_public_genesis.py` (B2) samples agreement at lowest head − kSafe (6) after a bounded wait; base sampled once at lowest head − 3. A persistent split whose fork point is less than kSafe below the head passed. | Kept the kSafe check unchanged and added `agree_at_tip`: the lowest head's height is fixed, and once every node has built kSafe blocks above it (bounded, 300 s), every node must report one (hash, stateRoot, receiptsRoot) there within `agree_at`'s 120 s bound. A transient equal-work tie is settled by the blocks built on it; a persistent split fails. Every assertion of the test is still there. | `--self-test`: a persistent split forked 2 below the tip **passes the kSafe check and fails the tip check**; a transient tie passes; only the tip height is read. |
| F2 | **Cancel keeps no evidence (important → minor; reproduced).** The runner signals only the step's bash, so the Python tests never saw the cancel's SIGINT. `e2e_devnet.py` also made status requests and node stops (10–30 s) before keeping anything, longer than the ~7.5 s until SIGTERM. The workflow comment claimed hang evidence on cancel. | Both network e2e steps now `exec` the test, so the test process is the step's process and receives the signal. On an interrupt, `e2e_devnet.py` keeps its logs and inputs first. `e2e_public_genesis.py` already copied its logs first. | A step script run the way the runner runs it (`bash --noprofile --norc -eo pipefail`) with SIGINT sent to the step's pid: without `exec` nothing is kept, with `exec` the test sees `KeyboardInterrupt`. Then the real suite (`e2e_devnet.py`), started the way the runner starts a step (a child process; SIGINT not ignored): SIGINT after 19–23 s (3–4 checks passed). It kept `e2e_devnet-interrupted-…` 0.4–0.5 s later, then its usual kept run, and exited 1; the collector took 10 files (logs, manifests, `net/devnet.json`) and excluded 39 (keys, journals, stores, profiles), with no non-loopback address left. The same launch with the old step command: the test ignored the SIGINT and was still running, orphaned, after the SIGTERM. |
| F3 | **The IPv6 redaction regex could hang the collect step (minor; reproduced).** Its three overlapping `*` runs backtracked cubically: `'a:'*800+'g'` took 6.8 s, growing about 8× per doubling. The collect step has no timeout. | A linear candidate: one maximal run of hex digits, `:` and `.`, then `ipaddress` decides, also without a trailing `.`/`:` or `:port`. | `--self-test` "linear on long colon and hex runs": 50,000-repetition runs of each shape in under 5 s in all; milliseconds measured. The old pattern took 6.8 s on `'a:'*800+'g'` alone, and on these inputs would not finish within any job's time. |
| F4 | **Redaction gaps (nit; forms the node does not emit today).** These passed through: an unbracketed IPv6 address with a port, or followed by `.` or `:`; addresses after `_` or a letter; a quoted secret value with a space (`{"token": "abc def"}` → `[REDACTED] def`); `Authorization: Basic`, `Cookie:` and URL `user:pass@`. The docstring claimed "every IPv6 text form". | Handled by the F3 candidate. IPv4 is matched after a letter or `_`. A quoted value is redacted whole. Basic, Cookie and URL user-info are redacted. The docstring now lists what is covered and what is not (address-group prefixes such as `10.1`, leading-zero quads). | `--self-test`: each form above, with the port and punctuation kept. |

### 3.2 Confirmed, not changed (pre-existing or accepted)

- **The job log prints unredacted node-log tails and the host address (pre-existing at `adc74c60`).**
  - On failure, `e2e_public_genesis.py` prints the last 3,000 characters of each node log to stderr. The PASS line prints `host`.
  - On GitHub-hosted runners that is a private runner address, and there are no keys in these logs.
  - So the artifact's IP redaction is defence in depth, not confidentiality, unless `POCOL_E2E_HOST` names a public address on a self-hosted runner.
  - Left as it was (outside this PR's change). Owner decision if wanted: route the tails through `e2e_evidence.redact`.
- **A free junk orphan child is enough to make a valid lighter block pinned (verifier: not a defect; documented in the investigation report §4.3, "Residual effect").**
  - That block's settle then keeps it and prunes one heavier unprotected side state.
  - The base already lets one equally cheap valid block displace that state through the same ranking.
  - Bounded: one state per relayed valid block, never a protected one, and every rebuild is charged to the same bucket.

### 3.3 Checked and found correct

**Pin invariant (items 1 and 2).**
- **One pin.** `orphan_pin` is an `Option`. Its only insert (`node.rs`, `pin_for_release`) sets `protect` and `orphan_pin` together, after taking and removing the previous pin.
- **No pin outlives an import.**
  - Every `Err` return of `import_with` comes before the pin.
  - Between the pin and the final `unpin` there is no `?` and no `return`; `fatal` and the restore failure exit the process.
  - A frame clears only its own pin, and a deeper frame can only take an ancestor's. So at the top-level return `orphan_pin` is `None`.
- **No session protection is removed.**
  - The pin is never taken over a protected hash.
  - `protect()` (the session's) runs only for a solicited block, and only for the block being imported. A pin is only taken in an unsolicited frame, and its children inherit `solicited = false`. So `protect()` never runs while a pin is held, and `unpin` cannot remove a session's entry.
  - Sessions start and end only from the event loop (Hello, Closed, sync tick), never inside `import_with`. The on-head hooks take `&Node`.
- **settle never prunes a protected state for the pin.**
  - The pin is taken only while the protected states that hold a state, plus the pin, fit within side_max. It uses the same filter as settle's ranking, and `protect.len() < protect_max`.
  - The pin cannot fill `protect` against a session ("protected branch bound reached" is reached only from the sync tick).
- **Nothing persisted changes.**
  - `protect` is not journaled. Live checkpoints record no protect set (`checkpoint::protect_of` returns None unless replaying).
  - The canonical index and finality run before the pin, or depend on the head only.
  - Replay never calls `pin_for_release`.

**Bounds (item 3).**
- **Orphan pool.** 64 parents, 16 per parent, 16 MiB (`node.rs`, enforced in `add_orphan`; the flood test filled exactly 64 / 1,024 / 932,800 B).
- **Recursion.**
  - The only recursion is `import_with → take_orphans → import_with`. It was already there at base, unchanged but for the `unpin` calls.
  - Each level consumes a distinct parent, so the depth is at most 65 frames.
  - Measured stack: about 3.2 KiB per level (bisected with `RUST_MIN_STACK`), so about 210 KiB for 65 levels.
  - Every node runs on a 16 MiB `consensus` thread (`pocold`, `pocol`, the wallet, mobile).
- **CPU.**
  - Each released block costs one validation.
  - Deep rebuilds are capped by the unsolicited bucket (`REBUILD_BURST` 8, refill 1 per `REBUILD_REFILL_MS` 1,000) and the session allowance (`SESSION_REBUILD_MAX` 4).
  - The pin path re-executed 0 blocks for the 10-, 25- and heavier 9-block branches. The no-pin path matches base (36 re-executions, bucket empty, tip evicted).
- **Memory.** settle keeps at most side_max states, protected ones included; the pin only chooses which. Peak RSS +0 KiB (10 blocks) and +72 KiB (25 blocks).
- **Pin cycling.** Junk children fail before the pin and cannot hold or move it. A 64 × 16 junk flood cost 0 re-executions and 0 tokens, with the branch stored whole.

**Consensus, fork choice, identity, balances, keys, rewards, transactions (item 6).**
- **Sources.**
  - The only production source changed is `prototypes/pocold/src/node.rs`, a reviewed node-local module (`=pocold::node` in `consensus-boundary.txt`).
  - None of the pinned files changed: `lib.rs`, `chain.rs`, `checkpoint.rs`, `history.rs`, `identity.rs`, `members.rs`, `secp_backend.rs`, `state_store.rs`, `statediff.rs`, `store.rs`, `types.rs`, `build.rs`, `consensus_boundary.rs`, `Cargo.toml`, `Cargo.lock`, `consensus-sources.lock`, `lp1-node`, `lp4-execution`, `tests/data/wire-golden.json`.
  - `cargo test --release --locked --test consensus_guard`: 21 passed, 0 failed (rerun on this review's tree). This includes `the_tree_matches_the_consensus_lock`, `the_real_lock_pins_every_wire_golden_key` and `build_info_reports_the_consensus_constants_and_the_pinned_aggregate`, so the build identity peers see is unchanged.
- **Validity and fork choice.**
  - `protect` is read in `chain.rs` only by the side-cap eviction and settle's pruning order: local retention, never validity.
  - A pinned state is the one validated against its header's stateRoot; without the pin the same code rebuilds the same state. The pin changes when a child is validated, not its verdict.
  - Fork choice ranks by total work, timely, signed, import sequence and hash. `import_seq` is assigned only in `Chain::insert`, which the pin does not call.
- **Untouched.** Execution, state, rewards, keys, the wire (no message variant or field added), genesis and chain id.

**Tests not weakened (item 6).**
- `observer.rs`: diagnostics only, no assertion removed.
- `five-device-build.yml`: checks that exactly one load test ran and that the rest were not dropped.
- `public-mainnet-e2e.yml`: only steps added.
- `e2e_devnet.py`: the frozen-tip and convergence checks are unchanged.
- The one weakening against base (F1) is closed above.

**Evidence collector (item 5).** These hold:
- Deny before allow, on the whole path.
- Raw 32-byte keys redacted as hex and base64. Symlinks and special files are skipped.
- Per-file (1 MiB, output bytes), total (40 MiB) and count (400) bounds.
- Truncation at a line start. Only redacted bytes are ever written.
- The upload holds only the sanitized directory, kept 14 days. `pull_request` trigger, `contents: read`, no persisted credentials.
- pocold has no RPC bearer, cookie or token authentication to leak.

## 4. Wallet and mining responsiveness during orphan cascades (item 4)

### 4.1 What was measured, and how

`tests/cascade_wallet_mining.rs` (`#[ignore]`, Unix; run explicitly). RPC latency is not used anywhere here; the RPC measurement (`b3_release_responsiveness`) stays a separate figure.

**Set-up, every step through the shipped binaries.**
- Three identities (`pocol identity`) and a v3 test genesis with them as miners (`pocold init-testnet`). H_cal is 3,000,000 H/s, a synthetic fixture value, so the wallet's one mining thread hashes for seconds per block.
- An invitation (`pocol network`) whose only seed is the harness.
- **The wallet is the real `pocol wallet` process**: identity `a`, a genesis miner, driven through its JSON command pipe (stdin/stdout).
- The harness answers the wallet node's Hello and sends it, parent first, the fixture of `tests/orphan_release.rs`: 40 canonical blocks and two heavier side branches holding the side_max side states.
- It then switches the wallet to the miner role and enables mining. Once the miner's first share arrives, it sends the lighter branch tip first (orphans). After a 400 ms baseline it sends the branch's first block, which starts the release.

**The two wallet measures.**
- **Command latency.** The round trip of `quote_send`, from the line written to stdin to its `quote` line read from stdout, back to back without pause, before, across and after the release. It is a real wallet command: it reads the pending pool and the head state and prices a transfer.
- **The wait of the command in flight when the release started.** The wallet handles one command per turn of its node's event loop (`wallet::stdio`), so this is how long a wallet user waits.

**The mining measure: forwarding delay of shares found during the release.**
- The wallet's miner sends its shares through the node's event loop (miner thread → channel → `on_miner` → broadcast), and the harness timestamps each one on arrival.
- The one hashing thread scans its nonce slice in order (`miner::scan`), so a share's nonce dates when it was found.
- Arrival = a + b·nonce is fitted (least squares) on the template's shares that arrived outside the release. Their residuals are the normal forwarding jitter.
- A share whose fitted finding time falls inside the release waited for it. Its delay is its arrival time minus that finding time.
- The fitted hash rate (8,700–11,500 nonces/ms in every run) stays linear through the release: the hashing thread itself is not stalled. Only the forwarding of what it finds waits.

**The release.** The branch's blocks the node relays back after importing them. An orphan child is imported with no source peer, so it is relayed to every peer: how many, and when the last arrived.

**Reproduce** (each DIR holds that build's `pocol` and `pocold`):

```
POCOL_MEASURE_BASELINE_MS=400 POCOL_MEASURE_BUILD_S=330 POCOL_MEASURE_HASH_RATE=3000000 POCOL_MEASURE_REPEAT=2 \
POCOL_MEASURE_BINS="original=DIR,final=DIR" cargo test --release --test cascade_wallet_mining -- \
  --ignored --exact --nocapture --test-threads=1 wallet_and_mining_during_release
```

**Runs.** Original binaries (`adc74c60`, built from the base tree) vs final (`44d8a960`), alternating, 10- and 25-block branches. Three invocations of two repeats each: **6 runs per cell**, 24 in all, on this host (4 CPUs).

### 4.2 Results

| Build | Branch | Stored | Release (first block's frame → last relayed block) | Wallet: wait of the `quote_send` in flight at the release | Mining: forwarding delay of shares found during the release (runs where any were) | Mining: calm forwarding jitter, max (same runs) |
|---|---|---|---|---|---|---|
| original | 10 blocks, fork at 20 | **9/10** ×6 | 189–310 ms | **198–318 ms** | 118–173 ms (4 runs, 10 shares) | 35–86 ms |
| final | 10 blocks, fork at 20 | 10/10 ×6 | 67–91 ms | **72–100 ms** | none found during a release (6 runs) | — |
| original | 25 blocks, fork at 10 | **9/25** ×6 | 236–273 ms | **241–277 ms** | 117–225 ms (2 runs, 6 shares) | 62–66 ms |
| final | 25 blocks, fork at 10 | 25/25 ×6 | 170–244 ms | **182–246 ms** | 111–236 ms (4 runs, 15 shares) | 5–61 ms |

**Outside the release.**
- An idle wallet's `quote_send` took p50 38–50 ms and at most 51–64 ms after every release, in both builds.
- The wallet takes one command per event-loop turn, and an idle loop turns about every 50 ms. That figure is the wallet's existing idle latency, unchanged by this PR.

**Blocks mined.**
- Every run mined 0–3 blocks, and mining continued after each release (shares and blocks kept arriving).
- In none of the 24 runs did a block's solution fall inside a release. The own blocks' nonce-dated finding times were 331–5,008 ms after the release started, and their arrival residuals −41 to +63 ms were within the fit's error.
- So the delay of a mined block found during a release was **not observed directly**. A solution takes the same path as a share (miner channel → event loop → import → broadcast), so it would wait like the shares above plus its own import. That is an inference, not a measurement.

### 4.3 Reading

**The cascade holds the node's event loop for one stretch.** A wallet command that arrives during it waits until the stretch ends: about its length plus up to one loop turn. So does every share the miner finds meanwhile.

**The hashing thread keeps hashing; nothing is lost.** Every share found during a release arrived after it.

**Compared with the original:**
- **10-block branch:** the final code stores the whole branch, against 9 of 10, and holds the loop for 67–91 ms instead of 189–310 ms. The wallet waited 72–100 ms instead of 198–318 ms.
- **25-block branch:** the final code stores 25 of 25, against 9 of 25, in a stretch about as long: 170–244 ms against 236–273 ms. The original stopped after 9 blocks and dropped the rest; the final code validates all 25, once each. The wallet waited 182–246 ms instead of 241–277 ms.
- **Shares found during a release:** forwarded 111–236 ms late with the final code, 117–225 ms with the original.

**Not measured.**
- A 64-parent (worst-case) cascade.
- A mined block found during a release (see above).
- Other hosts. The measurements are from one 4-CPU host.

## 5. Test results

Local, this host (4 CPUs), on this review's tree. `node.rs` is unchanged since `44d8a960`.

| Test | Result |
|---|---|
| `cargo test --release --locked --test orphan_release -- --test-threads=1` | **8 passed, 0 failed, 2 ignored**; exactly 8 `test b3_… ok` lines (the CI step's two checks) |
| `orphan_release` measurements (`b3_measure`, `b3_release_responsiveness`, `--ignored --exact`) | 2 passed. 10/10 and 25/25 stored, 0 re-executed, 0 tokens; release 54 and 179 ms; peak RSS +16 and +72 KiB. RPC max during the release 64 and 211 ms (idle p50 about 1.5 ms). |
| `cargo test --release --locked --test consensus_guard` | **21 passed, 0 failed** |
| `cargo test --release --locked --no-run` (every test target, the new measurement included) | builds, no warning |
| `e2e_public_genesis.py --self-test` | PASS, the F1 tip-check cases included |
| `e2e_evidence.py --self-test` | PASS, 14 checks: the F3 timing case and the F4 forms included |
| `e2e_public_genesis.py`, full run, final binaries | **PASS**. kSafe 6: agreement at height 29 at the first sample. Every node built 6 blocks above tip height 35 in 14.2 s (bound 300 s) and agreed there at the first sample (bound 120 s). Every other check unchanged and passing. |
| Cancel of `e2e_devnet.py` as the runner cancels (§3.1 F2) | evidence kept 0.4 s after SIGINT; without `exec`, none kept |
| `tests/cascade_wallet_mining.rs` (§4) | 24 measured runs, every set-up control passed |

**From the independent reviewers, at `44d8a960`.**
- `orphan_release --include-ignored`: 10 passed.
- `consensus_guard`: 21 passed.
- The stack bisection (§3.3).

**Not run locally this round.**
- A full `e2e_devnet.py`. Its change is the interrupt path only, which the cancel test exercised; the suite itself ran green in the owner's CI at `44d8a960`.
- The rest of the full suite. No production source changed in this round.

**The owner's CI at `44d8a960`.**
- All 11 workflows green, including the orphan-release step (8 tests and both measurements), the full Mainnet E2E, the fixed-height self-test and the frozen-tip assertion.

## 6. Equal-work convergence: still open (item 7)

**PR #139 does not resolve network partitioning.**

What it changes:
- A node that receives a valid branch through its orphan pool now stores it whole instead of dropping it (B3).
- The public-genesis test now fails on a persistent tip split (F1).
- CI keeps sanitized evidence of a failure.

What remains, tracked here and in the investigation report §5:
- **Equal-work splits persist while no block is mined.**
  - Fork choice breaks an equal-work tie locally (consensus.md §9: timely, signed, import order, hash), so nodes can hold different tips of equal work indefinitely.
  - Reconnecting does not resolve it: each node already stores the other's tip, so no sync session starts (B4 trials, investigation report §5.1–5.2).
  - It resolves when a block extends one tip.
- **The frozen-tips assertion in `e2e_devnet.py` is unchanged and still expects identical tips at a moment no rule guarantees them.**
  - PR #138's Mainnet E2E failed on it.
  - A protocol-correct replacement (convergence verified after mining resumes; work, shared prefix and replay checks kept) is proposed on `claude/frozen-tips-proposal` (`62a79156`, no PR). It needs the owner's decision.
- **Whether equal-work tips should converge without new blocks is a consensus question** (a deterministic network-wide tie-break), outside this PR and outside what was authorised.

## 7. Remaining risks

1. **Equal-work tips can stay split while no block is mined (§6).** Not addressed by this PR. The `e2e_devnet.py` frozen-tips assertion can still fail on it, as on PR #138; the proposal awaits a decision.
2. **A cascade holds the event loop for one stretch.**
   - Measured with the final code (§4): the loop was held at most 244 ms for a 25-block branch on a 4-CPU host. A wallet command waited at most 246 ms (the hold plus up to one loop turn), and shares the miner found meanwhile were forwarded up to 236 ms late.
   - A 64-parent cascade, the pool's bound, was not measured. Its stretch grows with the branch's length (one validation per block).
   - It is bounded by the pool's bounds and was already possible at base for a heavier branch, which the original code also validated to its end.
   - The stack it needs (about 210 KiB at 65 levels) is far within the 16 MiB node thread.
3. **The pin's documented residual effect.** A free junk orphan child is enough to make a relayed valid lighter block pinned, displacing one heavier unprotected side state, rebuilt later at the same charged cost (§3.2).
4. **The wallet's idle command latency is up to about 50 ms (one event-loop turn).** Pre-existing, unchanged, outside this PR.
5. **CI evidence.**
   - Job-log tails are not redacted (pre-existing, §3.2).
   - Cancel-time evidence depends on the runner's SIGINT-then-SIGTERM interval (about 7.5 s). The logs are copied first, but node snapshots after them may be cut off.
6. **Measurement scope.** The wallet and mining figures are from one host and 6 runs per case. The mined-block delay during a release is inferred, not observed (§4.2).
7. **The Observer sustained-load failure is explained (§10).**
   - The cause is the runner's netfilter conntrack table, combined with a harness that had no connect deadline. It was reproduced exactly; it is not a server defect.
   - Fixed in `519a20d3`; not yet confirmed in CI.
   - **Operational note.** A real Observer behind a firewall that tracks connections inherits the same limit under a check-in flood: about 2,200 new connections a second with 262,144 entries held 120 s each. Its check-in port should be untracked (NOTRACK) or the table sized for it. This is deployment guidance, not a code change.
8. **Unredacted job-log output (§9.5).** It exposes no keys, tokens or credentials, only infrastructure facts: the runner's private address and kernel settings. A self-hosted runner with a public `POCOL_E2E_HOST` would expose that address.

## 8. Merge readiness

> **Superseded by §16**, the final assessment at head `83f252e2`.

**Not ready yet: one workflow is red at `775ae711` (§13), fixed in `d82a49a7`; it needs a green CI round.**

The owner's CI at `775ae711`: 12 of 13 workflows passed. Among them:
- Mainnet E2E;
- Native Release Packages;
- Sites E2E (the `ec5d8150` fix);
- Websites;
- Consensus Rules;
- the Linux native workflow (the `519a20d3` Observer fix).

The only failure was Public Testnet Compatibility and Operations, on an RPC port collision in a consensus test. Its cause is the test harness's port reservation (§13), fixed in its own commit.

Required before merge:
- **A green CI round on the new head**, Public Testnet Compatibility and Operations in particular.
- **A decision on the frozen-tips assertion.** It passed at `775ae711`, but it can still fail on a legitimate equal-work split deeper than one block (§12). The replacement is a separate draft PR, `claude/frozen-tips-convergence` (§15); PR #139 does not change the assertion.
- **The owner's acceptance of the open risks in §7**, above all that equal-work convergence is **not** resolved by this PR (§6).

As of `44d8a960`, before CI at `c644988e`:

What this review established:
- **Pin and sessions (items 1–2).** The single-pin invariant holds on every import, rejection, recursion, session, pruning and cleanup path. No sync-session protection can be removed by it.
- **Bounds (item 3).** Orphan processing is bounded: pool 64/16/16 MiB, depth ≤ 65 at about 3.2 KiB per level, rebuild budgets unchanged, at most side_max states.
- **Responsiveness (item 4).** Measured on a real wallet process with mining: final code 72–100 ms (10 blocks) and 182–246 ms (25 blocks) of wallet wait during a release, against 198–318 ms and 241–277 ms for the original, which also dropped most of the branch. Shares found during a release were forwarded 111–236 ms late; hashing did not stop.
- **Collector (item 5).** Its confirmed defects (F2–F4) are fixed, with regression tests.
- **Consensus (item 6).** Validity, fork choice, network identity, balances, keys, rewards and transaction compatibility are unchanged; the consensus lock and wire golden file are untouched and the guard passes.
- **Tests.** The one weakening against base (F1) is closed, and no test was weakened.

Not done, as instructed:
- No merge, deploy or production change.
- No consensus rule changed, C3 not started, PR #138 untouched.

## 9. CI at `c644988e` (owner-verified, 2026-12-13) and the Observer sustained-load failure

> **Superseded by §10.** The owner's CI diagnostics established the cause: the runner's connection-tracking table filled and a harness connect had no deadline. The cause was reproduced exactly and fixed in `519a20d3`. Kept below as the record of the earlier analysis.

### 9.1 Results

Reported by the owner. This session cannot read the job log: GitHub access to `raedrasheed/pocol` is blocked here.
- 10 of 11 workflows passed: the full Mainnet E2E (this review's tip check and `exec` steps included), the Windows and Android builds, and the native reproducibility checks.
- The Linux native workflow (`five-device-build.yml`) failed at `tests/observer.rs:1897`, `sustained_load_and_floods_at_the_production_limits`: "the sustainable rate is reached under overload: 36.64705882352941". The assertion is at least 0.6 × CHALLENGE_RATE (128/s), i.e. 76.8/s, averaged over seconds 3–20.
- The cross-platform consensus identity comparison depends on that job, so it was skipped.

### 9.2 What is established

**Not a code change between a passing and a failing run.**
- Between `44d8a960` (all 11 workflows green) and `c644988e` (this failure), nothing under `prototypes/pocold/src` changed, and `five-device-build.yml` did not change either.
- The Observer sources (`src/node/observer.rs`, `src/node/observer/`) are byte-identical to main (`adc74c60`), and so is the test's workload.
- The PR's only production change (`node.rs`, the orphan pin) is not on the Observer's path: the listener is its own thread, and the test's node imports no orphans.
- So the same code passed and failed on the same workflow. Including `ab28fa4e` (57.5/s, failed), three CI runs of identical Observer code gave two failures and one pass.

**This host cannot reproduce it.** Every run below sustained exactly 128.0/s, with every charge counter (helloTimeouts, unanswered, late, frameErrors, refusedGroup, refusedPlaces, retry) at 0:

| Condition (this host, 4 CPUs, kernel 6.18) | Hellos offered | Sustained |
|---|---|---|
| The test alone, as CI runs it | 38,974/s | 128.0/s |
| Two instances at once | 38,352/s and 34,382/s | 128.0/s each |
| Four instances pinned to one CPU | 7,340–8,250/s each (half CI's earlier 15,314/s) | 128.0/s each; listener loop up to 46 ms |
| TIME_WAIT kept, not dropped (`tcp_max_tw_buckets` 1,048,576; 501,631 in TIME_WAIT, no overflow) | 34,738/s | 128.0/s |
| The whole process paused 2.5 s of every 4 s (SIGSTOP/SIGCONT: a stand-in for VM steal) | 18,277/s | **95.0/s**; per second [128, 128, 79, 0, 0, 305, 79, 0, 0, 304, …] |

The earlier round also tried 1 CPU, 2 CPUs, 4 user-space CPU hogs and TIME_WAIT overflow: 128/s each time.

**What the code allows** (`src/node/observer/listen.rs`).
- A Challenge needs a token from the global bucket (128/s, depth 256, 64 reserved for ticket holders) and from the source group's bucket (4/s, depth 16).
- **Only grants take global tokens.** So a sustained rate far below 128/s while thousands of Hellos a second are offered means the refusals came from group buckets, or from retries that grant nothing.
- Group buckets lose tokens only to grants, or to charges: a Hello not read within 500 ms of its accept, a Challenge closed unanswered, a bad frame, a late Presence.
- The loop reads every ready connection before it checks deadlines, so a buffered Hello is not charged for the listener's own delay.
- So the sub-rate cases are three:
  - (a) charges;
  - (b) demand concentrated on fewer than 32 groups at a time, e.g. client threads stalled in `connect` while the rest flood;
  - (c) the whole process not running for longer than the bucket's 1.5 s of usable depth (192 tokens): VM steal or a host pause.
- Under (c) the test measures the runner's availability, not the server. The pause emulation shows (c) can fail the test with no server defect. A 36.6/s average needs pauses longer than the 2.5 s emulated.
- The earlier failing run (`ab28fa4e`) fits (b) or (c), not CPU saturation: its process used 31.0 s of CPU over the 20 s phase (about 1.5 of 4 CPUs; 46.6 s here), and its listener loop never took more than 2.1 ms a turn.

### 9.3 Classification

- **Production regression: no.** The code is identical to a passing run and to main.
- **TCP resource exhaustion: not supported.** Up to 501,631 TIME_WAIT sockets, and kernel listen queues with no drop or overflow, still gave 128/s here. The failing job's own `TcpExt` and `TCP:` figures decide it for that runner.
- **Flaky: not assumed.**
- **Test-design defect, CI-environment limitation, or another cause: not yet decided.** The failing job's diagnostics decide.
  - Under (b) or (c), it is a test-design weakness: the assertion depends on the runner and the in-process harness delivering demand. The fix would make the harness hold its demand and report the runner's availability, without lowering the threshold or changing the workload.
  - Under (a) on that runner, it is a server issue under load, to be fixed in the listener.
  - No change has been made: none can be justified without that evidence.

### 9.4 What decides it

**Read from the failing job (151044959269), and the passing one at `44d8a960`.** The test prints this line before it asserts, so it is in the failed job's log.

The `B5 DIAG` line:
- **Server counters over the phase:** challenges, budgetRefused, helloTimeouts, unanswered, late, frameErrors, refusedGroup, refusedPlaces, retry. Non-zero charges mean (a).
- **Challenges received per second:** zeros with bursts of about 300 mean (c).
- **Hellos per client thread (min..max)** and the **round-trip max:** a wide spread, or seconds-long round trips, mean (b).
- **Host CPU over the phase:** steal, softirq.
- **Kernel TcpExt** (ListenOverflows, ListenDrops, TCPTimeWaitOverflow, …), **TCP: tw**, and the **kernel settings**.

The `B5 SUSTAINED` line: Hellos offered, process CPU and the listener loop maximum.

### 9.5 Unredacted failure output in the job log (item 8)

Reviewed on this round's runs, the kept evidence of a cancelled run, and the 2026-12-09 evidence.

**What reaches the job log unredacted:**
- **`e2e_public_genesis.py`'s last 3,000 characters of each node log** (pre-existing). These hold: heights, block hashes, template ids, the admission and status JSON (peer addresses), and the one log line that prints an address (`discovery.rs:270`, a self-connection).
- **The PASS line's `host`:** the address the founders peer over. On hosted runners it is the runner's private address (`192.0.2.2` in the local run; an Azure private address in CI).
- **The Observer `B5 DIAG`:** names, ids and CPU times of the runner's busiest processes, `/proc/stat` totals, and kernel TCP settings and counters.

**Not present:**
- No keys: key files are written once, never printed, and pocol has no RPC bearer, cookie or token to log.
- No wallet secrets or credentials.

**Assessment.** No sensitive secret is exposed. What is exposed is ephemeral infrastructure information of a throwaway runner.

**One case is not.** A self-hosted runner with `POCOL_E2E_HOST` set to a public address would publish that address. If the owner wants the job log held to the artifact's standard, the node-log tails could be passed through `e2e_evidence.redact`. That is an owner decision; it was not changed here.

### 9.6 Item 10

The frozen-tips proposal is explained separately, on its own branch: `claude/frozen-tips-proposal`, `development/reports/FROZEN-TIPS-PROPOSAL-2026-12-13.md` (commit `e29c2b42`).
- Its commit changes one test file, `e2e_devnet.py`.
- Fork choice, consensus, binaries and Mainnet compatibility are untouched.
- It removes the frozen state's one-block tolerance and adds the tie check, convergence to a fixed height after mining resumes, and the work re-check.
- It is not implemented in PR #139, as instructed.

## 10. The Observer sustained-load failure: root cause and fix (`519a20d3`)

### 10.1 What happened

**The owner's diagnostics from the three CI runs.**

| Job (head) | Result | Pattern |
|---|---|---|
| 149297917428 (`44d8a960`) | passed at 82.4/s | Hellos stop at second 14 |
| 151044959269 (`c644988e`) | failed at 36.6/s | Hellos stop at second 8 |
| 151085166627 (`fc25fdfc`) | 128.0/s | demand all 20 s |

- In both of the first two runs, every one of the 16 client threads then sent exactly one Hello and received one grant **after** the 20 s phase (the 16 at index 20, where counts are clamped).
- The failing run's figures:
  - Hellos per thread 18,761..18,867, i.e. no thread was slower than the others;
  - granted round-trip p99 and max 134,217,728 µs;
  - zero failed reads, group refusals, Hello timeouts, frame errors, listen drops and steal.

**The 134,217,728 µs value.** `hist_pct` prints `1 << i` for the bucket whose values have bit length `i`. So 2^27 is the bucket's upper bound: a real delay of 67.1 s to 134.2 s, not a saturated histogram (which tops out at 2^31 µs). The round trip is measured from before `dial`. Each thread's last `connect` therefore blocked 67–134 s, and its Hello went out after the phase.

### 10.2 Root cause: the runner's connection-tracking table, and a connect without a deadline

**Netfilter connection tracking.**
- GitHub's Ubuntu runners carry Docker's rules, so netfilter tracks connections, loopback included. Its table holds `nf_conntrack_max` 262,144 entries.
- Each closed connection keeps its entry 120 s (`nf_conntrack_tcp_timeout_time_wait`).
- The flood opens 15,000–60,000 connections a second, so the table fills after about 300,000 connections. Both stalled runs stopped at 305,985 and 300,945 Hellos.
- From then on netfilter drops every new SYN, below TCP. That is why TCP's ListenDrops shows nothing.
- Each client's blocking `connect` retransmits SYNs until entries expire. That takes the measured 67–134 s.
- The server granted 128/s for as long as demand reached it.

**Exact reproduction here, with connection tracking switched on** (one rule that uses conntrack; this container has it loaded but idle):
- The table reached 262,144 within 10 s.
- Sustained 43.3/s.
- Hellos ended at second 9; 16 Hellos and 16 grants at index 20.
- Granted round trip in the 2^27 bucket.
- ListenDrops 0, Hello timeouts 0, failed reads 0.

**With the same tracking on, but loopback exempted** (raw-table `NOTRACK` on `lo`): the table stayed at 27 entries and the test sustained **128.0/s**.

**Why `fc25fdfc` passed.** It offered 1,230,341 Hellos and never stalled, which points to a runner without active connection tracking. Its kernel figures can confirm this; the new `B5 CONNECT` line reports conntrack directly.

**Classification.**
- A **CI-environment limitation**, which the **harness design** turned into a misleading failure: a blocking connect with no deadline let demand stop silently, and the test then blamed the server's rate.
- **Not** a production regression: the code is identical to main and to the passing heads.
- **Not** TCP resource exhaustion: TIME_WAIT overflow plays no part, as the reproduction shows.
- **Not** flaky: it is deterministic once the table is full.

### 10.3 Fix (thresholds, workload, duration and assertions unchanged)

`tests/observer.rs`:
- **`dial_by`.** The flood's connect gives up at the phase's end instead of blocking through the SYN retry schedule, and is counted. No client outlives its phase, so nothing spills into index 20.
- **A precondition, checked before the rate assertions (which are unchanged).** If any second of the measured window has no Hello, the test fails and names the cause: stalled connects, conntrack entries and drops. It no longer reports a rate it never asked the server for.
- **`B5 CONNECT`.** Stalled connects by the second they started, plus conntrack entries, limit, drops, early drops and failed inserts.
- **Regression tests (deterministic).**
  - `a_flood_connect_never_outlives_its_phase`: a listener with backlog 0 that never accepts drops SYNs once its queue is full, with no firewall involved. `dial_by` ends at its 300 ms deadline. Control: a plain blocking connect was still stuck at 12 s.
  - `the_sustained_rate_is_measured_only_with_demand_in_every_second`: the precondition on the three CI runs' arrays. The two stalled runs are flagged at seconds 8 and 14; the latest passes.

`five-device-build.yml`:
- For the load test only, the runner's loopback traffic is not tracked (raw `NOTRACK` on `lo`, inserted and removed around it), and conntrack is printed.
- This removes a bottleneck of the runner's firewall, which is not part of the code under test. No Observer limit, rate or budget changes.

**Verified here.**
- The Observer suite as CI runs it: the other 23 pass, then the load test alone at 128.0/s. The CI step's own count check holds (23 + 1 = 25 listed − 1 ignored).
- With conntrack active and no exemption, the test now ends in 25 s and names the cause: "no Hello in second 8 … conntrack 262144 of 262144, drops +128". Before the fix it overran by minutes and reported 43.3/s.

## 11. Sites E2E at `fc25fdfc`: "Chain changed. Retry the membership read." (fixed in `ec5d8150`)

**What fails.** Job 151085165969: `FAIL explorer/IDE smoke completed — Error: {"code":-32022,…}`.

**The gateway is correct.**
- It reads `pocol_getMembers`, `pocol_getMember` and `pocol_getMemberCounts` at one head.
- It answers only if that head is still the head when it finishes (`deploy/rewards/gateway.py`, `ChainMoved`). The answer is a whole snapshot (`height`, `blockHash`) or -32022, never a mix.
- On a devnet that mines continuously, a read can straddle a block.

**The products handle it.**
- The explorer bundle's refresh shows "Data delayed" and retries at its next automatic refresh.
- The IDE makes no membership read.

**The defect was the smoke test's.** Three membership reads (lines 157, 159, 188) and the summary batch went through a helper that throws on any error. That turned this documented, retryable refusal into a fatal one.

**Fix (`ec5d8150`).**
- `deploy/websites/tests/membership_read.mjs` retries only -32022:
  - at most 4 attempts;
  - pausing 600 ms, or 2.5 s for `pocol_getMember` (20 of the client's 40 read tokens at 10 a second), so the gateway's per-client budget refills;
  - logging each retry.
- Each attempt is a complete new read, so whatever is returned is one consistent single-block snapshot. Every other error is thrown at once.
- Deterministic unit tests (`membership_read.test.mjs`, run in `websites.yml`) cover four cases: success after two refusals, the bound, no retry of any other code, and no pause on a first answer.
- The full smoke passed locally twice (Node front, Caddy not installed here): 48 of 48 checks. The second run needed no retry.

## 12. Mainnet E2E at `fc25fdfc`: frozen tips (not this PR's change)

**The failure.** Job 151085166484: `FAIL frozen tips: identical canonical hash/stateRoot/receiptsRoot at heights 1..104, at most one block below the lowest head — lowest head h=106; heads equal-work siblings`.

**Why it is not this PR's.**
- `fc25fdfc` changed only this report.
- The assertion is unchanged from main.
- PR #138's Mainnet E2E failed the same way.

**What the failure is.** A frozen equal-work split two blocks deep. The protocol permits it (consensus.md §9: an equal-work tie is broken locally), and the assertion's one-block tolerance is not a protocol guarantee (§6). It is the open equal-work convergence issue, which this PR does not resolve.

**Where the replacement is.** `claude/frozen-tips-convergence`, based on main, with no PR #139 commit. Its explanation is `development/reports/FROZEN-TIPS-PROPOSAL-2026-12-13.md` on that branch. It replaces the tolerance with:
- a tie check (every node stores every other head);
- convergence at every height to a fixed H after mining resumes;
- a work re-check.

It also:
- keeps the divergence depth (printed and in the result line);
- adds deterministic negative controls: a missing branch, a wrong work and a persistent disagreement after mining resumes each fail.

**Until the owner decides,** PR #139's Mainnet E2E can fail on this assertion whenever a run freezes an equal-work split deeper than one block.

## 13. Public Testnet Compatibility and Operations at `775ae711`: an RPC port collision (fixed in `d82a49a7`)

**The failure.** Job 151124850831: `a_sync_session_refetches_an_evicted_branch_and_serves_it`, `tests/consensus.rs:3347:24`, `called Result::unwrap() on an Err value: "rpc bind 127.0.0.1:39413: Address already in use (os error 98)"`. Consensus suite: 169 passed, 1 failed, 10 ignored.

### 13.1 Root cause: a check-then-use race on ports from the ephemeral range

**The reservation pattern.**
- The test reserved its six ports with `TcpListener::bind("127.0.0.1:0")`, read the number and dropped the listener.
- It passed the number to `Node::open`, which binds it at `start_network` (`src/rpc.rs:638` for RPC). Line 3347 is `na.start_network()`.
- A port the kernel hands out for `bind 0` comes from its ephemeral range (32768–60999 on Linux), which is also where every outbound connection's source port comes from. Between the drop and the node's bind, any outbound connection in the process could take that port.
- Rust's listener sets SO_REUSEADDR, so a TIME_WAIT on that port does not block the bind; a live socket does.

**Where the connections come from.**
- The suite runs with `--test-threads=1` in this workflow, so concurrent tests are not the source.
- The suite's tests start nodes with `std::thread::spawn(move||n.run())` and never stop them. Those nodes run for the rest of the process and keep dialling their peers, and so do the test's own nodes. Each dial takes an ephemeral source port.
- **Measured here** on a serial run of the suite, as the workflow runs it: the process grew from 2 to about 280 threads, and held up to 113 sockets including about 30 established TCP connections, all belonging to nodes of tests that had already finished. Each outbound end holds an ephemeral source port. (Sampled from `/proc`; `ss` is not installed here.)
- So: a check-then-use race on ephemeral ports, made likely by nodes left running by earlier tests. This is the incomplete cleanup, but its effect is the port reuse, not a leftover process.

**Reproduced on the unchanged code** (the test alone, under a load of 6,000 live outbound loopback connections continuously replaced):
- **5 of 30 runs failed**, with the CI's error and its variant on the node's other port:
  - `rpc bind 127.0.0.1:39551: Address already in use`;
  - four times `listen 127.0.0.1:…: Address already in use`, at lines 3346, 3347 and 3358.
- **After the fix, under the same load: 0 of 20.**

### 13.2 Fix (test harness only; no production code)

`tests/support/ports.rs`:
- `reserve()`, `reserve_addr()` and `listener()` hand out ports from the 8,192 ports right below the ephemeral range: [24576, 32768) on Linux defaults, read from `ip_local_port_range`. The kernel never gives an outbound connection a source port there.
- Each port is handed out once per process: an atomic index, from a per-process offset.
- Each candidate is checked with a bind probe, so a port some other server holds is skipped.
- The search is bounded to one pass over the window. If the host's ephemeral range starts too low to leave a window, `reserve()` panics with the reason.

**Sites converted.** Every site that probed a port and released it to a server started later, and every one that held a listener only until just before the bind (same race, narrower window):
- `consensus.rs`: 11 sites, including the failing test;
- `net.rs`: `free_port`, a held pair, a "dead" address;
- `discovery.rs`: 3 held pairs, a dead address;
- `relay.rs`: 2 held sets;
- `cli.rs`: 3 `--rpc` probes and a held pair;
- `fn1_caps.rs`, `fn4_profiles.rs`, `observer.rs` (`free_port`), `presence_client.rs`, `v3_reward_gateway.rs`, `orphan_release.rs`.

**Left as they are:** sites whose listener is actually served on (no race), e.g. the fake peers in `discovery.rs` and `outbound_threads.rs`, and the harness peer in `cascade_wallet_mining.rs`.

**Regression tests** (`tests/ports.rs`, added to the workflow that failed):
- `reserved_ports_are_distinct_free_and_below_the_ephemeral_range`: 512 reservations from 16 threads at once are distinct, inside the window and bindable.
- `no_outbound_connection_takes_a_reserved_port`: with 1,500 live outbound loopback connections, every source port is in the ephemeral range (positive control), none is a reserved port, and every reserved port can still be bound.

**Repeated runs, all under the same connection load.**
- The consensus suite, 3 times with its default parallelism: **170 passed, 0 failed, 10 ignored** each time.
- The other converted suites once each:
  - `ports` 2, `net` 67, `discovery` 9, `relay` 9, `cli` 19, `fn1_caps` 7, `fn4_profiles` 15, `v3_reward_gateway` 1, `orphan_release` 8 (2 ignored), `observer` (the rest) 23: **all passed**.
  - `presence_client`: 37 passed, 1 failed. See §13.3.
- `cargo test --release --no-run` builds every target without a warning.

No assertion was weakened, no test skipped, and no retry added (the reservation itself is bounded). Production RPC is unchanged.

### 13.3 A separate, pre-existing load sensitivity: `presence_client`

**The failure.** Under the same connection load, `a_newer_configuration_and_its_notices_are_adopted_over_a_check_in` failed twice in four whole-suite runs with this change: "one fetch per advertised sequence", 4 against 3.

**It is not caused by the port change.**
- The test is unchanged. It uses its own fake observer on a listener it serves, so it has no port race.
- The one site changed in that file is a different test.
- Against the unchanged test binary:
  - the same assertion failed (4 against 3) once in 16 runs of the two tests together, under load;
  - the whole suite passed 3 of 3 under load.
- Without load, the whole suite passed 38 of 38, and the test alone passed 10 of 10.

**What the counts do and don't show.** The rates (2 of 4 with the change, 0 of 3 whole-suite without) are too small to compare, and the difference is not explained. The same assertion fails without the change.

**Mechanism.**
- The client keeps a fetch opportunity after a transport failure, by design: "the opportunity is consumed only by a judged configuration or a clean close" (`src/node/presence/checkin.rs`).
- Under heavy load a fetch can fail in transit and be repeated, and the test's "exactly one fetch within 2 s" then counts one more.
- It has not been seen in CI.

**Status.** Reported for review, not changed here (outside this fix).

## 14. The Observer CI exemption: strictly scoped and always removed

The exemption now lives in `prototypes/pocold/scripts/untracked_loopback.sh`, sourced by the load-test step. It is committed separately from the RPC fix, as `c879c217`.
- **What it adds.** Exactly two raw-table rules, `NOTRACK` on `lo` (OUTPUT and PREROUTING), inserted immediately before the one load test, on Linux runners with connection tracking only.
- **When they are removed.** The step runs the test in the background and `wait`s for it, so a trap is not deferred behind a foreground command.
  - On success: the step calls `restore_loopback`.
  - On failure: `set -e` exits and the EXIT trap restores.
  - On cancellation: the runner's SIGINT, then SIGTERM, to the step's process interrupts the `wait`, and the INT/TERM trap restores and ends the step.
- **Checked here**, with the step launched as the runner launches one:

| Case | Rules while running | Rules after | Exit | Notes |
|---|---|---|---|---|
| success | 2 | 0 | 0 | the rest of the step ran |
| failure | 2 | 0 | 1 | |
| SIGINT | 2 | **0 within 0.5 s** | 130 | step ended in 0.5 s |
| SIGTERM | 2 | **0 within 0.5 s** | 130 | step ended in 0.5 s |

- **Never on production hosts.** NOTRACK is not applied to any server, and this is test infrastructure only. A production Observer's firewall and connection-tracking design is a **separate security design task**: the operational note in §7.7 records the limit, not a remedy.

## 15. The frozen-tips proposal (separate, `claude/frozen-tips-convergence`, now `7a67c779`)

**Still separate from PR #139:** based on main and holding none of its commits.

**Negative controls reconciled.**
- The self-test has 10 checks: **3 positive and 7 negative controls.**
- The "nine" in an earlier progress note was wrong; the report's seven was right.
- Each negative control now has to fail exactly its own verdict while every other verdict passes.

**Every control is executed (mutation check).** Each verdict was disabled in turn, and the self-test failed on exactly the expected controls:
- tie → 1;
- work → 2 and 3;
- same-work → 4;
- prefix → 5;
- convergence → 6 and 7.

**Unchanged.** The divergence-depth measurement (`FROZEN SPLIT`, `frozenSplit`) and the explicitly open equal-work convergence risk.

## 16. Final merge-readiness assessment (head `83f252e27ca80439b002af1e382fa80cf24fd79f`)

### 16.1 Verified CI at this head (owner, 2026-12-13)

- **13 of 14 workflows passed, none failed.** Among them:
  - Public Testnet Compatibility and Operations (the `d82a49a7` port fix);
  - Mainnet E2E;
  - Native Release Packages;
  - the Linux, Windows and Android consensus identity comparison;
  - Android Presence Emulator;
  - Sites E2E.
- **Windows Audit Repair verification was still running.** Its result is a merge condition (§16.6).

### 16.2 What the PR changes

**Base `adc74c60` → head `83f252e2`: 11 commits, 38 files.**

**Production code: one file.** `prototypes/pocold/src/node.rs`, +38/−2: the orphan-release state pin (B3). It is a node-local module (`=pocold::node` in `consensus-boundary.txt`). Unchanged:
- validity, fork choice and the wire;
- genesis and network identity;
- execution, balances, rewards, keys and wallets;
- the consensus lock and `wire-golden.json` (`consensus_guard`: 21 of 21).

CI's three-platform consensus identity comparison passed at this head.

**Test, script, workflow and report changes (no production effect).**
- **Tests:**
  - `orphan_release.rs` (new);
  - `observer.rs` (diagnostics, bounded flood connects, demand precondition);
  - `e2e_public_genesis.py` (fixed-kSafe and tip agreement);
  - `e2e_devnet.py` (failure- and interrupt-time evidence only: a status snapshot kept on any failure, `except BaseException`, and logs kept first on an interrupt; no assertion changed, and the frozen-tips assertion is unchanged);
  - `cascade_wallet_mining.rs` (new, ignored measurement);
  - `ports.rs` and `support/ports.rs` (new), with the port-reservation conversions in 11 suites: `consensus`, `net`, `discovery`, `relay`, `cli`, `fn1_caps`, `fn4_profiles`, `observer` (`free_port`), `presence_client`, `v3_reward_gateway` and `orphan_release`;
  - `explorer_smoke.mjs`, plus `membership_read.mjs` and its test (new).
- **Scripts (all new; none runs in production):**
  - `e2e_evidence.py` and `untracked_loopback.sh`, used in CI;
  - `split_resume.py`, a manual B4 investigation tool that no workflow runs.
- **Workflows.** No test or assertion was removed. Steps were added, and existing commands changed in three files:
  - `five-device-build.yml`:
    - `--test observer` left the combined command and now runs as two invocations: the rest, then the sustained-load test alone, single-threaded;
    - that load test runs with the runner's loopback **exempted from connection tracking** (NOTRACK via `untracked_loopback.sh`, §14). This relaxes the runner's environment for that one test; thresholds and workload are unchanged;
    - the check that every non-ignored Observer test ran is Linux-only (the matrix also has Windows).
  - `public-mainnet-e2e.yml`: both network e2e runs now `exec` the test (§3.1 F2); the self-tests and the orphan-release step were added.
  - `public-testnet-operations.yml`: `--test ports` appended to the existing command.
  - `websites.yml`: one step added.
- **Reports:** this report, the investigation report and its sanitized evidence.

### 16.3 Findings handled separately (none blocks merging PR #139)

**F-A. `presence_client` timing failure: a test-harness reliability issue, not a production safety defect.**

What happens:
- Under heavy local load, `a_newer_configuration_and_its_notices_are_adopted_over_a_check_in` sometimes counts one configuration fetch more than it expects: 4 against 3, "one fetch per advertised sequence" (§13.3).
- It also failed with the unchanged test, so it predates PR #139. It has not been seen in CI.

The client behaviour behind it is specified, and safe:
- A fetch that ends in a transport failure (deadline, reset) does not consume the (observer, sequence) opportunity; only a judged configuration or a clean close does (`src/node/presence/checkin.rs`, `fetch`, "mandatory item 2", B3). A later check-in fetches again.

Why this is not a production safety defect:
- **Bounded.**
  - Each check-in attempt fetches at most once.
  - A transport failure on an (observer, sequence) is retried at that observer's next regular round. Rounds are at least 225 s apart: a configuration accepts `intervalSec` only in 300..3600 and jitter of at most a quarter of it (`config.rs`, `check_policy`; `checkin.rs`, `interval`).
  - Other paths are bounded separately:
    - after a failure, a check-in at the next observer 30–90 s later;
    - after a busy answer (Result 1), at most two fetch-only retries per observer per round, 5–300 s apart;
    - bootstrap and expired rounds back off from 30 s, doubling.
  - The Observer bounds fetches as well (`CONFIG_SERVING_MAX`, `CONFIG_PER_GROUP`).
- **Verified.** Every fetched document is verified before adoption. A refused document bans that observer's fetches for 24 h (`FETCH_BAN_SECS`), except an old sequence, a local refusal or an unanswered submit, which set no ban.
- **Worst case:** a repeated download, never a wrong adoption.

Why the test is sensitive:
- It checks in every 400 ms with a 5 s fetch timeout.
- It asserts exactly one fetch in a 2 s window, which assumes the first fetch never fails in transit. Under CPU load that assumption fails.
- The exact transport event in the failing runs (timeout, or a reset where a clean close was expected) is **not yet pinned down**.

Next step, separately: instrument the fake observer and the client's close path, then make the assertion express the specified rule (one *consumed* opportunity per advertised sequence) without weakening it.

**F-B. Test nodes are never stopped: a test-lifecycle and resource-cleanup task.**

What happens:
- Four suites start nodes with `std::thread::spawn(move||….run())` and never stop them (15 sites: `consensus.rs` 11, `net.rs` 2, `relay.rs` 1, `fn1_caps.rs` 1). `run()` stops only at `stop_at` or when its channel closes. Other suites already stop theirs with `run_controlled` and a stop flag (`discovery.rs`, `orphan_release.rs`, `v3_reward_gateway.rs`, `outbound_threads.rs`, one `relay.rs` site).
- A serial consensus run (as CI runs it) grew to about 280 threads and up to 113 sockets, about 30 of them established TCP connections from finished tests (§13.1). Those nodes keep dialling their old peers.

Consequences:
- Growing resource use per test process.
- Ephemeral-port churn. This was the source of the port collision, and `d82a49a7` makes it harmless to reserved ports.
- With the old probe-and-release ports, a latent risk of a later test reusing a port a leftover node still dials. Reservations are now never reused within a process, so this is closed.

Separate task: give each test node a stop handle (`run_controlled` with a stop flag, joined at the end), or stop them through a test-scoped guard, and assert the thread count returns to its baseline.

**F-C. Production Observer firewall hardening: a mandatory security task before production activation.**

Why it is needed:
- A connection-tracking firewall in front of an Observer fills at about 2,200 new connections a second (262,144 entries held 120 s each), and then drops every check-in SYN (§10).
- The CI exemption (`untracked_loopback.sh`) is test infrastructure only and must never be applied to servers.

Why it doesn't block this PR:
- The Observer is off by default.
- It is refused on Mainnet before gate G5, and refused by every build without compiled presence anchors.

Before it is activated anywhere, a reviewed firewall design is required. It must cover:
- connection tracking for the check-in port (exempted, or sized and timed);
- SYN-flood protection (SYN cookies, backlog);
- per-source rate limits in front of the Observer's own budgets;
- monitoring of drops.

**F-D. The frozen-tips proposal stays separate.**
- **Where it is:** `claude/frozen-tips-convergence` at `7a67c779`, on main, holding no PR #139 commit. It merges cleanly onto `83f252e2`.
- **Its self-test:** PASS, 10 checks, **7 negative controls**, each mutation-checked.
- **Diagnostics:** the divergence-depth measurement is kept (`FROZEN SPLIT`, `frozenSplit`).
- **Open risk:** the equal-work convergence risk stays explicitly open.
- **Its effect on this PR:** until a decision, PR #139's Mainnet E2E can fail on the unchanged frozen-tips assertion whenever a run freezes a legitimate equal-work split deeper than one block (it passed at this head).

**F-E. Equal-work convergence (§6).** Not resolved by this PR. Resolving it would be a consensus-level design question, outside this PR.

### 16.4 The residual port-allocation race (`tests/support/ports.rs`)

**No absolute reservation is claimed.** `reserve()` probes a port with a bind and then releases it. The server binds it later, so between the two any process that binds that exact port explicitly can still take it.

**What the fix does remove:**
- **Outbound connections.** No outbound connection can take a reserved port: the kernel draws source ports only from the ephemeral range, and the window lies below it. This was the observed cause.
- **Port-0 binds.** A port-0 bind elsewhere is drawn from the ephemeral range, so it cannot collide either.
- **Other reservations in the same process.** No two reservations in one process collide: an atomic index, one pass over the window, never reused. That also keeps a leftover node from dialling into a later test's port.

**What remains, with its likelihood:**
1. **Independent test processes reserving the same window at the same time.** Examples: two suites run in parallel on one host, or a developer running two `cargo test` invocations at once.
   - Each process starts at a pid-derived offset, so a collision needs both to reach the same port inside the same short window.
   - cargo runs test binaries one after another, and CI jobs run on separate VMs.
   - The likelihood is low, and the cost is a clear bind error, not a wrong result.
2. **External processes** that bind a port in the window after the probe. Ports already held are skipped at reservation; one taken later shows as a bind error.
3. **Child processes.** In `cli.rs` and `fn4_profiles.rs`, the port is bound by a spawned `pocold`, so the window spans process start-up. Only explicit binders can take it (see 1 and 2).
4. **Platform ranges.**
   - Linux reads `ip_local_port_range` and uses the 8,192 ports below it. If that range starts below 18,192, `reserve()` panics with the reason instead of reserving inside it.
   - Elsewhere the window assumes the common floor of 32,768: [24,576, 32,768).
     - macOS (49,152–65,535) and Windows (default dynamic range 49,152–65,535) start higher, so the window is below them.
     - A Windows "excluded port range" (Hyper-V/WSL) inside the window is skipped by the bind probe.
     - A host whose ephemeral range was lowered below 32,768 on a non-Linux system would leave the window inside it, and only the probe would protect it.
5. **A fully race-free design** would hand the server an already-bound listener, or let it bind port 0 and report the bound port. Both need a production API change, which this PR deliberately does not make.

### 16.5 Remaining risks

The list in §7 still applies, with §16.3 and §16.4 superseding its Observer, port and CI-evidence items. In short:
1. Equal-work convergence is open (§6, F-E).
2. The frozen-tips assertion can fail on legitimate splits until the proposal is decided (F-D).
3. An orphan cascade holds the event loop for its duration: up to 244 ms measured for 25 blocks, with a wallet command waiting up to 246 ms (§4). 64 parents was not measured.
4. The pin's documented residual effect: a free junk child can make a relayed valid lighter block displace one unprotected side state.
5. The residual port race between independent processes (§16.4).
6. The `presence_client` timing sensitivity and the never-stopped test nodes (F-A, F-B).
7. The production Observer firewall design, before activation (F-C).
8. Job-log tails are not redacted. This is pre-existing, and they contain no secrets (§9.5).

### 16.6 Merge decision

**Fact-check of this section.** Two independent fact-checkers verified 53 claims of §16 against the code and git history.
- Nine were inaccurate and are corrected above:
  - the presence retry cadence (there is no "60 s" bound; rounds are at least 225 s apart) and the ban rule;
  - the count of never-stopped test nodes;
  - the `e2e_devnet.py` change;
  - `observer.rs` among the port conversions;
  - `split_resume.py` not being a CI script;
  - the workflow changes, including the NOTRACK relaxation and the Linux-only count check;
  - the 244 ms loop hold against the 246 ms wallet wait;
  - §7 being a list.
- Three cannot be checked here:
  - the owner-reported CI results;
  - PR #138's earlier Mainnet E2E failure on the frozen-tips assertion (also owner-reported);
  - the section 4c expectation, now worded as an expectation.

**Blocking:**
- Windows Audit Repair verification must finish green on `83f252e2`. It was the one workflow still running.
- The owner's explicit acceptance that PR #139 does **not** resolve network partitioning or equal-work convergence (§6).

**Not blocking, handled separately:** F-A, F-B, F-C (mandatory before production Observer activation, not before this merge), F-D, F-E, and the residual race in §16.4. None is a defect introduced by this PR, and none affects consensus or production behaviour of the merged code.

**If both conditions hold, PR #139 at `83f252e2` is ready to merge.** No further implementation is planned in it.

**Recommended merge order:**
1. **PR #139** (`83f252e2`).
2. **The frozen-tips draft PR** (`claude/frozen-tips-convergence`, `7a67c779`), if the owner adopts it. It merges cleanly onto PR #139. With PR #139's node in main, `e2e_devnet.py` section 4c is expected no longer to meet the orphan-release defect. That is not verified on a merged tree.
3. **PR #138**, unchanged here. Its earlier Mainnet E2E failure was the frozen-tips assertion, so it benefits from 1 and 2; refresh it from main before its own final CI.
4. **The separate tasks.** F-B and F-A at any time, as test-only changes. F-C before any production Observer activation. C3 only after the owner's review, as instructed.
