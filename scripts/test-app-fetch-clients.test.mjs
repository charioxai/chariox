// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { chmod, mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import {
  DEFAULT_INSTALL_TIMEOUT_MS,
  DEFAULT_TEST_TIMEOUT_MS,
  runFetchClientChecks,
} from './test-app-fetch-clients.mjs';

const execFileAsync = promisify(execFile);
const scriptPath = resolve(dirname(fileURLToPath(import.meta.url)), 'test-app-fetch-clients.mjs');

async function makeTempHomeAndBin(npmScript) {
  const root = await mkdtemp(join(tmpdir(), 'chariox-fetch-clients-test-'));
  const home = join(root, 'home');
  const bin = join(root, 'bin');
  await mkdir(home, { recursive: true });
  await mkdir(bin, { recursive: true });
  const fakeNpm = join(bin, 'npm');
  await writeFile(fakeNpm, npmScript, { mode: 0o755 });
  await chmod(fakeNpm, 0o755);
  return { root, home, bin };
}

test('CLI prints command, timeout limit, and signal when npm ci terminates silently', async () => {
  const { root, home, bin } = await makeTempHomeAndBin('#!/bin/sh\nkill -TERM $$\n');
  try {
    await assert.rejects(
      execFileAsync(process.execPath, [scriptPath], {
        env: { ...process.env, HOME: home, PATH: `${bin}:${process.env.PATH ?? ''}` },
        timeout: 15_000,
      }),
      (error) => {
        assert.equal(error.code, 1);
        const stderr = String(error.stderr ?? '');
        assert.match(stderr, /npm ci/, `expected command name in stderr, got: ${JSON.stringify(stderr)}`);
        assert.match(stderr, /60000ms/, `expected 60000ms limit in stderr, got: ${JSON.stringify(stderr)}`);
        assert.match(stderr, /SIGTERM/, `expected signal in stderr, got: ${JSON.stringify(stderr)}`);
        return true;
      },
    );
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('runFetchClientChecks keeps default limits (60s install, 30s test) and reports real timeout with command, limit, and signal', async () => {
  assert.equal(DEFAULT_INSTALL_TIMEOUT_MS, 60_000);
  assert.equal(DEFAULT_TEST_TIMEOUT_MS, 30_000);

  // Real execFile timeout on step 1 (npm ci) with empty stdout/stderr
  const sleepNpm = await makeTempHomeAndBin('#!/bin/sh\nexec sleep 10\n');
  try {
    let stdout = '';
    let stderr = '';
    const code = await runFetchClientChecks({
      homeDir: sleepNpm.home,
      envPath: `${sleepNpm.bin}:${process.env.PATH ?? ''}`,
      installTimeoutMs: 100,
      testTimeoutMs: 100,
      stdout: { write: (s) => { stdout += s; } },
      stderr: { write: (s) => { stderr += s; } },
    });
    assert.equal(code, 1);
    assert.equal(stdout, '');
    assert.match(stderr, /npm ci/);
    assert.match(stderr, /timed out/i);
    assert.match(stderr, /100ms/);
    assert.match(stderr, /SIGTERM/);
  } finally {
    await rm(sleepNpm.root, { recursive: true, force: true });
  }

  // Real execFile timeout on step 2 (clients.test.mjs), preserving prior stdout/stderr
  const okNpm = await makeTempHomeAndBin('#!/bin/sh\necho "npm-ok"\nexit 0\n');
  try {
    const hangingTest = join(okNpm.root, 'hanging-clients.test.mjs');
    await writeFile(hangingTest, 'process.stderr.write("partial-err"); setTimeout(() => {}, 10_000);\n');
    let stdout = '';
    let stderr = '';
    const code = await runFetchClientChecks({
      homeDir: okNpm.home,
      envPath: `${okNpm.bin}:${process.env.PATH ?? ''}`,
      installTimeoutMs: 5_000,
      testTimeoutMs: 500,
      clientsTestPath: hangingTest,
      stdout: { write: (s) => { stdout += s; } },
      stderr: { write: (s) => { stderr += s; } },
    });
    assert.equal(code, 1);
    assert.match(stdout, /npm-ok/);
    assert.match(stderr, /partial-err\n/);
    assert.match(stderr, /clients\.test\.mjs/);
    assert.match(stderr, /timed out/i);
    assert.match(stderr, /500ms/);
    assert.match(stderr, /SIGTERM/);
  } finally {
    await rm(okNpm.root, { recursive: true, force: true });
  }
});
