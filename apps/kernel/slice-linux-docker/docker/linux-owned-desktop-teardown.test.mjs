import test from 'node:test';
import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { access, mkdir, mkdtemp, rm } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { LinuxOwnedDesktop } from './linux-owned-desktop.mjs';

test('Row 1449: LinuxOwnedDesktop.stopNow removes runtime dir in finally even if settleOwned throws', async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'chariox-desktop-stop-'));
  const runtime = path.join(root, 'desktop-runtime');
  await mkdir(runtime, { recursive: true });
  try {
    const desktop = new LinuxOwnedDesktop(root);
    desktop.runtime = runtime;
    desktop.current = Object.freeze({ environment: { DISPLAY: ':99' } });
    // Invalid PID in known forces signalOwned/settleOwned to reject.
    desktop.known.set(1, { pid: 1, parent: 0, started: '1' });
    await assert.rejects(desktop.stop(), /invalid owned desktop PID/);
    assert.equal(desktop.runtime, null);
    await assert.rejects(access(runtime), { code: 'ENOENT' });
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('Row 1449: LinuxOwnedDesktop readiness fails fast on already-exited child or closed pipe instead of waiting 5 s', async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'chariox-desktop-ready-'));
  try {
    const desktop = new LinuxOwnedDesktop(root, {
      screen: { offer: () => ({ kind: 'software', reason: 'no_render_node' }), log: () => {} },
      commands: Object.fromEntries(['bwrap', 'Xvfb', 'dbus-daemon', 'openbox', 'setxkbmap'].map(n => [n, process.execPath])),
    });
    desktop.uid = 1000;
    desktop.launch = async () => {
      const child = new EventEmitter();
      child.pid = 999991;
      child.exitCode = 1;
      child.signalCode = null;
      const pipe = new EventEmitter();
      pipe.destroy = () => {};
      child.stdio = [null, null, null, pipe];
      return child;
    };
    const t0 = performance.now();
    await assert.rejects(desktop.start(), /exited before readiness|closed readiness pipe/);
    const elapsed = performance.now() - t0;
    assert.ok(elapsed < 1000, `expected fast failure on already-exited child, took ${elapsed.toFixed(1)}ms`);

    // Pipe EOF (both already-ended before firstLine and async EOF) while child stays alive must fail fast.
    desktop.launch = async () => {
      const child = new EventEmitter();
      child.pid = 999992;
      child.exitCode = null;
      child.signalCode = null;
      const pipe = new EventEmitter();
      pipe.readableEnded = true;
      pipe.destroy = () => {};
      child.stdio = [null, null, null, pipe];
      return child;
    };
    const t1 = performance.now();
    await assert.rejects(desktop.start(), /closed readiness pipe/);
    const elapsed2 = performance.now() - t1;
    assert.ok(elapsed2 < 1000, `expected fast failure on already-ended readiness pipe, took ${elapsed2.toFixed(1)}ms`);

    desktop.launch = async () => {
      const child = new EventEmitter();
      child.pid = 999993;
      child.exitCode = null;
      child.signalCode = null;
      const pipe = new EventEmitter();
      pipe.destroy = () => {};
      child.stdio = [null, null, null, pipe];
      setTimeout(() => pipe.emit('end'), 15);
      return child;
    };
    const t2 = performance.now();
    await assert.rejects(desktop.start(), /closed readiness pipe/);
    const elapsed3 = performance.now() - t2;
    assert.ok(elapsed3 < 1000, `expected fast failure on async readiness pipe EOF, took ${elapsed3.toFixed(1)}ms`);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
