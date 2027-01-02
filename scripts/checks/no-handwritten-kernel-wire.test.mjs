// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { makeRepo } from '../lib/check-fixture.mjs'
import check, { WIRE } from './no-handwritten-kernel-wire.mjs'

const LIST = 'scripts/checks/no-handwritten-kernel-wire.allow.json'
const CLOUD_WIRE = 'oss-ui/' + WIRE
const recorded = {
  [`${CLOUD_WIRE}manifest.json`]: '{"files":{"session-state.json":{},"provider-command-catalogs.json":{}}}\n',
  [`${CLOUD_WIRE}session-state.json`]: '{"SessionState":{"session":{}}}\n',
  [`${CLOUD_WIRE}provider-command-catalogs.json`]: '{"ProviderCommandCatalogs":{"catalogs":{}}}\n',
}
const ossRecorded = {
  [`${WIRE}manifest.json`]: '{"files":{"session-state.json":{},"provider-command-catalogs.json":{}}}\n',
  [`${WIRE}session-state.json`]: '{"SessionState":{"session":{}}}\n',
  [`${WIRE}provider-command-catalogs.json`]: '{"ProviderCommandCatalogs":{"catalogs":{}}}\n',
}
const FILE = 'apps/web/src/terminal-os/room.test.tsx'
const clean = 'import { recordedKernelReply } from "@chariox/terminal-domain/dist/kernel-wire/recorded-kernel-wire.fixture.js"\nconst catalogs = recordedKernelReply("provider-command-catalogs")\n'
// Row 1001: a provider_commands entry with a field the kernel does not send.
const planted = 'const reply = { ProviderCommandCatalogs: { catalogs: { codex: { provider: "codex", display_name: "Codex" } } } }\n'

test('a recorded reply written by hand in a test is red', () => {
  const r = makeRepo({ ...recorded, [FILE]: clean })
  assert.equal(r.run(check.name).status, 0, 'the clean tree passes')
  r.write(FILE, clean + planted)
  const result = r.run(check.name)
  assert.equal(result.status, 1)
  assert.match(result.text, /room\.test\.tsx:3: a ProviderCommandCatalogs reply written by hand/)
  assert.ok(result.text.includes(`Root fix: ${check.rootFix}`))
  r.dispose()
})

test('a quoted reply key in a fixture file is red', () => {
  const fixture = 'packages/terminal-domain/src/room/room.fixture.ts'
  const r = makeRepo({ ...ossRecorded, [fixture]: 'export const room = {}\n' })
  r.write(fixture, 'export const room = { "SessionState": { session: {} } }\n')
  const result = r.run(check.name)
  assert.equal(result.status, 1)
  assert.match(result.text, /room\.fixture\.ts:1: a SessionState reply written by hand/)
  r.dispose()
})

test('rejects re-introducing the retired allowlist file', () => {
  const r = makeRepo({ ...recorded, [FILE]: clean })
  r.write(LIST, `[{"path":"${FILE}","count":1,"why":"present before this check existed"}]\n`)
  const result = r.run(check.name)
  assert.equal(result.status, 1)
  assert.match(result.text, /allowlist retired/)
  r.dispose()
})

test('production code, comments, strings and replies the kernel has not recorded pass', () => {
  const r = makeRepo({
    ...recorded,
    'packages/terminal-domain/src/prompt/prompt-service.ts': 'export const read = () => ({ SessionState: { session: {} } })\n',
    [FILE]: `${clean}// { SessionState: { } }\nconst text = "{ SessionState: { } }"\nconst other = { RoomListSnapshot: { snapshot: {} } }\nconst request = { GetSessionState: { session_id: "r" } }\n`,
  })
  assert.equal(r.run(check.name).status, 0)
  r.dispose()
})

test('the prepared recording inventory is required even when Git ignores every reply', () => {
  const files = {
    'oss-ui/apps/kernel/tests/client-wire/manifest.json': '{"files":{"session-state.json":{}}}',
    'oss-ui/apps/kernel/tests/client-wire/session-state.json': '{"SessionState":{}}',
    [FILE]: 'const reply = { SessionState: { session: {} } }',
  }
  const ctx = { files: [FILE], read: path => files[path] ?? null }
  assert.equal(check.scan(ctx)[0]?.what, 'a SessionState reply written by hand')
  delete files['oss-ui/apps/kernel/tests/client-wire/session-state.json']
  assert.throws(() => check.scan(ctx), /pnpm install/)
  assert.throws(() => check.scan({ files: [], read: () => null }), /pnpm install/)
})

test('installed package tests remain checked under their original limits', t => {
  for (const [name, path] of [['terminal-domain', 'packages/terminal-domain/src/'], ['kernel-transport', 'apps/web/src/kernel/']]) {
    const dir = 'oss-ui/packages/' + name + '/'
    const r = makeRepo({ ...recorded, '.gitignore': dir + 'src/\n', [dir + 'package.json']: '{}' })
    t.after(() => r.dispose())
    r.write(dir + 'src/room.test.ts', planted)
    const result = r.run(check.name)
    assert.equal(result.status, 1)
    assert.ok(result.text.includes(path + 'room.test.ts:1: a ProviderCommandCatalogs reply written by hand'), result.text)
  }
})

test('unbuilt Cloud copies excluded in pnpm-workspace.yaml or apps/web/tsconfig.json are not double-counted', t => {
  const r = makeRepo({
    ...recorded,
    '.gitignore': 'oss-ui/packages/terminal-domain/src/\noss-ui/packages/kernel-transport/src/\n',
    'oss-ui/packages/terminal-domain/package.json': '{}',
    'oss-ui/packages/kernel-transport/package.json': '{}',
    'pnpm-workspace.yaml': 'packages:\n  - "packages/*"\n  - "!packages/terminal-domain"\n',
    'apps/web/tsconfig.json': JSON.stringify({ exclude: ['src/kernel/client.test.ts'] }) + '\n',
    'packages/terminal-domain/src/room.test.ts': planted,
    'apps/web/src/kernel/client.test.ts': planted,
  })
  t.after(() => r.dispose())
  r.write('oss-ui/packages/terminal-domain/src/room.test.ts', planted)
  r.write('oss-ui/packages/kernel-transport/src/client.test.ts', planted)
  const fail = r.run(check.name)
  assert.equal(fail.status, 1)
  const roomHits = fail.text.match(/packages\/terminal-domain\/src\/room\.test\.ts:1:/g) ?? []
  const clientHits = fail.text.match(/apps\/web\/src\/kernel\/client\.test\.ts:1:/g) ?? []
  assert.equal(roomHits.length, 1, `unbuilt Cloud copy must not be double-counted:\n${fail.text}`)
  assert.equal(clientHits.length, 1, `excluded Cloud copy must not be double-counted:\n${fail.text}`)
})

test('fails loudly when 0 test/fixture files are scanned', t => {
  const r = makeRepo({ ...recorded, 'README.md': 'empty\n' })
  t.after(() => r.dispose())
  const res = r.run(check.name)
  assert.equal(res.status, 1)
  assert.match(res.text, /scanned 0 test\/fixture files/)
})
