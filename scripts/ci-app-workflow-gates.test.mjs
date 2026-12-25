// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const repoRoot = fileURLToPath(new URL('../', import.meta.url));
const workflow = readFileSync(new URL('../.github/workflows/apps-components.yml', import.meta.url), 'utf8');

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
  assert.match(source, /^    timeout-minutes: 90$/m);
  assert.match(source, /^      CARGO_BUILD_JOBS: '1'$/m, 'App components workflow keeps single-job cargo builds on hosted runners');
  assert.doesNotMatch(source, /^      CARGO_PROFILE_(?:DEV|TEST)_CODEGEN_UNITS:/m, 'Linux keeps main default codegen-units so warm rust-cache entries stay valid');
  assert.match(source, /^        uses: Swatinem\/rust-cache@v2$/m, 'App components workflow must cache cargo artifacts');
  assert.match(source, /^          cache-on-failure: true$/m, 'Cargo dependency cache must survive test failures');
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
        const expression = step.condition.replace(/^\$\{\{\s*(.*?)\s*\}\}$/, '$1');
        return expression
          .split(' && ')
          .map(condition => {
            if (condition === 'always()' || condition === '!cancelled()') return true;
            if (condition === "steps.swap.outcome != 'failure'") return true;
            if (condition === "steps.build_client.outcome == 'success'") return true;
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

// The shell commands a step runs: `\` continuations joined, and a folded (`>`) scalar read as one command.
function logicalCommands(step) {
  const lines = activeCommands(step);
  if (step.run.trimStart().startsWith('>')) return [lines.join(' ')];
  const commands = [];
  let pending = [];
  for (const line of lines) {
    if (line.endsWith('\\')) {
      pending.push(line.slice(0, -1).trim());
      continue;
    }
    commands.push([...pending, line].join(' '));
    pending = [];
  }
  assert.deepEqual(pending, [], 'a step cannot end inside a line continuation');
  return commands;
}

// main's Linux delegation helper, repeated in each kernel test step (`delegated.sh` runs the command in a delegated cgroup).
const RUN_KERNEL_TEST = [
  'run_kernel_test() {',
  'if [ "${RUNNER_OS:-}" = "Linux" ]; then',
  'scripts/ci/delegated.sh "$@"',
  'else',
  '"$@"',
  'fi',
  '}',
];

function assertNoMasking(commands, where) {
  for (const command of commands) {
    assert.doesNotMatch(command, /\|\||set \+e|;\s*true\b/, `${where} must not mask a failure: ${command}`);
  }
}

function nativeJobs(source) {
  const expanded = jobs(source);
  const native = expanded.filter(job => job.check === 'native-cli');
  assert.equal(native.length, 2);
  for (const job of expanded) {
    const dispatch = job.steps.find(step => step.name === 'Test native CLI developer dispatch');
    const nonTestCheck = job.steps.find(step => step.name === 'Check non-test kernel binaries');
    if (job.check === 'components') {
      assert.equal(dispatch, undefined, 'native compilation must not use the remainder of the kernel job deadline');
      assert.equal(nonTestCheck, undefined, 'non-test kernel binary check belongs in the native-cli job');
    } else {
      assert.ok(nonTestCheck, `${job.platform} must check non-test kernel binaries without cfg(test)`);
      const nonTestCommands = logicalCommands(nonTestCheck);
      assertNoMasking(nonTestCommands, `${job.platform} non-test kernel binary check`);
      assert.deepEqual(
        nonTestCommands,
        [
          'node scripts/ci-app-summary.mjs --step "Check non-test kernel binaries" --kind cargo -- cargo check --locked -p chariox-kernel --bin chariox-kernel --bin chariox-cli',
        ],
        'non-test kernel binary check runs without cfg(test) and without ignored failures',
      );
      assert.ok(dispatch, `${job.platform} must actually run native CLI assertions`);
      assert.deepEqual(
        logicalCommands(dispatch),
        [
          'node scripts/ci-app-summary.mjs --step "Test native CLI developer dispatch (compile)" --kind cargo -- cargo test --locked -p chariox-kernel --bin chariox-cli app_developer::tests:: --no-run',
          ...RUN_KERNEL_TEST,
          'run_kernel_test node scripts/ci-app-summary.mjs --step "Test native CLI developer dispatch" --kind cargo -- cargo test --locked -p chariox-kernel --bin chariox-cli app_developer::tests:: -- --test-threads=1',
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
    const kernelIndex = job.steps.findIndex(step => step.name === 'Test kernel App routing and durable writer');
    if (job.check === 'native-cli') {
      assert.equal(contract, undefined);
      assert.equal(kernelIndex, -1);
    } else if (job.platform === 'macos-15') {
      // Monolithic chariox-kernel --lib --test (27-28 GiB RSS) does not fit on 7 GiB macos-15;
      // macOS App crates, SDKs, Fetch broker, CLI, and Chromium sandbox checks stay mandatory.
      assert.equal(kernelIndex, -1, 'macos-15 components must not compile monolithic chariox-kernel --lib --test');
      assert.equal(contract, undefined, 'macos-15 components must not compile monolithic chariox-kernel --lib --test for protocol checks');
      for (const requiredMacStep of [
        'Stage trusted Node.js binary on PATH',
        'Test package, persistence, Node worker containment and Rust/Node wire contract',
        'Test actual native SDK fixture through the worker peer',
        'Test Node SDK and v2 JS SDK',
        'Test pinned Fetch clients through the broker adapter',
        'Typecheck and test App developer and terminal installation commands',
        'Test Chromium launch and sandbox probing',
      ]) {
        assert.ok(
          job.steps.some(step => step.name === requiredMacStep),
          `macos-15 components job must still run ${requiredMacStep}`,
        );
      }
    } else {
      assert.ok(kernelIndex >= 0);
      const kernelCommands = logicalCommands(job.steps[kernelIndex]);
      assertNoMasking(kernelCommands, `${job.platform} App routing step`);
      assert.ok(
        kernelCommands.includes(
          'node scripts/ci-app-summary.mjs --step "Test kernel App routing and durable writer (compile)" --kind cargo -- cargo test --locked -p chariox-kernel-base -p chariox-kernel-state --lib --no-run',
        ),
        `${job.platform} must compile kernel-base and kernel-state libtests in the App routing step`,
      );
      assert.ok(
        kernelCommands.includes('scripts/ci/delegated.sh "$@"'),
        `${job.platform} App routing step must delegate Linux kernel tests through scripts/ci/delegated.sh`,
      );
      for (const expectedLoopCmd of [
        'if ! run_kernel_test node scripts/ci-app-summary.mjs --step "Test kernel-base App routing and durable writer" --kind cargo --filter "$app_kernel_filter" -- cargo test --locked -p chariox-kernel-base --lib "$app_kernel_filter" -- --test-threads=1; then',
        'if ! run_kernel_test node scripts/ci-app-summary.mjs --step "Test kernel-state App routing and durable writer" --kind cargo --filter "$app_kernel_filter" -- cargo test --locked -p chariox-kernel-state --lib "$app_kernel_filter" -- --test-threads=1; then',
        'if ! run_kernel_test node scripts/ci-app-summary.mjs --step "Test kernel App routing and durable writer (state group)" --kind cargo --filter "$app_kernel_filter" -- cargo test --locked -p chariox-kernel --lib --no-default-features --features test-group-state "$app_kernel_filter" -- --test-threads=1; then',
        'if ! run_kernel_test node scripts/ci-app-summary.mjs --step "Test kernel App routing and durable writer (runtime group)" --kind cargo --filter "$app_kernel_filter" -- cargo test --locked -p chariox-kernel --lib --no-default-features --features test-group-runtime "$app_kernel_filter" -- --test-threads=1; then',
        'if ! run_kernel_test node scripts/ci-app-summary.mjs --step "Test kernel App routing and durable writer (surface group)" --kind cargo --filter "$app_kernel_filter" -- cargo test --locked -p chariox-kernel --lib --no-default-features --features test-group-surface "$app_kernel_filter" -- --test-threads=1; then',
      ]) {
        assert.ok(
          kernelCommands.includes(expectedLoopCmd),
          `${job.platform} must execute each filtered kernel App routing and durable-writer suite: ${expectedLoopCmd}`,
        );
      }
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
      const swapIndex = job.steps.findIndex(step => step.name === 'Add swap for the kernel test build');
      assert.ok(swapIndex >= 0 && swapIndex < kernelIndex, 'Linux components job must add swap before kernel libtest');
      assert.ok(contract, `${job.platform} must run protocol and catalog assertions`);
      const summaryRun = (pkg, filter, command) =>
        `if ! run_kernel_test node scripts/ci-app-summary.mjs --step "Check shared protocol snapshots and terminal catalog" --kind cargo --filter "${filter}" -- cargo test --locked -p ${pkg} --lib ${command} -- --test-threads=1; then`;
      assert.deepEqual(
        logicalCommands(contract),
        [
          ...RUN_KERNEL_TEST,
          'app_protocol_failures=0',
          summaryRun('chariox-kernel', 'protocol_shapes', '--no-default-features --features test-group-surface protocol_shapes'),
          'app_protocol_failures=1',
          'fi',
          summaryRun('chariox-kernel-state', 'terminal_command_catalog::tests::', 'terminal_command_catalog::tests::'),
          'app_protocol_failures=1',
          'fi',
          'exit "$app_protocol_failures"',
        ],
        `${job.platform} protocol and catalog checks delegate Linux execution through scripts/ci/delegated.sh and are active commands that each record their failure and fail the step`,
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
    '.cargo/**',
    'rust-toolchain.toml',
    'scripts/ci/delegated.sh',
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
    'scripts/ci-app-summary.mjs',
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
    'apps/kernel/base/src/local/api/types.rs',
    'apps/kernel/base/src/transport/relay_peer.rs',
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
test('Linux components runs kernel App routing, protocol snapshots and terminal catalog while macOS components runs macOS App crates, SDKs and CLI', () => protocolJobs(workflow));

test('moving native dispatch to the components guard is detected', () => {
  const wrong = workflow.replace(
    "name: Test native CLI developer dispatch\n        if: ${{ !cancelled() && matrix.check == 'native-cli' && steps.swap.outcome != 'failure' }}",
    "name: Test native CLI developer dispatch\n        if: ${{ !cancelled() && matrix.check == 'components' && steps.swap.outcome != 'failure' }}",
  );
  assert.notEqual(wrong, workflow);
  assert.throws(() => nativeJobs(wrong));
});

test('moving non-test kernel binary check to the components guard is detected', () => {
  const wrong = workflow.replace(
    "name: Check non-test kernel binaries\n        if: ${{ !cancelled() && matrix.check == 'native-cli' && steps.swap.outcome != 'failure' }}",
    "name: Check non-test kernel binaries\n        if: ${{ !cancelled() && matrix.check == 'components' && steps.swap.outcome != 'failure' }}",
  );
  assert.notEqual(wrong, workflow);
  assert.throws(() => nativeJobs(wrong));
});

test('moving protocol and catalog checks to the native guard is detected', () => {
  const wrong = workflow.replace(
    "name: Check shared protocol snapshots and terminal catalog\n        if: ${{ !cancelled() && runner.os == 'Linux' && matrix.check == 'components' && steps.swap.outcome != 'failure' }}",
    "name: Check shared protocol snapshots and terminal catalog\n        if: ${{ !cancelled() && runner.os == 'Linux' && matrix.check == 'native-cli' && steps.swap.outcome != 'failure' }}",
  );
  assert.notEqual(wrong, workflow);
  assert.throws(() => protocolJobs(wrong));
});

test('restricting swap setup to native-cli is detected in the matrix plan', () => {
  const wrong = workflow.replace(
    "      - name: Add swap for the kernel test build\n        if: ${{ !cancelled() && runner.os == 'Linux' }}",
    "      - name: Add swap for the kernel test build\n        if: ${{ !cancelled() && runner.os == 'Linux' && matrix.check == 'native-cli' }}",
  );
  assert.notEqual(wrong, workflow);
  assert.throws(() => protocolJobs(wrong));
});

function runRoutingStepWithStubCargo(t, source, failFilter, { stepName = 'Test kernel App routing and durable writer', failingTest = '', runnerOs = 'macOS' } = {}) {
  const step = jobs(source)
    .find(job => job.platform === 'ubuntu-latest' && job.check === 'components')
    ?.steps.find(candidate => candidate.name === stepName);
  assert.ok(step, `Linux components job must contain ${stepName}`);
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
  const summary = join(dir, 'step-summary.md');
  mkdirSync(bin);
  mkdirSync(delegatedDir, { recursive: true });
  const cargoStub = `#!/usr/bin/env node
const fs = require('node:fs');
const args = process.argv.slice(2);
fs.appendFileSync(process.env.CI_TEST_CARGO_LOG, JSON.stringify(args) + '\\n');
if (process.env.CI_TEST_CARGO_FAIL_FILTER && args.includes(process.env.CI_TEST_CARGO_FAIL_FILTER)) {
  const testName = process.env.CI_TEST_CARGO_FAIL_NAME || (process.env.CI_TEST_CARGO_FAIL_FILTER + 'sample_failure');
  process.stdout.write('running 1 test\\n');
  process.stdout.write('test ' + testName + ' ... FAILED\\n\\n');
  process.stdout.write('failures:\\n    ' + testName + '\\n\\n');
  process.stdout.write('test result: FAILED. 0 passed; 1 failed; 0 ignored\\n');
  process.exit(101);
}
if (!args.includes('--no-run')) {
  process.stdout.write('running 1 test\\n');
  process.stdout.write('test stub_ok ... ok\\n\\n');
  process.stdout.write('test result: ok. 1 passed; 0 failed; 0 ignored\\n');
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
  writeFileSync(join(dir, 'scripts', 'ci-app-summary.mjs'), readFileSync(join(repoRoot, 'scripts', 'ci-app-summary.mjs')));
  const result = spawnSync('bash', ['-e', '-o', 'pipefail', '-c', script], {
    cwd: dir,
    env: {
      ...process.env,
      PATH: `${bin}:${process.env.PATH}`,
      RUNNER_OS: runnerOs,
      GITHUB_STEP_SUMMARY: summary,
      CI_TEST_CARGO_LOG: log,
      CI_TEST_DELEGATED_LOG: delegatedLog,
      CI_TEST_CARGO_FAIL_FILTER: failFilter,
      CI_TEST_CARGO_FAIL_NAME: failingTest,
    },
    encoding: 'utf8',
  });
  const calls = readFileSync(log, 'utf8').trim().split('\n').map(line => JSON.parse(line));
  let delegatedCalls = [];
  try {
    delegatedCalls = readFileSync(delegatedLog, 'utf8').trim().split('\n').filter(Boolean).map(line => JSON.parse(line));
  } catch {}
  const summaryText = existsSync(summary) ? readFileSync(summary, 'utf8') : '';
  return { result, calls, delegatedCalls, summaryText };
}

test('Linux App routing step runs every filtered kernel test through scripts/ci/delegated.sh after compiling directly', t => {
  const { result, calls, delegatedCalls } = runRoutingStepWithStubCargo(t, workflow, '', { runnerOs: 'Linux' });
  assert.equal(result.status, 0, result.stderr);
  assert.ok(calls[0].includes('--no-run'), 'first cargo call compiles libtest directly');
  assert.equal(delegatedCalls.length, calls.length - 1, 'every filtered kernel test runs through scripts/ci/delegated.sh on Linux');
  assert.ok(
    delegatedCalls.every(args => {
      const command = args.indexOf('--');
      return args[0] === 'node' && args[1] === 'scripts/ci-app-summary.mjs' && args[command + 1] === 'cargo' && args[command + 2] === 'test';
    }),
    'each delegated kernel test runs cargo test through the job summary wrapper',
  );
});

function runDeveloperStepWithStubTsc(t, source, { tscFails = true, failingCliTest = false } = {}) {
  const step = jobs(source)
    .find(job => job.platform === 'ubuntu-latest' && job.check === 'components')
    ?.steps.find(candidate => candidate.name === 'Typecheck and test App developer and terminal installation commands');
  assert.ok(step, 'Linux components job must contain developer command typecheck and test step');
  const script = step.run
    .split('\n')
    .slice(1)
    .map(line => (line.startsWith('          ') ? line.slice(10) : line))
    .join('\n');
  const dir = mkdtempSync(join(tmpdir(), 'app-dev-step-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const runnerTemp = join(dir, 'runner-temp');
  const workDir = join(dir, 'work');
  const bin = join(dir, 'bin');
  const summary = join(dir, 'step-summary.md');
  mkdirSync(runnerTemp);
  mkdirSync(join(workDir, 'apps/cli/dist'), { recursive: true });
  writeFileSync(join(workDir, 'apps/cli/package.json'), '{"type":"module"}\n');
  mkdirSync(bin);
  symlinkSync(join(repoRoot, 'scripts'), join(workDir, 'scripts'));
  const testFiles = [
    'app-developer.test.js',
    'app-command.test.js',
    'app-install-file.test.js',
    'app-command-handler.test.js',
    'commands.test.js',
    'cli-exit-controller.test.js',
    'prompt-input-history-controller.test.js',
  ];
  const pnpmStub = `#!/usr/bin/env node
const fs = require('node:fs');
const path = require('node:path');
const dist = path.join(process.cwd(), 'apps/cli/dist');
const files = ${JSON.stringify(testFiles)};
for (const file of files) {
  const shouldFail = process.env.CI_TEST_CLI_FAIL === '1' && file === 'app-developer.test.js';
  const body = shouldFail
    ? "import test from 'node:test'; import assert from 'node:assert/strict'; test('developer manifest rejects stale schema', () => assert.equal(1, 2));\\n"
    : "import test from 'node:test'; test('" + file + " ok', () => {});\\n";
  fs.writeFileSync(path.join(dist, file), body);
}
fs.writeFileSync(path.join(process.env.RUNNER_TEMP, 'tsc-ran'), '1');
if (process.env.CI_TEST_TSC_FAIL === '1') {
  process.stdout.write("apps/cli/src/app-developer.ts(42,7): error TS2345: Argument of type 'string' is not assignable to parameter of type 'number'.\\n");
  process.exit(2);
}
`;
  writeFileSync(join(bin, 'pnpm'), pnpmStub, { mode: 0o755 });
  const env = {
    ...process.env,
    PATH: `${bin}:${process.env.PATH}`,
    RUNNER_TEMP: runnerTemp,
    GITHUB_STEP_SUMMARY: summary,
    CI_TEST_TSC_FAIL: tscFails ? '1' : '0',
    CI_TEST_CLI_FAIL: failingCliTest ? '1' : '0',
  };
  delete env.NODE_TEST_CONTEXT;
  const result = spawnSync('bash', ['-e', '-o', 'pipefail', '-c', script], {
    cwd: workDir,
    env,
    encoding: 'utf8',
  });
  const summaryText = existsSync(summary) ? readFileSync(summary, 'utf8') : '';
  return { result, summaryText };
}

test('a failing filtered kernel test exits nonzero after running remaining filters and records the failing test in job summary', t => {
  const { result, calls, summaryText } = runRoutingStepWithStubCargo(t, workflow, 'runtime::app_control::', {
    failingTest: 'runtime::app_control::tests::rejects_invalid_manifest',
  });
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
  assert.match(summaryText, /runtime::app_control::tests::rejects_invalid_manifest/);
  assert.match(summaryText, /runtime::app_control::/);
});

test('a tsc typecheck failure does not abort CLI unit tests and records both tsc diagnostics and failing tests in job summary', t => {
  const bothFail = runDeveloperStepWithStubTsc(t, workflow, { tscFails: true, failingCliTest: true });
  assert.notEqual(bothFail.result.status, 0, 'tsc failure must fail the step');
  assert.match(bothFail.result.stdout + bothFail.result.stderr, /prompt-input-history-controller\.test\.js ok/, 'node --test must still run after tsc fails');
  assert.match(bothFail.summaryText, /apps\/cli\/src\/app-developer\.ts\(42,7\): error TS2345/);
  assert.match(bothFail.summaryText, /developer manifest rejects stale schema/);

  const tscOnlyFails = runDeveloperStepWithStubTsc(t, workflow, { tscFails: true, failingCliTest: false });
  assert.notEqual(tscOnlyFails.result.status, 0, 'tsc failure must still fail the step even when node --test passes');
  assert.match(tscOnlyFails.result.stdout + tscOnlyFails.result.stderr, /app-developer\.test\.js ok/);
  assert.match(tscOnlyFails.summaryText, /apps\/cli\/src\/app-developer\.ts\(42,7\): error TS2345/);
});

test('downstream components steps keep running after an earlier tsc or test failure without continue-on-error', () => {
  const linuxComponents = jobs(workflow).find(job => job.platform === 'ubuntu-latest' && job.check === 'components');
  assert.ok(linuxComponents);
  for (const stepName of [
    'Test Chromium launch and sandbox probing',
    'Add swap for the kernel test build',
    'Test kernel App routing and durable writer',
    'Check shared protocol snapshots and terminal catalog',
  ]) {
    const step = linuxComponents.steps.find(candidate => candidate.name === stepName);
    assert.ok(step, `missing step ${stepName}`);
    assert.ok(
      step.condition?.includes('!cancelled()'),
      `${stepName} must guard with !cancelled() so an earlier tsc or test failure does not hide downstream results`,
    );
  }
});

test('a failing protocol_shapes test still runs terminal_command_catalog and records failures in job summary', t => {
  const { result, calls, summaryText } = runRoutingStepWithStubCargo(t, workflow, 'protocol_shapes', {
    stepName: 'Check shared protocol snapshots and terminal catalog',
    failingTest: 'local::api::tests::protocol_shapes::snapshot_matches',
  });
  assert.notEqual(result.status, 0);
  const filtersRun = calls.map(args => args[args.indexOf('--') - 1]);
  assert.deepEqual(filtersRun, ['protocol_shapes', 'terminal_command_catalog::tests::']);
  assert.match(summaryText, /local::api::tests::protocol_shapes::snapshot_matches/);
});

test('masking filtered kernel test failures with || true is detected', t => {
  const target = 'if ! run_kernel_test node scripts/ci-app-summary.mjs --step "Test kernel-state App routing and durable writer" --kind cargo --filter "$app_kernel_filter" -- cargo test --locked -p chariox-kernel-state --lib "$app_kernel_filter" -- --test-threads=1; then';
  const wrong = workflow.replace(
    target,
    'if ! (run_kernel_test node scripts/ci-app-summary.mjs --step "Test kernel-state App routing and durable writer" --kind cargo --filter "$app_kernel_filter" -- cargo test --locked -p chariox-kernel-state --lib "$app_kernel_filter" -- --test-threads=1 || true); then',
  );
  assert.notEqual(wrong, workflow);
  const { result } = runRoutingStepWithStubCargo(t, wrong, 'runtime::app_publisher_control::');
  assert.equal(result.status, 0, 'the mutated workflow silently masks failure');
  const { result: realResult } = runRoutingStepWithStubCargo(t, workflow, 'runtime::app_publisher_control::');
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
  ['non-test kernel binaries', 'cargo check --locked -p chariox-kernel --bin chariox-kernel --bin chariox-cli', nativeJobs],
  ['native dispatch', 'run_kernel_test node scripts/ci-app-summary.mjs --step "Test native CLI developer dispatch" --kind cargo -- cargo test --locked -p chariox-kernel --bin chariox-cli app_developer::tests::', nativeJobs],
  ['protocol snapshots', 'if ! run_kernel_test node scripts/ci-app-summary.mjs --step "Check shared protocol snapshots and terminal catalog" --kind cargo --filter "protocol_shapes" -- cargo test --locked -p chariox-kernel --lib --no-default-features --features test-group-surface protocol_shapes -- --test-threads=1; then', protocolJobs],
  ['terminal catalog', 'if ! run_kernel_test node scripts/ci-app-summary.mjs --step "Check shared protocol snapshots and terminal catalog" --kind cargo --filter "terminal_command_catalog::tests::" -- cargo test --locked -p chariox-kernel-state --lib terminal_command_catalog::tests:: -- --test-threads=1; then', protocolJobs],
]) {
  test(`commenting out ${label} is detected`, () => {
    const wrong = workflow.replace(command, `# ${command}`);
    assert.notEqual(wrong, workflow);
    assert.throws(() => validate(wrong));
  });
}

function appendToCommand(source, command, suffix) {
  const wrong = source.replace(command, `${command}${suffix}`);
  assert.notEqual(wrong, source, `workflow must contain ${command}`);
  return wrong;
}

test('masking the native dispatch, protocol snapshots, terminal catalog or kernel compile with || true is detected', () => {
  const nonTestCommand = 'cargo check --locked -p chariox-kernel --bin chariox-kernel --bin chariox-cli';
  assert.throws(() => nativeJobs(appendToCommand(workflow, nonTestCommand, ' || true')), 'non-test kernel binaries');
  assert.throws(
    () => nativeJobs(workflow.replace(' --bin chariox-kernel --bin chariox-cli', ' --bin chariox-cli')),
    'dropping chariox-kernel bin from non-test check',
  );
  const nativeCommand = 'app_developer::tests:: -- --test-threads=1';
  assert.throws(() => nativeJobs(appendToCommand(workflow, nativeCommand, ' || true')), 'native dispatch');
  assert.throws(
    () => protocolJobs(appendToCommand(workflow, 'protocol_shapes -- --test-threads=1', ' || true')),
    'protocol snapshots',
  );
  assert.throws(
    () => protocolJobs(appendToCommand(workflow, 'terminal_command_catalog::tests:: -- --test-threads=1', ' || true')),
    'terminal catalog',
  );
  assert.throws(
    () => protocolJobs(appendToCommand(workflow, 'cargo test --locked -p chariox-kernel-base -p chariox-kernel-state --lib --no-run', ' || true')),
    'kernel compile',
  );
  assert.throws(
    () => protocolJobs(appendToCommand(workflow, '"$app_kernel_filter" -- --test-threads=1', ' || true')),
    'filtered kernel tests',
  );
});

test('dropping failure propagation from the protocol and catalog step is detected', () => {
  assert.throws(
    () => protocolJobs(workflow.replace('exit "$app_protocol_failures"', 'exit 0')),
    'the step must exit with the recorded failures',
  );
  const catalogFlag = /(terminal_command_catalog::tests:: -- --test-threads=1; then\n\s+)app_protocol_failures=1/;
  assert.match(workflow, catalogFlag);
  assert.throws(
    () => protocolJobs(workflow.replace(catalogFlag, '$1:')),
    'a failing terminal catalog check must set the failure flag',
  );
});

test('reverting Linux scoping, rust-cache survival, 90-minute timeout, or single-job cap is detected', () => {
  for (const [label, target, replacement, check] of [
    ['90-minute budget', 'timeout-minutes: 90', 'timeout-minutes: 180', jobs],
    ['single-job cap', "      CARGO_BUILD_JOBS: '1'\n", "      CARGO_BUILD_JOBS: '2'\n", jobs],
    ['cache-on-failure', '          cache-on-failure: true\n', '', jobs],
    [
      'Linux-only kernel App routing guard',
      "name: Test kernel App routing and durable writer\n        if: ${{ !cancelled() && runner.os == 'Linux' && matrix.check == 'components' && steps.swap.outcome != 'failure' }}",
      "name: Test kernel App routing and durable writer\n        if: ${{ !cancelled() && matrix.check == 'components' && steps.swap.outcome != 'failure' }}",
      protocolJobs,
    ],
    [
      'Linux-only protocol and catalog guard',
      "name: Check shared protocol snapshots and terminal catalog\n        if: ${{ !cancelled() && runner.os == 'Linux' && matrix.check == 'components' && steps.swap.outcome != 'failure' }}",
      "name: Check shared protocol snapshots and terminal catalog\n        if: ${{ !cancelled() && matrix.check == 'components' && steps.swap.outcome != 'failure' }}",
      protocolJobs,
    ],
    [
      'macOS App crate test step',
      "name: Test package, persistence, Node worker containment and Rust/Node wire contract\n        if: matrix.check == 'components'",
      "name: Test package, persistence, Node worker containment and Rust/Node wire contract\n        if: ${{ runner.os == 'Linux' && matrix.check == 'components' }}",
      protocolJobs,
    ],
  ]) {
    const wrong = workflow.replace(target, replacement);
    assert.notEqual(wrong, workflow, `workflow must contain ${label}`);
    assert.throws(() => check(wrong), `mutating ${label} must be rejected`);
  }
});
