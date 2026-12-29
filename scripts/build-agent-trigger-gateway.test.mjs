// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { copyFile, mkdir, mkdtemp, readFile, rm, stat } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { bootArtifacts } from '../deploy/runtime-release/boot-release.mjs';

const repository = fileURLToPath(new URL('..', import.meta.url));

test('row 2411 & row 3034: build-agent-trigger-gateway produces a self-contained single-file server matching boot-release path with embedded assets', async (context) => {
  const scratch = await mkdtemp(join(tmpdir(), 'chariox-atg-bundle-'));
  context.after(() => rm(scratch, { recursive: true, force: true }));
  const output = join(scratch, 'agent-trigger-gateway');

  const stdout = execFileSync(
    process.execPath,
    ['scripts/build-agent-trigger-gateway.mjs', '--output', output, '--skip-compile'],
    { cwd: repository, encoding: 'utf8', timeout: 60_000 },
  );
  const receipt = JSON.parse(stdout);
  assert.equal(receipt.output, output);
  assert.equal(receipt.entry, 'agent-trigger-main.mjs');
  assert.equal(
    bootArtifacts.get('agent-trigger-main.mjs'),
    '/usr/local/share/chariox/agent-trigger-gateway/agent-trigger-main.mjs',
    'boot-release.mjs must install agent-trigger-main.mjs at the release bundle path',
  );
  assert.ok((await stat(join(output, 'agent-trigger-main.mjs'))).isFile());
  assert.ok((await stat(join(output, 'agent-trigger-assets/viewer.js'))).isFile());
  assert.ok((await stat(join(output, 'agent-trigger-assets/math.css'))).isFile());

  // Copy ONLY `agent-trigger-main.mjs` (WITHOUT `agent-trigger-assets/`) to a completely
  // isolated temp folder, matching a rented/managed machine release install, and prove the
  // embedded asset payload is present and the bundle boots cleanly under plain node.
  const isolated = join(scratch, 'isolated');
  await mkdir(isolated, { recursive: true });
  const standaloneEntry = join(isolated, 'agent-trigger-main.mjs');
  await copyFile(join(output, 'agent-trigger-main.mjs'), standaloneEntry);
  const bundleSource = await readFile(standaloneEntry, 'utf8');
  assert.match(bundleSource, /__charioxEmbeddedAgentTriggerAssetsGzBase64/);
  const run = spawn(process.execPath, [standaloneEntry], {
    cwd: isolated,
    env: { PATH: process.env.PATH ?? '/usr/bin:/bin' },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  const stderr = [];
  run.stderr.on('data', (chunk) => stderr.push(chunk));
  const code = await new Promise((resolveCode) => run.once('close', resolveCode));
  assert.notEqual(code, 0);
  assert.match(Buffer.concat(stderr).toString('utf8'), /agent-trigger requires a session, trigger, kernel and valid local port/);
  // Must never try to resolve node_modules at runtime.
  assert.doesNotMatch(Buffer.concat(stderr).toString('utf8'), /ERR_MODULE_NOT_FOUND|Cannot find package|Cannot find module/);
});
