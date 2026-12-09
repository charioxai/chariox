import assert from 'node:assert/strict'
import test from 'node:test'
import { assertTerminalRemoved } from './kernel-terminal-end-drop.mjs'

test('#1894-2 terminal removal assertion rejects failed list, malformed JSON, or present terminal_id', () => {
  assert.throws(
    () => assertTerminalRemoved({ code: 1, stdout: '', stderr: 'daemon unavailable' }, 'term-1'),
    /terminal list failed|code|0/i,
  )
  assert.throws(
    () => assertTerminalRemoved({ code: 0, stdout: 'not-json', stderr: '' }, 'term-1'),
    /terminals/i,
  )
  assert.throws(
    () => assertTerminalRemoved({ code: 0, stdout: JSON.stringify({}), stderr: '' }, 'term-1'),
    /terminals/i,
  )
  assert.throws(
    () => assertTerminalRemoved({ code: 0, stdout: JSON.stringify({ terminals: [{ terminal_id: 'term-1' }] }), stderr: '' }, 'term-1'),
    /term-1|gone|removed/i,
  )
  assert.doesNotThrow(() => assertTerminalRemoved({ code: 0, stdout: JSON.stringify({ terminals: [] }), stderr: '' }, 'term-1'))
  assert.doesNotThrow(() => assertTerminalRemoved({ code: 0, stdout: JSON.stringify({ terminals: [{ terminal_id: 'term-2' }] }), stderr: '' }, 'term-1'))
})
