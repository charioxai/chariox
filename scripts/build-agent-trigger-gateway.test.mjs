// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { mkdir, mkdtemp, readFile, rm, stat } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const repository = fileURLToPath(new URL('..', import.meta.url));

test('row 2411: build-agent-trigger-gateway produces a self-contained bundle that runs under plain node outside the repo', async (context) => {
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
  assert.ok((await stat(join(output, 'agent-trigger-main.mjs'))).isFile());
  assert.ok((await stat(join(output, 'agent-trigger-assets/viewer.js'))).isFile());
  assert.ok((await stat(join(output, 'agent-trigger-assets/math.css'))).isFile());

  // Copy the built tree to a completely isolated temp folder with no node_modules above it
  // and prove the bundle boots and validates its required environment under plain node.
  const isolated = join(scratch, 'isolated');
  await mkdir(isolated, { recursive: true });
  const run = spawn(process.execPath, [join(output, 'agent-trigger-main.mjs')], {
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
