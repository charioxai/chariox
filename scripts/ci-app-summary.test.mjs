import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { extractFailures, formatSummary } from './ci-app-summary.mjs';

const runner = fileURLToPath(new URL('./ci-app-summary.mjs', import.meta.url));

test('extractFailures parses cargo libtest failures and compile errors', () => {
  const libtest = [
    'running 2 tests',
    'test runtime::app_control::tests::passes ... ok',
    '\x1B[31mtest runtime::app_control::tests::rejects_bad ... FAILED\x1B[0m',
    '',
    'failures:',
    '',
    '---- runtime::app_control::tests::rejects_bad stdout ----',
    'assertion failed',
    '',
    'failures:',
    '    runtime::app_control::tests::rejects_bad',
    '    runtime::app_control::tests::also_failed',
    '',
    'test result: FAILED. 1 passed; 2 failed',
  ].join('\n');
  assert.deepEqual(extractFailures('cargo', libtest), [
    'runtime::app_control::tests::rejects_bad',
    'runtime::app_control::tests::also_failed',
  ]);

  const compileErr = 'error[E0425]: cannot find value `missing` in this scope\n  --> src/lib.rs:10:5\n';
  assert.deepEqual(extractFailures('cargo', compileErr), [
    'error[E0425]: cannot find value `missing` in this scope',
  ]);
});

test('extractFailures parses node --test spec and TAP failures without header noise', () => {
  const spec = [
    '✔ passing test (1.2ms)',
    '✖ fails on invalid manifest (3.4ms)',
    '  ✖ nested subtest fails (0.5ms)',
    '✖ failing tests:',
    'test at apps/cli/dist/app-developer.test.js:12:1',
    '✖ fails on invalid manifest (3.4ms)',
  ].join('\n');
  assert.deepEqual(extractFailures('node-test', spec), [
    'fails on invalid manifest',
    'nested subtest fails',
  ]);

  const tap = 'ok 1 - passes\nnot ok 2 - tap failure case\n';
  assert.deepEqual(extractFailures('node-test', tap), ['tap failure case']);
});

test('extractFailures parses tsc diagnostics and formatSummary caps long lists', () => {
  const errors = Array.from(
    { length: 30 },
    (_, i) => `apps/cli/src/file${i}.ts(${i + 1},3): error TS2322: Type 'string' is not assignable to type 'number'.`,
  );
  const parsed = extractFailures('tsc', `${errors.join('\n')}\nFound 30 errors.\n`);
  assert.equal(parsed.length, 30);
  const md = formatSummary({ step: 'Typecheck CLI', kind: 'tsc', filter: '', exitCode: 2, items: parsed });
  assert.match(md, /^### Failed: Typecheck CLI — exit 2/m);
  assert.match(md, /\.\.\. and 5 more/);
});

test('CLI wrapper propagates exit code and writes summary only on failure', t => {
  const dir = mkdtempSync(join(tmpdir(), 'ci-app-summary-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const summary = join(dir, 'summary.md');

  const ok = spawnSync(
    process.execPath,
    [runner, '--step', 'Node SDK', '--kind', 'node-test', '--', process.execPath, '-e', 'console.log("✔ ok (1ms)")'],
    { env: { ...process.env, GITHUB_STEP_SUMMARY: summary }, encoding: 'utf8' },
  );
  assert.equal(ok.status, 0);
  assert.equal(existsSync(summary), false, 'passing run must not pollute step summary');

  const fail = spawnSync(
    process.execPath,
    [
      runner,
      '--step',
      'Node SDK',
      '--kind',
      'node-test',
      '--',
      process.execPath,
      '-e',
      'console.log("✖ rejects bad token (2.1ms)"); process.exit(7)',
    ],
    { env: { ...process.env, GITHUB_STEP_SUMMARY: summary }, encoding: 'utf8' },
  );
  assert.equal(fail.status, 7);
  const content = readFileSync(summary, 'utf8');
  assert.match(content, /### Failed: Node SDK — exit 7/);
  assert.match(content, /`rejects bad token`/);
});

test('a failing run whose output the reader drains slowly is logged in full before the wrapper exits', async t => {
  const bytes = 4_000_000;
  const wrapper = spawn(
    process.execPath,
    [runner, '--step', 'Big output', '--kind', 'command', '--', process.execPath, '-e', `process.stdout.write('x'.repeat(${bytes})); process.stderr.write('tail marker\\n'); process.exitCode = 3`],
    { stdio: ['ignore', 'pipe', 'pipe'] },
  );
  t.after(() => wrapper.kill());
  wrapper.stdout.pause();
  wrapper.stderr.pause();
  let stdout = 0;
  let stderr = '';
  wrapper.stdout.on('data', chunk => { stdout += chunk.length; });
  wrapper.stderr.on('data', chunk => { stderr += chunk; });
  const exited = new Promise(resolve => wrapper.on('close', code => resolve(code)));
  await new Promise(resolve => setTimeout(resolve, 700));
  wrapper.stdout.resume();
  wrapper.stderr.resume();
  assert.equal(await exited, 3);
  assert.equal(stdout, bytes, 'every byte the command printed reaches the CI log');
  assert.match(stderr, /tail marker/);
});

test('stdout and stderr output that arrive interleaved do not split a failing test line', t => {
  const dir = mkdtempSync(join(tmpdir(), 'ci-app-summary-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const summary = join(dir, 'summary.md');
  const script = [
    "const wait = ms => new Promise(resolve => setTimeout(resolve, ms));",
    "(async () => {",
    "  process.stdout.write('test runtime::app_control::tests::rejects_bad ... ');",
    "  await wait(150);",
    "  process.stderr.write('warning: noise from a child process\\n');",
    "  await wait(150);",
    "  process.stdout.write('FAILED\\n');",
    "  process.exitCode = 101;",
    "})();",
  ].join('\n');
  const result = spawnSync(process.execPath, [runner, '--step', 'Kernel', '--kind', 'cargo', '--', process.execPath, '-e', script], {
    env: { ...process.env, GITHUB_STEP_SUMMARY: summary },
    encoding: 'utf8',
  });
  assert.equal(result.status, 101);
  assert.match(readFileSync(summary, 'utf8'), /`runtime::app_control::tests::rejects_bad`/);
});

test('extractFailures names the failing leaf of an indented TAP subtest', () => {
  const tap = [
    'TAP version 13',
    '# Subtest: suite',
    '    # Subtest: leaf fails',
    '    not ok 1 - leaf fails',
    '      ---',
    '      duration_ms: 1',
    '      ...',
    '    1..1',
    'not ok 1 - suite',
  ].join('\n');
  assert.deepEqual(extractFailures('node-test', tap), ['leaf fails', 'suite']);
});

test('filtered cargo test runs fail loudly when 0 tests match the filter', t => {
  const dir = mkdtempSync(join(tmpdir(), 'ci-app-summary-zero-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const summary = join(dir, 'summary.md');

  const zero = spawnSync(
    process.execPath,
    [
      runner,
      '--step',
      'Kernel App tests',
      '--kind',
      'cargo',
      '--filter',
      'provider::codex_client::mcp_reload::tests::',
      '--',
      process.execPath,
      '-e',
      'console.log("running 0 tests\\n\\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 500 filtered out")',
    ],
    { env: { ...process.env, GITHUB_STEP_SUMMARY: summary }, encoding: 'utf8' },
  );
  assert.equal(zero.status, 1, '0-matched filtered cargo test must fail');
  assert.match(zero.stderr, /matched 0 tests/);
  assert.match(readFileSync(summary, 'utf8'), /matched 0 tests/);

  const nonzero = spawnSync(
    process.execPath,
    [
      runner,
      '--step',
      'Kernel App tests',
      '--kind',
      'cargo',
      '--filter',
      'provider::codex_client::mcp_reload::tests::',
      '--',
      process.execPath,
      '-e',
      'console.log("running 3 tests\\n\\ntest result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 500 filtered out")',
    ],
    { encoding: 'utf8' },
  );
  assert.equal(nonzero.status, 0, 'non-zero matched filtered cargo test must pass');
});

test('formatSummary supports custom maxItems cap', () => {
  const items = Array.from({ length: 10 }, (_, i) => `failing case ${i + 1}`);
  const md = formatSummary({ step: 'Unit tests', kind: 'node-test', filter: '', exitCode: 1, items, maxItems: 5 });
  assert.match(md, /^### Failed: Unit tests — exit 1/m);
  assert.match(md, /\.\.\. and 5 more/);
});
