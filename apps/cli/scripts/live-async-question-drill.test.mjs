import assert from 'node:assert/strict'
import test from 'node:test'
import { deadlineQuestionsCompleted, hasWorkInState } from './live-async-question-drill.mjs'

test('live-async-question-drill checks 1023 work_id and completed state and never passes vacuously', () => {
  const wakes = [
    { id: 'w1', kind: 'interaction', work_id: 'work-1', detail: { title: 'AMASK deadline default' } },
    { id: 'w2', kind: 'interaction', work_id: 'work-2', detail: { title: 'AMASK deadline empty' } },
  ]
  // Vacuous empty match (e.g. missing work rows) MUST return false.
  assert.equal(deadlineQuestionsCompleted({ agent_wakes: wakes, agent_work: [] }), false)
  // Missing one of the two expected work rows MUST return false.
  assert.equal(deadlineQuestionsCompleted({
    agent_wakes: wakes,
    agent_work: [{ work_id: 'work-1', state: 'completed' }],
  }), false)
  // One still waiting MUST return false.
  assert.equal(deadlineQuestionsCompleted({
    agent_wakes: wakes,
    agent_work: [{ work_id: 'work-1', state: 'completed' }, { work_id: 'work-2', state: 'waiting' }],
  }), false)
  // Only one wake present MUST return false.
  assert.equal(deadlineQuestionsCompleted({
    agent_wakes: [wakes[0]],
    agent_work: [{ work_id: 'work-1', state: 'completed' }],
  }), false)
  // Both wakes and matching completed work rows pass.
  assert.equal(deadlineQuestionsCompleted({
    agent_wakes: wakes,
    agent_work: [{ work_id: 'work-1', state: 'completed' }, { work_id: 'work-2', state: 'completed' }],
  }), true)
  // Shared work_id for both deadline wakes also passes when that work row is completed.
  assert.equal(deadlineQuestionsCompleted({
    agent_wakes: wakes.map(w => ({ ...w, work_id: 'work-shared' })),
    agent_work: [{ work_id: 'work-shared', state: 'completed' }],
  }), true)

  assert.equal(hasWorkInState({ agent_work: [{ work_id: 'work-1', state: 'completed' }] }, 'work-1', 'completed'), true)
  assert.equal(hasWorkInState({ agent_work: [{ work_id: 'work-1', state: 'waiting' }] }, 'work-1', 'completed'), false)
})
