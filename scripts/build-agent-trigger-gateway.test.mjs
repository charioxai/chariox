// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { chmod, copyFile, cp, mkdir, mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { bootArtifacts } from '../deploy/runtime-release/boot-release.mjs';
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

  // Shipped paths in release-bundle.mjs and rented boot-release.mjs must agree.
  const bundleRelative = `${AGENT_TRIGGER_GATEWAY}/${WORKFLOW_PUBLICATION_GATEWAY_ENTRY}`;
  assert.equal(
    bootArtifacts.get(WORKFLOW_PUBLICATION_GATEWAY_ENTRY),
    `/usr/local/${bundleRelative}`,
    'boot-release.mjs must install workflow-publication-main.mjs at the same relative path as release-bundle.mjs',
  );
  assert.equal(
    bootArtifacts.get(AGENT_TRIGGER_GATEWAY_ENTRY),
    `/usr/local/${AGENT_TRIGGER_GATEWAY}/${AGENT_TRIGGER_GATEWAY_ENTRY}`,
    'boot-release.mjs must install agent-trigger-main.mjs at the release bundle path',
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

function extractPageAssetUrls(html) {
  const urls = new Set();
  for (const match of html.matchAll(/url\(\s*["']?(\/[^"')]+|\.\/[^"')]+)["']?\s*\)/g)) {
    urls.add(match[1]);
  }
  for (const match of html.matchAll(/\b(?:src|href)\s*=\s*["'](\/[^"']+|\.\/[^"']+)["']/g)) {
    urls.add(match[1]);
  }
  return [...urls].sort();
}

async function waitForPublicationServer(entryPath, emptyWorkdir, route, context) {
  const port = await reserveLoopbackPort();
  const proc = spawn(process.execPath, [entryPath], {
    cwd: emptyWorkdir,
    env: {
      PATH: process.env.PATH ?? '/usr/bin:/bin',
      HOST: '127.0.0.1',
      PORT: String(port),
      CHARIOX_PUBLICATION_SESSION_ID: 'sess-assets',
      CHARIOX_PUBLICATION_WORKFLOW: 'wf-assets',
      CHARIOX_PUBLICATION_ENDPOINT: 'ep-assets',
      CHARIOX_PUBLICATION_ROUTE: route,
      CHARIOX_PUBLICATION_EXIT_ON_STDIN_CLOSE: '1',
    },
    stdio: ['pipe', 'pipe', 'pipe'],
  });
  context.after(() => {
    try { proc.stdin.end(); } catch {}
    try { proc.kill('SIGTERM'); } catch {}
  });
  const stderr = [];
  proc.stderr.on('data', (chunk) => stderr.push(chunk));
  const deadline = Date.now() + 10_000;
  while (Date.now() < deadline) {
    if (proc.exitCode !== null) {
      assert.fail(`packed workflow publication server exited early (${proc.exitCode}): ${Buffer.concat(stderr).toString('utf8')}`);
    }
    try {
      const response = await fetch(`http://127.0.0.1:${port}/health`);
      if (response.ok) return { port, proc, stderr };
    } catch {
      // retry until listening
    }
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  assert.fail(`packed workflow publication server did not answer /health: ${Buffer.concat(stderr).toString('utf8')}`);
}

test('row 3043: unpacked installed gateway serves every file named by the published workflow page with HTTP 200 (both full package and single-file managed install)', async (context) => {
  const scratch = await mkdtemp(join(tmpdir(), 'chariox-r3043-installed-'));
  context.after(() => rm(scratch, { recursive: true, force: true }));
  const output = join(scratch, 'agent-trigger-gateway');

  const stdout = execFileSync(
    process.execPath,
    ['scripts/build-agent-trigger-gateway.mjs', '--output', output, '--skip-compile'],
    { cwd: repository, encoding: 'utf8', timeout: 60_000 },
  );
  const receipt = JSON.parse(stdout);

  // Verify every url(...) referenced by agent-trigger-assets/math.css and viewer chunks exist in the unpacked assets directory.
  const mathCss = await readFile(join(output, 'agent-trigger-assets/math.css'), 'utf8');
  const mathUrls = [...mathCss.matchAll(/url\(\s*["']?\.\/([^"')]+)["']?\s*\)/g)].map((m) => m[1]);
  assert.ok(mathUrls.length > 0, 'math.css must reference KaTeX font files');
  for (const rel of ['viewer.js', 'math.css', 'math-renderer.js', 'code-highlighter.js', ...mathUrls]) {
    assert.ok(
      (await stat(join(output, 'agent-trigger-assets', rel))).isFile(),
      `unpacked agent-trigger-assets is missing ${rel}`,
    );
  }

  // Case 1: Full unpacked Setup install layout (share/chariox/agent-trigger-gateway/ with agent-trigger-assets/).
  const fullInstallDir = join(scratch, 'full-install', AGENT_TRIGGER_GATEWAY);
  const emptyWorkdir = join(scratch, 'empty-cwd');
  await mkdir(dirname(fullInstallDir), { recursive: true });
  await mkdir(emptyWorkdir, { recursive: true });
  await cp(output, fullInstallDir, { recursive: true });

  // Case 2: Single-file managed install layout (workflow-publication-main.mjs alone, no agent-trigger-assets/).
  const singleInstallEntry = join(scratch, 'single-install', AGENT_TRIGGER_GATEWAY, WORKFLOW_PUBLICATION_GATEWAY_ENTRY);
  await mkdir(dirname(singleInstallEntry), { recursive: true });
  await copyFile(join(output, WORKFLOW_PUBLICATION_GATEWAY_ENTRY), singleInstallEntry);

  const expectedSourceFontsDir = join(repository, 'packages/ui-shell/src/assets/fonts');
  for (const [label, entryPath, route] of [
    ['full unpacked package (root route /)', join(fullInstallDir, WORKFLOW_PUBLICATION_GATEWAY_ENTRY), '/'],
    ['full unpacked package (route /run/*)', join(fullInstallDir, WORKFLOW_PUBLICATION_GATEWAY_ENTRY), '/run/*'],
    ['single-file managed install (root route /)', singleInstallEntry, '/'],
    ['single-file managed install (route /run/*)', singleInstallEntry, '/run/*'],
  ]) {
    const { port, proc } = await waitForPublicationServer(entryPath, emptyWorkdir, route, context);
    try {
      const pageRes = await fetch(`http://127.0.0.1:${port}/`, {
        headers: { accept: 'text/html,application/xhtml+xml' },
      });
      assert.equal(pageRes.status, 200, `${label}: GET / must return 200`);
      const html = await pageRes.text();
      const assetUrls = extractPageAssetUrls(html);
      const fontUrls = assetUrls.filter((u) => u.startsWith('/.well-known/chariox/publication/viewer/fonts/'));
      assert.ok(fontUrls.length >= 2, `${label}: published workflow page must name its Instrument Sans font files (found ${JSON.stringify(assetUrls)})`);

      for (const assetUrl of assetUrls) {
        const res = await fetch(`http://127.0.0.1:${port}${assetUrl}`);
        assert.equal(res.status, 200, `${label}: asset ${assetUrl} named by the published workflow page must return HTTP 200 (got ${res.status})`);
        const body = Buffer.from(await res.arrayBuffer());
        assert.ok(body.length > 0, `${label}: asset ${assetUrl} must not be empty`);
        if (assetUrl.startsWith('/.well-known/chariox/publication/viewer/fonts/')) {
          assert.equal(res.headers.get('content-type'), 'font/woff2', `${label}: ${assetUrl} must be served as font/woff2`);
          const fontName = assetUrl.split('/').pop();
          const sourceBytes = await readFile(join(expectedSourceFontsDir, fontName));
          assert.deepEqual(body, sourceBytes, `${label}: ${assetUrl} bytes must match single source packages/ui-shell/src/assets/fonts/${fontName}`);
          assert.ok(
            receipt.files.includes(`agent-trigger-assets/${fontName}`),
            `build receipt must ship agent-trigger-assets/${fontName} beside the other gateway assets`,
          );
          const packagedDiskBytes = await readFile(join(fullInstallDir, 'agent-trigger-assets', fontName));
          assert.deepEqual(
            packagedDiskBytes,
            sourceBytes,
            `unpacked package agent-trigger-assets/${fontName} on disk must match single source`,
          );
        }
      }
    } finally {
      proc.stdin.end();
      const code = await new Promise((resolveCode) => proc.once('close', resolveCode));
      assert.equal(code, 0, `${label}: packed workflow publication server must exit cleanly`);
    }
  }
});
