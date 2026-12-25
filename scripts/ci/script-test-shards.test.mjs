// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'
import {
  ALL_OWNERS,
  SCRIPT_TEST_SHARDS,
  assignScriptTestShards,
  verifyWorkflowCoverage,
} from './script-test-shards.mjs'

const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..')
const trackedFiles = execFileSync('git', ['ls-files', '-z'], { cwd: root, encoding: 'utf8', maxBuffer: 1 << 28 })
  .split('\u0000')
  .filter(Boolean)
const read = rel => {
  try { return readFileSync(resolve(root, rel), 'utf8') } catch { return null }
}

test('every tracked script test file belongs to exactly one CI owner', () => {
  const { owners, unowned, total } = assignScriptTestShards({ files: trackedFiles, read })
  assert.ok(total > 800, `expected >800 tracked script tests, got ${total}`)
  assert.deepEqual(unowned, [], `unowned script tests: ${unowned.join(', ')}`)

  const seen = new Set()
  for (const owner of ALL_OWNERS) {
    for (const file of owners.get(owner)) {
      assert.equal(seen.has(file), false, `duplicate CI owner assignment for ${file}`)
      seen.add(file)
    }
  }
  assert.equal(seen.size, total)
})

test('special runtime tests are routed to their dedicated CI jobs and runners', () => {
  const { owners } = assignScriptTestShards({ files: trackedFiles, read })
  assert.ok(owners.get('rust-display').includes('apps/browser-display/native-codec-stripe-geometry.test.mjs'))
  assert.ok(owners.get('rust-display').includes('apps/browser-display/native-openh264-refine.test.mjs'))
  assert.ok(owners.get('rust-workspace-kernel').includes('apps/setup/enrollment-drill.test.mjs'))
  assert.ok(owners.get('rust-workspace-kernel').includes('packages/kernel-client/scripts/relay-renewal-kernel.integration.test.mjs'))
  assert.ok(owners.get('setup-drills-bun').includes('apps/cli/scripts/client-view-frame.test.mjs'))
  assert.ok(owners.get('setup-drills-bun').includes('packages/app-sdk/test/client-fixtures/clients.test.mjs'))
  assert.ok(owners.get('setup-drills-bun').includes('apps/setup/machine/installer.test.mjs'))
  assert.ok(owners.get('slice-docker-extra').includes('apps/kernel/slice-linux-docker/docker/native-extension-input.test.mjs'))
})

test('cli script overflow is balanced deterministically across cli-scripts-1 and cli-scripts-2', () => {
  const { owners } = assignScriptTestShards({ files: trackedFiles, read })
  const a = owners.get('cli-scripts-1').length
  const b = owners.get('cli-scripts-2').length
  assert.ok(a > 0 && b > 0)
  assert.ok(Math.abs(a - b) <= 1, `expected balanced cli shards, got ${a} vs ${b}`)
})

test('ci.yml wires every shard and special script test, and removing any is detected', () => {
  const ci = read('.github/workflows/ci.yml')
  assert.deepEqual(verifyWorkflowCoverage(ci), [])

  for (const shard of SCRIPT_TEST_SHARDS) {
    const mutated = ci.replace(new RegExp(`^\\s*-\\s*shard:\\s*${shard}\\s*$`, 'm'), '')
    assert.notEqual(mutated, ci)
    assert.ok(verifyWorkflowCoverage(mutated).some(p => p.what.includes(shard)), `missing ${shard} must be caught`)
  }
  for (const special of [
    'apps/browser-display/native-codec-stripe-geometry.test.mjs',
    'apps/browser-display/native-openh264-refine.test.mjs',
    'apps/setup/enrollment-drill.test.mjs',
    'packages/kernel-client/scripts/relay-renewal-kernel.integration.test.mjs',
  ]) {
    const mutated = ci.replaceAll(special, 'removed-test.mjs')
    assert.notEqual(mutated, ci)
    assert.ok(verifyWorkflowCoverage(mutated).some(p => p.what.includes(special)), `missing ${special} must be caught`)
  }
  const commented = ci.replace('          - shard: setup-drills-bun', '          # - shard: setup-drills-bun')
  assert.notEqual(commented, ci)
  assert.ok(verifyWorkflowCoverage(commented).some(p => p.what.includes('setup-drills-bun')), 'commented-out shard must be caught')
  const masked = ci.replace('      - name: Run script-test shard\n', '      - name: Run script-test shard\n        continue-on-error: true\n')
  assert.notEqual(masked, ci)
  assert.ok(verifyWorkflowCoverage(masked).some(p => p.what.includes('continue-on-error')), 'continue-on-error on script-tests must be caught')
  const noBrowser = ci.replace('deploy/local-linux/install-root.sh install-browser', 'echo skipped')
  assert.notEqual(noBrowser, ci)
  assert.ok(verifyWorkflowCoverage(noBrowser).some(p => p.what.includes('install-browser')), 'missing pinned Chromium setup must be caught')
})
