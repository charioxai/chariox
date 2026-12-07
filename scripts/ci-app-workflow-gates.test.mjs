import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

const workflow = readFileSync(new URL('../.github/workflows/apps-components.yml', import.meta.url), 'utf8');
const runKernelTestScript = readFileSync(new URL('./ci/run-kernel-test.sh', import.meta.url), 'utf8');

function jobs(source) {
  const lines = source.split('\n');
  const start = lines.indexOf('      matrix:');
  assert.ok(start >= 0, 'the required jobs have an explicit matrix');
  const axes = [];
  for (const line of lines.slice(start + 1)) {
    if (!line.trim() || line.trimStart().startsWith('#')) continue;
    if (!line.startsWith('        ')) break;
    const axis = line.match(/^ {8}(os|check): \[([^\]]+)\]$/);
    assert.ok(axis, 'the required matrix permits only its two axes, without exclusions or overrides');
    axes.push([axis[1], axis[2].split(',').map(value => value.trim())]);
  }
  assert.equal(axes.length, 2, 'each matrix axis is declared once');
  const matrix = Object.fromEntries(axes);
  const os = matrix.os;
  const checks = matrix.check;
  assert.deepEqual(checks, ['components', 'native-cli'], 'native CLI needs its own mandatory compile job');
  assert.deepEqual(os, ['ubuntu-latest', 'macos-15'], 'both supported platforms must run');
  assert.doesNotMatch(source, /^ {4}if:/m, 'required jobs cannot be skipped');
  assert.doesNotMatch(source, /^ {4,8}continue-on-error:/m, 'required checks cannot ignore failures');
  assert.doesNotMatch(source, /^      max-parallel: 1$/m, 'OS/check matrix legs must run in parallel so macOS is not starved');
  assert.doesNotMatch(source, /^      CARGO_BUILD_JOBS: '?1'?$/m, 'Cargo compilation must not serialize onto 1 core');
  assert.match(source, /^    timeout-minutes: 150$/m);
  assert.match(source, /^        uses: Swatinem\/rust-cache@v2$/m, 'App components workflow must cache cargo artifacts');
  assert.match(source, /^    runs-on: \$\{\{ matrix\.os \}\}$/m, 'each platform uses its declared runner');
  const steps = source
    .split(/(?=^      - (?:name|uses):)/m)
    .filter(block => block.startsWith('      - name:'))
    .map(block => ({
      name: block.match(/^      - name: (.+)$/m)[1],
      condition: block.match(/^        if: (.+)$/m)?.[1],
      run: block.split(/^        run: /m)[1] ?? '',
    }));
  return os.flatMap(platform =>
    checks.map(check => ({
      platform,
      check,
      steps: steps.filter(step => {
        if (!step.condition) return true;
        return step.condition
          .split(' && ')
          .map(condition => {
            if (condition === 'always()') return true;
            if (condition === "runner.os == 'Linux'") return platform === 'ubuntu-latest';
            const selected = condition.match(/^matrix\.check == '(components|native-cli)'$/);
            assert.ok(selected, `unverified App workflow condition: ${condition}`);
            return check === selected[1];
          })
          .every(Boolean);
      }),
    })),
  );
}

function activeCommands(step) {
  return step.run
    .split('\n')
    .map(line => line.trim())
    .filter(line => line && !/^[|>][-+]?$/.test(line) && !line.startsWith('#'));
}

function nativeJobs(source) {
  const expanded = jobs(source);
  const native = expanded.filter(job => job.check === 'native-cli');
  assert.equal(native.length, 2);
  for (const job of expanded) {
    const dispatch = job.steps.find(step => step.name === 'Test native CLI developer dispatch');
    if (job.check === 'components') {
      assert.equal(dispatch, undefined, 'native compilation must not use the remainder of the kernel job deadline');
    } else {
      assert.ok(dispatch, `${job.platform} must actually run native CLI assertions`);
      assert.deepEqual(
        activeCommands(dispatch),
        [
          'cargo test --locked -p chariox-kernel --bin chariox-cli app_developer::tests:: --no-run',
          'scripts/ci/run-kernel-test.sh cargo test --locked -p chariox-kernel --bin chariox-cli app_developer::tests:: -- --test-threads=1',
        ],
        'native dispatch runs without ignored failures',
      );
      assert.equal(job.steps.some(step => step.name === 'Test kernel App routing and durable writer'), false);
    }
  }
}

function protocolJobs(source) {
  for (const job of jobs(source)) {
    const contract = job.steps.find(step => step.name === 'Check shared protocol snapshots and terminal catalog');
    if (job.check === 'native-cli') {
      assert.equal(contract, undefined);
    } else {
      const kernelIndex = job.steps.findIndex(step => step.name === 'Test kernel App routing and durable writer');
      assert.ok(kernelIndex >= 0);
      const kernelCommands = activeCommands(job.steps[kernelIndex]);
      assert.ok(
        kernelCommands.includes('cargo test --locked -p chariox-kernel --lib --no-run'),
        `${job.platform} must compile kernel libtest in the App routing step`,
      );
      assert.ok(
        kernelCommands.some(line => line.includes('scripts/ci/run-kernel-test.sh cargo test --locked -p chariox-kernel --lib "$app_kernel_filter" -- --test-threads=1')),
        `${job.platform} must execute each filtered kernel App routing and durable-writer suite`,
      );
      for (const filter of ['runtime::app_control::', 'runtime::app_files_broker::tests::', 'durable_state::']) {
        assert.ok(
          kernelCommands.some(line => line.includes(filter)),
          `${job.platform} App routing step must include filter ${filter}`,
        );
      }
      assert.ok(
        kernelCommands.includes('app_kernel_failures=1') && kernelCommands.includes('exit "$app_kernel_failures"'),
        `${job.platform} App routing step must propagate filtered test failures`,
      );
      if (job.platform === 'ubuntu-latest') {
        const swapIndex = job.steps.findIndex(step => step.name === 'Add swap for the kernel test build');
        assert.ok(swapIndex >= 0 && swapIndex < kernelIndex, 'Linux components job must add swap before kernel libtest');
      }
      assert.ok(contract, `${job.platform} must run protocol and catalog assertions`);
      assert.deepEqual(
        activeCommands(contract),
        [
          'scripts/ci/run-kernel-test.sh cargo test --locked -p chariox-kernel --lib protocol_shapes -- --test-threads=1',
          'scripts/ci/run-kernel-test.sh cargo test --locked -p chariox-kernel --lib terminal_command_catalog::tests:: -- --test-threads=1',
        ],
        'protocol and catalog checks are active commands without ignored failures',
      );
    }
  }
}

function triggerPaths(source, event) {
  const lines = source.split('\n');
  const eventIndex = lines.indexOf(`  ${event}:`);
  assert.ok(eventIndex >= 0, `workflow must declare on.${event}`);
  const pathsIndex = lines.findIndex((line, index) => index > eventIndex && line === '    paths:');
  assert.ok(pathsIndex > eventIndex, `on.${event} must declare paths`);
  const entries = [];
  for (const line of lines.slice(pathsIndex + 1)) {
    if (!line.startsWith('      - ')) break;
    entries.push(line.slice('      - '.length).replace(/^'|'$/g, ''));
  }
  return entries;
}

function pathMatches(pattern, filePath) {
  if (pattern.endsWith('/**')) {
    const prefix = pattern.slice(0, -3);
    return filePath === prefix || filePath.startsWith(`${prefix}/`);
  }
  const regex = new RegExp(
    `^${pattern.replace(/[.+^${}()|[\]\\]/g, '\\$&').replace(/\*/g, '[^/]*')}$`,
  );
  return regex.test(filePath);
}

test('App components workflow runs on pushes to main as well as pull requests', () => {
  assert.match(workflow, /^  push:\n    branches:\n      - main\n    paths:/m);
  assert.match(workflow, /^  pull_request:\n    paths:/m);
  const pushPaths = triggerPaths(workflow, 'push');
  const prPaths = triggerPaths(workflow, 'pull_request');
  assert.deepEqual(pushPaths, prPaths, 'push and pull_request path filters must stay aligned');
  for (const required of [
    'packages/aegs-sdk/**',
    'packages/app-package/**',
    'packages/app-runtime/**',
    'packages/app-wasm-worker/**',
    'packages/app-wit/**',
    'packages/event-protocol/**',
    'apps/cli/**',
    'apps/kernel/**',
    'apps/relay/**',
    'docker/publication/Dockerfile',
    'fixtures/**',
    'patches/**',
    'rust-toolchain.toml',
    'scripts/ci/delegated.sh',
    'scripts/ci/run-kernel-test.sh',
    'scripts/generate-protocol-versions.mjs',
    'scripts/lib/protocol-hash-pins.mjs',
    'scripts/lib/protocol-versions.mjs',
  ]) {
    assert.ok(pushPaths.includes(required), `push paths must include ${required}`);
    assert.ok(prPaths.includes(required), `pull_request paths must include ${required}`);
  }
  for (const directInput of [
    'apps/cli/src/qrcode-terminal.d.ts',
    'apps/cli/src/release-build.ts',
    'apps/cli/src/trigger-add-command.ts',
    'patches/ureq/Cargo.toml',
    'patches/@opentui__core@0.1.87.patch',
    'rust-toolchain.toml',
    'apps/relay/src/lib.rs',
    'packages/aegs-sdk/src/lib.rs',
    'packages/event-protocol/src/lib.rs',
  ]) {
    assert.ok(
      pushPaths.some(pattern => pathMatches(pattern, directInput)),
      `push paths must match direct build input ${directInput}`,
    );
    assert.ok(
      prPaths.some(pattern => pathMatches(pattern, directInput)),
      `pull_request paths must match direct build input ${directInput}`,
    );
  }
  // Every input read or checked by scripts/generate-protocol-versions.mjs (--check
  // runs inside pnpm build:kernel-client in both App matrix jobs) must trigger the workflow.
  const generatorSource = readFileSync(new URL('./generate-protocol-versions.mjs', import.meta.url), 'utf8');
  const checkedPaths = new Set([
    'scripts/generate-protocol-versions.mjs',
    'scripts/lib/protocol-versions.mjs',
    'scripts/lib/protocol-hash-pins.mjs',
    'fixtures/protocol-versions.json',
    'fixtures/protocol-hash-pins.json',
    'docker/publication/Dockerfile',
    'packages/kernel-client/src/kernel-types.ts',
    'apps/kernel/src/local/api/types.rs',
    'apps/kernel/src/transport/relay_peer.rs',
  ]);
  for (const match of generatorSource.matchAll(/"((?:fixtures|apps\/kernel|packages\/kernel-client|docker)\/[^"]+)"/g)) {
    checkedPaths.add(match[1]);
  }
  for (const checkedPath of checkedPaths) {
    assert.ok(
      pushPaths.some(pattern => pathMatches(pattern, checkedPath)),
      `push paths must match protocol check input ${checkedPath}`,
    );
    assert.ok(
      prPaths.some(pattern => pathMatches(pattern, checkedPath)),
      `pull_request paths must match protocol check input ${checkedPath}`,
    );
  }
});

test('both platforms run native CLI assertions in a separate mandatory job', () => nativeJobs(workflow));
test('both platforms run protocol snapshots and terminal catalog in the components job', () => protocolJobs(workflow));

test('moving native dispatch to the components guard is detected', () => {
  const wrong = workflow.replace(
    "name: Test native CLI developer dispatch\n        if: matrix.check == 'native-cli'",
    "name: Test native CLI developer dispatch\n        if: matrix.check == 'components'",
  );
  assert.notEqual(wrong, workflow);
  assert.throws(() => nativeJobs(wrong));
});

test('moving protocol and catalog checks to the native guard is detected', () => {
  const wrong = workflow.replace(
    "name: Check shared protocol snapshots and terminal catalog\n        if: matrix.check == 'components'",
    "name: Check shared protocol snapshots and terminal catalog\n        if: matrix.check == 'native-cli'",
  );
  assert.notEqual(wrong, workflow);
  assert.throws(() => protocolJobs(wrong));
});

test('restricting swap setup to native-cli is detected in the matrix plan', () => {
  const wrong = workflow.replace(
    "      - name: Add swap for the kernel test build\n        if: runner.os == 'Linux'",
    "      - name: Add swap for the kernel test build\n        if: runner.os == 'Linux' && matrix.check == 'native-cli'",
  );
  assert.notEqual(wrong, workflow);
  assert.throws(() => protocolJobs(wrong));
});

function runRoutingStepWithStubCargo(t, source, failFilter, runnerOs = 'macOS') {
  const step = jobs(source)
    .find(job => job.platform === 'ubuntu-latest' && job.check === 'components')
    ?.steps.find(candidate => candidate.name === 'Test kernel App routing and durable writer');
  assert.ok(step, 'Linux components job must contain Test kernel App routing and durable writer');
  const script = step.run
    .split('\n')
    .slice(1)
    .map(line => (line.startsWith('          ') ? line.slice(10) : line))
    .join('\n');
  const dir = mkdtempSync(join(tmpdir(), 'app-routing-step-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const bin = join(dir, 'bin');
  const delegatedDir = join(dir, 'scripts', 'ci');
  const log = join(dir, 'cargo-calls.jsonl');
  const delegatedLog = join(dir, 'delegated-calls.jsonl');
  mkdirSync(bin);
  mkdirSync(delegatedDir, { recursive: true });
  const cargoStub = `#!/usr/bin/env node
const fs = require('node:fs');
const args = process.argv.slice(2);
fs.appendFileSync(process.env.CI_TEST_CARGO_LOG, JSON.stringify(args) + '\\n');
if (process.env.CI_TEST_CARGO_FAIL_FILTER && args.includes(process.env.CI_TEST_CARGO_FAIL_FILTER)) {
  process.exit(101);
}
`;
  const delegatedStub = `#!/usr/bin/env node
const fs = require('node:fs');
const { spawnSync } = require('node:child_process');
const args = process.argv.slice(2);
fs.appendFileSync(process.env.CI_TEST_DELEGATED_LOG, JSON.stringify(args) + '\\n');
const res = spawnSync(args[0], args.slice(1), { stdio: 'inherit' });
process.exit(res.status ?? 1);
`;
  writeFileSync(join(bin, 'cargo'), cargoStub, { mode: 0o755 });
  writeFileSync(join(delegatedDir, 'delegated.sh'), delegatedStub, { mode: 0o755 });
  writeFileSync(join(delegatedDir, 'run-kernel-test.sh'), runKernelTestScript, { mode: 0o755 });
  const result = spawnSync('bash', ['-e', '-o', 'pipefail', '-c', script], {
    cwd: dir,
    env: {
      ...process.env,
      PATH: `${bin}:${process.env.PATH}`,
      RUNNER_OS: runnerOs,
      CI_TEST_CARGO_LOG: log,
      CI_TEST_DELEGATED_LOG: delegatedLog,
      CI_TEST_CARGO_FAIL_FILTER: failFilter,
    },
    encoding: 'utf8',
  });
  const calls = readFileSync(log, 'utf8').trim().split('\n').map(line => JSON.parse(line));
  let delegatedCalls = [];
  try {
    delegatedCalls = readFileSync(delegatedLog, 'utf8').trim().split('\n').filter(Boolean).map(line => JSON.parse(line));
  } catch {}
  return { result, calls, delegatedCalls };
}

test('Linux App routing step runs every filtered kernel test through scripts/ci/delegated.sh after compiling directly', t => {
  const { result, calls, delegatedCalls } = runRoutingStepWithStubCargo(t, workflow, '', 'Linux');
  assert.equal(result.status, 0, result.stderr);
  assert.ok(calls[0].includes('--no-run'), 'first cargo call compiles libtest directly');
  assert.equal(delegatedCalls.length, calls.length - 1, 'every filtered kernel test runs through scripts/ci/delegated.sh on Linux');
  assert.ok(delegatedCalls.every(args => args[0] === 'cargo' && args[1] === 'test'));
});

test('macOS App routing step runs every filtered kernel test directly without delegated.sh', t => {
  const { result, calls, delegatedCalls } = runRoutingStepWithStubCargo(t, workflow, '', 'macOS');
  assert.equal(result.status, 0, result.stderr);
  assert.ok(calls[0].includes('--no-run'), 'first cargo call compiles libtest directly');
  assert.ok(calls.length > 1, 'filtered kernel tests must execute on macOS');
  assert.equal(delegatedCalls.length, 0, 'macOS must not invoke Linux delegated.sh');
});

test('a failing filtered kernel test exits nonzero after running remaining filters', t => {
  const { result, calls } = runRoutingStepWithStubCargo(t, workflow, 'runtime::app_control::');
  assert.notEqual(result.status, 0, 'a failing App routing filter must fail the workflow step');
  assert.ok(calls[0].includes('--no-run'), 'first cargo call compiles libtest once');
  const filtersRun = calls.slice(1).map(args => args[args.indexOf('--lib') + 1]);
  const failedIndex = filtersRun.indexOf('runtime::app_control::');
  assert.ok(failedIndex >= 0, 'stub must observe the failing filter');
  assert.ok(
    failedIndex < filtersRun.length - 1,
    'remaining kernel App filters must still execute after an earlier filter fails',
  );
  assert.ok(filtersRun.includes('durable_state::'), 'later durable_state filter must still run');
});

test('masking filtered kernel test failures with || true is detected', t => {
  const target = 'if ! scripts/ci/run-kernel-test.sh cargo test --locked -p chariox-kernel --lib "$app_kernel_filter" -- --test-threads=1; then';
  const wrong = workflow.replace(
    target,
    'if ! (scripts/ci/run-kernel-test.sh cargo test --locked -p chariox-kernel --lib "$app_kernel_filter" -- --test-threads=1 || true); then',
  );
  assert.notEqual(wrong, workflow);
  const { result } = runRoutingStepWithStubCargo(t, wrong, 'runtime::app_control::');
  assert.equal(result.status, 0, 'the mutated workflow silently masks failure');
  const { result: realResult } = runRoutingStepWithStubCargo(t, workflow, 'runtime::app_control::');
  assert.notEqual(realResult.status, 0, 'the real workflow fails nonzero on the same failing filter');
});

test('emptying the App routing and durable-writer step is detected', () => {
  const stepStart = workflow.indexOf('      - name: Test kernel App routing and durable writer\n');
  const nextStep = workflow.indexOf('\n      - name: Test native CLI developer dispatch\n', stepStart);
  assert.ok(stepStart >= 0 && nextStep > stepStart);
  const replacement = [
    '      - name: Test kernel App routing and durable writer',
    "        if: matrix.check == 'components'",
    '        run: echo skipped',
  ].join('\n');
  const wrong = `${workflow.slice(0, stepStart)}${replacement}${workflow.slice(nextStep)}`;
  assert.notEqual(wrong, workflow);
  assert.throws(() => protocolJobs(wrong));
});

test('excluding the macOS native job is detected', () => {
  const wrong = workflow.replace(
    '        check: [components, native-cli]',
    '        check: [components, native-cli]\n        exclude:\n          - os: macos-15\n            check: native-cli',
  );
  assert.notEqual(wrong, workflow);
  assert.throws(() => nativeJobs(wrong));
});

for (const [label, command, validate] of [
  ['native dispatch', 'scripts/ci/run-kernel-test.sh cargo test --locked -p chariox-kernel --bin chariox-cli app_developer::tests::', nativeJobs],
  ['protocol snapshots', 'scripts/ci/run-kernel-test.sh cargo test --locked -p chariox-kernel --lib protocol_shapes', protocolJobs],
  ['terminal catalog', 'scripts/ci/run-kernel-test.sh cargo test --locked -p chariox-kernel --lib terminal_command_catalog::tests::', protocolJobs],
]) {
  test(`commenting out ${label} is detected`, () => {
    const wrong = workflow.replace(command, `# ${command}`);
    assert.notEqual(wrong, workflow);
    assert.throws(() => validate(wrong));
  });
}
