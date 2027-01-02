// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { chmod, copyFile, mkdir, mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { signedFiles } from '../deploy/runtime-release/release-files.mjs';
import { AGENT_TRIGGER_GATEWAY, AGENT_TRIGGER_GATEWAY_ENTRY, WORKFLOW_PUBLICATION_GATEWAY_ENTRY } from './release-bundle.mjs';

const repository = fileURLToPath(new URL('..', import.meta.url));

async function reserveLoopbackPort() {
  const server = createServer();
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolve);
  });
  const address = server.address();
  const port = typeof address === 'object' && address ? address.port : 0;
  await new Promise((resolve) => server.close(resolve));
  return port;
}

test('row 2411, row 3009 & row 3034: build-agent-trigger-gateway ships both self-contained servers matching release bundle and boot-release paths with embedded trigger assets', async (context) => {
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
  assert.equal(receipt.entry, AGENT_TRIGGER_GATEWAY_ENTRY);
  assert.equal(receipt.publicationEntry, WORKFLOW_PUBLICATION_GATEWAY_ENTRY);
  assert.ok((await stat(join(output, AGENT_TRIGGER_GATEWAY_ENTRY))).isFile());
  assert.ok((await stat(join(output, WORKFLOW_PUBLICATION_GATEWAY_ENTRY))).isFile());
  assert.ok((await stat(join(output, 'agent-trigger-assets/viewer.js'))).isFile());
  assert.ok((await stat(join(output, 'agent-trigger-assets/math.css'))).isFile());

  // Shipped paths in release-bundle.mjs and the release list must agree.
  const bundleRelative = `${AGENT_TRIGGER_GATEWAY}/${WORKFLOW_PUBLICATION_GATEWAY_ENTRY}`;
  assert.equal(
    signedFiles('rented').get(WORKFLOW_PUBLICATION_GATEWAY_ENTRY),
    `/usr/local/${bundleRelative}`,
    'the release list must place workflow-publication-main.mjs at the same relative path as release-bundle.mjs',
  );
  assert.equal(
    signedFiles('rented').get(AGENT_TRIGGER_GATEWAY_ENTRY),
    `/usr/local/${AGENT_TRIGGER_GATEWAY}/${AGENT_TRIGGER_GATEWAY_ENTRY}`,
    'the release list must place agent-trigger-main.mjs at the release bundle path',
  );

  // Copy only the packed files into an isolated install layout with an empty working directory
  // (no source checkout, no node_modules, no chariox-cli, no pnpm, no agent-trigger-assets/).
  const install = join(scratch, 'install');
  const emptyWorkdir = join(scratch, 'empty-cwd');
  await mkdir(join(install, 'bin'), { recursive: true });
  await mkdir(emptyWorkdir, { recursive: true });
  const packedTrigger = join(install, AGENT_TRIGGER_GATEWAY, AGENT_TRIGGER_GATEWAY_ENTRY);
  const packedPublication = join(install, bundleRelative);
  await mkdir(dirname(packedPublication), { recursive: true });
  await copyFile(join(output, AGENT_TRIGGER_GATEWAY_ENTRY), packedTrigger);
  await copyFile(join(output, WORKFLOW_PUBLICATION_GATEWAY_ENTRY), packedPublication);
  const bundleSource = await readFile(packedTrigger, 'utf8');
  assert.match(bundleSource, /__charioxEmbeddedAgentTriggerAssetsGzBase64/);

  const runTrigger = spawn(process.execPath, [packedTrigger], {
    cwd: emptyWorkdir,
    env: { PATH: process.env.PATH ?? '/usr/bin:/bin' },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  const triggerStderr = [];
  runTrigger.stderr.on('data', (chunk) => triggerStderr.push(chunk));
  const triggerCode = await new Promise((resolveCode) => runTrigger.once('close', resolveCode));
  assert.notEqual(triggerCode, 0);
  assert.match(Buffer.concat(triggerStderr).toString('utf8'), /agent-trigger requires a session, trigger, kernel and valid local port/);
  assert.doesNotMatch(Buffer.concat(triggerStderr).toString('utf8'), /ERR_MODULE_NOT_FOUND|Cannot find package|Cannot find module/);

  // Launch the packed workflow publication server via a bin/../share/... path from an empty folder.
  const port = await reserveLoopbackPort();
  const relativeInvocation = join(install, 'bin', '..', bundleRelative);
  const runPub = spawn(process.execPath, [relativeInvocation], {
    cwd: emptyWorkdir,
    env: {
      PATH: process.env.PATH ?? '/usr/bin:/bin',
      HOST: '127.0.0.1',
      PORT: String(port),
      CHARIOX_PUBLICATION_SESSION_ID: 'sess-packed',
      CHARIOX_PUBLICATION_WORKFLOW: 'wf-packed',
      CHARIOX_PUBLICATION_ENDPOINT: 'ep-packed',
      CHARIOX_PUBLICATION_EXIT_ON_STDIN_CLOSE: '1',
    },
    stdio: ['pipe', 'pipe', 'pipe'],
  });
  context.after(() => {
    try { runPub.stdin.end(); } catch {}
    try { runPub.kill('SIGTERM'); } catch {}
  });
  const pubStderr = [];
  runPub.stderr.on('data', (chunk) => pubStderr.push(chunk));
  let health = null;
  const deadline = Date.now() + 10_000;
  while (Date.now() < deadline) {
    if (runPub.exitCode !== null) {
      assert.fail(`packed workflow publication server exited early (${runPub.exitCode}): ${Buffer.concat(pubStderr).toString('utf8')}`);
    }
    try {
      const response = await fetch(`http://127.0.0.1:${port}/health`);
      if (response.ok) {
        health = await response.json();
        break;
      }
    } catch {
      // retry until listening
    }
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  assert.ok(health, `packed workflow publication server did not answer /health: ${Buffer.concat(pubStderr).toString('utf8')}`);
  assert.equal(health.status, 'ok');
  assert.doesNotMatch(Buffer.concat(pubStderr).toString('utf8'), /ERR_MODULE_NOT_FOUND|Cannot find package|Cannot find module/);
  runPub.stdin.end();
  const exitCode = await new Promise((resolveCode) => runPub.once('close', resolveCode));
  assert.equal(exitCode, 0, 'closing parent stdin pipe must stop the packed server cleanly');

  // Verify the real packed server consumes and unlinks a 0600 one-shot local auth token file at startup
  // (as required for schedule-only/event-based publications before wait_for_publication_runtime_start completes).
  const authTokenPath = join(scratch, 'chariox-workflow-publication-auth.token');
  await writeFile(authTokenPath, 'packed-one-shot-local-token\n', { mode: 0o600 });
  await chmod(authTokenPath, 0o600);
  const authPort = await reserveLoopbackPort();
  const runAuthPub = spawn(process.execPath, [relativeInvocation], {
    cwd: emptyWorkdir,
    env: {
      PATH: process.env.PATH ?? '/usr/bin:/bin',
      HOST: '127.0.0.1',
      PORT: String(authPort),
      CHARIOX_KERNEL_URL: 'ws://127.0.0.1:1',
      CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE: authTokenPath,
      CHARIOX_PUBLICATION_SESSION_ID: 'sess-packed-auth',
      CHARIOX_PUBLICATION_WORKFLOW: 'wf-packed-auth',
      CHARIOX_PUBLICATION_ENDPOINT: 'ep-packed-auth',
      CHARIOX_PUBLICATION_EXIT_ON_STDIN_CLOSE: '1',
    },
    stdio: ['pipe', 'pipe', 'pipe'],
  });
  context.after(() => {
    try { runAuthPub.stdin.end(); } catch {}
    try { runAuthPub.kill('SIGTERM'); } catch {}
  });
  const authStderr = [];
  runAuthPub.stderr.on('data', (chunk) => authStderr.push(chunk));
  let tokenConsumed = false;
  const authDeadline = Date.now() + 10_000;
  while (Date.now() < authDeadline) {
    if (runAuthPub.exitCode !== null) {
      assert.fail(`packed workflow publication server exited before consuming auth token (${runAuthPub.exitCode}): ${Buffer.concat(authStderr).toString('utf8')}`);
    }
    const stillExists = await stat(authTokenPath).then(() => true, () => false);
    if (!stillExists) {
      tokenConsumed = true;
      break;
    }
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
  assert.ok(tokenConsumed, `packed server did not consume one-shot auth token file: ${Buffer.concat(authStderr).toString('utf8')}`);
  runAuthPub.stdin.end();
  const authExitCode = await new Promise((resolveCode) => runAuthPub.once('close', resolveCode));
  assert.equal(authExitCode, 0, 'closing parent stdin pipe must stop the authenticated packed server cleanly');
});
