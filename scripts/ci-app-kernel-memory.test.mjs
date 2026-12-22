import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { spawnSync } from 'node:child_process';
import test from 'node:test';

const root = new URL('../', import.meta.url);
const core = readFileSync(new URL('.github/workflows/ci.yml', root), 'utf8');
const apps = readFileSync(new URL('.github/workflows/apps-components.yml', root), 'utf8');

function memoryStep(workflow) {
  const start = workflow.indexOf('      - name: Add swap for the kernel test build\n');
  assert.ok(start >= 0, 'kernel libtest compilation requires the existing hosted-memory preparation');
  const end = workflow.indexOf('\n      - ', start + 1);
  const block = workflow.slice(start, end < 0 ? undefined : end);
  const script = block
    .split('        run: |\n')[1]
    ?.split('\n')
    .filter(line => line.startsWith('          '))
    .map(line => line.slice(10))
    .join('\n');
  assert.ok(script, 'the memory prerequisite is an executable step');
  return { start, block, script };
}

function runPreparation(t, script, failOrOptions = '') {
  const options = typeof failOrOptions === 'string' ? { fail: failOrOptions } : failOrOptions;
  const { fail = '', mntAvailMib = 76800 } = options;
  const dir = mkdtempSync(join(tmpdir(), 'app-kernel-memory-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const bin = join(dir, 'bin');
  const log = join(dir, 'calls.jsonl');
  const stateFile = join(dir, 'mnt-avail-mib.txt');
  const githubEnv = join(dir, 'github-env.txt');
  mkdirSync(bin);
  writeFileSync(stateFile, `${mntAvailMib}\n`);
  writeFileSync(githubEnv, '');
  const fixture = `#!/usr/bin/env node
const fs = require('node:fs'), path = require('node:path');
const name = path.basename(process.argv[1]);
const args = [name, ...process.argv.slice(2)];
fs.appendFileSync(process.env.CI_TEST_SWAP_LOG, JSON.stringify(args) + '\\n');
if (name === 'df') {
  const avail = Number(fs.readFileSync(process.env.CI_TEST_MNT_AVAIL, 'utf8').trim());
  if (args.includes('-Pm')) {
    process.stdout.write('Filesystem 1048576-blocks Used Available Capacity Mounted on\\n');
    process.stdout.write('/dev/sdb1 ' + (avail + 1024) + ' 1024 ' + avail + ' 2% /mnt\\n');
  }
  process.exit(0);
}
if (name === 'sudo' && args[1] === 'fallocate') {
  const idx = args.indexOf('-l');
  const match = idx >= 0 ? String(args[idx + 1] || '').match(/^(\\d+)G$/) : null;
  if (match) {
    const avail = Number(fs.readFileSync(process.env.CI_TEST_MNT_AVAIL, 'utf8').trim());
    fs.writeFileSync(process.env.CI_TEST_MNT_AVAIL, String(Math.max(0, avail - Number(match[1]) * 1024)) + '\\n');
  }
}
if (name === 'sudo' && args[1] === process.env.CI_TEST_SWAP_FAIL) process.exit(73);
`;
  for (const name of ['sudo', 'free', 'df']) writeFileSync(join(bin, name), fixture, { mode: 0o755 });
  const result = spawnSync('bash', ['-e', '-o', 'pipefail', '-c', script], {
    env: {
      ...process.env,
      PATH: `${bin}:${process.env.PATH}`,
      CI_TEST_SWAP_LOG: log,
      CI_TEST_SWAP_FAIL: fail,
      CI_TEST_MNT_AVAIL: stateFile,
      GITHUB_ENV: githubEnv,
    },
    encoding: 'utf8',
  });
  const calls = readFileSync(log, 'utf8').trim().split('\n').filter(Boolean).map(line => JSON.parse(line));
  const envLines = readFileSync(githubEnv, 'utf8').trim().split('\n').filter(Boolean);
  return { result, calls, envLines };
}

function assertLinuxComponentsSwapOrder(workflow) {
  const step = memoryStep(workflow);
  const condition = step.block.match(/^        if:\s*(.+)$/m)?.[1]?.trim();
  const expression = (condition ?? '').replace(/^\$\{\{\s*(.*?)\s*\}\}$/, '$1');
  const parts = expression.split(' && ').map(part => part.trim()).filter(Boolean);
  const runsOnLinux = parts.includes("runner.os == 'Linux'");
  const restrictedToNative = parts.includes("matrix.check == 'native-cli'");
  const allowedParts = parts.every(
    part =>
      part === '!cancelled()'
      || part === 'always()'
      || part === "runner.os == 'Linux'"
      || part === "matrix.check == 'components'",
  );
  assert.ok(
    runsOnLinux && !restrictedToNative && allowedParts,
    `swap setup must run on the Linux components job, got condition: ${condition ?? '<missing>'}`,
  );
  const compileStart = workflow.indexOf('      - name: Test kernel App routing and durable writer');
  assert.ok(compileStart >= 0, 'Linux components job must run kernel App routing and durable writer tests');
  assert.ok(step.start < compileStart, 'swap setup must run before kernel libtest compilation');
  return step;
}

test('App kernel compilation uses the existing Linux memory prerequisite before compiling', t => {
  const step = assertLinuxComponentsSwapOrder(apps);
  const expected = runPreparation(t, memoryStep(core).script);
  const actual = runPreparation(t, step.script);
  assert.equal(expected.result.status, 0, expected.result.stderr);
  assert.equal(actual.result.status, 0, actual.result.stderr);
  assert.deepEqual(actual.calls, expected.calls, 'the two hosted kernel builds prepare the same memory envelope');
  assert.deepEqual(actual.envLines, ['CARGO_TARGET_DIR=/mnt/chariox-target']);
  assert.ok(actual.calls.some(call => call[0] === 'sudo' && call[1] === 'fallocate' && call[3] === '32G'));
});

test('smaller /mnt disks keep 24 GiB swap and skip /mnt CARGO_TARGET_DIR when under reserve', t => {
  const { result, calls, envLines } = runPreparation(t, memoryStep(core).script, { mntAvailMib: 40 * 1024 });
  assert.equal(result.status, 0, result.stderr);
  assert.ok(calls.some(call => call[0] === 'sudo' && call[1] === 'fallocate' && call[3] === '24G'));
  assert.deepEqual(envLines, []);
});

test('restricting swap setup to native-cli leaves Linux components unswapped and is detected', () => {
  const wrong = apps.replace(
    "      - name: Add swap for the kernel test build\n        if: ${{ !cancelled() && runner.os == 'Linux' }}",
    "      - name: Add swap for the kernel test build\n        if: ${{ !cancelled() && runner.os == 'Linux' && matrix.check == 'native-cli' }}",
  );
  assert.notEqual(wrong, apps);
  assert.throws(() => assertLinuxComponentsSwapOrder(wrong));
});

test('an unavailable App kernel memory prerequisite fails instead of proceeding unswapped', t => {
  const { result, calls } = runPreparation(t, memoryStep(apps).script, 'swapon');
  assert.equal(result.status, 73);
  assert.equal(calls.at(-1)?.[1], 'swapon');
  assert.equal(calls.some(call => call[0] === 'free'), false, 'setup stops at the failed prerequisite');
});
