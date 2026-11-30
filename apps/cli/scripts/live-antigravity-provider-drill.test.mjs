import assert from 'node:assert/strict'
import test from 'node:test'
import { matchesIntendedPermissionWrite } from './live-antigravity-provider-drill.mjs'

const worktree = '/tmp/chariox-ag-worktree'
const permTarget = '/tmp/chariox-ag-worktree/perm-drill-created.txt'
const permMarker = 'AG_DRILL_123_PERM_OK'

function cardMessage(argsObj, action = 'run_command') {
  return `Antigravity wants to run \`${action}\`:\n${JSON.stringify(argsObj, null, 2)}`
}

test('matches serialized JSON double-quoted destination to the intended target', () => {
  const message = cardMessage({
    CommandLine: `echo ${permMarker} > "${permTarget}"`,
    Cwd: worktree,
  })
  assert.equal(matchesIntendedPermissionWrite(message, permMarker, permTarget, worktree), true)
})

test('matches relative destination resolved against Cwd', () => {
  const message = cardMessage({
    CommandLine: `echo '${permMarker}' > "perm-drill-created.txt"`,
    Cwd: worktree,
  })
  assert.equal(matchesIntendedPermissionWrite(message, permMarker, permTarget, worktree), true)
})

test('rejects unrelated destination with the same basename in another directory', () => {
  const message = cardMessage({
    CommandLine: `echo ${permMarker} > "/tmp/other-dir/perm-drill-created.txt"`,
    Cwd: worktree,
  })
  assert.equal(matchesIntendedPermissionWrite(message, permMarker, permTarget, worktree), false)
})

test('rejects longer filename sharing the expected path prefix', () => {
  const message = cardMessage({
    CommandLine: `echo ${permMarker} > "${permTarget}.bak"`,
    Cwd: worktree,
  })
  assert.equal(matchesIntendedPermissionWrite(message, permMarker, permTarget, worktree), false)
})

test('rejects non-write and chained shell commands', () => {
  assert.equal(
    matchesIntendedPermissionWrite(
      cardMessage({ CommandLine: `grep ${permMarker} "${permTarget}"`, Cwd: worktree }),
      permMarker,
      permTarget,
      worktree,
    ),
    false,
  )
  assert.equal(
    matchesIntendedPermissionWrite(
      cardMessage({ CommandLine: `echo ${permMarker} > "${permTarget}" && id`, Cwd: worktree }),
      permMarker,
      permTarget,
      worktree,
    ),
    false,
  )
  assert.equal(
    matchesIntendedPermissionWrite(
      cardMessage({ CommandLine: `echo OTHER_MARKER > "${permTarget}"`, Cwd: worktree }),
      permMarker,
      permTarget,
      worktree,
    ),
    false,
  )
})

test('rejects non-shell actions or non-CommandLine fields carrying the same command string', () => {
  const cmd = `echo ${permMarker} > "${permTarget}"`
  assert.equal(
    matchesIntendedPermissionWrite(
      cardMessage({ CommandLine: cmd, Cwd: worktree }, 'write_to_file'),
      permMarker,
      permTarget,
      worktree,
    ),
    false,
  )
  assert.equal(
    matchesIntendedPermissionWrite(
      cardMessage({ script: cmd, Cwd: worktree }, 'other_action'),
      permMarker,
      permTarget,
      worktree,
    ),
    false,
  )
  assert.equal(
    matchesIntendedPermissionWrite(
      cardMessage({ script: cmd, Cwd: worktree }, 'run_command'),
      permMarker,
      permTarget,
      worktree,
    ),
    false,
  )
})
