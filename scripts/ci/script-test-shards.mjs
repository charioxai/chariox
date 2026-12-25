#!/usr/bin/env node
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Deterministic CI ownership and sharding for every tracked *.test.{mjs,js,cjs} file.
import { execFileSync, spawnSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

export const SCRIPT_TEST_SHARDS = [
  'cli-scripts-1',
  'cli-scripts-2',
  'browser-and-ui-scripts',
  'slice-docker-extra',
  'setup-drills-bun',
]

export const EXISTING_CI_OWNERS = [
  'node-root-boot',
  'rust-display',
  'rust-workspace-kernel',
  'node-pnpm-test',
]

export const ALL_OWNERS = [...EXISTING_CI_OWNERS, ...SCRIPT_TEST_SHARDS]

const SCRIPT_TEST_FILE = /\.test\.(?:m|c)?js$/
const BUN_TEST_FILES = new Set(['apps/cli/scripts/client-view-frame.test.mjs'])
const FETCH_CLIENT_FIXTURE_FILE = 'packages/app-sdk/test/client-fixtures/clients.test.mjs'
const SERIAL_TEST_FILES = new Set([
  'apps/camera/tests/viewfinder-warmup.test.mjs',
  'apps/kernel/slice-linux-docker/docker/browser-controller-lifecycle.test.mjs',
  'apps/kernel/slice-linux-docker/docker/native-computer.test.mjs',
  'apps/kernel/slice-linux-docker/docker/native-extension-input.test.mjs',
  'apps/kernel/slice-linux-docker/docker/slice-browser-supervisor.test.mjs',
  'apps/setup/compiled.test.mjs',
  'apps/setup/installer.test.mjs',
  'apps/setup/machine/installer.test.mjs',
])

const KERNEL_BINARY_TESTS = [
  'apps/setup/enrollment-drill.test.mjs',
  'packages/kernel-client/scripts/relay-renewal-kernel.integration.test.mjs',
]

const RUST_DISPLAY_CODEC_TESTS = [
  'apps/browser-display/native-codec-stripe-geometry.test.mjs',
  'apps/browser-display/native-openh264-refine.test.mjs',
]

export function isTrackedScriptTest(file) {
  return SCRIPT_TEST_FILE.test(file) && !file.includes('/dist/') && !file.includes('/dist-test/') && !file.startsWith('node_modules/')
}

function globToRegExp(pattern) {
  const escaped = pattern
    .replace(/[.+^${}()|[\]\\]/g, '\\$&')
    .replace(/\*\*\//g, '(?:.+/)?')
    .replace(/\*/g, '[^/]*')
  return new RegExp(`^${escaped}$`)
}

function extractCommandTestPatterns(command, prefix = '') {
  const patterns = []
  const cleaned = command.replace(/['"]/g, ' ')
  for (const token of cleaned.split(/\s+/)) {
    if (!token || token.startsWith('-')) continue
    if (token.startsWith('dist/') || token.startsWith('dist-test/') || token.startsWith('./dist/')) continue
    if (!/\.test\.(?:m|c)?js$/.test(token)) continue
    const normalized = token.replace(/^\.\//, '')
    patterns.push(prefix ? `${prefix}/${normalized}` : normalized)
  }
  return patterns
}

function readJson(read, path) {
  const text = read(path)
  if (!text) return null
  try { return JSON.parse(text) } catch { return null }
}

function collectPackageTestPatterns(files, read) {
  const patterns = []
  const rootPkg = readJson(read, 'package.json')
  const rootScripts = rootPkg?.scripts ?? {}
  if (typeof rootScripts.test === 'string') {
    const queue = [rootScripts.test]
    const seen = new Set()
    while (queue.length) {
      const cmd = queue.shift()
      patterns.push(...extractCommandTestPatterns(cmd))
      for (const match of cmd.matchAll(/pnpm run ([a-zA-Z0-9:_-]+)/g)) {
        const sub = match[1]
        if (!seen.has(sub) && typeof rootScripts[sub] === 'string') {
          seen.add(sub)
          queue.push(rootScripts[sub])
        }
      }
    }
  }

  for (const file of files) {
    if (!/^(?:apps|packages)\/[^/]+\/package\.json$/.test(file)) continue
    const pkgDir = file.slice(0, -'/package.json'.length)
    const pkg = readJson(read, file)
    const scripts = pkg?.scripts ?? {}
    if (typeof scripts.test !== 'string') continue
    const queue = [scripts.test]
    const seen = new Set()
    while (queue.length) {
      const cmd = queue.shift()
      patterns.push(...extractCommandTestPatterns(cmd, pkgDir))
      for (const match of cmd.matchAll(/pnpm run ([a-zA-Z0-9:_-]+)/g)) {
        const sub = match[1]
        if (!seen.has(sub) && typeof scripts[sub] === 'string') {
          seen.add(sub)
          queue.push(scripts[sub])
        }
      }
    }
  }
  return patterns.map(globToRegExp)
}

function isNodeRootBoot(file) {
  return /^deploy\/runtime-release\/[^/]+\.test\.mjs$/.test(file)
    || file === 'packages/app-wasm-worker/tests/boot/install.test.mjs'
}

function isRustDisplay(file) {
  return /^apps\/browser-display\/native-capture-[^/]+\.test\.mjs$/.test(file)
    || RUST_DISPLAY_CODEC_TESTS.includes(file)
    || file === 'scripts/native-display-runtime.test.mjs'
    || file === 'scripts/native-codec-runtime.test.mjs'
    || /^apps\/kernel\/slice-linux-docker\/docker\/kernel-browser[^/]*\.test\.mjs$/.test(file)
}

function isRustWorkspaceKernel(file) {
  return KERNEL_BINARY_TESTS.includes(file)
}

function classifyExtraShard(file) {
  if (
    BUN_TEST_FILES.has(file)
    || file === FETCH_CLIENT_FIXTURE_FILE
    || file.startsWith('apps/setup/')
    || file.startsWith('scripts/')
    || file.startsWith('docker/')
    || file.startsWith('experiments/')
  ) {
    return 'setup-drills-bun'
  }
  if (file.startsWith('apps/kernel/slice-linux-docker/')) {
    return 'slice-docker-extra'
  }
  if (
    file.startsWith('apps/browser-display/')
    || file.startsWith('apps/browser-session-import/')
    || file.startsWith('apps/camera/tests/')
    || file.startsWith('packages/ui-shell/scripts/')
    || file.startsWith('packages/kernel-client/')
    || file.startsWith('packages/app-package/tests/')
  ) {
    return 'browser-and-ui-scripts'
  }
  if (file.startsWith('apps/cli/scripts/')) {
    return 'cli-scripts'
  }
  return null
}

export function assignScriptTestShards({ files, read }) {
  const owners = new Map(ALL_OWNERS.map(owner => [owner, []]))
  const unowned = []
  const cliOverflow = []
  const pnpmMatchers = collectPackageTestPatterns(files, read)
  const trackedTests = files.filter(isTrackedScriptTest).sort()

  for (const file of trackedTests) {
    if (isNodeRootBoot(file)) {
      owners.get('node-root-boot').push(file)
    } else if (isRustDisplay(file)) {
      owners.get('rust-display').push(file)
    } else if (isRustWorkspaceKernel(file)) {
      owners.get('rust-workspace-kernel').push(file)
    } else if (pnpmMatchers.some(re => re.test(file))) {
      owners.get('node-pnpm-test').push(file)
    } else {
      const shard = classifyExtraShard(file)
      if (shard === 'cli-scripts') cliOverflow.push(file)
      else if (shard) owners.get(shard).push(file)
      else unowned.push(file)
    }
  }

  cliOverflow.forEach((file, index) => {
    owners.get(index % 2 === 0 ? 'cli-scripts-1' : 'cli-scripts-2').push(file)
  })

  for (const list of owners.values()) list.sort()
  return { owners, unowned, total: trackedTests.length }
}

export function verifyWorkflowCoverage(ciYml) {
  const problems = []
  const activeLines = (ciYml ?? '')
    .split('\n')
    .filter(line => !/^\s*#/.test(line))
    .join('\n')
  if (!activeLines.includes('scripts/ci/script-test-shards.mjs --run')) {
    problems.push({ line: 1, what: 'CI workflow does not invoke scripts/ci/script-test-shards.mjs --run' })
  }
  const jobStart = activeLines.search(/^  script-tests:\s*$/m)
  const rest = jobStart >= 0 ? activeLines.slice(jobStart + 1) : ''
  const nextJob = rest.search(/^  [a-zA-Z0-9_-]+:\s*$/m)
  const scriptTestsJob = nextJob >= 0 ? rest.slice(0, nextJob) : rest
  if (/^\s*continue-on-error:\s*true\b/m.test(scriptTestsJob)) {
    problems.push({ line: 1, what: 'CI workflow script-tests job must not set continue-on-error: true' })
  }
  if (!scriptTestsJob.includes('deploy/local-linux/install-root.sh install-browser')) {
    problems.push({ line: 1, what: 'CI workflow script-tests job must install pinned Chromium via deploy/local-linux/install-root.sh install-browser' })
  }
  for (const shard of SCRIPT_TEST_SHARDS) {
    const pattern = new RegExp(`^\\s*-\\s*shard:\\s*${shard}\\s*$`, 'm')
    if (!pattern.test(activeLines)) {
      problems.push({ line: 1, what: `CI workflow script-tests matrix is missing shard '${shard}'` })
    }
  }
  for (const codecTest of RUST_DISPLAY_CODEC_TESTS) {
    if (!activeLines.includes(codecTest)) {
      problems.push({ line: 1, what: `CI workflow rust display job does not run ${codecTest}` })
    }
  }
  for (const kernelTest of KERNEL_BINARY_TESTS) {
    if (!activeLines.includes(kernelTest)) {
      problems.push({ line: 1, what: `CI workflow rust workspace job does not run ${kernelTest}` })
    }
  }
  return problems
}

function runCommand(cmd, args, cwd) {
  console.log(`+ ${cmd} ${args.join(' ')}`)
  const env = process.env.TMPDIR ? process.env : { ...process.env, TMPDIR: tmpdir() }
  const result = spawnSync(cmd, args, { cwd, stdio: 'inherit', env })
  if (result.error) {
    console.error(`Failed to spawn ${cmd}: ${result.error.message}`)
    return 1
  }
  return result.status ?? 1
}

function runShard(root, shard, files) {
  if (!SCRIPT_TEST_SHARDS.includes(shard)) {
    console.error(`Unknown script-test shard '${shard}'. Expected one of: ${SCRIPT_TEST_SHARDS.join(', ')}`)
    return 1
  }
  if (!files.length) {
    console.log(`Shard ${shard}: 0 files`)
    return 0
  }
  const bunFiles = files.filter(f => BUN_TEST_FILES.has(f))
  const fetchFixtureFiles = files.filter(f => f === FETCH_CLIENT_FIXTURE_FILE)
  const serialFiles = files.filter(f => SERIAL_TEST_FILES.has(f) && !BUN_TEST_FILES.has(f) && f !== FETCH_CLIENT_FIXTURE_FILE)
  const parallelFiles = files.filter(f => !BUN_TEST_FILES.has(f) && f !== FETCH_CLIENT_FIXTURE_FILE && !SERIAL_TEST_FILES.has(f))

  let failed = 0
  if (parallelFiles.length) {
    const concurrency = shard === 'slice-docker-extra' ? '2' : '4'
    const rc = runCommand(process.execPath, ['--test', `--test-concurrency=${concurrency}`, '--test-timeout=180000', ...parallelFiles], root)
    if (rc !== 0) failed = 1
  }
  if (serialFiles.length) {
    const rc = runCommand(process.execPath, ['--test', '--test-concurrency=1', '--test-timeout=180000', ...serialFiles], root)
    if (rc !== 0) failed = 1
  }
  for (const file of bunFiles) {
    const rc = runCommand('bun', ['test', file], root)
    if (rc !== 0) failed = 1
  }
  if (fetchFixtureFiles.length) {
    const rc = runCommand(process.execPath, ['scripts/test-app-fetch-clients.mjs'], root)
    if (rc !== 0) failed = 1
  }
  return failed
}

function repoFiles(root) {
  return execFileSync('git', ['ls-files', '-z'], { cwd: root, encoding: 'utf8', maxBuffer: 1 << 28 })
    .split('\u0000')
    .filter(Boolean)
}

function repoReader(root) {
  return rel => {
    try { return readFileSync(resolve(root, rel), 'utf8') } catch { return null }
  }
}

if (process.argv[1] && resolve(process.argv[1]) === resolve(fileURLToPath(import.meta.url))) {
  const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..')
  const args = process.argv.slice(2)
  const read = repoReader(root)
  const files = repoFiles(root)
  const { owners, unowned, total } = assignScriptTestShards({ files, read })

  if (args[0] === '--list' && args[1]) {
    const list = owners.get(args[1])
    if (!list) {
      console.error(`Unknown owner '${args[1]}'. Known: ${ALL_OWNERS.join(', ')}`)
      process.exit(1)
    }
    for (const file of list) console.log(file)
    process.exit(0)
  }
  if (args[0] === '--summary') {
    console.log(`Total tracked script tests: ${total}`)
    for (const owner of ALL_OWNERS) console.log(`  ${String(owners.get(owner).length).padStart(4)}  ${owner}`)
    console.log(`  ${String(unowned.length).padStart(4)}  UNOWNED`)
    process.exit(unowned.length ? 1 : 0)
  }
  if (args[0] === '--verify') {
    const workflowProblems = verifyWorkflowCoverage(read('.github/workflows/ci.yml'))
    for (const file of unowned) console.error(`UNOWNED: ${file}`)
    for (const problem of workflowProblems) console.error(`WORKFLOW: ${problem.what}`)
    if (unowned.length || workflowProblems.length) process.exit(1)
    console.log(`script-test-shards: ok (${total} tracked script tests across ${ALL_OWNERS.length} CI owners)`)
    process.exit(0)
  }
  if (args[0] === '--run' && args[1]) {
    const shard = args[1]
    const list = owners.get(shard)
    if (!list) {
      console.error(`Unknown shard '${shard}'. Expected one of: ${SCRIPT_TEST_SHARDS.join(', ')}`)
      process.exit(1)
    }
    console.log(`Running CI script-test shard '${shard}' (${list.length} files)`)
    process.exit(runShard(root, shard, list))
  }
  console.error('Usage: node scripts/ci/script-test-shards.mjs [--summary | --verify | --list <owner> | --run <shard>]')
  process.exit(1)
}
