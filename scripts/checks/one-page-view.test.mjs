import assert from 'node:assert/strict'
import { test } from 'node:test'
import { makeRepo } from '../lib/check-fixture.mjs'
import check from './one-page-view.mjs'

const COPY = 'packages/kernel-client/src/browser-mirror2-selection.ts'
const USED = 'packages/ui-shell/src/kernel/browser-mirror2-selection.ts'
const TYPES = 'packages/kernel-client/src/browser-mirror-types.ts'
const TEST = 'packages/kernel-client/src/browser-mirror2.test.ts'
const base = () => ({ [COPY]: 'const a = 1\nconst b = 2\n', [USED]: 'const a = 1\n', [TYPES]: 'type A = 1\n', [TEST]: 'const t = 1\n' })

test('a line added to the copy that no page uses is red and names the used file\'s folder', () => {
  const r = makeRepo(base())
  r.write(COPY, 'const a = 1\nconst guard = 1\nconst b = 2\n')
  r.commit('add a guard')
  const result = r.run(check.name)
  assert.equal(result.status, 1)
  assert.match(result.text, /packages\/kernel-client\/src\/browser-mirror2-selection\.ts:2: .*which no page uses.*packages\/ui-shell\/src\/kernel/)
  r.dispose()
})

test('a new file of the copy is red', () => {
  const r = makeRepo(base())
  r.write('packages/kernel-client/src/browser-mirror2-extra.ts', 'const c = 1\n')
  r.commit('add a file')
  assert.equal(r.run(check.name).status, 1)
  r.dispose()
})

test('the used page view, the shared types, tests and a shrinking copy pass', () => {
  const r = makeRepo(base())
  r.write(COPY, 'const a = 1\n')
  r.write(USED, 'const a = 1\nconst guard = 1\n')
  r.write(TYPES, 'type A = 2\n')
  r.write(TEST, 'const t = 2\n')
  r.commit('guard the used page view')
  assert.equal(r.run(check.name).status, 0)
  r.dispose()
})
