import assert from 'node:assert/strict'
import test from 'node:test'
import { askingWorkOf, checkAskingWorkWaitDeadline, isAskingWorkCompleted } from './challenge-hosted-live.mjs'
import { summarizeSessionState } from './room-driver/driver.mjs'

test('challenge-hosted-live matches 1023 agent_work by work_id, requires wait deadline, and checks completed', () => {
  const now = 1_700_000_000_000
  const card = { id: 'card-1', asking_task_id: 'work-1' }
  const waitingSession = {
    agent_work: [{ work_id: 'work-1', state: 'waiting', wait: { deadline_ms: now + 90 * 60 * 1000 } }],
  }
  assert.equal(askingWorkOf(waitingSession, card)?.work_id, 'work-1')
  const remaining = checkAskingWorkWaitDeadline(waitingSession, card, now)
  assert.equal(remaining, 90 * 60 * 1000)

  // Missing asking work or missing deadline must throw instead of silently skipping.
  assert.throws(() => checkAskingWorkWaitDeadline({ agent_work: [] }, card, now))
  assert.throws(() => checkAskingWorkWaitDeadline({ agent_work: [{ work_id: 'work-1', state: 'waiting', wait: null }] }, card, now))

  const completedSession = { agent_work: [{ work_id: 'work-1', state: 'completed' }] }
  assert.equal(isAskingWorkCompleted(completedSession, card), true)
  assert.equal(isAskingWorkCompleted({ agent_work: [{ work_id: 'work-1', state: 'working' }] }, card), false)
})

test('room-driver summarizes 1023 agent_work with work_id and filters out completed/cancelled', () => {
  const summary = summarizeSessionState({
    agents: [{ alias: 'a', state: 'idle', is_processing: false }],
    active_prompt: null,
    agent_work: [
      { work_id: 'w-live', state: 'waiting' },
      { work_id: 'w-done', state: 'completed' },
      { work_id: 'w-cancelled', state: 'cancelled' },
    ],
  })
  assert.deepEqual(summary.tasks, [['w-live', 'waiting']])
})
