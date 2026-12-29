#!/usr/bin/env node
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Pinned client conformance only. No provider execution or live API account.
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { cp, mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const execute = promisify(execFile);
const repository = resolve(dirname(fileURLToPath(import.meta.url)), '..');
export const DEFAULT_INSTALL_TIMEOUT_MS = 60_000;
export const DEFAULT_TEST_TIMEOUT_MS = 30_000;

async function runBoundedStep(label, command, args, options) {
  try {
    return await execute(command, args, options);
  } catch (error) {
    error.stepLabel = label;
    error.stepTimeoutMs = options.timeout;
    throw error;
  }
}

export function formatStepFailure(error) {
  const label = error?.stepLabel;
  const limitMs = error?.stepTimeoutMs;
  if (!label) {
    return `test-app-fetch-clients: ${error instanceof Error ? error.message : String(error)}\n`;
  }
  const signal = error.signal ?? 'none';
  const code = error.code ?? 'none';
  if (error.killed && error.code !== 'ERR_CHILD_PROCESS_STDIO_MAXBUFFER') {
    return `test-app-fetch-clients: command "${label}" timed out after ${limitMs}ms (signal=${signal}, code=${code})\n`;
  }
  if (error.signal) {
    return `test-app-fetch-clients: command "${label}" terminated by signal ${signal} (limit=${limitMs}ms, code=${code})\n`;
  }
  return `test-app-fetch-clients: command "${label}" failed (limit=${limitMs}ms, signal=${signal}, code=${code}): ${error.message}\n`;
}

export async function runFetchClientChecks({
  homeDir = homedir(),
  envPath = process.env.PATH,
  installTimeoutMs = DEFAULT_INSTALL_TIMEOUT_MS,
  testTimeoutMs = DEFAULT_TEST_TIMEOUT_MS,
  clientsTestPath = join(repository, 'packages/app-sdk/test/client-fixtures/clients.test.mjs'),
  stdout = process.stdout,
  stderr = process.stderr,
} = {}) {
  const parent = join(homeDir, '.chariox/dev/apps-phase1/fetch-client-tests');
  await mkdir(parent, { recursive: true, mode: 0o700 });
  const scratch = await mkdtemp(join(parent, 'run-'));
  const environment = {
    PATH: envPath,
    HOME: homeDir,
    LANG: 'C',
    LC_ALL: 'C',
    npm_config_update_notifier: 'false',
  };
  try {
    for (const name of ['package.json', 'package-lock.json']) {
      await cp(join(repository, 'packages/app-sdk/test/client-fixtures', name), join(scratch, name));
    }
    // Separate empty npm config files avoid ambient authentication/registries.
    for (const name of ['user.npmrc', 'global.npmrc']) await writeFile(join(scratch, name), '', { mode: 0o600 });
    const install = await runBoundedStep(
      'npm ci',
      'npm',
      [
        'ci', '--ignore-scripts', '--no-audit', '--no-fund',
        '--registry=https://registry.npmjs.org', `--userconfig=${join(scratch, 'user.npmrc')}`,
        `--globalconfig=${join(scratch, 'global.npmrc')}`, `--cache=${join(scratch, 'cache')}`,
        `--prefix=${scratch}`,
      ],
      { cwd: scratch, env: environment, timeout: installTimeoutMs, maxBuffer: 1024 * 1024 },
    );
    stdout.write(install.stdout);
    // node:test also runs when its fixed file is the direct entrypoint, avoiding
    // a child test-runner process that could outlive this bounded command.
    const checked = await runBoundedStep(
      'node packages/app-sdk/test/client-fixtures/clients.test.mjs',
      process.execPath,
      ['--max-old-space-size=256', clientsTestPath],
      {
        cwd: scratch,
        timeout: testTimeoutMs,
        maxBuffer: 1024 * 1024,
        env: { ...environment, CHARIOX_FETCH_CLIENT_FIXTURES: scratch },
      },
    );
    stdout.write(checked.stdout);
    return 0;
  } catch (error) {
    if (error?.stdout) stdout.write(error.stdout);
    if (error?.stderr) {
      stderr.write(error.stderr);
      if (!String(error.stderr).endsWith('\n')) stderr.write('\n');
    }
    stderr.write(formatStepFailure(error));
    return 1;
  } finally {
    await rm(scratch, { recursive: true, force: true });
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  process.exitCode = await runFetchClientChecks();
}
