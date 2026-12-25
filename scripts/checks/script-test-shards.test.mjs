// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { makeRepo } from '../lib/check-fixture.mjs'

const VALID_WORKFLOW = `
jobs:
  script-tests:
    strategy:
      matrix:
        include:
          - shard: cli-scripts-1
          - shard: cli-scripts-2
          - shard: browser-and-ui-scripts
          - shard: slice-docker-extra
          - shard: setup-drills-bun
    steps:
      - run: sudo bash deploy/local-linux/install-root.sh install-browser
      - run: node scripts/ci/script-test-shards.mjs --run "$SHARD"
  rust:
    steps:
      - run: node --test apps/browser-display/native-codec-stripe-geometry.test.mjs apps/browser-display/native-openh264-refine.test.mjs
      - run: node --test apps/setup/enrollment-drill.test.mjs packages/kernel-client/scripts/relay-renewal-kernel.integration.test.mjs
`

function fixtureRepo(extra = {}) {
  return makeRepo({
    '.github/workflows/ci.yml': VALID_WORKFLOW,
    'package.json': JSON.stringify({ scripts: { test: 'node --test scripts/*.test.mjs' } }),
    'scripts/checks/script-test-shards.allow.json': '[]\n',
    'scripts/example.test.mjs': 'import test from "node:test"\n',
    ...extra,
  })
}

test('passes when every tracked script test is covered and ci.yml wires every shard', () => {
  const repo = fixtureRepo()
  try {
    const result = repo.run('script-test-shards')
    assert.equal(result.status, 0, result.text)
  } finally {
    repo.dispose()
  }
})

test('fails when a tracked script test falls outside every CI job and shard', () => {
  const repo = fixtureRepo()
  try {
    repo.write('unwired/orphan.test.mjs', 'import test from "node:test"\n')
    const result = repo.run('script-test-shards')
    assert.equal(result.status, 1, result.text)
    assert.match(result.text, /unwired\/orphan\.test\.mjs:0: tracked script test is not run by any CI job or shard/)
  } finally {
    repo.dispose()
  }
})

test('fails when a shard is removed from .github/workflows/ci.yml', () => {
  const repo = fixtureRepo()
  try {
    repo.write('.github/workflows/ci.yml', VALID_WORKFLOW.replace('          - shard: setup-drills-bun\n', ''))
    const result = repo.run('script-test-shards')
    assert.equal(result.status, 1, result.text)
    assert.match(result.text, /\.github\/workflows\/ci\.yml:1: CI workflow script-tests matrix is missing shard 'setup-drills-bun'/)
  } finally {
    repo.dispose()
  }
})
