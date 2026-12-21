// Row 1449: verify FontSubsets / Subsetter handles startup exit without hanging,
// ignores stale terminated worker exit events so a replacement worker is not killed,
// cleans up pending entries on postMessage errors, and supports close().
import test from 'node:test';
import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { FontSubsets, SUBSET_MIN_BYTES } from './kernel-browser-font-subset.mjs';

class FakeWorker extends EventEmitter {
  constructor({ onPost, onTerminate } = {}) {
    super();
    this.onPost = onPost;
    this.onTerminate = onTerminate;
    this.terminated = 0;
    this.reffed = true;
  }
  ref() { this.reffed = true; }
  unref() { this.reffed = false; }
  postMessage(msg, _transfer) {
    this.onPost?.(this, msg);
  }
  terminate() {
    this.terminated++;
    this.onTerminate?.(this);
    return Promise.resolve(0);
  }
}

const bigFont = (fill) => Buffer.alloc(SUBSET_MIN_BYTES + 1024, fill);

test('Row 1449: worker exit before ready message rejects promptly instead of hanging forever', async () => {
  const subsets = new FontSubsets({
    createWorker: () => {
      const worker = new FakeWorker();
      setTimeout(() => worker.emit('exit', 1), 10);
      return worker;
    },
  });

  const outcome = await Promise.race([
    subsets.subset(bigFont(1), async () => [65]).then(
      v => ({ state: 'resolved', v }),
      err => ({ state: 'rejected', err }),
    ),
    new Promise(resolve => setTimeout(() => resolve({ state: 'hung' }), 500)),
  ]);

  assert.equal(outcome.state, 'rejected', 'subset() must reject when worker exits during startup');
  assert.match(outcome.err.message, /exited with 1/);
});

test('Row 1449: delayed exit of an idle-terminated worker must not kill its replacement worker', async () => {
  const workers = [];
  const subsets = new FontSubsets({
    idleMs: 20,
    createWorker: () => {
      const worker = new FakeWorker({
        onPost(w, msg) {
          const out = Uint8Array.from([119, 79, 70, 50, msg.id]); // 'wOF2' + id
          setTimeout(() => w.emit('message', { id: msg.id, bytes: out }), 15);
        },
        onTerminate(w) {
          // Simulate asynchronous Worker.terminate(): exit arrives AFTER replacement worker has started.
          setTimeout(() => w.emit('exit', 0), 30);
        },
      });
      workers.push(worker);
      queueMicrotask(() => worker.emit('message', { ready: true }));
      return worker;
    },
  });

  const first = await subsets.subset(bigFont(2), async () => [65]);
  assert.ok(first && first.length === 5);
  assert.equal(workers.length, 1);

  // Wait for idle timeout (20 ms) to call workers[0].terminate(), BEFORE its delayed exit (30 ms) fires.
  await new Promise(resolve => setTimeout(resolve, 30));
  assert.equal(workers[0].terminated, 1);

  // Immediately start a second request while workers[0]'s exit event is still in flight.
  const second = await subsets.subset(bigFont(3), async () => [66]);
  assert.equal(workers.length, 2);
  assert.ok(second && second.length === 5, 'replacement worker must succeed despite delayed exit from worker 1');
  assert.equal(workers[1].terminated, 0, 'replacement worker must not be terminated by worker 1 exit');
  subsets.close();
});

test('Row 1449: synchronous postMessage throw cleans up pending call and rejects cleanly', async () => {
  let failOnce = true;
  const subsets = new FontSubsets({
    idleMs: 25,
    createWorker: () => {
      const worker = new FakeWorker({
        onPost(w, msg) {
          if (failOnce) {
            failOnce = false;
            throw new Error('postMessage failed');
          }
          const out = Uint8Array.from([119, 79, 70, 50, msg.id]);
          queueMicrotask(() => w.emit('message', { id: msg.id, bytes: out }));
        },
      });
      queueMicrotask(() => worker.emit('message', { ready: true }));
      return worker;
    },
  });

  await assert.rejects(subsets.subset(bigFont(4), async () => [65]), /postMessage failed/);
  // Subsequent call still works and idle timer can still reclaim the worker after completion.
  const ok = await subsets.subset(bigFont(5), async () => [66]);
  assert.ok(ok && ok.length === 5);
  subsets.close();
});
