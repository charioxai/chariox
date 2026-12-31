// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { FakeLink, kernelId } from "../navigator/test-support.js"
import { personInboxResource } from "../notification-center/person-inbox.js"
import { startRoomSession } from "./room-session.js"
import type { KernelEventRecord } from "../platform/kernel-link.js"

const settle = () => new Promise<void>(resolve => setImmediate(resolve))
function fixture() {
  const link = new FakeLink(kernelId("card-taxonomy")); link.statusValue = { state: "ready", protocol: 1017 }
  let session: Record<string, unknown> = { id: "room", agents: [{ id: "agent", alias: "Worker" }], active_interactions: [] }
  const state = () => recordedSessionStateReply({ replaceSession: session, agent_activity: { agent: { status: "idle" } } })
  link.answer = request => {
    if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: "attachment", session_id: "room" }, state: state(), history: { SessionHistoryOutline: { agents: [] } } } }
    if ("GetSessionState" in request) return state()
    if ("ListKernelAccessGrants" in request) return link.accessReply
    if ("RespondToInteraction" in request) {
      const args = request.RespondToInteraction as { interaction_id: string; choice_id: string }
      session = { ...session, active_interactions: [] }
      return { InteractionResponded: { interaction_id: args.interaction_id, choice_id: args.choice_id, outcome: "answered" } }
    }
    return { SessionHistoryOutline: { agents: [] } }
  }
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "room", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }), schedule: () => () => {} })
  const emit = (patch: Record<string, unknown>) => { session = { ...session, ...patch }; link.emit({ event: "session_snapshot", session, agent_activity: { agent: { status: "idle" } } } as unknown as KernelEventRecord, { attachmentId: "attachment" }) }
  return { room, link, emit }
}
const question = (choices: readonly { id: string; label: string }[]) => ({ id: "question", agent_id: "agent", surface: "card", card_type: "Question", kind: "choice", level: "info", message: "Which route?", requested_at_ms: 1, choices, custom_choice: { id: "reply", label: "Another route", placeholder: "Your route", min_length: 1 } })

for (const [shape, choices] of [["choices plus free text", [{ id: "a", label: "A" }, { id: "b", label: "B" }]], ["free text only", []]] as const) {
  test(`Question real model entry keeps ${shape} and sends its answer`, async t => {
    const h = fixture(); t.after(() => h.room.close()); await settle(); h.emit({ active_interactions: [question(choices)] }); await settle()
    const shown = h.room.state.get().interactions
    assert.equal(shown.length, 1); assert.equal(shown[0]!.cardType, "Question"); assert.equal(shown[0]!.customChoice?.label, "Another route")
    assert.equal(shown[0]!.choices.length, choices.length)
    const result = await h.room.answerInteraction("question", "reply", "Route C")
    assert.equal(result.answered, true)
    assert.ok(h.link.requests.some(request => "RespondToInteraction" in request && (request.RespondToInteraction as { custom_reply?: string }).custom_reply === "Route C"))
  })
}

test("an unregistered card never reaches the Room model", async t => {
  const h = fixture(); t.after(() => h.room.close()); await settle(); h.emit({ active_interactions: [{ ...question([]), card_type: "fixture-unregistered" }] }); await settle()
  assert.deepEqual(h.room.state.get().interactions, []); assert.deepEqual(h.room.state.get().decisions, [])
})

test("a registered person action still reaches its pane", async t => {
  const h = fixture(); t.after(() => h.room.close()); await settle(); h.emit({ active_interactions: [{ ...question([{ id: "allow", label: "Allow once" }]), card_type: "provider_native_permission", kind: "permission", custom_choice: null }] }); await settle()
  assert.equal(h.room.state.get().interactions[0]?.cardType, "provider_native_permission")
})

test("requested notification keeps its existing notice identity and read state", () => {
  const result = personInboxResource.sanitize({ cards: [{ card_id: "notice", session_id: "room", body: { notice: { card_type: "notify_person_notice_origin_agent", agent_id: "agent", title: "The requested event happened", origin: "agent", created_at_ms: 2, read: false, folded: 0 } } }], mutes: [] })
  assert.equal(result?.cards.length, 1); assert.equal(result?.cards[0]?.cardId, "notice")
  assert.equal(result?.cards[0]?.kind === "notice" && result.cards[0].notice.read, false)
})

const absent = async (h: ReturnType<typeof fixture>) => {
  await settle(); const view = h.room.state.get()
  assert.deepEqual(view.interactions, []); assert.deepEqual(view.decisions, [])
  assert.deepEqual(view.operationStatuses ?? [], []); assert.deepEqual(view.agents[0]?.banners, [])
  assert.equal(h.link.requests.some(request => "RespondToInteraction" in request || "ClearWorkflowRunAttention" in request || "CancelAgentWork" in request), false, "rendering never answers, clears or cancels the underlying work")
}

test("generic blocked event creates no generated pane line or card and keeps the task", async t => {
  const h = fixture(); t.after(() => h.room.close()); await settle()
  h.emit({ active_interactions: [{ ...question([]), surface: "hidden", card_type: undefined }], agent_work: [{ work_id: "blocked", agent_id: "agent", state: "blocked", reason: "Normal agent text explains what is needed" }] })
  await absent(h); assert.ok(JSON.stringify(await h.room.sessionState()).includes('"state":"blocked"'))
})

test("idle or retired delivery receipts create no generated pane line or card", async t => {
  const h = fixture(); t.after(() => h.room.close()); await settle()
  for (const kind of ["idle", "retired"]) {
    h.emit({ agent_work: [{ work_id: "delivery-17", agent_id: "agent", state: "cancelled", reason: kind }] })
    await absent(h); assert.ok(JSON.stringify(await h.room.sessionState()).includes(kind))
  }
})

test("workflow start failure creates no generated agent-pane line or card and keeps run state", async t => {
  const h = fixture(); t.after(() => h.room.close()); await settle()
  h.emit({ workflows: [{ id: "workflow", alias: "Build", responsible: { kind: "person" }, nodes: [{ id: "node", agent_id: "agent" }] }], workflow_runs: [{ id: "run", workflow_id: "workflow", entry_node_id: "node", endpoint_id: "endpoint", number: 1, status: "failed", attention: true, invocation_prompt: "Build", outcome: { kind: "failed", reason: "provider_failure" } }] })
  await absent(h); assert.ok(JSON.stringify(await h.room.sessionState()).includes('"status":"failed"'))
  const inbox = personInboxResource.sanitize({ cards: [{ card_id: "refusal", session_id: "room", body: { notice: { agent_id: "agent", title: "Workflow could not start", origin: "kernel", created_at_ms: 1, read: false, card_type: "fixture-unregistered" } } }], mutes: [] })
  assert.deepEqual(inbox?.cards, [])
})

test("schedule update events create no generated pane line or card and keep schedules", async t => {
  const h = fixture(); t.after(() => h.room.close()); await settle()
  h.emit({ agent_prompt_schedules: [{ id: "schedule", agent_id: "agent", kind: "recurring", prompt: "Run the scheduled work", next_run_at_ms: 20 }], agent_wakes: [{ id: "timer", agent_id: "agent", work_id: "schedule-task", kind: "timer", state: "scheduled", label: "Next run", next_due_ms: 20 }], agent_triggers: [{ id: "trigger", agent_id: "agent", enabled: true, source: { kind: "schedule", trigger: { kind: "cron", expression: "* * * * *", timezone: "UTC" }, next_run_at_ms: 20 } }] })
  await absent(h); assert.ok(JSON.stringify(await h.room.sessionState()).includes('"next_run_at_ms":20'))
})

test("sub-agent update events create no generated pane line or card and keep delivery data", async t => {
  const h = fixture(); t.after(() => h.room.close()); await settle()
  h.emit({ metaagent_tasks: [{ task_id: "child", metaagent_id: "agent", status: "completed", task_markdown: "Child task", completion_summary: "Finished" }] })
  await absent(h); assert.ok(JSON.stringify(await h.room.sessionState()).includes('"completion_summary":"Finished"'))
})

for (const choice of ["resume", "fresh"]) {
  test(`pane status ${choice} validates the pending choice and sends the existing kernel answer`, async t => {
    const h = fixture(); t.after(() => h.room.close()); await settle()
    h.emit({ active_interactions: [{ id: "stall", agent_id: "child", shown_in_agent_id: "agent", surface: "pane_status", kind: "choice", level: "critical", message: "Agent stalled", requested_at_ms: 1, choices: [{ id: "resume", label: "Resume" }, { id: "fresh", label: "Start fresh" }] }] })
    await settle()
    assert.deepEqual(h.room.state.get().interactions, [])
    assert.deepEqual(h.room.state.get().decisions, [])
    assert.equal(h.room.state.get().operationStatuses?.[0]?.shownInAgentId, "child", "status belongs to its subject even if only the tree lists it")
    await assert.rejects(h.room.respondToInteraction("stall", { choiceId: "invented" }), /changed or was answered/)
    assert.equal(h.link.requests.some(request => "RespondToInteraction" in request), false)
    assert.equal(await h.room.respondToInteraction("stall", { choiceId: choice }), "answered")
    const sent = h.link.requests.filter(request => "RespondToInteraction" in request)
    assert.equal(sent.length, 1)
    assert.deepEqual(sent[0], { RespondToInteraction: { session_id: "room", interaction_id: "stall", choice_id: choice, custom_reply: null } })
    assert.deepEqual(h.room.state.get().operationStatuses, [])
  })
}
