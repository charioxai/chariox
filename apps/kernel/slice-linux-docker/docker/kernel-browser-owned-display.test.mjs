import test from 'node:test';
import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { access, mkdtemp, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { OwnedDisplay, ownsDisplay } from './kernel-browser-owned-display.mjs';

test('Row 1449: OwnedDisplay.close handles ESRCH kill race, unlinks xauth in finally, and single-flights concurrent closes', async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'chariox-owned-display-close-'));
  try {
    // 1) ESRCH on SIGTERM race must not throw or leak display.xauth.
    {
      const auth = path.join(root, 'esrch.xauth');
      await writeFile(auth, 'cookie', { mode: 0o600 });
      const d = new OwnedDisplay(root);
      d.auth = auth;
      const child = new EventEmitter();
      child.pid = 999991;
      child.exitCode = null;
      child.signalCode = null;
      child.kill = () => {
        const err = new Error('kill ESRCH');
        err.code = 'ESRCH';
        throw err;
      };
      d.child = child;
      await d.close();
      assert.equal(d.auth, null);
      await assert.rejects(access(auth), { code: 'ENOENT' });
    }

    // 2) Non-ESRCH kill error must still unlink display.xauth in finally.
    {
      const auth = path.join(root, 'eperm.xauth');
      await writeFile(auth, 'cookie', { mode: 0o600 });
      const d = new OwnedDisplay(root);
      d.auth = auth;
      const child = new EventEmitter();
      child.pid = 999992;
      child.exitCode = null;
      child.signalCode = null;
      child.kill = () => {
        const err = new Error('kill EPERM');
        err.code = 'EPERM';
        throw err;
      };
      d.child = child;
      await assert.rejects(d.close(), /kill EPERM/);
      assert.equal(d.auth, null);
      await assert.rejects(access(auth), { code: 'ENOENT' });
    }

    // 3) Concurrent close() callers share one closing promise and wait for exit.
    {
      const auth = path.join(root, 'concurrent.xauth');
      await writeFile(auth, 'cookie', { mode: 0o600 });
      const d = new OwnedDisplay(root);
      d.auth = auth;
      let kills = 0;
      const child = new EventEmitter();
      child.pid = 999993;
      child.exitCode = null;
      child.signalCode = null;
      child.kill = () => {
        kills++;
        setTimeout(() => {
          child.exitCode = 0;
          child.emit('exit', 0, null);
        }, 40);
      };
      d.child = child;
      let firstDone = false;
      const p1 = d.close().then(() => { firstDone = true; });
      const p2 = d.close();
      await p2;
      assert.equal(firstDone, true, 'second concurrent close() must wait for teardown, not return early');
      await p1;
      assert.equal(kills, 1, 'concurrent close() must not double-signal');
      await assert.rejects(access(auth), { code: 'ENOENT' });
    }
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('Row 1449: OwnedDisplay.start destroys readiness pipe fd and closes cleanly', { skip: process.platform !== 'linux' }, async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'chariox-owned-display-live-'));
  const d = new OwnedDisplay(root);
  try {
    const env = await d.start();
    assert.match(env.DISPLAY, /^:\d+$/);
    assert.equal(ownsDisplay(d), true);
    assert.equal(d.child.stdio[3].destroyed, true, 'readiness pipe fd must be destroyed after display number is read');
    await d.close();
    assert.equal(ownsDisplay(d), false);
    await assert.rejects(access(path.join(root, 'display.xauth')), { code: 'ENOENT' });
  } finally {
    await d.close();
    await rm(root, { recursive: true, force: true });
  }
});
