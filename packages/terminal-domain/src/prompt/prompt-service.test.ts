// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { promptStarting, startPromptService, StopScopeChanged, StopUnconfirmed, turnOnlyStop } from "./prompt-service.js"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { KernelRefusal } from "../platform/kernel-link.js"
import type { KernelEventRecord, KernelEventSource, KernelId, KernelLink, KernelLinkStatus, KernelRequest } from "../platform/kernel-link.js"
import { shareKernelLinks } from "../platform/shared-kernel-links.js"
import { agentUsageReference } from "../usage-reference.js"
import { settle } from "../navigator/test-support.js"

/** No Room is open in these tests. */
const noRooms = { held: () => null, onChange: () => () => {} }

function harness(shared = false) {
  const requests: KernelRequest[] = []
  const lifecycle: string[] = []
  const hold: { watch: Promise<void> | null; unwatch: Promise<void> | null; submit: Promise<void> | null; settings: Promise<void> | null; queue: Promise<void> | null; state: Promise<void> | null; spawn: Promise<void> | null; move: Promise<void> | null; failWatch: boolean; cancelSubmit: (() => void) | null } = { watch: null, unwatch: null, submit: null, settings: null, queue: null, state: null, spawn: null, move: null, failWatch: false, cancelSubmit: null }
  const statusListeners = new Set<(status: KernelLinkStatus) => void>()
  // Like the browser client: a /sudo prompt is refused until the kernel's passkey feed reached the connection.
  const eventListeners = new Set<(event: KernelEventRecord, source?: KernelEventSource) => void>()
  const roomListeners = new Set<(kernelId: KernelId, roomId: string) => void>()
  const queueErrors: Error[] = []
  let passkeyFeed = false
  let currentStatus: KernelLinkStatus = { state: "ready", protocol: 572 }
  let closed = 0
  let attachmentCount = 0
  let stateFailures = 0
  const submitErrors: Error[] = []
  let cancelError: Error | null = null
  const cancelAnswers: unknown[] = []
  const expectedSubmits: ((message: string, code?: string | null) => boolean)[] = []
  const timeouts: (number | undefined)[] = []
  let reply: unknown = { PromptSubmitted: { session_id: "r", outcome: { Started: { prompt: { id: "p" } } } } }
  let outline: Record<string, unknown> = {}
  let held: Record<string, unknown> | null = null
  let skillsRuntime = true
  // What the kernel answers a Move request or its cancellation with: the agent, as the kernel holds it.
  let moveAnswer: (request: KernelRequest) => Record<string, unknown> = () => ({ id: "a" })
  let abortAnswer: () => Record<string, unknown> = () => ({ id: "a" })
  let snapshot: unknown = {
    room_workflows: { session_id: "r", home_kernel_id: "k", revision: "rev-1", workflow_count: 1, workflows: [{ workflow_id: "w", workflow_revision: 1, label: "Flow", state: "idle", running_count: 0, paused_count: 0, queued_count: 0, runs: [], endpoints: [] }] },
    session: { id: "r", focused_agent_id: "other", agents: [{ id: "a" }, { id: "other" }] },
  }
  let listedWorkflows: unknown = { WorkflowsListed: { workflows: [{ id: "w", nodes: [{ id: "n", agent_id: "a" }] }] } }
  const link: KernelLink = {
    kernelId: "k" as KernelId, status: () => currentStatus, onStatus: listener => { statusListeners.add(listener); return () => { statusListeners.delete(listener) } }, onEvent: listener => { eventListeners.add(listener); return () => { eventListeners.delete(listener) } }, watchRoomList: async () => {}, watchResources: async () => [], watchSession: async (_room, id) => { lifecycle.push(`watch:${id}`); if (hold.watch) await hold.watch; if (hold.failWatch) throw new Error("Room subscription refused") }, unwatchSession: async (_room, id) => { lifecycle.push(`unwatch:${id}`); if (hold.unwatch) await hold.unwatch }, close: async () => { lifecycle.push("close"); closed++; hold.cancelSubmit?.() },
    async send<T>(request: KernelRequest, options?: { readonly timeoutMs?: number; readonly expectedFailure?: (message: string, code?: string | null) => boolean }) {
      requests.push(request)
      if ("CancelActivePrompt" in request) timeouts.push(options?.timeoutMs)
      if ("DetachFromSession" in request) lifecycle.push(`detach:${(request.DetachFromSession as { attachment_id: string }).attachment_id}`)
      if ("GetAgentUsageSnapshot" in request) return reply as T
      if ("GetSessionState" in request) { if (stateFailures > 0) { stateFailures--; throw new Error("The machine did not answer in time.") } const answered = snapshot; if (hold.state) await hold.state; return { SessionState: answered } as T }
      if ("GetSessionHistoryOutline" in request) return outline as T
      if ("ListWorkflows" in request) return listedWorkflows as T
      if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: ++attachmentCount === 1 ? "view" : `view-${attachmentCount}`, session_id: "r" } } } as T
      if ("MoveAgentToRemote" in request || "MoveAgentToLocal" in request) {
        if (hold.move) await hold.move
        if ("MoveAgentToLocal" in request && (request.MoveAgentToLocal as { abort_pending?: boolean }).abort_pending) return { AgentMoveAborted: { agent: abortAnswer() } } as T
        return ("MoveAgentToRemote" in request ? { AgentMovedToRemote: { agent: moveAnswer(request) } } : { AgentMovedToLocal: { agent: moveAnswer(request) } }) as T
      }
      if (("UpdateAgentProfile" in request || "UpdateAgentConfig" in request) && hold.settings) await hold.settings
      if ("SpawnAgent" in request && hold.spawn) await hold.spawn
      if ("UpdateAgentProfile" in request || "UpdateAgentConfig" in request || "CreateWorkspaceWorktree" in request || "CreateWorkspaceDirectory" in request || "DestroyAgent" in request || "SetAgentParent" in request || "HideAgent" in request || "SpawnAgent" in request || "ListProviderAccountProfiles" in request || "GetProviderCatalog" in request) return reply as T
      if (("SteerQueuedPrompt" in request || "CancelQueuedPrompt" in request || "UpdateQueuedPrompt" in request) && hold.queue) await hold.queue
      if ("SteerQueuedPrompt" in request && queueErrors.length) throw queueErrors.shift()!
      if ("CreateAgentTrigger" in request || "SteerQueuedPrompt" in request || "CancelQueuedPrompt" in request || "UpdateQueuedPrompt" in request) return reply as T
      if ("CancelActivePrompt" in request) { if (cancelError) throw cancelError; return (cancelAnswers.length ? cancelAnswers.shift() : reply) as T }
      if ("SubmitPrompt" in request && /^\/sudo\b/.test((request.SubmitPrompt as { prompt: string }).prompt) && !passkeyFeed) throw new Error("Machine access is not available on this connection yet. Wait for the passkey feed after connecting.")
      if ("SubmitPrompt" in request) { if (options?.expectedFailure) expectedSubmits.push(options.expectedFailure); if (hold.submit) await hold.submit; if (submitErrors.length) throw submitErrors.shift()!; return reply as T }
      if ("RelayStatus" in request) return { RelayStatus: { status: { capabilities: skillsRuntime ? ["skills_v2_runtime"] : [] } } } as T
      if ("SkillsV2" in request) return { SkillsV2: { result: { kind: "submitted", session_id: "r", outcome: { Started: { prompt: { id: "p" } } } } } } as T
      return {} as T
    },
  }
  const open = shared ? shareKernelLinks(() => link) : () => link
  return { open, skillsRuntime: (value: boolean) => { skillsRuntime = value }, answerMove: (answer: typeof moveAnswer) => { moveAnswer = answer }, answerAbort: (answer: typeof abortAnswer) => { abortAnswer = answer }, held: (value: Record<string, unknown> | null) => { held = value }, refuseCancel: (error: Error) => { cancelError = error }, cancelAnswers, timeouts, passkeyFeed: () => { passkeyFeed = true; for (const listener of eventListeners) listener({ event: "passkey_prompts_changed" }) }, emitEvent: (event: KernelEventRecord, source?: KernelEventSource) => { for (const listener of eventListeners) listener(event, source) }, service: startPromptService(open, { held: () => held ? { state: held, attachmentId: "view-attachment", stateReadOrder: 0 } : null, onChange: listener => { roomListeners.add(listener); return () => { roomListeners.delete(listener) } } }), expectedSubmits, requests, lifecycle, hold, roomChanged: (value: Record<string, unknown>) => { held = value; for (const listener of roomListeners) listener("k" as KernelId, "r") }, failNextQueue: (error: Error) => queueErrors.push(error), emitStatus: (status: KernelLinkStatus) => { currentStatus = status; for (const listener of statusListeners) listener(status) }, closed: () => closed, refuse: () => { reply = {} }, failNextSubmit: (error: Error) => submitErrors.push(error), answer: (value: unknown) => { reply = value }, snapshot: (value: unknown) => { snapshot = value }, outline: (value: Record<string, unknown>) => { outline = value }, workflows: (items: unknown[]) => { listedWorkflows = { WorkflowsListed: { workflows: items } } }, workflowsReply: (value: unknown) => { listedWorkflows = value }, failStateReads: (count: number) => { stateFailures = count } }
}
const agent = { kernelId: "k" as KernelId, sessionId: "r", agentId: "a" }

test("MP-08 Send now steers the exact queued prompt through the Room attachment and checks its receipt", async () => {
  const h = harness()
  h.answer({ QueuedPromptSteered: { prompt: { id: "wrong" }, session_id: "r" } })
  await assert.rejects(h.service.sendQueued(agent, "q"), /did not confirm/)
  h.answer({ QueuedPromptSteered: { prompt: { id: "q" }, session_id: "r" } })
  await h.service.sendQueued(agent, "q")
  assert.deepEqual(h.requests.filter(request => "SteerQueuedPrompt" in request).at(-1), { SteerQueuedPrompt: { session_id: "r", attachment_id: "view", target_agent_id: "a", prompt_id: "q" } })
  await h.service.close()
})
test("Send now confirms a refused steer is still queued before reporting deferred delivery", async () => {
  const h = harness()
  h.snapshot({ session: { id: "r", agents: [{ id: "a" }], prompt_states: { a: { active_prompt: { id: "running-now" }, queued_prompts: [{ id: "q", prompt: "reach the agent" }] } } } })
  let refuse = (_error: Error) => {}
  h.hold.queue = new Promise<void>((_resolve, reject) => { refuse = reject })
  const sending = h.service.sendQueued(agent, "q")
  await settle()
  refuse(Object.assign(new KernelRefusal("The provider cannot steer while its current step is waiting."), { code: "prompt_steer_rejected" }))
  await sending
  assert.deepEqual(h.service.settingRefusals.get().map(row => [row.field, row.stays]), [["queue", "deferred"]])
  assert.equal(h.service.queueChanges.get().length, 0, "the queued row remains visible")
  assert.equal(h.requests.filter(request => "SteerQueuedPrompt" in request).length, 1, "no duplicate delivery attempt")
  assert.ok(h.requests.some(request => "GetSessionState" in request), "the machine confirms the retained queue row")
  await h.service.close()
})

for (const after of ["the message is already the next turn", "the message is about to be the next turn"]) test(`Send now reports nothing when the turn ended behind a refused message and ${after}`, async () => {
  const h = harness()
  const row = { id: "q", prompt: "reach the agent" }
  h.snapshot({ session: { id: "r", agents: [{ id: "a" }], prompt_states: { a: after.includes("already") ? { active_prompt: row, queued_prompts: [] } : { queued_prompts: [row] } } } })
  h.failNextQueue(Object.assign(new KernelRefusal("active turn settled before steering delivery"), { code: "prompt_steer_rejected" }))
  await h.service.sendQueued(agent, "q")
  assert.equal(h.service.settingRefusals.get().length, 0, "neither a warning nor a promise about a step that is over")
  assert.equal(h.service.queueChanges.get().length, 0, "no row is left as being sent")
  assert.equal(h.requests.filter(request => "SteerQueuedPrompt" in request).length, 1, "no duplicate delivery attempt")
  await h.service.close()
})

// Row 1832: pressed as the turn ends, the machine has already started the message and answers that it is no longer in the queue.
for (const now of ["running", "already answered"]) test(`Send now reports nothing when the machine no longer has the message in its queue because it is ${now}`, async () => {
  const h = harness()
  h.snapshot({ session: { id: "r", agents: [{ id: "a" }], prompt_states: { a: { active_prompt: now === "running" ? { id: "q" } : null, queued_prompts: [] } } } })
  if (now === "already answered") h.outline({ SessionHistoryOutline: { agents: [{ agent_id: "a", turns: [{ prompt_id: "q" }] }] } })
  h.failNextQueue(Object.assign(new Error("local transport `steer queued prompt` failed: queued prompt `q` was not found for agent `a`"), { code: "local_transport_error" }))
  await h.service.sendQueued(agent, "q")
  assert.equal(h.service.settingRefusals.get().length, 0, "the agent has the message: there is nothing to check")
  assert.equal(h.service.queueChanges.get().length, 0, "no row is left as being sent")
  assert.equal(h.requests.filter(request => "SteerQueuedPrompt" in request).length, 1, "no duplicate delivery attempt")
  await h.service.close()
})

for (const held of ["still queued", "nowhere"]) test(`Send now stays unconfirmed when the outcome is uncertain and the message is ${held}`, async () => {
  const h = harness()
  h.snapshot({ session: { id: "r", agents: [{ id: "a" }], prompt_states: { a: { active_prompt: { id: "running-now" }, queued_prompts: held === "still queued" ? [{ id: "q", prompt: "hello" }] : [] } } } })
  h.outline({ SessionHistoryOutline: { agents: [{ agent_id: "a", turns: [{ prompt_id: "running-now" }] }] } })
  h.failNextQueue(Object.assign(new Error("queued prompt has an uncertain steer outcome"), { code: "local_transport_error" }))
  await assert.rejects(h.service.sendQueued(agent, "q"), /uncertain steer outcome/)
  assert.deepEqual(h.service.settingRefusals.get().map(row => row.stays), ["steer"])
  await h.service.close()
})

test("Send now keeps an uncertain outcome separate from a confirmed queued prompt", async () => {
  const h = harness()
  h.snapshot({ session: { id: "r", agents: [{ id: "a" }], prompt_states: { a: { queued_prompts: [{ id: "q", prompt: "hello" }] } } } })
  let refuse = (_error: Error) => {}
  h.hold.queue = new Promise<void>((_resolve, reject) => { refuse = reject })
  const sending = h.service.sendQueued(agent, "q")
  await settle()
  refuse(new Error("connection closed before acknowledgement"))
  await assert.rejects(sending, /before acknowledgement/)
  assert.deepEqual(h.service.settingRefusals.get().map(row => row.stays), ["steer"])
  assert.equal(h.requests.filter(request => "SteerQueuedPrompt" in request).length, 1)
  await h.service.close()
})

test("Send now cannot promise queued delivery when the machine no longer has the prompt", async () => {
  const h = harness()
  let refuse = (_error: Error) => {}
  h.hold.queue = new Promise<void>((_resolve, reject) => { refuse = reject })
  const sending = h.service.sendQueued(agent, "q")
  await settle()
  refuse(new KernelRefusal("the selected queued prompt is gone"))
  await assert.rejects(sending, /prompt is gone/)
  assert.deepEqual(h.service.settingRefusals.get().map(row => row.stays), ["steer"])
  await h.service.close()
})

for (const borrowed of [false, true]) test(`Send now recovers an expired ${borrowed ? "borrowed" : "cached"} attachment before considering deferred delivery`, async () => {
  const h = harness()
  const state = { session: { id: "r", agents: [{ id: "a" }], prompt_states: { a: { queued_prompts: [{ id: "q", prompt: "reach the agent" }] } } } }
  h.snapshot(state)
  if (borrowed) h.held({ SessionState: state })
  h.answer({ QueuedPromptSteered: { prompt: { id: "q" }, session_id: "r" } })
  h.failNextQueue(new KernelRefusal("attachment was not found (code=attachment_not_found retryable=false)"))
  await h.service.sendQueued(agent, "q")
  const attempts = h.requests.filter(request => "SteerQueuedPrompt" in request).map(request => (request.SteerQueuedPrompt as { attachment_id: string }).attachment_id)
  assert.deepEqual(attempts, borrowed ? ["view-attachment", "view"] : ["view", "view-2"], "a proven admission refusal recovers the attachment and steers once")
  assert.equal(h.service.settingRefusals.get().length, 0, "a successful recovered steer is not called deferred")
  await h.service.close()
})

for (const outcome of ["delivered", "cancelled"]) test(`a deferred queue notice clears when its exact prompt is ${outcome}`, async () => {
  const h = harness()
  const room = (ids: string[], active = false) => recordedSessionStateReply({ session: { id: "r", agents: [{ id: "a" }], prompt_states: { a: { queued_prompts: ids.map(id => ({ id, prompt: id })), ...(ids.length > 0 || active ? { active_prompt: { id: active ? "q" : "running-now", status: "running" } } : {}) } } } })
  h.snapshot(room(["q", "other"]).SessionState)
  h.held(room(["q", "other"]))
  h.failNextQueue(Object.assign(new KernelRefusal("The provider cannot steer during this step."), { code: "prompt_steer_rejected" }))
  await h.service.sendQueued(agent, "q")
  assert.deepEqual(h.service.settingRefusals.get().map(row => row.stays), ["deferred"])
  h.roomChanged(room(["q"]))
  assert.equal(h.service.settingRefusals.get().length, 1, "removing a different queued prompt leaves this notice")
  h.roomChanged(room([], outcome === "delivered"))
  assert.equal(h.service.settingRefusals.get().length, 0, "authoritative delivery or cancellation ends the queued promise")
  await h.service.close()
})

for (const settled of ["while it waits", "before the answer"]) test(`Send now says a message the other machine has not confirmed still waits, until it leaves the queue ${settled}`, async () => {
  const h = harness()
  const room = (ids: string[]) => recordedSessionStateReply({ session: { id: "r", agents: [{ id: "a" }], prompt_states: { a: { active_prompt: { id: "running-now", status: "running" }, queued_prompts: ids.map(id => ({ id, prompt: id })) } } } })
  h.snapshot(room(["q"]).SessionState)
  h.held(room(["q"]))
  let refuse = (_error: Error) => {}
  h.hold.queue = new Promise<void>((_resolve, reject) => { refuse = reject })
  const sending = h.service.sendQueued(agent, "q")
  await settle()
  if (settled === "before the answer") h.roomChanged(room([]))
  refuse(Object.assign(new KernelRefusal("The other machine has not confirmed this message yet."), { code: "prompt_steer_waiting" }))
  await sending
  assert.deepEqual(h.service.settingRefusals.get().map(row => row.stays), settled === "before the answer" ? [] : ["waiting"])
  assert.equal(h.service.queueChanges.get().length, 0, "the row is an ordinary queue row again")
  h.roomChanged(room([]))
  assert.equal(h.service.settingRefusals.get().length, 0, "the notice ends with the message")
  assert.equal(h.requests.filter(request => "SteerQueuedPrompt" in request).length, 1, "it is never sent twice")
  await h.service.close()
})

test("a deferred queue notice clears on a fresh queue read when no Room is held", async () => {
  const h = harness()
  h.snapshot({ session: { id: "r", agents: [{ id: "a" }], prompt_states: { a: { active_prompt: { id: "running-now" }, queued_prompts: [{ id: "q", prompt: "q" }] } } } })
  h.failNextQueue(Object.assign(new KernelRefusal("The provider cannot steer during this step."), { code: "prompt_steer_rejected" }))
  await h.service.sendQueued(agent, "q")
  assert.equal(h.service.settingRefusals.get().length, 1)
  h.snapshot({ session: { id: "r", agents: [{ id: "a" }], prompt_states: { a: { queued_prompts: [] } } } })
  assert.deepEqual(await h.service.queue(agent), [])
  assert.equal(h.service.settingRefusals.get().length, 0)
  await h.service.close()
})

test("Send now keeps a structured transport error unconfirmed even while its blocked prompt remains queued", async () => {
  const h = harness()
  h.snapshot({ session: { id: "r", agents: [{ id: "a" }], prompt_states: { a: { queued_prompts: [{ id: "q", prompt: "q" }] } } } })
  const error = Object.assign(new KernelRefusal("remote steer acknowledgement lost; item blocked"), { code: "transport_error" })
  h.failNextQueue(error)
  await assert.rejects(h.service.sendQueued(agent, "q"), error)
  assert.deepEqual(h.service.settingRefusals.get().map(row => row.stays), ["steer"])
  assert.equal(h.requests.filter(request => "SteerQueuedPrompt" in request).length, 1, "an uncertain steer is never resent")
  await h.service.close()
})

for (const outcome of ["delivered", "cancelled"]) test(`a deferred queue notice stays cleared when ${outcome} arrives during confirmation`, async () => {
  const h = harness()
  const room = (queued: boolean) => recordedSessionStateReply({ session: { id: "r", agents: [{ id: "a" }], prompt_states: { a: { queued_prompts: queued ? [{ id: "q", prompt: "q" }] : [], ...(queued ? { active_prompt: { id: "running-now", status: "running" } } : outcome === "delivered" ? { active_prompt: { id: "q", status: "running" } } : {}) } } } })
  h.held(room(true))
  h.snapshot(room(true).SessionState)
  h.failNextQueue(Object.assign(new KernelRefusal("current step cannot steer"), { code: "prompt_steer_rejected" }))
  let confirm = () => {}
  h.hold.state = new Promise<void>(resolve => { confirm = resolve })
  const sending = h.service.sendQueued(agent, "q")
  await settle()
  assert.ok(h.requests.some(request => "GetSessionState" in request), "confirmation read is pending with the older queued snapshot")
  h.roomChanged(room(false))
  confirm()
  await sending
  assert.equal(h.service.settingRefusals.get().length, 0, "a newer authoritative update prevents a stale queued promise")
  assert.equal(h.service.queueChanges.get().length, 0)
  await h.service.close()
})

test("WT-07 only a rejected expired attachment permits one reattach and resend", async () => {
  const h = harness()
  h.failNextSubmit(new Error("attachment was not found (code=attachment_not_found retryable=false)"))
  await h.service.submit({ kind: "agent", source: "window", agent }, "hello", [])
  const requests = h.requests.filter(request => "SubmitPrompt" in request).map(request => request.SubmitPrompt as Record<string, unknown>)
  assert.deepEqual(requests.map(request => request.attachment_id), ["view", "view-2"])
  assert.equal(h.requests.filter(request => "AttachSessionView" in request).length, 2)
  assert.deepEqual(h.service.pending.get().map(row => row.state), ["accepted"], "the started prompt stays until the transcript shows it")
  await h.service.close()
  const uncertain = harness()
  uncertain.failNextSubmit(new Error("connection closed before acknowledgement"))
  await assert.rejects(uncertain.service.submit({ kind: "agent", source: "window", agent }, "keep this draft", []), /before acknowledgement/)
  assert.equal(uncertain.requests.filter(request => "SubmitPrompt" in request).length, 1)
  await uncertain.service.close()
  const unavailable = harness()
  for (let i = 0; i < 2; i++) unavailable.failNextSubmit(new Error("attachment was not found (code=attachment_not_found retryable=false)"))
  await assert.rejects(unavailable.service.submit({ kind: "agent", source: "window", agent }, "keep", []), /attachment_not_found/)
  assert.equal(unavailable.requests.filter(request => "SubmitPrompt" in request).length, 2)
  assert.equal(unavailable.requests.filter(request => "AttachSessionView" in request).length, 2)
  await unavailable.service.close()
})
test("WT-07 pausing a goal uses its canonical id and revision without shared focus", async () => {
  const h = harness()
  h.snapshot({ session: { id: "r", agents: [{ id: "a" }], agent_work: [{ agent_id: "other", revision: 3, state: "blocked", goal: { id: "other-goal", paused: false } }, { agent_id: "a", revision: 7, state: "blocked", goal: { id: "goal:a", paused: false } }] } })
  h.answer({ AgentWorkUpdated: { session_id: "r" } })
  await h.service.pauseGoal(agent)
  assert.deepEqual(h.requests.find(request => "SubmitPrompt" in request), { SubmitPrompt: { session_id: "r", attachment_id: "view", target_agent_id: "a", prompt: "/goal pause goal:a 7", attachments: [] } })
  assert.ok(!h.requests.some(request => "FocusAgent" in request))
  h.snapshot({ session: { id: "r", agents: [{ id: "a" }], agent_work: [{ agent_id: "a", revision: 8, state: "blocked", goal: { id: "goal:a", paused: true } }] } })
  await assert.rejects(h.service.pauseGoal(agent), /no active goal/)
  await h.service.close()
})
test("WT-07 pausing a goal skips the agent's completed goal the machine lists next to its active one", async () => {
  const h = harness()
  h.snapshot({ session: { id: "r", agents: [{ id: "a" }], agent_work: [{ agent_id: "a", revision: 5, state: "completed", goal: { id: "goal:old", paused: false } }, { agent_id: "a", revision: 7, state: "working", goal: { id: "goal:a", paused: false } }] } })
  h.answer({ AgentWorkUpdated: { session_id: "r" } })
  await h.service.pauseGoal(agent)
  assert.equal((h.requests.find(request => "SubmitPrompt" in request)?.SubmitPrompt as { prompt: string }).prompt, "/goal pause goal:a 7")
  await h.service.close()
})
test("Row 1477 resumeGoal, editGoal, and cancelGoal send canonical goal id and revision without asking for raw IDs", async () => {
  const h = harness()
  h.snapshot({ session: { id: "r", agents: [{ id: "a" }], agent_work: [{ agent_id: "a", revision: 9, state: "blocked", reason: "Provider overloaded", goal: { id: "goal:work-1", objective: "Ship L21.1", paused: false } }] } })
  h.answer({ AgentWorkUpdated: { session_id: "r" } })
  await h.service.resumeGoal(agent, { id: "goal:work-1", revision: 9 })
  h.answer({ AgentWorkUpdated: { session_id: "r" } })
  await h.service.editGoal(agent, { id: "goal:work-1", revision: 10 }, "  Ship L21.1 with tests  ")
  h.answer({ AgentWorkUpdated: { session_id: "r" } })
  await h.service.cancelGoal(agent, { id: "goal:work-1", revision: 11 })
  const prompts = h.requests
    .filter(request => "SubmitPrompt" in request)
    .map(request => {
      const p = request.SubmitPrompt as { target_agent_id: string; prompt: string }
      return { target_agent_id: p.target_agent_id, prompt: p.prompt }
    })
  assert.deepEqual(prompts, [
    { target_agent_id: "a", prompt: "/goal resume goal:work-1 9" },
    { target_agent_id: "a", prompt: "/goal edit goal:work-1 10 Ship L21.1 with tests" },
    { target_agent_id: "a", prompt: "/goal cancel goal:work-1 11" },
  ])
  await assert.rejects(
    h.service.editGoal(agent, { id: "goal:work-1", revision: 11 }, "   "),
    /objective/i,
  )
  await h.service.close()
})
test("UX-REQUEST-STORM configuration comes from the Room an open view holds and keeps current, and asks the machine only when none is open", async () => {
  const h = harness()
  const state = (model: string) => ({ session: { id: "r", agents: [{ id: "a", provider: "codex", model, effort: "low", execution_mode_override: "plan", permission_level_override: "yolo" }] } })
  h.snapshot(state("asked"))
  h.held({ SessionState: state("held") })
  assert.equal((await h.service.configuration(agent)).model, "held")
  assert.equal((await h.service.configuration(agent, true)).model, "held")
  assert.equal(h.requests.filter(request => "GetSessionState" in request || "AttachSessionView" in request).length, 0)
  h.held(null)
  assert.equal((await h.service.configuration(agent)).model, "asked")
  assert.equal(h.requests.filter(request => "GetSessionState" in request).length, 1)
  await h.service.close()
})
test("WT-07 configuration reads canonical overrides and inherited Room defaults", async () => {
  const h = harness()
  const profile = { id: "a", provider: "codex", model: "gpt-0-demo", effort: "low" }
  h.snapshot({ session: { id: "r", agents: [{ ...profile, execution_mode_override: "plan", permission_level_override: "yolo" }], agent_defaults: { execution_mode: "build", permission_level: "required" } } })
  assert.deepEqual(await h.service.configuration(agent), { move: null, accountProfile: "default", worktree: "", provider: "codex", model: "gpt-0-demo", effort: "low", mode: "plan", permission: "yolo" })
  h.snapshot({ session: { id: "r", agents: [{ ...profile, execution_mode_override: null, permission_level_override: null }], agent_defaults: { execution_mode: "plan", permission_level: "yolo" } } })
  assert.deepEqual(await h.service.configuration(agent), { move: null, accountProfile: "default", worktree: "", provider: "codex", model: "gpt-0-demo", effort: "low", mode: "plan", permission: "yolo" })
  h.snapshot({ session: { id: "r", agents: [{ ...profile, execution_mode_override: null, permission_level_override: null }], agent_defaults: { provider: "codex" } } })
  assert.deepEqual(await h.service.configuration(agent), { move: null, accountProfile: "default", worktree: "", provider: "codex", model: "gpt-0-demo", effort: "low", mode: "build", permission: "yolo" })
  h.snapshot({ session: { id: "r", agents: [{ ...profile, execution_mode_override: "unknown", permission_level_override: "yolo" }] } })
  await assert.rejects(h.service.configuration(agent), /did not return this agent’s mode and permissions/)
  await h.service.close()
})
test("UX-STOP-TURN reads which prompt is running for this agent from the session, and none when it is idle", async () => {
  const h = harness()
  h.snapshot({ session: { id: "r", agents: [{ id: "a" }], prompt_states: { a: { active_prompt: { id: "running", status: "Running" }, queued_prompts: [] }, other: { active_prompt: { id: "elsewhere" } } } } })
  assert.deepEqual(await h.service.activePrompt(agent), { id: "running", status: "Running" })
  h.snapshot({ session: { id: "r", agents: [{ id: "a" }], prompt_states: { a: { active_prompt: null, queued_prompts: [] } } } })
  assert.equal(await h.service.activePrompt(agent), null)
  h.snapshot({ session: { id: "r", agents: [{ id: "a" }] } })
  assert.equal(await h.service.activePrompt(agent), null)
  await h.service.close()
})
test("WT-07 reads this agent's canonical queue from the session", async () => {
  const h = harness()
  h.snapshot({ session: { id: "r", agents: [{ id: "a" }], prompt_states: { a: { queued_prompts: [{ id: "q", prompt: "Keep this queued" }] }, other: { queued_prompts: [{ id: "other", prompt: "Another agent" }] } } } })
  assert.deepEqual(await h.service.queue(agent), [{ id: "q", prompt: "Keep this queued" }])
  await h.service.close()
})
test("MP-08 a /sudo prompt waits for its connection's passkey feed instead of being refused", async () => {
  const h = harness()
  const sent = h.service.submit({ kind: "agent", source: "window", agent }, "/sudo deploy staging", [])
  await new Promise(resolve => setTimeout(resolve, 5))
  h.passkeyFeed()
  await sent
  assert.equal(h.requests.filter(request => "SubmitPrompt" in request).length, 1, "sent once, after the feed")
  await h.service.close()
})

test("WT-07 sends target and files through an attached machine view, without shared focus", async () => {
  const h = harness()
  const attachments = [{ url: "chariox-terminal://attachment/a", mime: "text/plain", filename: "a.txt", contents_base64: "aGk=" }]
  await h.service.submit({ kind: "agent", source: "window", agent }, "hello", attachments)
  assert.deepEqual(h.requests.find(request => "SubmitPrompt" in request), { SubmitPrompt: { session_id: "r", attachment_id: "view", target_agent_id: "a", prompt: "hello", attachments } })
  await h.service.close()
  assert.deepEqual(h.requests.at(-1), { DetachFromSession: { attachment_id: "view" } })
  assert.ok(!h.requests.some(request => "FocusAgent" in request))
  assert.equal(h.closed(), 1)
})
test("WT-07 workflow nodes resolve to their own current agent via ListWorkflows when SessionState only carries room_workflows", async () => {
  const h = harness()
  await h.service.submit({ kind: "workflowNode", node: { kernelId: agent.kernelId, sessionId: "r", nodeId: "n" } }, "steer", [])
  assert.deepEqual(h.requests.find(request => "ListWorkflows" in request), { ListWorkflows: { session_id: "r" } })
  assert.equal((h.requests.find(request => "SubmitPrompt" in request)?.SubmitPrompt as Record<string, unknown>).target_agent_id, "a")
  await assert.rejects(h.service.submit({ kind: "workflowNode", node: { kernelId: agent.kernelId, sessionId: "r", nodeId: "gone" } }, "steer", []), /no unambiguous node/)
  h.workflows([{ id: "w", nodes: [{ id: "n", agent_id: "missing-agent" }] }])
  await assert.rejects(h.service.submit({ kind: "workflowNode", node: { kernelId: agent.kernelId, sessionId: "r", workflowId: "w", nodeId: "n" } }, "steer", []), /no agent in the Room/)
  await h.service.close()
})
test("WT-10 workflow node choices use the machine's public label from ListWorkflows", async () => {
  const h = harness()
  h.snapshot({ room_workflows: { session_id: "r", workflow_count: 1, workflows: [{ workflow_id: "w" }] }, session: { id: "r", agents: [{ id: "a" }] } })
  h.workflows([{ id: "w", nodes: [{ id: "node-uuid", public_label: "Review", agent_id: "a" }] }])
  assert.deepEqual(await h.service.workflowNodes(agent, "w"), [{ id: "node-uuid", name: "Review", agentId: "a" }])
  assert.ok(!h.requests.some(request => "GetSessionState" in request), "workflowNodes reads ListWorkflows directly")
  await assert.rejects(h.service.workflowNodes(agent, "missing"), /no longer in the Room/)
  h.workflowsReply({})
  await assert.rejects(h.service.workflowNodes(agent, "w"), /did not return this Room's workflows/)
  await h.service.close()
})
test("WT-10 a canvas node prompt stays scoped to its Workflow when another graph reuses the node id", async () => {
  const h = harness()
  h.snapshot({ room_workflows: { session_id: "r", workflow_count: 2, workflows: [{ workflow_id: "w" }, { workflow_id: "second" }] }, session: { id: "r", agents: [{ id: "a" }, { id: "other" }] } })
  h.workflows([{ id: "w", nodes: [{ id: "n", agent_id: "a" }] }, { id: "second", nodes: [{ id: "n", agent_id: "other" }] }])
  await h.service.submit({ kind: "workflowNode", node: { ...agent, workflowId: "second", nodeId: "n" } }, "check", [])
  assert.equal((h.requests.find(request => "SubmitPrompt" in request)?.SubmitPrompt as Record<string, unknown>).target_agent_id, "other")
  await assert.rejects(h.service.submit({ kind: "workflowNode", node: { kernelId: agent.kernelId, sessionId: "r", nodeId: "n" } }, "check", []), /no unambiguous node/)
  await h.service.close()
})
test("WT-07 rejection detaches and closes and is never reported as sent", async () => {
  const h = harness(); h.refuse()
  await assert.rejects(h.service.submit({ kind: "roomDefault", agent }, "keep", []), /did not confirm/)
  await h.service.close()
  assert.deepEqual(h.requests.at(-1), { DetachFromSession: { attachment_id: "view" } })
  assert.equal(h.closed(), 1)
})
test("WT-07 an unresolved target never connects or sends", async () => {
  const h = harness()
  await assert.rejects(h.service.submit({ kind: "newRoom", kernelId: null }, "keep", []), /create a Room/)
  assert.deepEqual(h.requests, [])
})

test("WT-07 input is visible as pending before the machine replies and rejection removes it", async () => {
  const h = harness()
  // A ready view uses the already opened kernel link. Delay only the actual send.
  const original = h.service.submit
  h.refuse()
  const submission = original({ kind: "agent", source: "window", agent }, "pending input", [])
  assert.equal(h.service.pending.get()[0]?.text, "pending input")
  assert.equal(h.service.pending.get()[0]?.state, "sending")
  await assert.rejects(submission, /did not confirm/)
  assert.deepEqual(h.service.pending.get(), [])
  await h.service.close()
})

test("WT-07 a started prompt stays visible, with its turn id, until the transcript shows it; a queued one, with its queue id, until the Room's queue lists it", async () => {
  const h = harness()
  await h.service.prepare({ kind: "roomDefault", agent })
  await h.service.submit({ kind: "roomDefault", agent }, "hello", [])
  assert.equal(h.requests.filter(request => "AttachSessionView" in request).length, 1)
  assert.deepEqual(h.service.pending.get().map(row => [row.text, row.state, row.promptId]), [["hello", "accepted", "p"]])
  await h.service.close()
  assert.deepEqual(h.service.pending.get(), [], "closing the service ends every row and its timer")
  const queued = harness()
  queued.answer({ PromptSubmitted: { session_id: "r", outcome: { Queued: { prompt: { id: "q" } } } } })
  await queued.service.submit({ kind: "agent", source: "window", agent }, "later", [])
  assert.deepEqual(queued.service.pending.get().map(row => [row.text, row.state, row.promptId]), [["later", "queued", "q"]], "a queued prompt stays the person's until the Room's queue lists it")
  await queued.service.close()
})

test("WT-07 wait entry creates a native schedule for the explicit target without a provider turn", async () => {
  for (const [command, kind, seconds, prompt] of [["/wait-in 10 Check build", "once", 600, "Check build"], ["/wait-every 0.05", "every", 3, null]] as const) {
    const h = harness()
    h.answer({ AgentTriggerCreated: { trigger: { id: "schedule-1", agent_id: "a", source: { kind: "schedule", trigger: { kind: "interval", every_seconds: seconds }, repeat: kind, overlap_policy: "skip" } }, session: { id: "r" } } })
    await h.service.submit({ kind: "workflowNode", node: { kernelId: agent.kernelId, sessionId: "r", nodeId: "n" } }, command, [])
    assert.deepEqual(h.requests.find(request => "CreateAgentTrigger" in request), { CreateAgentTrigger: { session_id: "r", agent_id: "a", source: { kind: "schedule", trigger: { kind: "interval", every_seconds: seconds }, repeat: kind, overlap_policy: "skip", ...(kind === "every" ? { max_runs: null } : {}) }, busy_policy: "queue", ...(prompt ? { prompt } : {}) } })
    assert.ok(!h.requests.some(request => "SubmitPrompt" in request || "FocusAgent" in request))
    assert.deepEqual(h.service.pending.get(), [])
    await h.service.close()
  }
  for (const command of ["/wait-in", "/wait-in 10m Check build", "/wait-every 0", "/wait-in Infinity", "/wait-in 1e100"]) {
    const h = harness()
    await assert.rejects(h.service.submit({ kind: "agent", source: "window", agent }, command, []), /usage:/)
    assert.ok(!h.requests.some(request => "SubmitPrompt" in request || "CreateAgentTrigger" in request))
    await h.service.close()
  }
  const h = harness()
  await assert.rejects(h.service.submit({ kind: "agent", source: "window", agent }, "/wait-in 10", [{ url: "x", mime: "text/plain", filename: "proof" }]), /attachments/)
  assert.ok(!h.requests.some(request => "SubmitPrompt" in request || "CreateAgentTrigger" in request))
  h.answer({ AgentTriggerCreated: { session: { id: "other" }, trigger: { id: "s", agent_id: "a" } } })
  await assert.rejects(h.service.submit({ kind: "agent", source: "window", agent }, "/wait-in 10", []), /did not confirm/)
  await h.service.close()
})
test("WT-07 a link whose first connection failed is replaced by the next send", async () => {
  let status: KernelLinkStatus = { state: "connecting" }
  const opened: string[] = []
  const closed: string[] = []
  const open = (): KernelLink => {
    const name = `link-${opened.length + 1}`
    opened.push(name)
    const own = name === "link-1" ? () => status : () => ({ state: "ready", protocol: 572 }) as KernelLinkStatus
    return {
      kernelId: "k" as KernelId, status: own, onStatus: () => () => {}, onEvent: () => () => {}, watchRoomList: async () => {}, watchResources: async () => [],
    watchSession: async () => {}, unwatchSession: async () => {},
      close: async () => { closed.push(name) },
      async send<T>() { if (own().state === "unreachable") throw new Error("could not reach the relay"); return recordedSessionStateReply({ session: { id: "r", agents: [{ id: "a" }] } }) as T },
    }
  }
  const service = startPromptService(open, noRooms)
  status = { state: "unreachable", reason: "relay refused" }
  await assert.rejects(service.queue(agent), /could not reach the relay/)
  assert.deepEqual(await service.queue(agent), [])
  assert.deepEqual(opened, ["link-1", "link-2"])
  assert.deepEqual(closed, ["link-1"])
  await service.close()
})


// dataplane UNREACHABLE-ACTION: a kernel that is down leaves its link unreachable; the prompt must neither hang on that link nor go out later.
test("dataplane a prompt sent while the machine is out of reach by evidence fails at once, keeps nothing pending and is never sent later", async () => {
  let status: KernelLinkStatus = { state: "unreachable", reason: "machine down" }
  const statusListeners = new Set<(status: KernelLinkStatus) => void>()
  const sent: KernelRequest[] = []
  const open = (): KernelLink => ({
    kernelId: "k" as KernelId, status: () => status, onStatus: listener => { statusListeners.add(listener); return () => { statusListeners.delete(listener) } }, onEvent: () => () => {}, watchRoomList: async () => {}, watchResources: async () => [],
    watchSession: async () => {}, unwatchSession: async () => {}, close: async () => {},
    async send<T>(request: KernelRequest) { sent.push(request); if (status.state !== "ready") return await new Promise<T>(() => {}); return { SessionViewAttached: { attachment: { id: "attachment", session_id: "r" } }, PromptSubmitted: { session_id: "r", outcome: { Queued: { prompt: { id: "p" } } } } } as T },
  })
  const service = startPromptService(open, noRooms, undefined, async () => { throw new Error("Could not reach studio. Try again when it is back.") })
  const started = Date.now()
  await assert.rejects(service.submit({ kind: "agent", source: "window", agent }, "hello", []), /Could not reach studio/)
  assert.ok(Date.now() - started < 1_000, "the evidence ends the wait at once")
  assert.deepEqual(service.pending.get(), [], "nothing is left saying it is being sent")
  status = { state: "ready", protocol: 572 }
  for (const listener of [...statusListeners]) listener(status)
  await new Promise(resolve => setTimeout(resolve, 20))
  assert.equal(sent.filter(request => "SubmitPrompt" in request).length, 0, "the failed prompt is not sent when the machine is back")
  await service.close()
})

test("prepared Prompt bar attachments keep one Room subscription until close", async () => {
  const h = harness(), target = { kind: "agent", source: "window", agent } as const
  const first = await h.service.prepare(target), second = await h.service.prepare(target)
  assert.equal(first?.attachmentId, second?.attachmentId)
  assert.deepEqual(h.lifecycle, ["watch:view"])
  await h.service.close()
  assert.deepEqual(h.lifecycle, ["watch:view", "unwatch:view", "detach:view", "close"])
})

test("closing during Prompt bar subscription waits and retires the late attachment", async () => {
  const h = harness(); let finish = () => {}
  h.hold.watch = new Promise<void>(resolve => { finish = resolve })
  const prepared = h.service.prepare({ kind: "agent", source: "window", agent })
  const rejected = assert.rejects(prepared, /connection changed/)
  for (let n = 0; n < 30; n++) await Promise.resolve()
  assert.deepEqual(h.lifecycle, ["watch:view"])
  const closing = h.service.close(); finish(); await rejected; await closing
  assert.deepEqual(h.lifecycle, ["watch:view", "unwatch:view", "detach:view", "close"])
})

test("a failed Prompt bar subscription retires its attachment before retry", async () => {
  const h = harness(); h.hold.failWatch = true
  await assert.rejects(h.service.prepare({ kind: "agent", source: "window", agent }), /Room subscription refused/)
  assert.deepEqual(h.lifecycle, ["watch:view", "unwatch:view", "detach:view"])
  h.hold.failWatch = false
  assert.equal((await h.service.prepare({ kind: "agent", source: "window", agent }))?.attachmentId, "view-2")
  await h.service.close()
  assert.deepEqual(h.lifecycle.slice(-4), ["watch:view-2", "unwatch:view-2", "detach:view-2", "close"])
})

test("closing after reconnect waits for the attachment retirement already in flight", async () => {
  const h = harness()
  await h.service.prepare({ kind: "agent", source: "window", agent })
  let finishUnwatch = () => {}
  h.hold.unwatch = new Promise<void>(resolve => { finishUnwatch = resolve })
  h.emitStatus({ state: "reconnecting", reason: "fixture disconnect" })
  for (let n = 0; n < 30; n++) await Promise.resolve()
  assert.deepEqual(h.lifecycle, ["watch:view", "unwatch:view"])
  const closing = h.service.close()
  try {
    for (let n = 0; n < 30; n++) await Promise.resolve()
    assert.equal(h.closed(), 0, "close must drain retirement removed from the attachment map")
    assert.deepEqual(h.lifecycle, ["watch:view", "unwatch:view"])
    finishUnwatch()
    await closing
    assert.deepEqual(h.lifecycle, ["watch:view", "unwatch:view", "detach:view", "close"])
  } finally {
    finishUnwatch()
    await closing
  }
})

test("profile choosers use machine choices and send only the selected override", async () => {
  const h = harness()
  h.snapshot({ session: { id: "r", agents: [{ id: "a", provider: "codex", model: "gpt-0-demo", account_profile: "work" }] } })
  h.answer({ AgentProfileUpdated: { session: { id: "r" }, agent: { id: "a" } } })
  await h.service.updateProfile(agent, { accountProfile: "personal" })
  assert.deepEqual(h.requests.find(request => "UpdateAgentProfile" in request), { UpdateAgentProfile: { session_id: "r", agent_id: "a", provider: null, account_profile: "personal", model: null, effort: null, clear_effort: false } })
  await h.service.updateProfile(agent, { effort: "" })
  assert.equal((h.requests.filter(request => "UpdateAgentProfile" in request).at(-1)!.UpdateAgentProfile as { clear_effort: boolean }).clear_effort, true)
  h.refuse()
  await assert.rejects(h.service.deleteAgent(agent), /did not confirm deleting/)
  await h.service.close()
})

// UI-OPTIMISTIC-01 (R2 live, 2026-11-19: the field kept the old value 0.4-13 s): a chosen setting shows at once, everywhere the
// agent's settings are read, while the kernel's answer is on its way; the read after the answer settles it.
test("O1 a chosen setting shows at once while the machine's answer is on its way, and the read after it settles it", async () => {
  const h = harness()
  h.snapshot({ session: { id: "r", agents: [{ id: "a", provider: "claude-headless", model: "haiku", effort: "low", execution_mode_override: "build", permission_level_override: "required" }] } })
  const before = await h.service.configuration(agent)
  let answer = () => {}
  h.hold.settings = new Promise<void>(resolve => { answer = resolve })
  h.answer({ AgentProfileUpdated: { session: { id: "r" }, agent: { id: "a" } }, AgentConfigUpdated: { session: { id: "r" }, agent: { id: "a" } } })
  const changing = h.service.updateProfile(agent, { model: "sonnet" })
  const permission = h.service.setConfiguration(agent, undefined, "yolo")
  await settle()
  assert.equal(h.service.withPendingSettings(agent, before).model, "sonnet", "the new model shows before the machine answers")
  assert.equal(h.service.withPendingSettings(agent, before).permission, "yolo", "and so does the new permission")
  assert.equal(h.service.withPendingSettings(agent, before).effort, "low", "an untouched setting keeps its value")
  h.snapshot({ session: { id: "r", agents: [{ id: "a", provider: "claude-headless", model: "sonnet", effort: "low", execution_mode_override: "build", permission_level_override: "yolo" }] } })
  answer()
  await changing; await permission
  const after = await h.service.configuration(agent, true)
  await settle()
  assert.equal(h.service.pendingSettings.get().size, 0, "the read after the answer settles the change")
  assert.equal(h.service.withPendingSettings(agent, after).model, "sonnet")
  await h.service.close()
})

// A refusal goes back to what the agent has, visibly and in product words; the kernel's own sentence goes to the log only.
test("O2 a refused setting goes back to what the agent has and says so in product words", async () => {
  const h = harness()
  h.snapshot({ session: { id: "r", agents: [{ id: "a", provider: "claude-headless", model: "haiku", effort: "low" }] } })
  const before = await h.service.configuration(agent)
  let refuse = (_error: Error) => {}
  h.hold.settings = new Promise<void>((_resolve, reject) => { refuse = reject })
  const changing = h.service.updateProfile(agent, { model: "sonnet" })
  await settle()
  assert.equal(h.service.withPendingSettings(agent, before).model, "sonnet")
  refuse(new Error("local transport `update agent profile` failed: model sonnet is not available (code=model_unavailable)"))
  await assert.rejects(changing)
  assert.equal(h.service.withPendingSettings(agent, before).model, "haiku", "the field shows the agent's model again")
  const refusal = h.service.settingRefusals.get().find(row => row.agent.agentId === "a")
  assert.deepEqual(refusal && { field: refusal.field, stays: refusal.stays }, { field: "model", stays: "haiku" }, "the refusal names the setting and what it stays on")
  await h.service.close()
})

// O3 (UI-OPTIMISTIC-01): a setting the kernel takes while the agent's turn runs applies to its next turn; the new value shows at once
// with "applies after this turn" until the turn is over.
test("O3 a setting taken while the agent's turn runs is marked as applying after this turn", async () => {
  const h = harness()
  const working = recordedSessionStateReply({ session: { id: "r", agents: [{ id: "a", provider: "claude-headless", model: "haiku", effort: "low" }] }, agent_activity: { a: { status: "working", active_prompt_count: 1, active_turn: { prompt_id: "p1" } } } })
  h.held(working)
  h.snapshot(working.SessionState)
  await h.service.configuration(agent)
  h.answer({ AgentProfileUpdated: { session: { id: "r" }, agent: { id: "a" } } })
  await h.service.updateProfile(agent, { model: "sonnet" })
  assert.equal(h.service.appliesAfterTurn(agent, "model"), true, "the model applies after the running turn")
  assert.equal(h.service.appliesAfterTurn(agent, "effort"), false, "an untouched setting is not marked")
  h.held(recordedSessionStateReply({ replaceSession: working.SessionState.session, agent_activity: { a: { status: "idle", active_prompt_count: 0 } } }))
  await h.service.updateProfile(agent, { effort: "medium" })
  assert.equal(h.service.appliesAfterTurn(agent, "effort"), false, "a setting taken while the agent is idle applies at once")
  assert.equal(h.service.appliesAfterTurn(agent, "model"), false, "the turn is over: nothing is marked any more")
  await h.service.close()
})

// O4 (UI-OPTIMISTIC-01): a delete leaves at once and offers Undo; the kernel is asked only when the Undo has passed (it has no undelete).
test("O4 a deleted agent leaves at once, Undo brings it back with nothing sent, and the delete is sent once Undo has passed", async () => {
  const h = harness()
  const timers: (() => void)[] = []
  const service = startPromptService(h.open, noRooms, undefined, undefined, run => { timers.push(run); return () => { timers.splice(timers.indexOf(run), 1) } })
  h.answer({ AgentDestroyed: { session: { id: "r" }, agent: { id: "a" } } })
  service.deleteAgentWithUndo(agent)
  assert.equal(service.removedNow(agent), true, "the agent leaves at once")
  assert.equal(service.pendingDeletes.get().length, 1, "and Undo is offered")
  service.undoDelete(agent)
  assert.equal(service.removedNow(agent), false, "Undo brings it back")
  assert.equal(timers.length, 0, "its delete will not be sent")
  assert.equal(h.requests.filter(request => "DestroyAgent" in request).length, 0, "nothing reached the machine")
  service.deleteAgentWithUndo(agent)
  timers.shift()!()
  await settle()
  assert.equal(h.requests.filter(request => "DestroyAgent" in request).length, 1, "the delete is sent once Undo has passed")
  assert.equal(service.pendingDeletes.get().length, 0, "Undo is no longer offered")
  await service.close(); await h.service.close()
})

// O6 (UI-OPTIMISTIC-01): a choice shows only on the client that made it; another client of the same person sees the kernel's
// state, so it never shows a value that is then rolled back.
test("O6 another client never shows a setting that is pending or refused on this one", async () => {
  const h = harness()
  h.snapshot({ session: { id: "r", agents: [{ id: "a", provider: "claude-headless", model: "haiku", effort: "low" }] } })
  const other = startPromptService(h.open, noRooms)
  const before = await h.service.configuration(agent), seen = await other.configuration(agent)
  let refuse = (_error: Error) => {}
  h.hold.settings = new Promise<void>((_resolve, reject) => { refuse = reject })
  const changing = h.service.updateProfile(agent, { model: "sonnet" })
  await settle()
  assert.equal(h.service.withPendingSettings(agent, before).model, "sonnet", "this client shows its choice")
  assert.equal(other.withPendingSettings(agent, seen).model, "haiku", "the other client shows what the machine has")
  refuse(new Error("refused"))
  await assert.rejects(changing)
  assert.equal(other.withPendingSettings(agent, seen).model, "haiku")
  assert.equal(other.settingRefusals.get().length, 0, "and no refusal of someone else's choice")
  await other.close(); await h.service.close()
})

// Row 1856: the queue shows the request of an HTTP trigger as normal text; what is sent keeps the frame the agent reads it by.
for (const held of [true, false]) test(`an edited trigger request is sent inside its frame, ${held ? "with the Room open" : "read from the machine first"}`, async () => {
  const h = harness()
  const framed = (request: string) => `Answer guests.\n\n<chariox-trigger-input kind="http">\n${JSON.stringify({ input: { prompt: request } })}\n</chariox-trigger-input>`
  const state = { session: { id: "r", agents: [{ id: "a" }], prompt_states: { a: { queued_prompts: [{ id: "q", prompt: framed("A room"), prompt_origin: "http" }, { id: "own", prompt: framed("typed by the owner"), prompt_origin: "chariox" }] } } } }
  h.snapshot(state)
  if (held) h.held({ SessionState: state })
  const sent = async (id: string, text: string) => {
    await h.service.updateQueued(agent, id, text).catch(() => {})
    return (h.requests.filter(request => "UpdateQueuedPrompt" in request).at(-1)!.UpdateQueuedPrompt as { prompt: string }).prompt
  }
  assert.equal(await sent("q", "Two rooms"), framed("Two rooms"))
  assert.equal(await sent("own", "Two rooms"), "Two rooms", "a person's own prompt is sent as typed")
  await h.service.close()
})

test("an edited trigger request leaves the row to the Room once the Room has it, so a later edit by somebody else shows", async () => {
  const h = harness()
  const framed = (input: unknown) => `Answer guests.\n\n<chariox-trigger-input kind="http">\n${JSON.stringify({ input })}\n</chariox-trigger-input>`
  const room = (prompt: string) => recordedSessionStateReply({ session: { id: "r", agents: [{ id: "a" }], prompt_states: { a: { queued_prompts: [{ id: "q", prompt, prompt_origin: "http" }] } } } })
  h.answer({ QueuedPromptUpdated: { session_id: "r", prompt: { id: "q" } } })
  for (const [before, typed, after] of [[{ name: "Ben" }, " Two rooms ", { prompt: " Two rooms " }], [{ name: "Ben" }, "name: Ben", { name: "Ben" }]] as const) {
    h.held(room(framed(before)))
    await h.service.updateQueued(agent, "q", typed)
    h.roomChanged(room(framed({ prompt: "an older state" })))
    assert.deepEqual(h.service.queueChanges.get().map(change => change.prompt), [typed], "the typed text stays until the Room has it")
    h.roomChanged(room(framed(after)))
    assert.deepEqual(h.service.queueChanges.get(), [], "the Room's own row shows from here on")
  }
  await h.service.close()
})

// UI-OPTIMISTIC-01 (view-action baseline: room-work cancelQueued, sendQueued, updateQueued): a queued prompt that is removed, steered
// or edited shows that at once; a refusal takes the row back to what the kernel has and says so.
test("queued prompts: remove, steer and edit show at once, and a refusal brings the row back with a product-words line", async () => {
  const h = harness()
  let answer = () => {}
  h.hold.queue = new Promise<void>(resolve => { answer = resolve })
  h.answer({ QueuedPromptCancelled: { session: { id: "r" }, agent: { id: "a" } }, QueuedPromptSteered: { session: { id: "r" }, agent: { id: "a" } }, QueuedPromptUpdated: { session: { id: "r" }, agent: { id: "a" } } })
  const removing = h.service.cancelQueued(agent, "q1"), steering = h.service.sendQueued(agent, "q2"), editing = h.service.updateQueued(agent, "q3", "new text")
  await settle()
  const changes = h.service.queueChanges.get().map(change => [change.promptId, change.kind, change.prompt ?? null])
  assert.deepEqual(changes, [["q1", "cancel", null], ["q2", "steer", null], ["q3", "edit", "new text"]], "every change shows before the machine answers")
  answer(); await Promise.allSettled([removing, steering, editing])
  let refuse = (_error: Error) => {}
  h.hold.queue = new Promise<void>((_resolve, reject) => { refuse = reject })
  const refused = h.service.cancelQueued(agent, "q4")
  await settle()
  assert.ok(h.service.queueChanges.get().some(change => change.promptId === "q4"))
  refuse(new Error("local transport `cancel queued prompt` failed: the prompt already started (code=started)"))
  await assert.rejects(refused)
  assert.ok(!h.service.queueChanges.get().some(change => change.promptId === "q4"), "the row comes back")
  assert.deepEqual(h.service.settingRefusals.get().map(row => [row.field, row.stays]), [["queue", "cancel"]], "and the refusal is said")
  await h.service.close()
})

// UI-OPTIMISTIC-01 (view-action baseline: room-window spawnAgent): a new agent shows in the Room at once while the kernel creates it;
// a refusal takes it away and says so.
test("adding an agent shows at once, and a refusal takes it away and says so", async () => {
  const h = harness()
  const room = { kernelId: "k" as KernelId, sessionId: "r" }
  let answer = () => {}
  h.hold.spawn = new Promise<void>(resolve => { answer = resolve })
  h.answer({ AgentSpawned: { agent: { id: "a2", session_id: "r" } } })
  const adding = h.service.spawnAgent(room)
  await settle()
  assert.deepEqual(h.service.pendingSpawns.get().map(row => [row.room.sessionId, row.failed]), [["r", false]], "the new agent shows before the machine answers")
  answer()
  assert.equal((await adding).agentId, "a2")
  assert.equal(h.service.pendingSpawns.get().length, 0, "the machine's agent takes its place")
  let refuse = (_error: Error) => {}
  h.hold.spawn = new Promise<void>((_resolve, reject) => { refuse = reject })
  const refused = h.service.spawnAgent(room)
  await settle()
  refuse(new Error("the Room is at its agent limit"))
  await assert.rejects(refused)
  assert.deepEqual(h.service.pendingSpawns.get().map(row => row.failed), [true], "a refusal leaves only the line that says so")
  await h.service.close()
})

// UI-OPTIMISTIC-01 (view-action baseline: agent-settings setWorktree, prompt-workspace setWorkspace): a chosen worktree or workspace shows
// at once; a refusal (the kernel refuses a move during a turn) brings back where the agent is and says so.
test("a chosen worktree or workspace shows at once, and a refusal brings back where the agent is", async () => {
  const h = harness()
  h.snapshot({ session: { id: "r", workspace_id: "/work", worktree_id: "/work", agents: [{ id: "a", provider: "codex", model: "m" }] } })
  const before = await h.service.configuration(agent)
  let refuse = (_error: Error) => {}
  h.hold.settings = new Promise<void>((_resolve, reject) => { refuse = reject })
  const moving = h.service.setWorktree(agent, { kind: "existing", path: "/work/review" })
  await settle()
  assert.equal(h.service.withPendingSettings(agent, before).worktree, "/work/review", "the chosen worktree shows before the machine answers")
  refuse(new Error("the agent's turn is running"))
  await assert.rejects(moving)
  assert.equal(h.service.withPendingSettings(agent, before).worktree, "/work", "a refusal brings back where the agent is")
  assert.deepEqual(h.service.settingRefusals.get().map(row => [row.field, row.stays]), [["worktree", "/work"]])
  h.hold.settings = new Promise<void>((_resolve, reject) => { refuse = reject })
  const relocating = h.service.setWorkspace(agent, "/other", false)
  await settle()
  assert.equal(h.service.withPendingSettings(agent, before).workspaceId, "/other", "the chosen workspace shows at once")
  refuse(new Error("refused"))
  await assert.rejects(relocating)
  assert.equal(h.service.withPendingSettings(agent, before).workspaceId, "/work")
  await h.service.close()
})

test("a new worktree or created workspace shows its real path once the machine names it", async () => {
  const h = harness()
  h.snapshot({ session: { id: "r", workspace_id: "/work", worktree_id: "/work", agents: [{ id: "a" }] } })
  const before = await h.service.configuration(agent)
  h.answer({ WorkspaceWorktreeCreated: { worktree: { path: "/work-trees/fresh" } }, AgentConfigUpdated: { session: { id: "r" }, agent: { id: "a" } } })
  await h.service.setWorktree(agent, { kind: "create" })
  assert.equal(h.service.withPendingSettings(agent, before).worktree, "/work-trees/fresh", "the created worktree, not a placeholder, until a read settles it")
  h.answer({ WorkspaceDirectoryCreated: { directory: "/home/me/new-dir" }, AgentConfigUpdated: { session: { id: "r" }, agent: { id: "a" } } })
  await h.service.setWorkspace(agent, "~/new-dir", true)
  const shown = h.service.withPendingSettings(agent, before)
  assert.deepEqual([shown.workspaceId, shown.worktree], ["/home/me/new-dir", "/home/me/new-dir"], "the directory the machine created, not the typed path")
  await h.service.close()
})

test("a worktree change uses this agent's existing workspace and the selected machine path", async () => {
  const h = harness()
  h.snapshot({ session: { id: 'r', workspace_id: '/work', worktree_id: '/work/review', agents: [{ id: 'a' }] } })
  h.answer({ AgentConfigUpdated: { session: { id: 'r' }, agent: { id: 'a' } } })
  await h.service.setWorktree(agent, { kind: 'existing', path: '/work/other' })
  const request = h.requests.find(request => 'UpdateAgentConfig' in request)!.UpdateAgentConfig as Record<string, unknown>
  assert.equal(request.workspace_id, '/work')
  assert.equal(request.worktree_id, '/work/other')
  assert.equal(request.execution_mode, null)
  assert.equal(request.permission_level, null)
  await h.service.close()
})

test("a new worktree is created in the agent's workspace, then the agent moves to it", async () => {
  const h = harness()
  h.snapshot({ session: { id: 'r', workspace_id: '/work', worktree_id: '/work', agents: [{ id: 'a' }] } })
  h.answer({ WorkspaceWorktreeCreated: { worktree: { path: '/work-trees/fresh' } }, AgentConfigUpdated: { session: { id: 'r' }, agent: { id: 'a' } } })
  await h.service.setWorktree(agent, { kind: 'create' })
  const sent = h.requests.filter(request => 'CreateWorkspaceWorktree' in request || 'UpdateAgentConfig' in request)
  assert.deepEqual(sent.map(request => Object.keys(request)[0]), ['CreateWorkspaceWorktree', 'UpdateAgentConfig'])
  assert.deepEqual(sent[0]!.CreateWorkspaceWorktree, { workspace_id: '/work', path: null, branch: null, base_ref: null })
  const update = sent[1]!.UpdateAgentConfig as Record<string, unknown>
  assert.deepEqual([update.workspace_id, update.worktree_id], ['/work', '/work-trees/fresh'])
  await h.service.close()
})

test("a workspace change moves the agent to that directory's main checkout, creating the directory when asked", async () => {
  const h = harness()
  h.snapshot({ session: { id: 'r', workspace_id: '/work', worktree_id: '/work', agents: [{ id: 'a' }] } })
  h.answer({ WorkspaceDirectoryCreated: { directory: '/notes/new' }, AgentConfigUpdated: { session: { id: 'r' }, agent: { id: 'a' } } })
  await h.service.setWorkspace(agent, '/home/me/notes', false)
  await h.service.setWorkspace(agent, '/notes/new', true)
  const updates = h.requests.filter(request => 'UpdateAgentConfig' in request).map(request => request.UpdateAgentConfig as Record<string, unknown>)
  assert.deepEqual(updates.map(update => [update.workspace_id, update.worktree_id]), [['/home/me/notes', '/home/me/notes'], ['/notes/new', '/notes/new']])
  assert.deepEqual(h.requests.filter(request => 'CreateWorkspaceDirectory' in request).map(request => request.CreateWorkspaceDirectory), [{ path: '/notes/new' }])
  await h.service.close()
})


test("machine profile snapshots invalidate the Room settings and retire with the connection", async () => {
  const h = harness()
  h.snapshot({ session: { id: "r", agents: [{ id: "a", provider: "codex", model: "gpt-0-demo" }] } })
  await h.service.configuration(agent)
  h.emitEvent({ event: "session_snapshot", session_id: "r" } as import("../platform/kernel-link.js").KernelEventRecord)
  assert.deepEqual(h.service.configurationChanges.get(), { kernelId: "k", sessionId: "r" })
  await h.service.close()
  h.emitEvent({ event: "session_snapshot", session_id: "other" } as import("../platform/kernel-link.js").KernelEventRecord)
  assert.deepEqual(h.service.configurationChanges.get(), { kernelId: "k", sessionId: "r" })
})


test("hide checks the Room, agent and hidden flag the machine returns", async () => {
  const h = harness()
  h.emitStatus({ state: "ready", protocol: 700 })
  h.answer({ AgentHidden: { session: { id: "r" }, agent: { id: "a", hidden: true } } })
  await h.service.hideAgent(agent, true)
  assert.deepEqual(h.requests.at(-1), { HideAgent: { session_id: "r", agent_id: "a", hidden: true } })
  await assert.rejects(h.service.hideAgent(agent, false), /did not confirm hiding/)
  h.answer({ AgentHidden: { session: { id: "other" }, agent: { id: "a" } } })
  await assert.rejects(h.service.hideAgent(agent, false), /did not confirm hiding/)
  h.answer({ AgentHidden: { session: { id: "r" }, agent: { id: "a" } } })
  await h.service.hideAgent(agent, false)
})

test("moving an agent under another sends SetAgentParent and checks the parent the machine returns", async () => {
  const h = harness()
  h.emitStatus({ state: "ready", protocol: 700 })
  const successor = { ...agent, agentId: "s" }
  h.answer({ AgentParentChanged: { agent: { id: "a", parent_agent_id: { agent_id: "s" } } } })
  await h.service.setAgentParent(agent, successor)
  assert.deepEqual(h.requests.at(-1), { SetAgentParent: { session_id: "r", agent_id: "a", parent_agent_id: "s" } })
  // The kernel answered with another parent, or with another agent: nothing was moved as asked.
  h.answer({ AgentParentChanged: { agent: { id: "a", parent_agent_id: { agent_id: "x" } } } })
  await assert.rejects(h.service.setAgentParent(agent, successor), /did not confirm moving/)
  h.answer({ AgentParentChanged: { agent: { id: "other", parent_agent_id: { agent_id: "s" } } } })
  await assert.rejects(h.service.setAgentParent(agent, successor), /did not confirm moving/)
  // No parent makes it a Room agent.
  h.answer({ AgentParentChanged: { agent: { id: "a" } } })
  await h.service.setAgentParent(agent, null)
  assert.deepEqual(h.requests.at(-1), { SetAgentParent: { session_id: "r", agent_id: "a", parent_agent_id: null } })
})

test("adding an agent sends the machine's SpawnAgent for the Room and checks the agent it returns", async () => {
  const h = harness()
  h.answer({ AgentSpawned: { agent: { id: "new-agent", session_id: "r" } } })
  const spawned = await h.service.spawnAgent({ kernelId: agent.kernelId, sessionId: "r" })
  assert.equal(spawned.agentId, "new-agent")
  assert.deepEqual(h.requests.at(-1), { SpawnAgent: { session_id: "r", provider: null, alias: null, model: undefined, effort: null, execution_mode: null, permission_level: null, worktree_id: null, kernel_ref: null, worktree_placement: null } })
  assert.deepEqual(h.service.configurationChanges.get(), { kernelId: agent.kernelId, sessionId: "r" }, "the Room reads its agents again")
  h.answer({ AgentSpawned: { agent: { session_id: "r" } } })
  await assert.rejects(h.service.spawnAgent({ kernelId: agent.kernelId, sessionId: "r" }), /did not return the created agent/)
})

const runningPrompt = { session: { id: "r", agents: [{ id: "a" }], prompt_states: { a: { active_prompt: { id: "p", status: "Running" }, queued_prompts: [] } } } }
/** Row 868: an agent with no running turn, and what the kernel says its Stop ends. */
const parked = (stopEnds: readonly { kind: string; label: string }[]) => ({ session: { id: "r", agents: [{ id: "a" }], prompt_states: { a: { active_prompt: null, queued_prompts: [] } } }, agent_activity: { a: { liveness: { stop_ends: stopEnds } } } })
const ends = [{ kind: "sub_agent", label: "sub-agent tester" }, { kind: "declared", label: "wait deploy finishes" }] as const

// Row 816 (review 1868 P1 #2): a sub-agent's turn is not among its Room's prompt states; the sub-agents row's × names the turn
// the agent tree showed, so a turn that settled before the click never cancels its successor or the sub-agent's parked work.
test("row 816: stopping a sub-agent cancels exactly the turn the tree showed and checks its receipt", async () => {
  const h = harness()
  h.snapshot({ session: { id: "r", agents: [], prompt_states: {} } })
  h.answer({ PromptCancelled: { cancellation: { prompt: { id: "child-turn", target_agent_id: "a", status: "Cancelling" }, started_next: null } } })
  assert.deepEqual(await h.service.stopSubAgent(agent, "child-turn"), { startedNext: false, cancelledPromptId: "child-turn" })
  assert.deepEqual(h.requests.find(request => "CancelActivePrompt" in request), { CancelActivePrompt: { session_id: "r", attachment_id: "view", target_agent_id: "a", expected_prompt_id: "child-turn" } })
  h.answer({ PromptCancelled: { cancellation: { prompt: { id: "x", target_agent_id: "other" } } } })
  await assert.rejects(h.service.stopSubAgent(agent, "child-turn"), /did not confirm/)
})

test("UX-STOP-TURN stopping sends the machine's cancel for exactly this agent through the Room attachment and checks its receipt", async () => {
  const h = harness()
  h.snapshot(runningPrompt)
  h.answer({ PromptCancelled: { cancellation: { prompt: { id: "p", target_agent_id: "a", status: "Cancelling" }, started_next: null } } })
  assert.deepEqual(await h.service.stop(agent, turnOnlyStop), { startedNext: false, cancelledPromptId: "p" })
  assert.deepEqual(h.requests.find(request => "CancelActivePrompt" in request), { CancelActivePrompt: { session_id: "r", attachment_id: "view", target_agent_id: "a", expected_prompt_id: "p" } })
  assert.ok(!h.requests.some(request => "FocusAgent" in request), "stopping never moves shared focus")
  assert.ok(h.timeouts[0] !== undefined && h.timeouts[0] <= 15_000, "a machine that never answers is reported within seconds")
  h.answer({ PromptCancelled: { cancellation: { prompt: { id: "p", target_agent_id: "a" }, started_next: { id: "q" } } } })
  assert.deepEqual(await h.service.stop(agent, turnOnlyStop), { startedNext: true, cancelledPromptId: "p" }, "a queued prompt the machine went on to")
  h.answer({ PromptCancelled: { cancellation: { prompt: { id: "p", target_agent_id: "other" } } } })
  await assert.rejects(h.service.stop(agent, turnOnlyStop), /did not confirm/)
  h.answer({ PromptCancelled: { cancellation: { prompt: { target_agent_id: "a" }, started_next: null } } })
  await assert.rejects(h.service.stop(agent, turnOnlyStop), /did not confirm/)
  h.answer({})
  await assert.rejects(h.service.stop(agent, turnOnlyStop), /did not confirm/)
  h.refuseCancel(new KernelRefusal("This agent has no running turn (code=no_active_prompt retryable=false)"))
  await assert.rejects(h.service.stop(agent, turnOnlyStop), error => error instanceof KernelRefusal && !(error instanceof StopUnconfirmed) && /no running turn/.test(error.message))
  await h.service.close()
})

const idleRoom = { session: { id: "r", agents: [{ id: "a" }], prompt_states: { a: { active_prompt: null, queued_prompts: [] } } } }
const target = { kind: "agent", source: "explicit", agent } as const
/** A prompt whose agent is still starting: the machine has it and holds its answer. */
async function startingPrompt() {
  const h = harness()
  let release = () => {}
  h.snapshot(idleRoom)
  h.hold.submit = new Promise<void>(resolve => { release = resolve })
  const sent = h.service.submit(target, "Add up the list", []).then(() => "sent", (error: Error) => error.message)
  await settle()
  return { h, sent, release }
}
const cancels = (h: ReturnType<typeof harness>) => h.requests.filter(request => "CancelActivePrompt" in request).map(request => (request.CancelActivePrompt as { expected_prompt_id?: string }).expected_prompt_id ?? null)

test("row 2067 an agent counts as starting from the moment its prompt left until the machine answers; a command starts none", async () => {
  const { h, sent, release } = await startingPrompt()
  assert.equal(promptStarting(h.service.pending.get(), agent), true)
  assert.equal(promptStarting(h.service.pending.get(), { ...agent, agentId: "other" }), false)
  release()
  assert.equal(await sent, "sent")
  assert.equal(promptStarting(h.service.pending.get(), agent), false, "the machine's answer ends the start")
  h.hold.submit = new Promise<void>(() => {})
  void h.service.submit(target, "/goal pause g 1", []).catch(() => {})
  await settle()
  assert.equal(promptStarting(h.service.pending.get(), agent), false)
})

test("row 2067 a Stop during the start is sent without a prompt id; the turn that is over when the machine answers the prompt is not stopped again", async () => {
  const { h, sent, release } = await startingPrompt()
  h.cancelAnswers.push({ AgentWorkUpdated: { session_id: "r", agent_id: "a" } })
  const stopped = h.service.stop(agent, { turn: true, ends: [] })
  await settle()
  assert.deepEqual(cancels(h), [null])
  assert.equal(promptStarting(h.service.pending.get(), agent), true, "the machine's answer to the Stop alone does not say that the start is over")
  release()
  assert.equal(await sent, "sent")
  assert.deepEqual(await stopped, { startedNext: false, cancelledPromptId: "p" })
  assert.deepEqual(cancels(h), [null])
  await h.service.close()
})

test("row 2067 a Stop the machine had nothing to stop for yet ends the turn as soon as the machine names it", async () => {
  const { h, sent, release } = await startingPrompt()
  h.cancelAnswers.push({ NothingToStop: { session_id: "r", agent_id: "a" } }, { PromptCancelled: { cancellation: { prompt: { id: "p", target_agent_id: "a", status: "Cancelling" }, started_next: null } } })
  const stopped = h.service.stop(agent, { turn: true, ends: [] })
  await settle()
  h.snapshot(runningPrompt)
  release()
  assert.equal(await sent, "sent")
  assert.deepEqual(await stopped, { startedNext: false, cancelledPromptId: "p" })
  assert.deepEqual(cancels(h), [null, "p"], "first without an id, then exactly the turn that started")
  await h.service.close()
})

test("row 2067 a Stop with no answer in time holds until the start is over", async () => {
  const { h, sent, release } = await startingPrompt()
  h.refuseCancel(new Error("The machine did not answer in time."))
  const stopped = h.service.stop(agent, { turn: true, ends: [] })
  await settle()
  release()
  assert.equal(await sent, "sent")
  assert.deepEqual(await stopped, { startedNext: false, cancelledPromptId: "p" })
  assert.deepEqual(cancels(h), [null])
  await h.service.close()
})

test("row 2067 a stopped prompt that the machine put in the queue is taken out of it", async () => {
  const { h, sent, release } = await startingPrompt()
  h.cancelAnswers.push({ NothingToStop: { session_id: "r", agent_id: "a" } })
  const stopped = h.service.stop(agent, { turn: true, ends: [] })
  await settle()
  h.answer({ PromptSubmitted: { session_id: "r", outcome: { Queued: { prompt: { id: "q" } } } }, QueuedPromptCancelled: { session_id: "r", prompt: { id: "q" } } })
  release()
  assert.equal(await sent, "sent")
  assert.deepEqual(await stopped, { startedNext: false, cancelledPromptId: null })
  assert.deepEqual(h.requests.filter(request => "CancelQueuedPrompt" in request), [{ CancelQueuedPrompt: { session_id: "r", attachment_id: "view", target_agent_id: "a", prompt_id: "q" } }])
  assert.deepEqual(cancels(h), [null], "the turn that runs before it is left alone")
  await h.service.close()
})

/** The machine's answer to a Stop that did not name the turn it found, or whose list no longer fits; it cancelled nothing. */
const scopeAnswer = (list: readonly { kind: string; label: string }[]) => ({ StopScopeChanged: { session_id: "r", agent_id: "a", stop_ends: list, active_prompt_id: "p" } })
const waiting = (state: { session: object }) => ({ ...state, agent_activity: { a: { liveness: { stop_ends: ends } } } })

test("row 2067 a start that ends before the machine comes to the Stop: with the list as approved the turn is stopped by its id, and nobody is asked again", async () => {
  const { h, sent, release } = await startingPrompt()
  h.emitStatus({ state: "ready", protocol: 1024 })
  h.snapshot(waiting(idleRoom))
  h.cancelAnswers.push(scopeAnswer([...ends].reverse()), { PromptCancelled: { cancellation: { prompt: { id: "p", target_agent_id: "a", status: "Cancelling" }, started_next: null } } })
  const stopped = h.service.stop(agent, { turn: true, ends })
  await settle()
  h.snapshot(waiting(runningPrompt))
  release()
  assert.equal(await sent, "sent")
  assert.deepEqual(await stopped, { startedNext: false, cancelledPromptId: "p" })
  assert.deepEqual(cancels(h), [null, "p"])
  await h.service.close()
})

test("row 2067 a list that changed during the start is asked about, whichever of the two Stops meets it", async () => {
  const fewer = ends.slice(0, 1), asksAboutFewer = (error: unknown) => error instanceof StopScopeChanged && JSON.stringify(error.scope) === JSON.stringify({ turn: true, ends: fewer })
  const first = await startingPrompt()
  first.h.emitStatus({ state: "ready", protocol: 1024 })
  first.h.snapshot(waiting(idleRoom))
  first.h.cancelAnswers.push(scopeAnswer(fewer))
  await assert.rejects(first.h.service.stop(agent, { turn: true, ends }), asksAboutFewer)
  assert.deepEqual(cancels(first.h), [null])

  const { h, release } = await startingPrompt()
  h.emitStatus({ state: "ready", protocol: 1024 })
  h.snapshot(waiting(idleRoom))
  h.cancelAnswers.push(scopeAnswer(ends), scopeAnswer(fewer))
  const stopped = assert.rejects(h.service.stop(agent, { turn: true, ends }), asksAboutFewer)
  await settle()
  h.snapshot(waiting(runningPrompt))
  release()
  await stopped
  assert.deepEqual(cancels(h), [null, "p"])
  await h.service.close()
})

test("row 2067 a stopped prompt whose answer was lost: a turn that runs all the same is said, none is a Stop that is through", async () => {
  for (const runs of [true, false]) {
    const { h, sent, release } = await startingPrompt()
    h.cancelAnswers.push({ NothingToStop: { session_id: "r", agent_id: "a" } })
    const stopped = h.service.stop(agent, { turn: true, ends: [] }).then(result => result, (error: Error) => error.message)
    await settle()
    h.failNextSubmit(new Error("Connection changed before the kernel confirmed this command."))
    if (runs) h.snapshot(runningPrompt)
    release()
    assert.match(await sent, /Connection changed/)
    if (runs) assert.match(String(await stopped), /did not confirm the stop/)
    else assert.deepEqual(await stopped, { startedNext: false, cancelledPromptId: null })
    await h.service.close()
  }
})

test("row 2067 a refused Stop, and a start that fails by itself after a Stop, are still said", async () => {
  const refused = await startingPrompt()
  refused.h.refuseCancel(new KernelRefusal("Not allowed (code=forbidden retryable=false)"))
  await assert.rejects(refused.h.service.stop(agent, { turn: true, ends: [] }), /Not allowed/)

  const { h, sent, release } = await startingPrompt()
  h.cancelAnswers.push({ NothingToStop: { session_id: "r", agent_id: "a" } })
  const stopped = h.service.stop(agent, { turn: true, ends: [] })
  await settle()
  h.failNextSubmit(new KernelRefusal("The provider is signed out (code=signed_out retryable=false)"))
  release()
  assert.match(await sent, /signed out/)
  assert.deepEqual(await stopped, { startedNext: false, cancelledPromptId: null })
  assert.deepEqual(h.service.pending.get(), [])
})

test("UX-STOP-TURN a Stop with no answer names the prompt it targeted", async () => {
  const h = harness()
  h.snapshot(runningPrompt)
  h.refuseCancel(new Error("websocket closed"))
  await assert.rejects(h.service.stop(agent, turnOnlyStop), error => error instanceof StopUnconfirmed && error.promptId === "p")
  await h.service.close()
})

test("UX-STOP-TURN row 868 a Stop of an agent with no running turn sends the machine's cancel without a prompt fence when it lists what the person approved", async () => {
  const h = harness()
  h.snapshot(parked(ends))
  h.answer({ AgentTaskUpdated: { session_id: "r", task: { task_id: "t", agent_id: "a", state: "cancelled" } } })
  assert.deepEqual(await h.service.stop(agent, { turn: false, ends }), { startedNext: false, cancelledPromptId: null })
  assert.deepEqual(h.requests.filter(request => "CancelActivePrompt" in request), [{ CancelActivePrompt: { session_id: "r", attachment_id: "view", target_agent_id: "a" } }])
  h.answer({ NothingToStop: { session_id: "r", agent_id: "a" } })
  assert.deepEqual(await h.service.stop(agent, { turn: false, ends }), { startedNext: false, cancelledPromptId: null }, "nothing left to end is a Stop the machine took")
  h.answer({ AgentTaskUpdated: { session_id: "r", task: { task_id: "t", agent_id: "other", state: "cancelled" } } })
  await assert.rejects(h.service.stop(agent, { turn: false, ends }), /did not confirm/)
  await h.service.close()
})

test("UX-STOP-TURN row 868 a Stop pressed for a turn alone never ends what that turn left waiting: the turn parked work before the read, so nothing is sent", async () => {
  const h = harness()
  h.snapshot(parked(ends))
  await assert.rejects(h.service.stop(agent, turnOnlyStop), error => error instanceof StopScopeChanged && error.scope.turn === false && error.scope.ends.length === 2)
  assert.equal(h.requests.filter(request => "CancelActivePrompt" in request).length, 0)
  h.snapshot(parked([]))
  assert.deepEqual(await h.service.stop(agent, turnOnlyStop), { startedNext: false, cancelledPromptId: null }, "a turn that ended leaving nothing is a Stop with nothing to do")
  assert.equal(h.requests.filter(request => "CancelActivePrompt" in request).length, 0, "and nothing is sent for it either: a machine without stop_ends never gets an unfenced Stop")
  await h.service.close()
})

test("UX-STOP-TURN row 868 a confirmed Stop of waits sends nothing when the waits changed or a turn started before the read, and says what to confirm now", async () => {
  const h = harness()
  const more = [...ends, { kind: "command", label: "cargo build" }]
  h.snapshot(parked(more))
  await assert.rejects(h.service.stop(agent, { turn: false, ends }), error => error instanceof StopScopeChanged && JSON.stringify(error.scope) === JSON.stringify({ turn: false, ends: more }))
  h.snapshot({ ...parked(ends), session: { id: "r", agents: [{ id: "a" }], prompt_states: { a: { active_prompt: { id: "woken", status: "Running" }, queued_prompts: [] } } } })
  await assert.rejects(h.service.stop(agent, { turn: false, ends }), error => error instanceof StopScopeChanged && error.scope.turn && error.scope.ends.length === 2)
  assert.equal(h.requests.filter(request => "CancelActivePrompt" in request).length, 0)
  await h.service.close()
})

test("UX-STOP-TURN row 868 the approved waits in another order are the same list, as the machine compares it; an item added or gone is not", async () => {
  const h = harness()
  const [subAgent, declared] = ends
  h.snapshot(parked([declared, subAgent]))
  h.answer({ AgentTaskUpdated: { session_id: "r", task: { task_id: "t", agent_id: "a", state: "cancelled" } } })
  assert.deepEqual(await h.service.stop(agent, { turn: false, ends }), { startedNext: false, cancelledPromptId: null }, "reordered: the Stop goes")
  assert.equal(h.requests.filter(request => "CancelActivePrompt" in request).length, 1)
  for (const changed of [[subAgent], [subAgent, declared, declared], [subAgent, { kind: "declared", label: "wait review" }]]) {
    h.snapshot(parked(changed))
    await assert.rejects(h.service.stop(agent, { turn: false, ends }), error => error instanceof StopScopeChanged && error.scope.ends.length === changed.length, JSON.stringify(changed))
  }
  assert.equal(h.requests.filter(request => "CancelActivePrompt" in request).length, 1, "a changed list sends nothing")
  await h.service.close()
})

test("UX-STOP-TURN row 868 a turn that starts between the read and an unfenced Stop is reported as the turn the machine cancelled, not as a Stop it did not confirm", async () => {
  const h = harness()
  h.snapshot(parked(ends))
  h.answer({ PromptCancelled: { cancellation: { prompt: { id: "woken", target_agent_id: "a", status: "Cancelling" }, started_next: null } } })
  assert.deepEqual(await h.service.stop(agent, { turn: false, ends }), { startedNext: false, cancelledPromptId: "woken" })
  await h.service.close()
})

test("UX-STOP-TURN row 868 from protocol 1024 every Stop names the approved list, so the machine checks it as it cancels; below 1024 the request stays as it was", async () => {
  const h = harness()
  h.emitStatus({ state: "ready", protocol: 1024 })
  h.snapshot(parked(ends))
  h.answer({ AgentTaskUpdated: { session_id: "r", task: { task_id: "t", agent_id: "a", state: "cancelled" } } })
  await h.service.stop(agent, { turn: false, ends })
  h.snapshot({ ...runningPrompt, agent_activity: { a: { liveness: { stop_ends: ends } } } })
  h.answer({ PromptCancelled: { cancellation: { prompt: { id: "p", target_agent_id: "a" }, started_next: null } } })
  await h.service.stop(agent, { turn: true, ends })
  h.snapshot(runningPrompt)
  await h.service.stop(agent, turnOnlyStop)
  assert.deepEqual(h.requests.filter(request => "CancelActivePrompt" in request), [
    { CancelActivePrompt: { session_id: "r", attachment_id: "view", target_agent_id: "a", expected_stop_ends: ends } },
    { CancelActivePrompt: { session_id: "r", attachment_id: "view", target_agent_id: "a", expected_stop_ends: ends, expected_prompt_id: "p" } },
    { CancelActivePrompt: { session_id: "r", attachment_id: "view", target_agent_id: "a", expected_prompt_id: "p" } },
  ], "a turn-only Stop names no list, so the machine cancels that turn and compares nothing")
  h.emitStatus({ state: "ready", protocol: 1023 })
  await h.service.stop(agent, turnOnlyStop)
  assert.deepEqual(h.requests.filter(request => "CancelActivePrompt" in request).at(-1), { CancelActivePrompt: { session_id: "r", attachment_id: "view", target_agent_id: "a", expected_prompt_id: "p" } })
  await h.service.close()
})

test("UX-STOP-TURN row 868 a 1024 machine's StopScopeChanged, which cancelled nothing, comes back as what the person confirms now", async () => {
  const h = harness()
  h.emitStatus({ state: "ready", protocol: 1024 })
  h.snapshot(parked(ends))
  h.answer({ StopScopeChanged: { session_id: "r", agent_id: "a", stop_ends: [{ kind: "command", label: "cargo build" }, { kind: "sub_agent", label: "sub-agent tester" }], active_prompt_id: "woken" } })
  await assert.rejects(h.service.stop(agent, { turn: false, ends }), error => error instanceof StopScopeChanged && JSON.stringify(error.scope) === JSON.stringify({ turn: true, ends: [{ kind: "command", label: "cargo build" }, { kind: "sub_agent", label: "sub-agent tester" }] }))
  h.snapshot(runningPrompt)
  h.answer({ StopScopeChanged: { session_id: "r", agent_id: "a", stop_ends: [{ kind: "declared", label: "wait deploy finishes" }] } })
  await assert.rejects(h.service.stop(agent, { turn: true, ends: [] }), error => error instanceof StopScopeChanged && JSON.stringify(error.scope) === JSON.stringify({ turn: false, ends: [{ kind: "declared", label: "wait deploy finishes" }] }), "a fenced turn Stop the machine refused for a grown list is asked about too")
  await h.service.close()
})


test("UX-STOP-TURN row 868 on a 1024 machine the node inspector's turn-only Stop of an agent with waits sends the turn's id and no list, so the turn stops and the waits stay", async () => {
  const h = harness()
  h.emitStatus({ state: "ready", protocol: 1024 })
  h.snapshot({ ...runningPrompt, agent_activity: { a: { liveness: { stop_ends: ends } } } })
  h.answer({ PromptCancelled: { cancellation: { prompt: { id: "p", target_agent_id: "a", status: "Cancelling" }, started_next: null } } })
  assert.deepEqual(await h.service.stop(agent, turnOnlyStop), { startedNext: false, cancelledPromptId: "p" })
  assert.deepEqual(h.requests.filter(request => "CancelActivePrompt" in request), [{ CancelActivePrompt: { session_id: "r", attachment_id: "view", target_agent_id: "a", expected_prompt_id: "p" } }], "no expected_stop_ends: the machine's list check would refuse an empty list")
  await h.service.close()
})

test("reconnecting cannot retire an attachment while its prompt is in flight", async () => {
  const h = harness()
  let finish = () => {}
  h.hold.submit = new Promise<void>(resolve => { finish = resolve })
  const sending = h.service.submit({ kind: "agent", source: "window", agent }, "Describe the attached image", [{ url: "image", mime: "image/jpeg", filename: "image.jpg", contents_base64: "aGk=" }])
  for (let n = 0; n < 30; n++) await Promise.resolve()
  assert.equal(h.requests.filter(request => "SubmitPrompt" in request).length, 1)
  h.emitStatus({ state: "reconnecting", reason: "upload still in flight" })
  for (let n = 0; n < 30; n++) await Promise.resolve()
  try {
    assert.deepEqual(h.lifecycle, ["watch:view"], "the machine still needs this attachment to admit the prompt")
  } finally {
    finish()
    await sending
    await h.service.close()
  }
  assert.deepEqual(h.lifecycle, ["watch:view", "unwatch:view", "detach:view", "close"])
  assert.equal(h.requests.filter(request => "SubmitPrompt" in request).length, 1)
})

for (const reconnect of [false, true]) test(`MP-08 closing cancels an unresolved /sudo submission${reconnect ? " after reconnect retirement" : ""}`, async () => {
  const h = harness()
  h.passkeyFeed()
  let cancel = () => {}
  h.hold.submit = new Promise<void>((_resolve, reject) => { cancel = () => reject(new Error("client closed")) })
  const submission = h.service.submit({ kind: "agent", source: "window", agent }, "/sudo deploy staging", [])
  const rejected = assert.rejects(submission, /client closed/)
  h.hold.cancelSubmit = cancel
  h.passkeyFeed()
  for (let n = 0; n < 50; n++) await Promise.resolve()
  assert.ok(h.requests.some(request => "SubmitPrompt" in request))
  if (reconnect) h.emitStatus({ state: "reconnecting", reason: "connection changed" })
  const closing = h.service.close()
  try {
    await Promise.race([closing, new Promise<never>((_resolve, reject) => {
      const timer = setTimeout(() => reject(new Error("shutdown never reached link closure")), 4_000)
      void closing.finally(() => clearTimeout(timer))
    })])
    assert.equal(h.closed(), 1)
  } finally {
    cancel()
    await rejected
    await closing
  }
})

// MP-08 / MP-09 / MP-10 / MP-11: focus reads loaded settings without a fetch.
test("configuration snapshots read all loaded agents synchronously and retain their last values", async () => {
  const h = harness()
  const session = { id: "r", worktree_id: "/repo", agent_defaults: { execution_mode: "plan", permission_level: "required" }, agents: [{ id: "a", provider: "codex", model: "one", account_profile: "work", effort: "high" }, { id: "other", provider: "claude", model: "two", effort: "low", execution_mode_override: "build", permission_level_override: "yolo" }] }
  h.held(recordedSessionStateReply({ replaceSession: session }))
  const other = { ...agent, agentId: "other" }
  assert.equal(h.service.configurationSnapshot(agent)?.model, "one")
  assert.equal(h.service.configurationSnapshot(agent)?.mode, "plan")
  assert.equal(h.service.configurationSnapshot(other)?.model, "two")
  assert.equal(h.service.configurationSnapshot(other)?.permission, "yolo")
  assert.equal(h.requests.length, 0)
  h.held(null)
  assert.equal(h.service.configurationSnapshot(agent)?.accountProfile, "work")
  assert.equal(h.service.configurationSnapshot(other)?.model, "two")
  await h.service.close()
})

test("Pause goal is available only for this agent's active unpaused goal", async () => {
  const h = harness()
  const state = (tasks: unknown[]) => h.held(recordedSessionStateReply({ session: { id: "r", agent_work: tasks } }))
  for (const taskState of ["working", "waiting", "blocked", "done", "cancelled"]) {
    state([{ agent_id: "a", state: taskState, goal: { paused: false } }])
    assert.equal(h.service.hasActiveGoal(agent), ["working", "waiting", "blocked"].includes(taskState))
  }
  state([{ agent_id: "a", state: "waiting", goal: { paused: true } }])
  assert.equal(h.service.hasActiveGoal(agent), false)
  state([{ agent_id: "other", state: "working", goal: { paused: false } }])
  assert.equal(h.service.hasActiveGoal(agent), false)
  state([{ agent_id: "a", state: "working", goal: null }])
  assert.equal(h.service.hasActiveGoal(agent), false)
  await h.service.close()
})

test("UX-OFFLINE-SEND a prompt sent while the link is down waits unsent, then goes once the link is back", async () => {
  const h = harness()
  h.emitStatus({ state: "reconnecting", reason: "This device is offline.", networkOffline: true })
  const sending = h.service.submit({ kind: "agent", source: "window", agent }, "Reply with only: later", [])
  for (let n = 0; n < 30; n++) await Promise.resolve()
  assert.equal(h.service.pending.get()[0]?.state, "waiting", "nothing claims it was sent")
  assert.equal(h.requests.filter(request => "SubmitPrompt" in request).length, 0)
  h.emitStatus({ state: "ready", protocol: 572 })
  await sending
  assert.equal(h.requests.filter(request => "SubmitPrompt" in request).length, 1)
  assert.equal(h.service.pending.get()[0]?.state, "accepted")
  await h.service.close()
})

test("UX-OFFLINE-SEND a waiting prompt whose machine is gone for good is not sent, and leaves the pane", async () => {
  const h = harness()
  h.emitStatus({ state: "reconnecting", reason: "This device is offline.", networkOffline: true })
  const sending = h.service.submit({ kind: "agent", source: "window", agent }, "Reply with only: later", [])
  for (let n = 0; n < 30; n++) await Promise.resolve()
  h.emitStatus({ state: "access-expired", issuer: "cloud" })
  await assert.rejects(sending)
  assert.equal(h.requests.filter(request => "SubmitPrompt" in request).length, 0)
  assert.deepEqual(h.service.pending.get(), [])
  await h.service.close()
})

test("c#580 P2 a pending row leaves once the Room showed it, and a cancelled queued prompt takes its pending row with it", async () => {
  const h = harness()
  h.answer({ PromptSubmitted: { session_id: "r", outcome: { Queued: { prompt: { id: "q1" } } } } })
  await h.service.submit({ kind: "agent", source: "window", agent }, "later", [])
  await h.service.submit({ kind: "agent", source: "window", agent }, "even later", [])
  const [first, second] = h.service.pending.get()
  h.service.shown([first!.id])
  assert.deepEqual(h.service.pending.get().map(row => row.id), [second!.id])
  h.answer({ QueuedPromptCancelled: { session_id: "r", prompt: { id: "q1" } } })
  await h.service.cancelQueued(agent, "q1")
  assert.deepEqual(h.service.pending.get(), [])
  await h.service.close()
})

const kernelAgent = (extra: Record<string, unknown> = {}) => ({ id: "a", provider: "codex", model: "gpt-0-demo", ...extra })

test("a move requested during a turn is answered at once and lives on in the agent's published state", async () => {
  const h = harness()
  h.emitStatus({ state: "ready", protocol: 638 })
  await assert.rejects(h.service.moveAgent(agent, "worker" as KernelId), /Update this machine/)
  assert.equal(h.requests.some(request => "MoveAgentToRemote" in request), false)
  h.emitStatus({ state: "ready", protocol: 639 })
  const holding = kernelAgent({ agent_move: { state: "waiting_for_turn", target_ref: "worker" } })
  h.snapshot({ session: { id: "r", agents: [kernelAgent()] } })
  h.answerMove(() => { h.snapshot({ session: { id: "r", agents: [holding] } }); return holding })
  assert.equal(await h.service.moveAgent(agent, "worker" as KernelId), "waiting")
  assert.deepEqual(h.requests.filter(request => "MoveAgentToRemote" in request), [{ MoveAgentToRemote: { session_id: "r", agent_ref: "a", machine_ref: "worker" } }])
  assert.deepEqual(h.service.configurationChanges.get(), { kernelId: "k", sessionId: "r", agentId: "a" })
  // A page that opens now, with no memory of the request, reads the wait from the kernel's state and can cancel it.
  const reloaded = harness()
  reloaded.emitStatus({ state: "ready", protocol: 639 })
  reloaded.snapshot({ session: { id: "r", agents: [holding] } })
  assert.deepEqual((await reloaded.service.configuration(agent, true)).move, { destination: "worker", state: "waiting_for_turn" })
  reloaded.answerAbort(() => kernelAgent())
  await reloaded.service.cancelMove(agent)
  assert.deepEqual(reloaded.requests.at(-1), { MoveAgentToLocal: { session_id: "r", agent_ref: "a", abort_pending: true } })
})

test("a move or its cancel shows at once, and a refusal brings back where the agent runs", async () => {
  const h = harness()
  h.emitStatus({ state: "ready", protocol: 639 })
  h.snapshot({ session: { id: "r", agents: [kernelAgent()] } })
  const before = await h.service.configuration(agent, true)
  let refuse = (_error: Error) => {}
  h.hold.move = new Promise<void>((_resolve, reject) => { refuse = reject })
  const moving = h.service.moveAgent(agent, "worker" as KernelId)
  await settle()
  assert.deepEqual(h.service.withPendingSettings(agent, before).move, { destination: "worker", state: "moving" }, "the move shows before the machine answers")
  refuse(new Error("Move target Project setup failed"))
  await assert.rejects(moving)
  assert.equal(h.service.withPendingSettings(agent, before).move, null, "a refusal brings back where the agent runs")
  assert.deepEqual(h.service.settingRefusals.get().map(row => [row.field, row.stays]), [["move", ""]])
  const holding = kernelAgent({ agent_move: { state: "waiting_for_turn", target_ref: "worker" } })
  h.snapshot({ session: { id: "r", agents: [holding] } })
  const waiting = await h.service.configuration(agent, true)
  h.hold.move = new Promise<void>((_resolve, reject) => { refuse = reject })
  const cancelling = h.service.cancelMove(agent)
  await settle()
  assert.equal(h.service.withPendingSettings(agent, waiting).move, null, "a cancel clears the held move at once")
  refuse(new Error("refused"))
  await assert.rejects(cancelling)
  assert.deepEqual(h.service.withPendingSettings(agent, waiting).move, { destination: "worker", state: "waiting_for_turn" }, "a refused cancel shows the move again")
  assert.deepEqual(h.service.settingRefusals.get().map(row => [row.field, row.stays]), [["move", "held"]])
  await h.service.close()
})

test("returning home asks the machine to move local; a finished move has no pending state", async () => {
  const h = harness()
  h.emitStatus({ state: "ready", protocol: 639 })
  h.snapshot({ session: { id: "r", agents: [kernelAgent({ remote_execution: { worker_kernel_id: "worker" } })] } })
  h.answerMove(() => kernelAgent())
  assert.equal(await h.service.moveAgent(agent, null), "moved")
  assert.deepEqual(h.requests.at(-1), { MoveAgentToLocal: { session_id: "r", agent_ref: "a" } })
  assert.equal((await h.service.configuration(agent, true)).move, null)
  h.answerMove(() => { throw new Error("Move target Project setup failed") })
  await assert.rejects(h.service.moveAgent(agent, "worker" as KernelId), /Project setup failed/)
})

test("after a failed move the machine's state keeps it cancellable and retryable, and another destination cancels it first", async () => {
  const h = harness()
  h.emitStatus({ state: "ready", protocol: 639 })
  const failed = kernelAgent({ remote_execution: { worker_kernel_id: "worker" }, agent_move: { state: "failed", target_ref: "worker", reason: "Project setup failed" } })
  h.snapshot({ session: { id: "r", agents: [failed] } })
  assert.deepEqual((await h.service.configuration(agent, true)).move, { destination: "worker", state: "failed", reason: "Project setup failed" })
  // Retrying the same destination asks the kernel again; it reuses the journalled operation.
  h.answerMove(() => kernelAgent({ remote_execution: { worker_kernel_id: "worker" } }))
  assert.equal(await h.service.moveAgent(agent, "worker" as KernelId), "moved")
  assert.deepEqual(h.requests.filter(request => "MoveAgentToLocal" in request || "MoveAgentToRemote" in request), [{ MoveAgentToRemote: { session_id: "r", agent_ref: "a", machine_ref: "worker" } }])
  // Going home instead cancels the failed move; cancelling restores the home route, so nothing else is asked.
  h.requests.length = 0
  h.answerAbort(() => kernelAgent())
  assert.equal(await h.service.moveAgent(agent, null), "moved")
  assert.deepEqual(h.requests.filter(request => "MoveAgentToLocal" in request || "MoveAgentToRemote" in request), [{ MoveAgentToLocal: { session_id: "r", agent_ref: "a", abort_pending: true } }])
  // A different remote destination cancels the failed move, then moves.
  h.requests.length = 0
  h.answerMove(() => kernelAgent({ remote_execution: { worker_kernel_id: "other" } }))
  assert.equal(await h.service.moveAgent(agent, "other" as KernelId), "moved")
  assert.deepEqual(h.requests.filter(request => "MoveAgentToLocal" in request || "MoveAgentToRemote" in request).map(request => Object.keys(request)[0]), ["MoveAgentToLocal", "MoveAgentToRemote"])
  // Cancelling is the kernel's decision: its refusal reaches the person.
  h.answerAbort(() => { throw new Error("This Move may already own a target lease") })
  await assert.rejects(h.service.cancelMove(agent), /may already own a target lease/)
})

test("the agent configuration names the machine an agent executes on from its own remote binding", async () => {
  const h = harness()
  h.snapshot({ session: { id: "r", agents: [{ id: "a", provider: "codex", model: "gpt-0-demo", remote_execution: { worker_kernel_id: "kernel-b3" } }] } })
  assert.equal((await h.service.configuration(agent, true)).workerKernelId, "kernel-b3")
  h.snapshot({ session: { id: "r", agents: [{ id: "a", provider: "codex", model: "gpt-0-demo" }] } })
  assert.equal((await h.service.configuration(agent, true)).workerKernelId, undefined)
})

for (const observe of ["configuration", "move"] as const) test(`${observe} watches its own Room attachment before observing a pending move`, async t => {
  const h = harness(true)
  t.after(() => h.service.close())
  h.emitStatus({ state: "ready", protocol: 639 })
  const holding = kernelAgent({ agent_move: { state: "waiting_for_turn", target_ref: "worker" } })
  h.snapshot({ session: { id: "r", agents: [holding] } })
  h.answerMove(() => holding)
  const view = h.open(agent.kernelId)
  t.after(() => view.close())
  await view.watchSession("r", "room-view")
  if (observe === "configuration") await h.service.configuration(agent)
  else assert.equal(await h.service.moveAgent(agent, "worker" as KernelId), "waiting")
  const before = h.service.configurationChanges.get()
  h.emitEvent({ event: "session_snapshot", session_id: "r" } as KernelEventRecord, { attachmentId: "room-view" })
  assert.ok(h.service.configurationChanges.get() === before, "another view's subscription does not invalidate the Prompt bar")
  h.emitEvent({ event: "session_snapshot", session_id: "r" } as KernelEventRecord, { attachmentId: "view" })
  assert.deepEqual(h.service.configurationChanges.get(), { kernelId: "k", sessionId: "r" })
  assert.deepEqual(h.lifecycle, ["watch:room-view", "watch:view"])
  assert.equal(h.requests.some(request => "SubmitPrompt" in request), false)
  await h.service.close()
  assert.deepEqual(h.lifecycle.slice(-2), ["unwatch:view", "detach:view"])
  await view.close()
  assert.equal(h.closed(), 1)
})

test("a move waits for its Room watch and fails clearly if the subscription is refused", async t => {
  const h = harness(true)
  t.after(() => h.service.close())
  h.emitStatus({ state: "ready", protocol: 639 })
  h.hold.failWatch = true
  await assert.rejects(h.service.moveAgent(agent, "worker" as KernelId), /Room subscription refused/)
  assert.equal(h.requests.some(request => "MoveAgentToRemote" in request), false)
  assert.deepEqual(h.lifecycle, ["watch:view", "unwatch:view", "detach:view"])
})


test("the Prompt bar does not attach again to a Room that ended while the link was away", async t => {
  const h = harness(true)
  t.after(() => h.service.close())
  h.emitStatus({ state: "ready", protocol: 639 })
  h.snapshot({ session: { id: "r", agents: [kernelAgent({})] } })
  await h.service.configuration(agent)
  const attaches = () => h.requests.filter(request => "AttachSessionView" in request).length
  const before = attaches()
  assert.equal(before, 1)
  h.emitStatus({ state: "reconnecting", reason: "transport disconnected" })
  await settle()
  h.snapshot({ session: { id: "r", status: "Ended", agents: [kernelAgent({})] } })
  h.emitStatus({ state: "ready", protocol: 639 })
  await settle()
  assert.equal(attaches(), before, "attaching would have reopened the archived Room")
})

test("the Prompt bar does not attach to a Room whose state could not be read: it asks again and finds the Room ended", async t => {
  const h = harness(true)
  t.after(() => h.service.close())
  h.emitStatus({ state: "ready", protocol: 639 })
  h.snapshot({ session: { id: "r", agents: [kernelAgent({})] } })
  await h.service.configuration(agent)
  const attaches = () => h.requests.filter(request => "AttachSessionView" in request).length
  const before = attaches()
  h.emitStatus({ state: "reconnecting", reason: "transport disconnected" })
  await settle()
  h.snapshot({ session: { id: "r", status: "Ended", agents: [kernelAgent({})] } })
  h.failStateReads(1)
  h.emitStatus({ state: "ready", protocol: 639 })
  await new Promise(resolve => setTimeout(resolve, 1_200))
  assert.equal(attaches(), before, "a failed first read must not count as the Room being open")
})

test("an archived Room is not refreshed by the settings consumer that was mounted when the link came back", async t => {
  const h = harness(true)
  t.after(() => h.service.close())
  h.emitStatus({ state: "ready", protocol: 639 })
  h.snapshot({ session: { id: "r", agents: [kernelAgent({})] } })
  await h.service.configuration(agent)
  const attaches = () => h.requests.filter(request => "AttachSessionView" in request).length
  const before = attaches()
  const changes: unknown[] = []
  const stop = h.service.configurationChanges.subscribe(() => changes.push(h.service.configurationChanges.get()))
  t.after(stop)
  h.emitStatus({ state: "reconnecting", reason: "transport disconnected" })
  await settle()
  h.snapshot({ session: { id: "r", status: "Ended", agents: [kernelAgent({})] } })
  h.emitStatus({ state: "ready", protocol: 639 })
  await settle()
  assert.equal(changes.length, 0, "an ended Room publishes no refresh for mounted settings to act on")
  const configuration = await h.service.configuration(agent, true)
  assert.equal(configuration.provider, "codex", "the settings are still read from the Room's state")
  assert.equal(attaches(), before, "a background configuration read attaching would have reopened the archived Room")
})

test("MP-08 deferred Move completion refreshes a successful old usage route after transport reconnect", async t => {
  const h = harness(true)
  t.after(() => h.service.close())
  h.emitStatus({ state: "ready", protocol: 639 })
  h.snapshot({ session: { id: "r", agents: [kernelAgent({ agent_move: { state: "waiting_for_turn", target_ref: "worker" } })] } })
  await h.service.configuration(agent)
  const roomView = h.open(agent.kernelId), usageLink = h.open(agent.kernelId)
  t.after(() => roomView.close())
  t.after(() => usageLink.close())
  await roomView.watchSession("r", "room-view")
  const answerUsage = (kernelId: string) => h.answer({ AgentUsageSnapshot: { snapshot: { session_id: "r", agent_id: "a", route: { target: kernelId === "k" ? "local" : "remote", target_kernel_id: kernelId } } } })
  answerUsage("k")
  const usage = agentUsageReference(usageLink, "r", "a")
  t.after(() => usage.close())
  const stop = h.service.configurationChanges.subscribe(() => usage.refresh())
  t.after(stop)
  await settle()
  assert.equal(usage.state.get().snapshot?.route.target_kernel_id, "k")
  h.emitStatus({ state: "reconnecting", reason: "transport disconnected" })
  await settle()
  assert.ok(h.lifecycle.includes("unwatch:view"), "a real transport loss retires the old subscription")
  h.emitStatus({ state: "ready", protocol: 639 })
  await settle()
  assert.equal(usage.state.get().error, null)
  assert.equal(usage.state.get().snapshot?.route.target_kernel_id, "k", "the first successful reconnect read still names the old route")
  const usageReads = () => h.requests.filter(request => "GetAgentUsageSnapshot" in request).length
  const before = usageReads()
  answerUsage("worker")
  h.snapshot({ session: { id: "r", agents: [kernelAgent({ remote_execution: { worker_kernel_id: "worker" } })] } })
  h.emitEvent({ event: "session_snapshot", session_id: "r" } as KernelEventRecord, { attachmentId: "room-view" })
  h.emitEvent({ event: "session_snapshot", session_id: "r" } as KernelEventRecord, { attachmentId: "view" })
  await settle()
  assert.equal(usageReads(), before, "another view and the retired subscription cannot invalidate this Prompt bar")
  h.emitEvent({ event: "session_snapshot", session_id: "r" } as KernelEventRecord, { attachmentId: "view-2" })
  await settle()
  assert.equal(usage.state.get().snapshot?.route.target_kernel_id, "worker", "deferred completion must invalidate the successful old route without another user action")
  assert.ok(h.lifecycle.includes("watch:view-2"))
  assert.equal(h.requests.filter(request => "GetSessionState" in request).length, 2, "the configuration read, and the one check after the reconnect that the Room has not ended; no settings read or prompt reestablishes the observer")
  assert.equal(h.requests.some(request => "SubmitPrompt" in request), false)
})

test("a Move that finished while the machine was away shows after the reconnect", async () => {
  const h = harness()
  h.emitStatus({ state: "ready", protocol: 639 })
  const holding = kernelAgent({ agent_move: { state: "waiting_for_turn", target_ref: "worker" } })
  h.snapshot({ session: { id: "r", agents: [holding] } })
  assert.equal((await h.service.configuration(agent, true)).move?.state, "waiting_for_turn")
  const before = h.service.configurationChanges.get()
  h.snapshot({ session: { id: "r", agents: [kernelAgent({ remote_execution: { worker_kernel_id: "worker" } })] } })
  h.emitStatus({ state: "reconnecting", reason: "drop", transportReady: false } as never)
  h.emitStatus({ state: "ready", protocol: 639 })
  await new Promise(resolve => setTimeout(resolve, 10))
  assert.ok(h.service.configurationChanges.get() !== before, "the open Prompt bar is told to read the Room again")
  assert.equal((await h.service.configuration(agent, true)).workerKernelId, "worker")
})

test("dp-S1 a prompt sent while the link is still opening waits unsent, then goes once, when the link is up", async () => {
  const h = harness()
  h.emitStatus({ state: "connecting" })
  const sending = h.service.submit({ kind: "agent", source: "window", agent }, "Reply with only: soon", [])
  for (let n = 0; n < 30; n++) await Promise.resolve()
  assert.equal(h.service.pending.get()[0]?.state, "waiting", "held, not sent into the gap")
  assert.equal(h.requests.filter(request => "SubmitPrompt" in request).length, 0)
  h.emitStatus({ state: "ready", protocol: 572 })
  await sending
  assert.equal(h.requests.filter(request => "SubmitPrompt" in request).length, 1, "sent once")
  await h.service.close()
})

test("dp-S1 a prompt still waiting after 30 s fails and is not sent when the link comes later", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const h = harness()
  h.emitStatus({ state: "connecting" })
  const sending = h.service.submit({ kind: "agent", source: "window", agent }, "Reply with only: never", [])
  const outcome = assert.rejects(sending)
  for (let n = 0; n < 30; n++) await Promise.resolve()
  t.mock.timers.tick(30_000)
  await outcome
  h.emitStatus({ state: "ready", protocol: 572 })
  for (let n = 0; n < 30; n++) await Promise.resolve()
  assert.equal(h.requests.filter(request => "SubmitPrompt" in request).length, 0, "a failed prompt is never sent later")
  assert.deepEqual(h.service.pending.get(), [])
  await h.service.close()
})

test("dp-S1 a prompt sent while connecting follows the replacement link after the first attempt failed, and goes once", async () => {
  const first = harness(), second = harness()
  let opened = 0
  const service = startPromptService(kernelId => (opened++ === 0 ? first : second).open(kernelId), noRooms)
  first.emitStatus({ state: "connecting" })
  second.emitStatus({ state: "connecting" })
  const sending = service.submit({ kind: "agent", source: "window", agent }, "Reply with only: later", [])
  for (let n = 0; n < 30; n++) await Promise.resolve()
  assert.equal(service.pending.get()[0]?.state, "waiting")
  first.emitStatus({ state: "unreachable", reason: "the first attempt timed out" })
  for (let n = 0; n < 30; n++) await Promise.resolve()
  assert.equal(service.pending.get()[0]?.state, "waiting", "one failed attempt is not the evidence that fails a prompt")
  second.emitStatus({ state: "ready", protocol: 572 })
  await sending
  assert.equal(first.requests.filter(request => "SubmitPrompt" in request).length, 0, "nothing went into the failed link")
  assert.equal(second.requests.filter(request => "SubmitPrompt" in request).length, 1, "sent once, on the link that came up")
  await service.close()
})

test("dp-S1 a prompt whose sign-in ended while it waited fails at once and is not sent", async () => {
  const h = harness()
  h.emitStatus({ state: "connecting" })
  const sending = h.service.submit({ kind: "agent", source: "window", agent }, "Reply with only: never", [])
  const outcome = assert.rejects(sending, /ended/)
  for (let n = 0; n < 30; n++) await Promise.resolve()
  h.emitStatus({ state: "access-expired", issuer: "cloud" })
  await outcome
  assert.equal(h.requests.filter(request => "SubmitPrompt" in request).length, 0)
  await h.service.close()
})

test("dp-S1 a prompt waiting for a connecting link fails at once when the machine turns out to need an update, and is not sent", async () => {
  const h = harness()
  h.emitStatus({ state: "connecting" })
  const sending = h.service.submit({ kind: "agent", source: "window", agent }, "Reply with only: never", [])
  const outcome = assert.rejects(sending, /Update this machine/)
  for (let n = 0; n < 30; n++) await Promise.resolve()
  h.emitStatus({ state: "needs-update", protocol: 400 })
  await outcome
  assert.deepEqual(h.service.pending.get(), [])
  assert.equal(h.requests.filter(request => "SubmitPrompt" in request).length, 0)
  await h.service.close()
})

test("a prompt refused on a replaced attachment is an expected retry outcome", async () => {
  const h = harness()
  h.failNextSubmit(new Error("attachment was not found (code=attachment_not_found retryable=false)"))
  await h.service.submit({ kind: "agent", source: "window", agent }, "hello", [])
  assert.equal(h.expectedSubmits.length, 2)
  for (const expected of h.expectedSubmits) {
    assert.equal(expected("attachment missing", "attachment_not_found"), true)
    assert.equal(expected("permission denied", "permission_denied"), false)
  }
  await h.service.close()
})

test("a prompt with $skill goes to the machine's Skills service with its selections, and a plain one does not", async () => {
  const h = harness()
  const selection = { source: "chariox", skill_id: "s1", name: "review", catalog_revision: 3 } as const
  await h.service.submit({ kind: "agent", source: "window", agent }, "Run $review now", [], undefined, [selection])
  assert.deepEqual(h.requests.filter(request => "SkillsV2" in request), [{ SkillsV2: { action: "submit", session_id: "r", attachment_id: "view", target_agent_id: "a", prompt: "Run $review now", attachments: [], selections: [selection] } }])
  assert.equal(h.requests.filter(request => "SubmitPrompt" in request).length, 0, "the plain prompt path is not used")
  assert.deepEqual(h.service.pending.get().map(row => row.state), ["accepted"], "the Skills reply is confirmed like a plain prompt's")
  await h.service.submit({ kind: "agent", source: "window", agent }, "cost is $20 and $HOME", [])
  assert.equal(h.requests.filter(request => "SubmitPrompt" in request).length, 1)
  await h.service.close()
})
test("a typed $name without a chip still goes through the Skills service", async () => {
  const h = harness()
  await h.service.submit({ kind: "agent", source: "window", agent }, "$review this", [])
  assert.deepEqual((h.requests.find(request => "SkillsV2" in request)!.SkillsV2 as { selections: unknown[] }).selections, [])
  await h.service.close()
})
test("a $skill on a machine without the Skills service is refused and the draft is kept", async () => {
  const h = harness()
  h.skillsRuntime(false)
  await assert.rejects(h.service.submit({ kind: "agent", source: "window", agent }, "$review this", []), /no Skills service/)
  assert.equal(h.requests.filter(request => "SubmitPrompt" in request || "SkillsV2" in request).length, 0)
  assert.deepEqual(h.service.pending.get(), [])
  await h.service.close()
})
test("a scheduled prompt cannot carry a $skill", async () => {
  const h = harness()
  await assert.rejects(h.service.submit({ kind: "agent", source: "window", agent }, "/wait-in 5 $review", []), /Scheduled prompts cannot use skills/)
  await h.service.close()
})

// Review #738 P2: the optimistic move offered Cancel at once, but cancelMove was sent independently of the move. A move still waiting
// for its attachment (or its agent read) was not on the kernel yet, so the abort cancelled nothing and the move was sent anyway after
// the person cancelled it. A cancelled move that has not been sent is fenced: it is never sent.
test("a move cancelled while it waits before dispatch is never sent", async () => {
  const h = harness()
  h.emitStatus({ state: "ready", protocol: 639 })
  h.snapshot({ session: { id: "r", agents: [kernelAgent()] } })
  let attach = () => {}
  h.hold.watch = new Promise<void>(resolve => { attach = resolve })
  h.answerMove(() => kernelAgent({ agent_move: { state: "waiting_for_turn", target_ref: "worker" } }))
  h.answerAbort(() => kernelAgent())
  const moving = h.service.moveAgent(agent, "worker" as KernelId)
  await settle()
  const cancelling = h.service.cancelMove(agent)
  await settle()
  attach()
  await cancelling
  assert.equal(await moving, "cancelled", "the move the person cancelled settles as cancelled")
  assert.equal(h.requests.some(request => "MoveAgentToRemote" in request), false, "a move cancelled before dispatch is never sent")
  await h.service.close()
})

// Review #738 P2: a hidden=true Room update that arrived before the Hide answer was skipped (the override was not answered yet), and
// the answer only marked the override answered. A later automatic unhide no longer matched the kept "true" override, so this pane kept
// the agent hidden. The answer reconciles the override with the Room state already held.
test("a hide whose Room update arrives before its answer settles on that update, so a later unhide shows the agent", async () => {
  const h = harness()
  let held: Record<string, unknown> | null = null
  let changed: (kernelId: KernelId, roomId: string) => void = () => {}
  const service = startPromptService(h.open, { held: () => held ? { state: held, attachmentId: "view-attachment", stateReadOrder: 0 } : null, onChange: listener => { changed = listener; return () => {} } })
  const room = (hidden: boolean) => recordedSessionStateReply({ session: { id: "r", agents: [{ id: "a", provider: "codex", model: "gpt-0-demo", hidden }] } })
  const key = JSON.stringify(["k", "r", "a"])
  held = room(false)
  h.answer({ AgentHidden: { session: { id: "r" }, agent: { id: "a", hidden: true } } })
  const hiding = service.hideAgent(agent, true)
  held = room(true)
  changed("k" as KernelId, "r")
  await hiding
  assert.equal(service.pendingSettings.get().get(key)?.get("hidden"), undefined, "the Room already showed the hide when the answer came: nothing is left pending")
  held = room(false)
  changed("k" as KernelId, "r")
  assert.equal(service.pendingSettings.get().get(key)?.get("hidden"), undefined, "an automatic unhide is not overridden by an old hide")
  await service.close()
  await h.service.close()
})

// Review #738 (5995450634) P2: cancelling a retry that waits before dispatch reported success because the retry was not sent, but the
// earlier failed move was still on the kernel with its target binding and fence. The cancel fences the unsent retry AND aborts the move
// the kernel holds.
test("cancelling a retry of a failed move before it is sent aborts the failed move on the machine and never sends the retry", async () => {
  const h = harness()
  h.emitStatus({ state: "ready", protocol: 639 })
  const failed = kernelAgent({ remote_execution: { worker_kernel_id: "worker" }, agent_move: { state: "failed", target_ref: "worker", reason: "Project setup failed" } })
  h.snapshot({ session: { id: "r", agents: [failed] } })
  let attach = () => {}
  h.hold.watch = new Promise<void>(resolve => { attach = resolve })
  h.answerMove(() => kernelAgent({ remote_execution: { worker_kernel_id: "worker" } }))
  h.answerAbort(() => { h.snapshot({ session: { id: "r", agents: [kernelAgent()] } }); return kernelAgent() })
  const retrying = h.service.moveAgent(agent, "worker" as KernelId)
  await settle()
  const cancelling = h.service.cancelMove(agent)
  await settle()
  attach()
  await cancelling
  assert.equal(await retrying, "cancelled")
  const moves = h.requests.filter(request => "MoveAgentToLocal" in request || "MoveAgentToRemote" in request)
  assert.deepEqual(moves, [{ MoveAgentToLocal: { session_id: "r", agent_ref: "a", abort_pending: true } }], "the failed move is aborted on the machine; the retry is never sent")
  assert.equal((await h.service.configuration(agent, true)).move, null, "the agent is back where it ran")
  assert.equal((await h.service.configuration(agent, true)).workerKernelId, undefined)
  await h.service.close()
})

function hideReconciliationHarness() {
  const hidden = false
  let readGate: Promise<void> | null = null
  let answerHide = () => {}
  let refuseHide = (_error: Error) => {}
  const hide = new Promise<void>((resolve, reject) => { answerHide = resolve; refuseHide = reject })
  const link: KernelLink = {
    kernelId: agent.kernelId,
    status: () => ({ state: "ready", protocol: 1016 }),
    onStatus: () => () => {}, onEvent: () => () => {},
    watchRoomList: async () => {}, watchResources: async () => [],
    watchSession: async () => {}, unwatchSession: async () => {}, close: async () => {},
    async send<T>(request: KernelRequest): Promise<T> {
      if ("HideAgent" in request) {
        await hide
        return { AgentHidden: { session: { id: "r" }, agent: { id: "a", hidden: true } } } as T
      }
      if ("GetSessionState" in request) {
        const gate = readGate; readGate = null
        if (gate) await gate
        return recordedSessionStateReply({ session: { id: "r", agents: [{ id: "a", hidden, provider: "codex", model: "m" }] } }) as T
      }
      if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: "view", session_id: "r" } } } as T
      return {} as T
    },
  }
  const service = startPromptService(() => link, { held: () => null, onChange: () => () => {} })
  return { service, answerHide, refuseHide, holdRead: () => {
    let release = () => {}
    readGate = new Promise<void>(resolve => { release = resolve })
    return release
  } }
}

test("a post-acknowledgement fresh read lets another client's unhide supersede the local hide", async t => {
  const h = hideReconciliationHarness()
  t.after(() => h.service.close())
  const hiding = h.service.hideAgent(agent, true)
  assert.equal(h.service.hiddenNow(agent, false), true, "predict the requested hide immediately")
  await h.service.configuration(agent, true)
  assert.equal(h.service.hiddenNow(agent, false), true, "a read before acknowledgement cannot settle the hide")
  h.answerHide()
  await hiding
  // The client missed the intermediate hidden=true projection while disconnected.
  // Another client already unhid the agent when this fresh read begins.
  await h.service.configuration(agent, true)
  assert.equal(h.service.hiddenNow(agent, false), false, "the current machine value wins after acknowledgement")
})

test("a failed hide restores the reported value and records the existing refusal", async t => {
  const h = hideReconciliationHarness()
  t.after(() => h.service.close())
  const hiding = h.service.hideAgent(agent, true)
  assert.equal(h.service.hiddenNow(agent, false), true)
  h.refuseHide(new Error("Hide refused"))
  await assert.rejects(hiding, /Hide refused/)
  assert.equal(h.service.hiddenNow(agent, false), false)
  assert.deepEqual(h.service.settingRefusals.get().map(row => [row.field, row.stays]), [["hidden", "false"]])
})


test("a read begun before Hide acknowledgement cannot clear the prediction when it finishes later", async t => {
  const h = hideReconciliationHarness()
  t.after(() => h.service.close())
  const hiding = h.service.hideAgent(agent, true)
  const release = h.holdRead()
  const reading = h.service.configuration(agent, true)
  await settle()
  h.answerHide()
  await hiding
  release()
  await reading
  assert.equal(h.service.hiddenNow(agent, false), true, "the pre-acknowledgement read is stale")
  await h.service.configuration(agent, true)
  assert.equal(h.service.hiddenNow(agent, false), false, "a later authoritative read can settle it")
})

test("row 2296: a prompt sent while reconnecting waits visibly and delivers once after reconnect", async t => {
  const h = harness()
  t.after(() => h.service.close())
  h.emitStatus({ state: "reconnecting", reason: "target daemon disconnected from relay" })
  const sending = h.service.submit({ kind: "agent", source: "window", agent }, "hello during 17s restart gap", [])
  for (let n = 0; n < 30; n++) await Promise.resolve()
  const waitingRow = h.service.pending.get()[0]
  assert.equal(waitingRow?.state, "waiting", "prompt waits visibly while the link is reconnecting")
  assert.equal(h.requests.filter(request => "SubmitPrompt" in request).length, 0, "nothing sent while link is down")
  h.emitStatus({ state: "ready", protocol: 1090 })
  await sending
  assert.equal(h.requests.filter(request => "SubmitPrompt" in request).length, 1, "delivered once after reconnect")
})

test("row 2296: a prompt that hits target_not_connected just before status flips waits for reconnect and delivers once", async t => {
  let submitAttempts = 0
  const linkStatus = { current: { state: "ready", protocol: 1090 } as import("../platform/kernel-link.js").KernelLinkStatus }
  const statusListeners = new Set<(status: import("../platform/kernel-link.js").KernelLinkStatus) => void>()
  const emitStatus = (next: import("../platform/kernel-link.js").KernelLinkStatus) => {
    linkStatus.current = next
    for (const listener of [...statusListeners]) listener(next)
  }
  const fakeLink = {
    kernelId: agent.kernelId,
    status: () => linkStatus.current,
    onStatus: (listener: (status: import("../platform/kernel-link.js").KernelLinkStatus) => void) => {
      statusListeners.add(listener)
      return () => statusListeners.delete(listener)
    },
    onEvent: () => () => {},
    watchRoomList: async () => {},
    watchResources: async () => [],
    watchSession: async () => {},
    unwatchSession: async () => {},
    close: async () => {},
    send: async <T,>(request: Record<string, unknown>): Promise<T> => {
      if ("AttachSessionView" in request) {
        return { SessionViewAttached: { attachment: { id: "att-1", session_id: agent.sessionId } } } as T
      }
      if ("SubmitPrompt" in request) {
        submitAttempts += 1
        if (submitAttempts === 1) {
          emitStatus({ state: "reconnecting", reason: "target daemon is not connected to relay" })
          throw Object.assign(new Error("target daemon is not connected to relay"), { code: "target_not_connected" })
        }
        return { PromptSubmitted: { session_id: agent.sessionId, outcome: { Started: { prompt: { id: "p-after-reconnect" } } } } } as T
      }
      return {} as T
    },
  }
  const service = startPromptService(() => fakeLink, noRooms)
  t.after(() => service.close())
  const sending = service.submit({ kind: "agent", source: "window", agent }, "sent right at disconnect edge", [])
  for (let n = 0; n < 40; n++) await Promise.resolve()
  assert.equal(submitAttempts, 1, "first attempt proved daemon was not connected")
  assert.equal(service.pending.get()[0]?.state, "waiting", "transitions to waiting instead of rejecting back into draft")
  emitStatus({ state: "ready", protocol: 1090 })
  await sending
  assert.equal(submitAttempts, 2, "retried once after reconnect and succeeded")
  assert.equal(service.pending.get()[0]?.state, "accepted")
})
