// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { readRoomSnapshot } from "./room-state.js"
import { isStoppedWork, requestAge } from "./request-words.js"

const agent = (session: Record<string, unknown>) => readRoomSnapshot(recordedSessionStateReply({ session: { id: "room", agents: [{ id: "a" }], ...session }, agent_activity: {} }), "room").agents[0]!

// A generic task blocker keeps its recovery binding but is not a Question card.
const taskRecovery = { surface: "hidden", id: "work-blocked-t0-2", kernel_operation_id: "work-blocked-t0-2", related_agent_id: "a", title: "Question", message: "a: Please resend the notification", choices: [{ id: "dismiss", label: "Dismiss" }, { id: "stop", label: "Stop" }], custom_choice: { id: "reply", label: "", min_length: 1 }, requested_at_ms: 1 }

// Owner247894: a generic blocker stays in task state; its title and answer shape do not make it a Question card.
test("a generic blocked task creates no automatic row or card and retains its recovery state", () => {
  const blocked = { work_id: "t0", agent_id: "a", state: "blocked", reason: "Please resend the notification" }
  assert.deepEqual(agent({ agent_work: [blocked], active_interactions: [taskRecovery] }).banners, [], "hidden recovery interaction")
  assert.deepEqual(agent({ agent_work: [blocked], active_interactions: [] }).banners, [], "the card not there yet, or answered while the task still reads blocked")
  const session = { id: "room", agents: [{ id: "a" }], agent_work: [blocked], active_interactions: [taskRecovery] }
  const before = structuredClone(session)
  const projected = readRoomSnapshot(recordedSessionStateReply({ replaceSession: session, agent_activity: {} }), "room")
  assert.deepEqual(projected.decisions, [])
  assert.deepEqual(projected.operationStatuses, [])
  assert.deepEqual(session, before, "no display change answers, stops or resumes the task")
})

test("a workflow run creates no automatic agent-pane stripe", () => {
  const rows = agent({ workflows: [{ id: "w1", alias: "Review", nodes: [{ agent_id: "a" }] }], workflow_runs: [{ id: "r1", workflow_id: "w1", status: "running", invocation_prompt: "Handle #1358" }, { id: "r0", workflow_id: "w1", status: "completed" }] }).banners
  assert.deepEqual(rows, [])
})

// Owner 11-16: the stripe read "Created:" first, then "Running:", the kernel's own status words.
test("workflow status changes never create an automatic agent-pane stripe", () => {
  for (const status of ["created", "queued", "running"]) {
    const rows = agent({ workflows: [{ id: "w1", alias: "Review", nodes: [{ agent_id: "a" }] }], workflow_runs: [{ id: "r1", workflow_id: "w1", status, invocation_prompt: "Handle #1358" }] }).banners
    assert.deepEqual(rows.map(row => [row.label, row.text]), [], status)
  }
})

test("needsui a request shows its age only after fifteen minutes", () => {
  const now = Date.UTC(2026, 10, 16, 12)
  assert.equal(requestAge(now - 14 * 60_000, now), null)
  assert.equal(requestAge(now - 15 * 60_000, now), "15m")
  assert.equal(requestAge(now - 3 * 3_600_000 - 5 * 60_000, now), "3h")
  assert.equal(requestAge(now - 50 * 3_600_000, now), "2d")
  assert.equal(requestAge(0, now), null, "a request with no time shows no age")
})

test("needsui only a blocked task that offers Resume is a stopped task", () => {
  const choice = (id: string) => ({ id, label: id, style: null, requiresPasskey: false, unlock: null })
  assert.equal(isStoppedWork({ id: "work-blocked-t-1", choices: [choice("cancel"), choice("resume")] }), true)
  assert.equal(isStoppedWork({ id: "work-blocked-t-1", choices: [choice("cancel")] }), false, "a question has no Resume")
  assert.equal(isStoppedWork({ id: "perm-1", choices: [choice("resume")] }), false)
})

test("needsui the kernel's list of what a waiting agent would wake on reaches its pane in the kernel's order", () => {
  const events = [
    { id: "reg-1", kind: "source", label: "sub-agent sub-agent-1", since_ms: 5, work_id: "t1", wait_started_at_ms: 5 },
    { id: "wake-1", kind: "timer", label: "timer check", since_ms: 6, work_id: "t1", wait_started_at_ms: 5, cancel_wake_id: "wake-1" },
    { kind: "source", label: "lost its id" },
  ]
  const shown = readRoomSnapshot(recordedSessionStateReply({ session: { id: "room", agents: [{ id: "a" }, { id: "b" }] }, agent_activity: { a: { liveness: { waiting_events: events } } } }), "room").agents
  assert.deepEqual(shown[0]!.waitEvents, [
    { id: "reg-1", label: "sub-agent sub-agent-1", taskId: "t1", waitStartedAtMs: 5, kind: "source", sinceMs: 5 },
    { id: "wake-1", label: "timer check", taskId: "t1", waitStartedAtMs: 5, kind: "timer", sinceMs: 6, cancelWakeId: "wake-1" },
  ])
  assert.equal(shown[1]!.waitEvents, undefined, "an agent that waits on nothing has no list")
})

test("row 2725 a timer sharing the person's question can be stopped only by its own id", () => {
  const timer = { kind: "timer", label: "timer", since_ms: 10, work_id: "work", wait_started_at_ms: 5 }
  const events = [
    { ...timer, id: "shared", cancel_wake_id: "shared" },
    { ...timer, id: "separate", cancel_wake_id: "separate", wait_started_at_ms: 9 },
    { ...timer, id: "card", kind: "card", label: "your answer" },
  ]
  const [agent] = readRoomSnapshot(recordedSessionStateReply({
    session: { id: "room", agents: [{ id: "a" }] },
    agent_activity: { a: { liveness: { waiting_events: events } } },
  }), "room").agents
  assert.deepEqual(agent!.waitEvents?.map(event => [event.id, event.sharesWaitWithCard]), [
    ["shared", true], ["separate", undefined],
  ])
})
