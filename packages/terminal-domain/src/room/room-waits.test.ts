// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { readRoomSnapshot } from "./room-state.js"

const banners = (tasks: readonly Record<string, unknown>[]) => readRoomSnapshot({ SessionState: {
  session: { id: "room", agents: [{ id: "a" }], agent_work: tasks.map((task, index) => ({ work_id: `t${index}`, agent_id: "a", ...task })) },
  agent_activity: {},
} }, "room").agents[0]!.banners

// Owner 11-05 (gmail_drill): "until 9999-12-31T23:59:59.999Z: Waiting for the answer".
// Landing 9 sub-panes: a wait is a row of the agent's transcript, written by the kernel, so the work stack has no Waiting stripe for it.
test("UIHC-WAIT a waiting task has no stripe, a blocked one has no stripe", () => {
  const rows = banners([
    { state: "waiting", reason: "Waiting for the answer from the reviewer", wait: { deadline_ms: Date.UTC(9999, 11, 31, 23, 59, 59, 999) } },
    { state: "waiting", reason: "Waiting for the build", wait: { deadline_ms: Date.UTC(2026, 10, 5, 15, 4) } },
    { state: "blocked", reason: "Needs your help with the key", wait: { deadline_ms: Date.UTC(2026, 10, 5, 15, 4) } },
  ])
  assert.deepEqual(rows, [])
})

test("a scheduled prompt keeps its next run without an automatic agent-pane row", () => {
  const next = Date.UTC(2026, 10, 5, 15, 4)
  const rows = readRoomSnapshot({ SessionState: {
    session: { id: "room", agents: [{ id: "a" }], agent_prompt_schedules: [{ id: "s", agent_id: "a", kind: "recurring", prompt: "Check the inbox", next_run_at_ms: next }] },
    agent_activity: {},
  } }, "room").agents[0]!.banners
  assert.deepEqual(rows, [], "Owner247894: schedule updates produce no automatic row")
})

// b05 A5 wake-timer-reply: the kernel's agent_wakes were never read, so an armed wake had no row and no time left.
test("timer schedule updates are silent; the existing process-wait status remains", () => {
  const due = Date.UTC(2026, 10, 5, 15, 4)
  const wake = (id: string, task: string, extra: Record<string, unknown>) => ({ id, work_id: task, agent_id: "a", kind: "timer", label: "reply WOKE-UP", state: "scheduled", next_due_ms: due, interval_ms: null, ...extra })
  const rows = readRoomSnapshot({ SessionState: {
    session: { id: "room", agents: [{ id: "a" }], agent_work: [{ work_id: "waiting", agent_id: "a", state: "waiting", reason: "Waiting for the timer", wait: { deadline_ms: due } }],
      agent_wakes: [wake("w1", "t1", {}), wake("w2", "t2", { interval_ms: 60_000, label: "check the build" }), wake("w3", "t3", { kind: "process", label: "pnpm build", next_due_ms: null }), wake("w4", "waiting", {}), wake("w5", "t5", { state: "fired" }), wake("w6", "t6", { agent_id: "other" })] },
    agent_activity: {},
  } }, "room").agents[0]!.banners
  assert.deepEqual(rows.map(row => [row.id, row.label, row.text, row.nextRunAtMs]), [
    ["wake:w3", "Waiting", "pnpm build", undefined],
  ])
})

// Row 816: a goal's row says its work's real state; cancelled goal work reads CANCELLED, never DONE. The kernel says
// completed for finished work, and the person's row keeps DONE for it.
test("row 816: a goal's row reads its work's state word, and cancelled goal work reads CANCELLED", () => {
  const goal = (id: string) => ({ id: `goal:${id}`, objective: `Objective ${id}`, paused: false })
  const rows = banners([
    { state: "working", goal: goal("w") }, { state: "waiting", goal: goal("q") }, { state: "blocked", goal: goal("b") },
    { state: "cancelled", goal: goal("c") }, { state: "completed", goal: goal("d") }, { state: "working", reason: "next" },
  ])
  assert.deepEqual(rows.map(row => row.label), ["/goal · WORKING", "/goal · WAITING", "/goal · BLOCKED", "/goal · CANCELLED", "/goal · DONE"])
})
