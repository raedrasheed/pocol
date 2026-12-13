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
   - Measured with the final code (§4): at most 246 ms for a 25-block branch on a 4-CPU host. A wallet command, and the shares the miner finds meanwhile, wait that long.
   - A 64-parent cascade, the pool's bound, was not measured. Its stretch grows with the branch's length (one validation per block).
   - It is bounded by the pool's bounds and was already possible at base for a heavier branch, which the original code also validated to its end.
   - The stack it needs (about 210 KiB at 65 levels) is far within the 16 MiB node thread.
3. **The pin's documented residual effect.** A free junk orphan child is enough to make a relayed valid lighter block pinned, displacing one heavier unprotected side state, rebuilt later at the same charged cost (§3.2).
4. **The wallet's idle command latency is up to about 50 ms (one event-loop turn).** Pre-existing, unchanged, outside this PR.
5. **CI evidence.**
   - Job-log tails are not redacted (pre-existing, §3.2).
   - Cancel-time evidence depends on the runner's SIGINT-then-SIGTERM interval (about 7.5 s). The logs are copied first, but node snapshots after them may be cut off.
6. **Measurement scope.** The wallet and mining figures are from one host and 6 runs per case. The mined-block delay during a release is inferred, not observed (§4.2).
7. **This review's own changes (§3.1) have not yet run in GitHub CI.** They are test, script, workflow and report changes; no production source changed. They need one CI round on the new head before merge.

## 8. Merge readiness

**Ready for merge review, conditionally.**

Conditions:
- One CI round on the new head (this review's test, script and workflow changes; §7.7). Its result decides; nothing here substitutes for it.
- The owner accepts the open risks in §7, above all that equal-work convergence is **not** resolved by this PR (§6).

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
