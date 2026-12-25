// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { chmod, copyFile, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const SCRIPT = fileURLToPath(new URL('./docker/validate-screen.sh', import.meta.url));
const VALIDATION_PROFILE = '/tmp/chariox-slice-chromium-validation';

async function setupStubRoot(t, { failStart = false, failScreenshot = false, failFindText = false } = {}) {
  const root = await mkdtemp(join(tmpdir(), 'chariox-validate-screen-'));
  t.after(async () => {
    await rm(root, { recursive: true, force: true });
    for (const p of [
      VALIDATION_PROFILE,
      '/tmp/chariox-slice-screen-test.html',
      '/tmp/chariox-slice-screen-test.png',
      '/tmp/chariox-slice-screen-start.out',
      '/tmp/chariox-slice-find-heading.json',
    ]) {
      await rm(p, { recursive: true, force: true });
    }
  });
  const logFile = join(root, 'screen-calls.log');
  const screenStub = `#!/usr/bin/env bash
set -euo pipefail
printf '%s profile=%s\\n' "$1" "\${CHARIOX_SLICE_CHROME_PROFILE:-}" >> ${JSON.stringify(logFile)}
case "$1" in
  stop)
    # Simulate a retiring Chromium saving Default/ during Browser.close;
    # validate-screen.sh must remove the profile after stop and before start.
    mkdir -p "${VALIDATION_PROFILE}/Default"
    ;;
  start)
    if [[ -d "${VALIDATION_PROFILE}/Default" ]]; then
      echo "stale validation profile Default/ survived into start" >&2
      exit 1
    fi
    if [[ "${failStart ? '1' : '0'}" == "1" ]]; then
      echo "available=false"
      echo "missing=xorg"
      exit 1
    fi
    echo "available=true"
    ;;
  screenshot)
    if [[ "${failScreenshot ? '1' : '0'}" == "1" || "\${CHARIOX_SLICE_CHROME_PROFILE:-}" != "${VALIDATION_PROFILE}" ]]; then
      echo "available=false"
      echo "missing=chromium"
      exit 1
    fi
    printf 'png' > "$2"
    echo "$2"
    ;;
  find-text)
    [[ "\${CHARIOX_SLICE_CHROME_PROFILE:-}" == "${VALIDATION_PROFILE}" ]] || exit 1
    if [[ "${failFindText ? '1' : '0'}" == "1" ]]; then exit 1; fi
    echo '{"found":true}'
    ;;
  ocr)
    echo "STUB OCR TEXT"
    ;;
  browser-dialog)
    [[ "\${CHARIOX_SLICE_CHROME_PROFILE:-}" == "${VALIDATION_PROFILE}" ]] || exit 1
    echo '{"ok":true}'
    ;;
  clipboard-set)
    [[ "\${CHARIOX_SLICE_CHROME_PROFILE:-}" == "${VALIDATION_PROFILE}" ]] || exit 1
    ;;
  clipboard-get)
    [[ "\${CHARIOX_SLICE_CHROME_PROFILE:-}" == "${VALIDATION_PROFILE}" ]] || exit 1
    echo "slice clipboard ok"
    ;;
  status)
    [[ "\${CHARIOX_SLICE_CHROME_PROFILE:-}" == "${VALIDATION_PROFILE}" ]] || exit 1
    echo "available=true"
    ;;
esac
`;
  const cdpStub = `#!/usr/bin/env bash
set -euo pipefail
case "$1" in
  text) echo "TYPED SLICEPROBE" ;;
  cursor-status) echo '{"visible":true}' ;;
  wait-text) echo '{"ok":true}' ;;
  *) echo '{"ok":true}' ;;
esac
`;
  await writeFile(join(root, 'slice-screen.sh'), screenStub, { mode: 0o755 });
  await chmod(join(root, 'slice-screen.sh'), 0o755);
  await writeFile(join(root, 'browser-cdp.mjs'), cdpStub, { mode: 0o755 });
  await chmod(join(root, 'browser-cdp.mjs'), 0o755);
  await copyFile(SCRIPT, join(root, 'validate-screen.sh'));
  await chmod(join(root, 'validate-screen.sh'), 0o755);
  // Make sleep instant in stubbed unit tests.
  const binDir = join(root, 'bin');
  await mkdir(binDir, { recursive: true });
  await writeFile(join(binDir, 'sleep'), '#!/bin/sh\nexit 0\n', { mode: 0o755 });
  await chmod(join(binDir, 'sleep'), 0o755);
  return { root, logFile, binDir };
}

test('validate-screen exports CHARIOX_SLICE_CHROME_PROFILE to every slice-screen.sh subcommand in prepare and interact', async t => {
  const { root, logFile, binDir } = await setupStubRoot(t);
  const env = { ...process.env, PATH: `${binDir}:${process.env.PATH}`, CHARIOX_SLICE_ROOT: root };
  const prep = spawnSync('bash', [join(root, 'validate-screen.sh'), 'prepare'], { encoding: 'utf8', env });
  assert.equal(prep.status, 0, `${prep.stdout}\n${prep.stderr}`);
  assert.match(prep.stdout, /browser_opened_url=ok/);

  const inter = spawnSync('bash', [join(root, 'validate-screen.sh'), 'interact'], { encoding: 'utf8', env });
  assert.equal(inter.status, 0, `${inter.stdout}\n${inter.stderr}`);
  assert.match(inter.stdout, /browser_dialog=accepted/);
  assert.match(inter.stdout, /clipboard=slice clipboard ok/);

  const calls = (await readFile(logFile, 'utf8')).trim().split('\n');
  for (const sub of ['stop', 'start', 'screenshot', 'find-text', 'browser-dialog', 'clipboard-set', 'clipboard-get', 'status']) {
    assert.ok(
      calls.includes(`${sub} profile=${VALIDATION_PROFILE}`),
      `expected ${sub} to receive CHARIOX_SLICE_CHROME_PROFILE=${VALIDATION_PROFILE}; got:\n${calls.join('\n')}`,
    );
  }
  assert.ok(
    calls.indexOf(`stop profile=${VALIDATION_PROFILE}`) < calls.indexOf(`start profile=${VALIDATION_PROFILE}`),
    `expected stop before start; got:\n${calls.join('\n')}`,
  );
});

test('validate-screen never exits silently when start, screenshot, or heading OCR fails', async t => {
  for (const [name, opts, pattern] of [
    ['start', { failStart: true }, /slice-screen\.sh start failed[\s\S]*missing=xorg/],
    ['screenshot', { failScreenshot: true }, /screenshot failed on attempt 1[\s\S]*missing=chromium/],
    ['heading-ocr', { failFindText: true }, /heading "CHARIOX SLICE OCR READY" not found after 10 attempts; OCR saw:[\s\S]*STUB OCR TEXT/],
  ]) {
    const { root, binDir } = await setupStubRoot(t, opts);
    const env = { ...process.env, PATH: `${binDir}:${process.env.PATH}`, CHARIOX_SLICE_ROOT: root };
    const run = spawnSync('bash', [join(root, 'validate-screen.sh'), 'prepare'], { encoding: 'utf8', env });
    assert.notEqual(run.status, 0, `${name} must fail`);
    assert.match(run.stderr, pattern, `${name} stderr must name the failing check and output`);
  }
});
