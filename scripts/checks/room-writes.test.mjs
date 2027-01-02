import assert from 'node:assert/strict'
import { test } from 'node:test'
import { makeRepo } from '../lib/check-fixture.mjs'
import check from './room-writes.mjs'

test('only the Room writer can append a whole Room in production', () => {
  const file = 'apps/kernel/state/src/save.rs'
  const save = 'store.append_event(\n    "session.updated", id, value)?;'
  const repo = makeRepo({
    'apps/kernel/base/src/session/room_write.rs': save,
    [file]: 'store.append_event("agent.updated", id, value)?;\n#[cfg(test)]\nmod tests {\n' + save + '\n}\n',
  })
  try {
    assert.equal(repo.run(check.name).status, 0)
    for (const kind of ['session.updated', 'session.created', 'session.ended', 'session.deleted', 'workflow.publication.materialized']) {
      repo.write(file, save.replace('session.updated', kind))
      const report = repo.run(check.name)
      assert.equal(report.status, 1)
      assert.ok(report.text.includes(file + ':1:'), report.text)
    }
  } finally {
    repo.dispose()
  }
})
