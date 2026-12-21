// Row 1449: verify PortableEncoder.close() rejects an in-flight exchange() as soon as the
// helper exits (instead of hanging for the 10 s encode timeout) and clears pending/timers
// cleanly on timeout or synchronous request-write failure.
import test from 'node:test';
import assert from 'node:assert/strict';
import { chmodSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { PortableEncoder } from './kernel-browser-display.mjs';

function makeSilentHelper() {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'chariox-portable-enc-'));
  const bin = path.join(dir, 'silent-helper.sh');
  // Reads one request line then blocks on stdin until EOF (closeDisplayChild ends stdin) without replying.
  writeFileSync(bin, '#!/bin/sh\ncat >/dev/null\n', 'utf8');
  chmodSync(bin, 0o755);
  return { dir, bin };
}

test('Row 1449: PortableEncoder.close() rejects an in-flight exchange() promptly after child exit', async () => {
  const { dir, bin } = makeSilentHelper();
  const prevPython = process.env.CHARIOX_BROWSER_DISPLAY_PYTHON;
  process.env.CHARIOX_BROWSER_DISPLAY_PYTHON = bin;
  const encoder = new PortableEncoder();
  try {
    const inFlight = encoder.exchange({ operation: 'warm' });
    // Yield briefly so the child process has spawned and received the request.
    await new Promise(resolve => setTimeout(resolve, 40));
    assert.ok(encoder.pending, 'exchange() must be pending before close()');

    const started = performance.now();
    const closePromise = encoder.close();
    const outcome = await Promise.race([
      inFlight.then(
        () => ({ settled: 'resolved' }),
        error => ({ settled: 'rejected', error }),
      ),
      new Promise(resolve => setTimeout(() => resolve({ settled: 'hung' }), 1500)),
    ]);
    await closePromise;
    const elapsedMs = performance.now() - started;

    assert.equal(outcome.settled, 'rejected', `in-flight exchange() hung instead of rejecting on close() (${Math.round(elapsedMs)} ms)`);
    assert.match(outcome.error.message, /portable encoder closed/);
    assert.equal(encoder.pending, null);
    assert.ok(elapsedMs < 1500, `close() + exchange() rejection took ${Math.round(elapsedMs)} ms`);
  } finally {
    await encoder.close().catch(() => {});
    if (prevPython === undefined) delete process.env.CHARIOX_BROWSER_DISPLAY_PYTHON;
    else process.env.CHARIOX_BROWSER_DISPLAY_PYTHON = prevPython;
    rmSync(dir, { recursive: true, force: true });
  }
});

test('Row 1449: synchronous raster bound error in exchange() clears pending and timer without hanging', async () => {
  const { dir, bin } = makeSilentHelper();
  const prevPython = process.env.CHARIOX_BROWSER_DISPLAY_PYTHON;
  const prevRoot = process.env.CHARIOX_BROWSER_DISPLAY_PACKET_ROOT;
  process.env.CHARIOX_BROWSER_DISPLAY_PYTHON = bin;
  process.env.CHARIOX_BROWSER_DISPLAY_PACKET_ROOT = dir;
  const encoder = new PortableEncoder();
  try {
    await assert.rejects(
      encoder.exchange({
        raw: { width: 2, height: 2, length: 999, pixels: Buffer.alloc(16) },
        bitrate: 1_000_000,
        reset: true,
        codec: 'avc1.420033',
      }),
      /encoder raster bound/,
    );
    assert.equal(encoder.pending, null, 'synchronous exchange() failure must clear pending');
  } finally {
    await encoder.close().catch(() => {});
    if (prevPython === undefined) delete process.env.CHARIOX_BROWSER_DISPLAY_PYTHON;
    else process.env.CHARIOX_BROWSER_DISPLAY_PYTHON = prevPython;
    if (prevRoot === undefined) delete process.env.CHARIOX_BROWSER_DISPLAY_PACKET_ROOT;
    else process.env.CHARIOX_BROWSER_DISPLAY_PACKET_ROOT = prevRoot;
    rmSync(dir, { recursive: true, force: true });
  }
});

test('Row 1449: encode timeout clears pending before rejecting', async () => {
  const { dir, bin } = makeSilentHelper();
  const prevPython = process.env.CHARIOX_BROWSER_DISPLAY_PYTHON;
  process.env.CHARIOX_BROWSER_DISPLAY_PYTHON = bin;
  const encoder = new PortableEncoder();
  const realSetTimeout = globalThis.setTimeout;
  // Shrink the 10_000 ms encode timeout for this test only so we verify real timeout cleanup quickly.
  globalThis.setTimeout = (fn, ms, ...args) => realSetTimeout(fn, ms === 10_000 ? 40 : ms, ...args);
  try {
    await assert.rejects(
      encoder.exchange({ operation: 'warm' }),
      /encode timeout/,
    );
    assert.equal(encoder.pending, null, 'encode timeout must clear pending');
  } finally {
    globalThis.setTimeout = realSetTimeout;
    await encoder.close().catch(() => {});
    if (prevPython === undefined) delete process.env.CHARIOX_BROWSER_DISPLAY_PYTHON;
    else process.env.CHARIOX_BROWSER_DISPLAY_PYTHON = prevPython;
    rmSync(dir, { recursive: true, force: true });
  }
});
