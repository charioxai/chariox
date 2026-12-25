// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import { mkdtempSync, rmSync } from 'node:fs';
import { registerHooks } from 'node:module';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { test } from 'node:test';

// The App as the machine starts it: its own entry file, the machine's modules, and the machine's `fetch`.
const hooks = registerHooks({
  resolve: (name, context, next) =>
    name.startsWith('chariox:app/') ? { url: `data:text/javascript,export default globalThis.machine[${JSON.stringify(name)}]`, shortCircuit: true } : next(name, context),
});

test('the App starts from its entry file and finds stations with the fetch the machine gives it', async (t) => {
  const dataDir = mkdtempSync(path.join(tmpdir(), 'chariox-music-'));
  const { fetch } = globalThis;
  t.after(() => {
    hooks.deregister();
    globalThis.fetch = fetch;
    rmSync(dataDir, { recursive: true, force: true });
  });
  const stopped = { state: 'stopped', reason: null, item: null, positionMs: 0, durationMs: null, volume: 1, inCall: false, revision: 1 };
  globalThis.machine = {
    'chariox:app/device-sound@1.2.0': { call: async () => stopped },
    'chariox:app/folders@1.1.0': {},
    'chariox:app/host@1.2.0': {},
  };
  globalThis[Symbol.for('chariox.app.broker.v1')] = { paths: { dataDir } };
  const asked = [];
  globalThis.fetch = async (url) => {
    asked.push(new URL(url).origin);
    return Response.json([{ stationuuid: 'one', name: 'Jazz by the river', url_resolved: 'https://radio.example.test/jazz', hls: 0, lastcheckok: 1 }]);
  };
  const { default: app } = await import('../runtime/index.mjs');
  const { offer, message } = await app.tools.music_play({});
  assert.equal(offer.name, 'Jazz by the river');
  assert.match(message, /Shall I play a jazz station\?/);
  assert.deepEqual([...new Set(asked)], ['https://de1.api.radio-browser.info']);
});
