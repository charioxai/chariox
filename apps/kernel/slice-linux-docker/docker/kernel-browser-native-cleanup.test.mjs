import test from 'node:test';
import assert from 'node:assert/strict';
import { access, mkdir, mkdtemp, rm } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { LinuxCapture } from './kernel-browser-native.mjs';

test('Row 1449: LinuxCapture fences on Target.targetCrashed and Inspector.targetCrashed, ignores unrelated targets', async () => {
  const mk = () => {
    const cap = new LinuxCapture({
      display: {},
      pid: 99999,
      connection: { isOpen: () => true },
      sessionId: 'sess-1',
      tab: { tab_id: 'tab-1', target_id: 'tgt-1', document_id: 'doc-1' },
      scale: 1,
      policy: {},
      browser: {},
      allowed: () => true,
    });
    cap.regions = { retire() {}, tracker() { return null; } };
    return cap;
  };

  // Unrelated target/session crash must not fence.
  const c0 = mk();
  c0.onCdp({ method: 'Target.targetCrashed', params: { targetId: 'tgt-other' } });
  c0.onCdp({ method: 'Inspector.targetCrashed', sessionId: 'sess-other' });
  assert.equal(c0.closed, false, 'unrelated crash must not fence capture');

  // Matching Target.targetCrashed must fence and report stale_document.
  const c1 = mk();
  const reasons1 = [];
  c1.nativeWorker = { retireState() {}, close() {}, rejected(r) { reasons1.push(r); } };
  c1.onCdp({ method: 'Target.targetCrashed', params: { targetId: 'tgt-1' } });
  assert.equal(c1.closed, true, 'Target.targetCrashed on owned target must fence');
  assert.deepEqual(reasons1, ['stale_document']);
  await c1.close();

  // Matching Inspector.targetCrashed must fence and report stale_document.
  const c2 = mk();
  const reasons2 = [];
  c2.nativeWorker = { retireState() {}, close() {}, rejected(r) { reasons2.push(r); } };
  c2.onCdp({ method: 'Inspector.targetCrashed', sessionId: 'sess-1' });
  assert.equal(c2.closed, true, 'Inspector.targetCrashed on owned session must fence');
  assert.deepEqual(reasons2, ['stale_document']);
  await c2.close();
});

test('Row 1449: LinuxCapture blocks post-close subscribe/onDocument, snapshots followers, and removes poolRoot in cleanup finally', async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'chariox-native-cleanup-'));
  const poolRoot = path.join(root, 'raster-pool');
  await mkdir(poolRoot, { recursive: true });
  try {
    const cap = new LinuxCapture({
      display: {},
      pid: 99999,
      connection: { isOpen: () => true },
      sessionId: 'sess-1',
      tab: { tab_id: 'tab-1', target_id: 'tgt-1', document_id: 'doc-1' },
      scale: 1,
      policy: {},
      browser: {},
      allowed: () => true,
    });
    cap.regions = { retire() {}, tracker() { return null; } };

    // Re-entrant onDocument registration during followDocument must not fire in the same pass.
    const seen = [];
    cap.onDocument(doc => {
      seen.push(`first:${doc}`);
      cap.onDocument(d => seen.push(`second:${d}`));
    });
    cap.followDocument('doc-2');
    assert.deepEqual(seen, ['first:doc-2'], 're-entrant follower must not run in the same pass');

    // cleanup() must still remove poolRoot even if closeDisplayChild throws (e.g. child.kill throws).
    cap.poolRoot = poolRoot;
    let offCalls = 0;
    cap.off = () => { offCalls++; };
    cap.child = {
      pid: 99999,
      exitCode: null,
      signalCode: null,
      stdin: { end() { throw new Error('stdin end boom'); } },
      kill() {},
      once() {},
    };
    await assert.rejects(cap.close(), /stdin end boom/);
    assert.equal(offCalls, 1);
    assert.equal(cap.off, null);
    assert.equal(cap.poolRoot, null);
    await assert.rejects(access(poolRoot), { code: 'ENOENT' });

    // Post-close subscribe() and onDocument() must be no-ops.
    cap.subscribe(() => {});
    cap.onDocument(() => {});
    assert.equal(cap.listeners.size, 0, 'closed capture must not retain new listeners');
    assert.equal(cap.followers.size, 0, 'closed capture must not retain new followers');
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
