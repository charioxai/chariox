// Row 1449: verify retireNativeStates isolates ESRCH from already-exited workers,
// receive() ignores stale/timed-out reply IDs, and close() clears active lease state.
import test from 'node:test';
import assert from 'node:assert/strict';
import { NativeWorkerControl, retireNativeStates } from './kernel-browser-native-worker.mjs';

test('Row 1449: retireNativeStates isolates ESRCH on dead worker fence, receive ignores unknown reply id, and close clears lease', async () => {
  const retiredSecond = [];
  const deadRetires = { destroyed: true, on() {}, write() { throw new Error('broken pipe'); } };
  const liveRetires = { destroyed: false, writableLength: 0, on() {}, write(chunk) { retiredSecond.push(chunk); } };
  const worker1 = new NativeWorkerControl(
    {
      stdin: { destroyed: false, write(_b, done) { done?.(); } },
      stdio: [null, null, null, deadRetires],
      kill() { throw Object.assign(new Error('No such process'), { code: 'ESRCH' }); },
    },
    () => {},
  );
  const worker2 = new NativeWorkerControl(
    {
      stdin: { destroyed: false, write(_b, done) { done?.(); } },
      stdio: [null, null, null, liveRetires],
      kill() {},
    },
    () => {},
  );
  try {
    assert.ok(worker1.arm({ encoder: 'e1' }));
    assert.ok(worker2.arm({ encoder: 'e2' }));
    assert.doesNotThrow(() => retireNativeStates(), 'ESRCH from fencing an already-exited worker must not abort retireNativeStates');
    assert.equal(worker1.closed, true);
    assert.equal(retiredSecond.length, 1, 'second live worker must still be retired when first worker throws ESRCH');

    // receive() with an unknown/timed-out reply id must not throw TypeError.
    assert.doesNotThrow(() => worker2.receive({ reply: 9999 }, Buffer.from('{}')), 'stale reply id must be ignored cleanly');

    // close() must clear active lease state.
    worker2.lease = { generation: 1 };
    worker2.close();
    assert.equal(worker2.lease, null, 'close() must clear this.lease');
  } finally {
    worker1.close();
    worker2.close();
  }
});
