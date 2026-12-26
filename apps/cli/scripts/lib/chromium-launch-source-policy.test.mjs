// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { readFile } from 'node:fs/promises'
import path from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../../..')
const forbidden = [
  '--no-sandbox',
  '--disable-setuid-sandbox',
  '--disable-seccomp-filter-sandbox',
  '--disable-namespace-sandbox',
  '--unsafely-treat-insecure-origin-as-secure',
]

// Explicit set of existing drill/fixture harnesses that intentionally launch headless browsers
// with --no-sandbox. Keep this list explicit so guarded live drills (such as the X11 computer drills)
// and any future drill remain enforced.
const allowedDrillHarnesses = new Set([
  'apps/cli/scripts/live-byom-account-drill.mjs',
  'apps/cli/scripts/live-owner-context-refusal-drill.mjs',
  'apps/cli/scripts/live-room-shared-display-drill.mjs',
  'apps/cli/scripts/live-vault-open-drill.mjs',
  'apps/cli/scripts/tui-provider-login-drill.mjs',
  'apps/cli/scripts/tui-selection-links-drill.mjs',
  'apps/kernel/slice-linux-docker/slice-browser-profile.drill.mjs',
  'apps/kernel/slice-linux-docker/native-computer-drill.mjs',
  'apps/kernel/slice-linux-docker/docker/browser-protection-fixture.mjs',
  'apps/kernel/slice-linux-docker/docker/kernel-browser-probe-arms.mjs',
  'packages/app-view-host/test/browser-drill.mjs',
])

// Tight callsite-scoped guards for the two intentional production launcher flags (ab62f6bee39):
// - visual_preview.rs:202-204: local HTML screenshot renderer only adds --no-sandbox inside `if no_sandbox {` (root or macOS Seatbelt).
// - kernel-browser-linux.mjs:111: unprivileged userns `policyLaunch` passes --disable-setuid-sandbox (Chromium's namespace sandbox stays active; `rootPolicyLaunch` forbids any bypass flag).
const allowedProductionCallsite = new Map([
  ['apps/kernel/src/runtime/state/visual_preview.rs', {
    flag: '--no-sandbox',
    maxCount: 1,
    matches: (lines, index) => lines[index - 1]?.trim() === 'if no_sandbox {'
      && lines[index].trim() === 'args.push("--no-sandbox".to_string());',
  }],
  ['apps/kernel/slice-linux-docker/docker/kernel-browser-linux.mjs', {
    flag: '--disable-setuid-sandbox',
    maxCount: 1,
    matches: (lines, index) => lines[index].includes('"--user", "--map-root-user", "--mount"')
      && lines[index].includes('binary, "--disable-setuid-sandbox", ...args'),
  }],
])

function isEvidenceOnly(relativePath) {
  const basename = path.basename(relativePath)
  return relativePath.startsWith('docs/')
    || relativePath.startsWith('scripts/drills/')
    || relativePath.startsWith('scripts/e2e-stack/')
    || relativePath.startsWith('scripts/localfast-forged/')
    || relativePath.startsWith('scripts/relay-admission-drill/')
    || relativePath.startsWith('apps/browser-display/hosted-hops/')
    || relativePath.startsWith('apps/browser-display/presenter-')
    || relativePath.startsWith('apps/cli/scripts/benchmarks/')
    || relativePath.includes('/fixtures/')
    || relativePath.includes('/testdata/')
    || relativePath.includes('/tests/')
    || /^(?:test_|tests\.)/.test(basename)
    || /(?:^|\.)(?:test|spec|browser-test)\.[cm]?[jt]sx?$/.test(basename)
    || allowedDrillHarnesses.has(relativePath)
}

function forbiddenLauncherArguments(relativePath, source) {
  if (isEvidenceOnly(relativePath)) return []
  const guard = allowedProductionCallsite.get(relativePath)
  const lines = source.split(/\r?\n/)
  let allowedSeen = 0
  return lines.flatMap((line, index) => forbidden.flatMap((flag) => {
    if (!line.includes(flag)) return []
    const evidenceCheck = new RegExp(`\\.(?:includes|startsWith)\\s*\\(\\s*(['\"\`])${flag}\\1`, 'g')
    if (!line.replace(evidenceCheck, '').includes(flag)) return []
    if (guard && guard.flag === flag && guard.matches(lines, index) && allowedSeen < guard.maxCount) {
      allowedSeen += 1
      return []
    }
    return [`${relativePath}:${index + 1}: ${flag}`]
  }))
}

test('source policy distinguishes evidence strings from executable browser arguments', () => {
  assert.deepEqual(
    forbiddenLauncherArguments('apps/example/live-launch.mjs', "spawn('chromium', ['--no-sandbox'])"),
    ['apps/example/live-launch.mjs:1: --no-sandbox'],
  )
  assert.deepEqual(
    forbiddenLauncherArguments('apps/example/live-launch.mjs', "args.some(arg => arg.startsWith('--no-sandbox'))"),
    [],
  )
  assert.deepEqual(
    forbiddenLauncherArguments('apps/example/live-launch.test.mjs', "spawn('chromium', ['--no-sandbox'])"),
    [],
  )
  assert.deepEqual(
    forbiddenLauncherArguments('docs/browser.md', '`--no-sandbox` is forbidden'),
    [],
  )
  assert.deepEqual(
    forbiddenLauncherArguments('apps/cli/scripts/live-computer-secret-input-x11-drill.mjs', "spawn('chromium', ['--no-sandbox'])"),
    ['apps/cli/scripts/live-computer-secret-input-x11-drill.mjs:1: --no-sandbox'],
  )
  assert.deepEqual(
    forbiddenLauncherArguments('apps/kernel/src/runtime/state/visual_preview.rs', 'args.push("--no-sandbox".to_string());'),
    ['apps/kernel/src/runtime/state/visual_preview.rs:1: --no-sandbox'],
  )
  assert.deepEqual(
    forbiddenLauncherArguments('apps/kernel/slice-linux-docker/docker/kernel-browser-linux.mjs', 'rootLaunch(binary, "--disable-setuid-sandbox")'),
    ['apps/kernel/slice-linux-docker/docker/kernel-browser-linux.mjs:1: --disable-setuid-sandbox'],
  )
})

test('no tracked live or product launcher supplies a Chromium sandbox bypass', async () => {
  const tracked = execFileSync('git', ['ls-files', '-z'], { cwd: repoRoot })
    .toString('utf8')
    .split('\0')
    .filter((relativePath) => /\.(?:mjs|cjs|js|ts|tsx|sh|bash|py|rs)$/.test(relativePath))
  const findings = []
  for (const relativePath of tracked) {
    const source = await readFile(path.join(repoRoot, relativePath), 'utf8')
    findings.push(...forbiddenLauncherArguments(relativePath, source))
  }
  assert.deepEqual(findings, [])
})

test('affected live launchers invoke the shared sandbox preflight and production container policy', async () => {
  const x11Launchers = [
    'apps/cli/scripts/live-computer-secret-input-x11-drill.mjs',
    'apps/cli/scripts/live-computer-keyboard-x11-drill.mjs',
    'apps/cli/scripts/live-computer-clipboard-x11-drill.mjs',
  ]
  for (const relativePath of x11Launchers) {
    const source = await readFile(path.join(repoRoot, relativePath), 'utf8')
    assert.match(source, /chromium-sandbox-preflight\.mjs/, `${relativePath} omits sandbox preflight`)
    assert.match(source, /chromium-seccomp\.json/, `${relativePath} omits production seccomp policy`)
    assert.match(source, /XDG_RUNTIME_DIR=/, `${relativePath} omits the private browser runtime`)
  }
  const cloud = await readFile(
    path.join(repoRoot, 'apps/cli/scripts/lib/live-cloud-publication-deployment-drill-transport.mjs'),
    'utf8',
  )
  assert.equal(cloud.match(/await preflightChromiumSandbox\(/g)?.length, 2)
  assert.equal(cloud.match(/runtimeDirectory: runtimeDir/g)?.length, 2)
})
