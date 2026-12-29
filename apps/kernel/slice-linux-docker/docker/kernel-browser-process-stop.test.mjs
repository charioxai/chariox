// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from 'node:test';
import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { access, mkdir, mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { HostChromium } from './kernel-browser-process.mjs';

test('Row 1449: HostChromium.stop() wakes awaitExitInfo, handles ESRCH kill race, and cleans fd/namespace/desktop in finally', async () => {
  const root = await mkdtemp(path.join(tmpdir(), 'chariox-proc-stop-'));
  try {
    // 1) ESRCH on SIGTERM kill race + awaitExitInfo wakeup + cleanup
    const nsDir = path.join(root, 'browser-namespace-esrch');
    await mkdir(nsDir, { recursive: true });
    const host = new HostChromium(root);
    host.desktop = { isLive: () => false, stop: async () => { desktopStopped++; } };
    let desktopStopped = 0;
    let tempClosed = 0;
    let connClosed = 0;

    const child = new EventEmitter();
    child.pid = 999999;
    child.exitCode = null;
    child.signalCode = null;
    child.kill = () => {
      const err = new Error('kill ESRCH');
      err.code = 'ESRCH';
      child.exitCode = 0;
      child.emit('exit', 0, null);
      throw err;
    };

    const connection = {
      isOpen: () => true,
      send: async () => {
        // Browser.close returns without exiting child; stop() then signals SIGTERM which hits ESRCH.
      },
      close: async () => { connClosed++; },
    };

    host.child = child;
    host.connection = connection;
    host.temporaryDirectory = { close: async () => { tempClosed++; } };
    host.namespaceRoot = nsDir;
    host.activeLaunch = {
      started: true,
      stopping: false,
      cdpTimer: null,
      exitResolved: false,
      exitWaiters: [],
    };
    connection._launch = host.activeLaunch;

    // awaitExitInfo(500) must wake promptly when stop() begins rather than stalling 500 ms.
    const t0 = performance.now();
    const exitInfoPromise = host.awaitExitInfo(500, connection);
    const stopPromise = host.stop(connection);
    await exitInfoPromise;
    const wakeElapsed = performance.now() - t0;
    assert.ok(wakeElapsed < 250, `expected awaitExitInfo to wake on stop(), took ${wakeElapsed.toFixed(1)}ms`);

    // Make child emit exit quickly if still waiting on Browser.close grace window.
    await stopPromise;
    assert.equal(connClosed, 1, 'connection.close must still run after ESRCH kill race');
    assert.equal(desktopStopped, 1, 'desktop.stop must still run after ESRCH kill race');
    assert.equal(tempClosed, 1, 'temporaryDirectory.close must still run');
    assert.equal(host.temporaryDirectory, null);
    assert.equal(host.namespaceRoot, null);
    await assert.rejects(access(nsDir), { code: 'ENOENT' });

    // 2) connection.close() throwing must still stop desktop, close temporaryDirectory, and remove namespaceRoot.
    const nsDir2 = path.join(root, 'browser-namespace-finally');
    await mkdir(nsDir2, { recursive: true });
    const host2 = new HostChromium(root);
    let desktopStopped2 = 0;
    let tempClosed2 = 0;
    host2.desktop = { isLive: () => false, stop: async () => { desktopStopped2++; } };
    const child2 = new EventEmitter();
    child2.pid = 999998;
    child2.exitCode = 0;
    child2.signalCode = null;
    host2.child = child2;
    host2.temporaryDirectory = { close: async () => { tempClosed2++; } };
    host2.namespaceRoot = nsDir2;
    const badConn = {
      isOpen: () => false,
      close: async () => { throw new Error('conn close boom'); },
    };
    host2.connection = badConn;

    await assert.rejects(host2.stop(badConn), /conn close boom/);
    assert.equal(desktopStopped2, 1, 'desktop.stop must run even if connection.close throws');
    assert.equal(tempClosed2, 1, 'temporaryDirectory.close must run even if connection.close throws');
    assert.equal(host2.temporaryDirectory, null);
    assert.equal(host2.namespaceRoot, null);
    await assert.rejects(access(nsDir2), { code: 'ENOENT' });
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('Row 1449: HostChromium.start() closes temporaryDirectory fd when pre-spawn launch check fails', { skip: process.platform !== 'linux' }, async () => {
  const root = await mkdtemp(path.join(tmpdir(), 'chariox-proc-prespawn-'));
  const getuid = process.getuid;
  const geteuid = process.geteuid;
  process.getuid = () => 1000;
  if (geteuid) process.geteuid = () => 1000;
  const host = new HostChromium(root, {
    appStorageRoot: path.join(root, 'app-storage'),
    environment: {
      PATH: process.env.PATH,
      CHARIOX_KERNEL_BROWSER_EXECUTABLE: '/bin/false',
      CHARIOX_KERNEL_BROWSER_HEADLESS: '1',
    },
  });
  host.desktop = null;
  host.namespaceProbe = () => ({ status: 0 });
  try {
    await assert.rejects(host.start(), /cannot run the browser to read its version/);
    assert.equal(host.temporaryDirectory, null, 'temporaryDirectory fd must be closed and cleared on pre-spawn failure');
    assert.equal(host.namespaceRoot, null, 'namespaceRoot must be cleaned on pre-spawn failure');
  } finally {
    process.getuid = getuid;
    if (geteuid) process.geteuid = geteuid;
    await host.temporaryDirectory?.close?.();
    await rm(root, { recursive: true, force: true });
  }
});
