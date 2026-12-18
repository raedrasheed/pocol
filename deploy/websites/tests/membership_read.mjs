// Sites E2E (2026-12-13, Sites job 151085165969): a membership read the gateway refused because the chain moved
// while it read (-32022, "Chain changed. Retry the membership read.") is asked again, a bounded number of times.
//
// The gateway (deploy/rewards/gateway.py) reads pocol_getMembers, pocol_getMember and pocol_getMemberCounts at one
// head and answers only if that head is still the head when it finishes: a whole snapshot at one block (its height and
// blockHash in the result) or -32022, never a mix. On a devnet that mines continuously a read can straddle a new
// block; the explorer page retries at its next automatic refresh, and this is the test's equivalent: each attempt is a
// complete new read, so whatever is returned is one consistent snapshot. Any other answer (a result, any other error)
// is returned or thrown at once; after `attempts` refusals the last one is thrown.
export const CHAIN_CHANGED = -32022;

// `call()` returns a JSON-RPC answer ({result} or {error}); `pause` (ms) lets the gateway's per-client read budget
// refill between attempts (pocol_getMember costs 20 of its 40 tokens, refilled at 10 a second).
// `onRetry(attempt, error)` is told of each refusal that is asked again (the test logs it).
export async function readMembership(call, { attempts = 4, pause = 600, sleep = (ms) => new Promise((r) => setTimeout(r, ms)), onRetry = () => {} } = {}) {
  if (!(Number.isInteger(attempts) && attempts >= 1)) throw new Error('attempts must be a positive integer');
  let last;
  for (let i = 0; i < attempts; i++) {
    if (i) { onRetry(i, last.error); await sleep(pause); }
    last = await call();
    if (!(last && last.error && last.error.code === CHAIN_CHANGED)) break;
  }
  if (last && last.error) throw new Error(JSON.stringify(last.error));
  return last.result;
}
