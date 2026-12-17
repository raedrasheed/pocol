// node --test deploy/websites/tests/membership_read.test.mjs
// The bounded retry of a membership read the gateway refused because the chain moved (-32022), deterministic: no
// network, the gateway's answers scripted and the pauses recorded.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readMembership, CHAIN_CHANGED } from './membership_read.mjs';

const moved = { jsonrpc: '2.0', id: 1, error: { code: CHAIN_CHANGED, message: 'Chain changed. Retry the membership read.' } };
const scripted = (answers) => {
  const calls = { n: 0, pauses: [] };
  const call = async () => answers[Math.min(calls.n++, answers.length - 1)];
  const sleep = async (ms) => { calls.pauses.push(ms); };
  return { calls, call, sleep };
};

test('a read refused twice because the chain moved returns the third, complete snapshot', async () => {
  const snapshot = { height: 41, blockHash: '0xab', active: 3, members: [] };
  const s = scripted([moved, moved, { jsonrpc: '2.0', id: 1, result: snapshot }]);
  const retried = [];
  assert.deepEqual(await readMembership(s.call, { attempts: 4, pause: 600, sleep: s.sleep, onRetry: (i, e) => retried.push([i, e.code]) }), snapshot);
  assert.equal(s.calls.n, 3);
  assert.deepEqual(retried, [[1, CHAIN_CHANGED], [2, CHAIN_CHANGED]]);
  assert.deepEqual(s.calls.pauses, [600, 600]);
});

test('the retry is bounded: after `attempts` refusals the gateway\'s error is thrown', async () => {
  const s = scripted([moved]);
  await assert.rejects(readMembership(s.call, { attempts: 4, pause: 10, sleep: s.sleep }), (e) => JSON.parse(e.message).code === CHAIN_CHANGED);
  assert.equal(s.calls.n, 4);
  assert.deepEqual(s.calls.pauses, [10, 10, 10]);
});

test('any other error is thrown at once, never retried', async () => {
  for (const error of [{ code: -32000, message: 'Node data temporarily unavailable' }, { code: -32005, message: 'rate limited' }, { code: -32602, message: 'Invalid params' }]) {
    const s = scripted([{ jsonrpc: '2.0', id: 1, error }, { jsonrpc: '2.0', id: 1, result: { never: true } }]);
    await assert.rejects(readMembership(s.call, { sleep: s.sleep }), (e) => JSON.parse(e.message).code === error.code);
    assert.equal(s.calls.n, 1);
    assert.deepEqual(s.calls.pauses, []);
  }
});

test('a first answer is returned without a pause; a bad bound is refused', async () => {
  const s = scripted([{ jsonrpc: '2.0', id: 1, result: 7 }]);
  assert.equal(await readMembership(s.call, { sleep: s.sleep }), 7);
  assert.deepEqual([s.calls.n, s.calls.pauses], [1, []]);
  await assert.rejects(readMembership(s.call, { attempts: 0 }), /attempts/);
});
