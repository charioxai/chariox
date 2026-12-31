// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { readRoomSnapshot } from "./room-state.js"

const snapshot = (tasks: readonly unknown[], status = 'Active') => recordedSessionStateReply({ session: { id: 'r', status, agents: [{ id: 'a', provider: 'codex' }], agent_work: tasks }, agent_activity: { a: {} } })
const stopped = { work_id: 'old', agent_id: 'a', prompt_id: 'p1', state: 'cancelled', reason: 'Stopped by the user', last_progress_at_ms: 10, revision: 3 }
const banners = (tasks: readonly unknown[], status = 'Active') => readRoomSnapshot(snapshot(tasks, status), 'r').agents[0]!.banners

test("the latest kernel cancellation stays as a Stopped receipt until the next task starts", () => {
  assert.deepEqual(banners([stopped]), [{ id: 'task:old', label: 'Agent', stoppedPromptId: 'p1', text: 'Stopped by the user', outcome: 'Stopped' }])
  assert.deepEqual(banners([stopped]), banners([stopped]), 'a refreshed snapshot retains the kernel receipt')
  const next = { ...stopped, work_id: 'next', prompt_id: 'p2', state: 'working', last_progress_at_ms: 20, revision: 1 }
  assert.deepEqual(banners([stopped, next]), [])
  assert.deepEqual(banners([stopped, { ...next, state: 'completed', reason: 'Completed' }]), [])
})

test("a restored live Room hides a stale Room-ended archive cancellation receipt while keeping explicit stops, Ended Rooms, and cancelled goals", () => {
  const archivedMidTurn = { ...stopped, reason: 'Room ended or agent removed' }
  assert.deepEqual(banners([archivedMidTurn], 'Parked'), [], 'restored Parked Room hides stale archive-cancellation receipt')
  assert.deepEqual(banners([archivedMidTurn], 'Active'), [], 'restored Active Room hides stale archive-cancellation receipt')
  assert.deepEqual(
    banners([archivedMidTurn], 'Ended'),
    [{ id: 'task:old', label: 'Agent', stoppedPromptId: 'p1', text: 'Room ended or agent removed', outcome: 'Stopped' }],
    'an Ended Room still reports the archive-cancellation receipt',
  )
  assert.deepEqual(
    banners([{ ...archivedMidTurn, goal: { id: 'g', objective: 'Old objective', paused: false } }], 'Active'),
    [{ id: 'task:old', label: '/goal · CANCELLED', text: 'Room ended or agent removed', outcome: 'Stopped' }],
    'a cancelled goal still reports /goal · CANCELLED in a restored Room',
  )
})

test("the latest cancelled goal with no successor reads /goal · CANCELLED in one work row with the kernel's outcome", () => {
  assert.deepEqual(banners([{ ...stopped, goal: { id: 'g', objective: 'Old objective', paused: false } }]), [{ id: 'task:old', label: '/goal · CANCELLED', text: 'Stopped by the user', outcome: 'Stopped' }])
  assert.deepEqual(banners([{ ...stopped, state: 'working', reason: 'Provider said it stopped' }]), [], 'provider words never manufacture a terminal kernel outcome')
})
