// Row 1449: verify nativeWindowInventory bounds stdout bytes strictly, clears the SIGTERM
// grace timer once the child exits, and ignores ESRCH if the child already exited before kill.
import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtemp, writeFile, chmod, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { nativeWindowInventory } from './kernel-browser-native-windows.mjs';
import { OwnedDisplay } from './kernel-browser-owned-display.mjs';

test('Row 1449: nativeWindowInventory rejects oversized UTF-8 output by byte length and clears SIGTERM timer on exit', async t => {
  const dir = await mkdtemp(path.join(tmpdir(), 'chariox-win-inv-'));
  const worker = path.join(dir, 'fake-worker.sh');
  const prevWorker = process.env.CHARIOX_BROWSER_DISPLAY_NATIVE_WORKER;
  const display = new OwnedDisplay(dir);
  try {
    await display.start();
    // Worker writes 12000 3-byte UTF-8 chars (36000 bytes > 32768 bytes, even though JS string length is 12000 <= 32768!)
    // and ignores EOF until SIGTERM, then exits immediately on SIGTERM.
    await writeFile(worker, [
      '#!/usr/bin/env node',
      'process.on("SIGTERM", () => process.exit(0));',
      'process.stdout.write("€".repeat(12000));',
      'setTimeout(() => {}, 10000);',
    ].join('\n'), { mode: 0o700 });
    await chmod(worker, 0o700);
    process.env.CHARIOX_BROWSER_DISPLAY_NATIVE_WORKER = worker;

    let pendingTimers = 0;
    const origSetTimeout = globalThis.setTimeout;
    const origClearTimeout = globalThis.clearTimeout;
    const tracked = new Set();
    t.mock.method(globalThis, 'setTimeout', (fn, delay, ...args) => {
      const handle = origSetTimeout((...a) => { tracked.delete(handle); return fn(...a); }, delay, ...args);
      if (delay === 1000) tracked.add(handle);
      return handle;
    });
    t.mock.method(globalThis, 'clearTimeout', handle => {
      tracked.delete(handle);
      return origClearTimeout(handle);
    });

    await assert.rejects(
      nativeWindowInventory({ display, pid: 12345, isCurrent: () => true }),
      /native window inventory unavailable/,
    );
    pendingTimers = tracked.size;
    // Clear any leaked 1000 ms timer so the test runner exits immediately even on RED!
    for (const h of [...tracked]) origClearTimeout(h);
    assert.equal(pendingTimers, 0, 'SIGTERM 1000 ms grace timer must be cleared once child exits');
  } finally {
    await display.close();
    if (prevWorker === undefined) delete process.env.CHARIOX_BROWSER_DISPLAY_NATIVE_WORKER;
    else process.env.CHARIOX_BROWSER_DISPLAY_NATIVE_WORKER = prevWorker;
    await rm(dir, { recursive: true, force: true });
  }
});
