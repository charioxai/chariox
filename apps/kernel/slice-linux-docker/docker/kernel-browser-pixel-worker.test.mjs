// Row 1449: verify PixelWorker cleans up pending/timers on synchronous postMessage throws,
// terminates/clears the worker on error events, and shares close() teardown across concurrent callers.
import test from 'node:test';
import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { PixelWorker } from './kernel-browser-pixel-worker.mjs';

class FakeWorker extends EventEmitter {
  constructor({ onPost, onTerminate } = {}) {
    super();
    this.onPost = onPost;
    this.onTerminate = onTerminate;
    this.terminated = 0;
  }
  unref() {}
  postMessage(msg) { this.onPost?.(this, msg); }
  terminate() {
    this.terminated++;
    return this.onTerminate ? this.onTerminate(this) : Promise.resolve(0);
  }
}

test('Row 1449: synchronous postMessage throw clears pending entry and timeout without closing the worker later', async () => {
  const realSetTimeout = globalThis.setTimeout;
  const cleared = new Set();
  const armed = [];
  globalThis.setTimeout = (fn, ms, ...args) => {
    const handle = realSetTimeout(fn, ms === 5000 ? 60 : ms, ...args);
    if (ms === 5000) armed.push(handle);
    return handle;
  };
  const realClearTimeout = globalThis.clearTimeout;
  globalThis.clearTimeout = (handle) => {
    cleared.add(handle);
    return realClearTimeout(handle);
  };
  const worker = new FakeWorker({
    onPost(w, msg) {
      if (msg.kind === 'bad') throw new Error('DataCloneError');
      queueMicrotask(() => w.emit('message', { id: msg.id, result: { ok: true } }));
    },
  });
  const pw = new PixelWorker({ createWorker: () => worker });
  try {
    await assert.rejects(pw.run('bad', { fn: () => {} }), /DataCloneError/);
    assert.equal(pw.pending.size, 0, 'failed postMessage must not leak pending entry');
    assert.equal(armed.length, 1);
    assert.equal(cleared.has(armed[0]), true, 'failed postMessage must clear its 5 s timeout timer');

    // Wait past the shrunk timeout window: worker must still be healthy and usable.
    await new Promise(resolve => realSetTimeout(resolve, 90));
    assert.equal(pw.closed, false, 'stale timeout must not close the worker');
    assert.deepEqual(await pw.run('ok', {}), { ok: true });
  } finally {
    globalThis.setTimeout = realSetTimeout;
    globalThis.clearTimeout = realClearTimeout;
    await pw.close();
  }
});

test('Row 1449: worker error event terminates and clears the worker instead of leaking it', async () => {
  const worker = new FakeWorker();
  const pw = new PixelWorker({ createWorker: () => worker });
  const pending = pw.run('decode', { data: 'x' });
  worker.emit('error', new Error('worker crashed'));
  await assert.rejects(pending, /pixel worker exited/);
  assert.equal(pw.closed, true);
  assert.equal(pw.worker, null, 'error event must clear worker reference');
  assert.equal(worker.terminated, 1, 'error event must terminate worker');
});

test('Row 1449: concurrent close() callers all await worker.terminate()', async () => {
  let resolveTerminate;
  const worker = new FakeWorker({
    onTerminate() {
      return new Promise(resolve => { resolveTerminate = () => resolve(0); });
    },
  });
  const pw = new PixelWorker({ createWorker: () => worker });
  const pending = pw.run('decode', { data: 'x' });
  pending.catch(() => {});

  let firstDone = false;
  let secondDone = false;
  const p1 = pw.close().then(() => { firstDone = true; });
  const p2 = pw.close().then(() => { secondDone = true; });
  await Promise.resolve();
  await Promise.resolve();

  assert.equal(worker.terminated, 1);
  assert.equal(firstDone, false);
  assert.equal(secondDone, false, 'second close() must wait for worker.terminate()');

  resolveTerminate();
  await Promise.all([p1, p2]);
  assert.equal(firstDone, true);
  assert.equal(secondDone, true);
});
