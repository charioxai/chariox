// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createStore } from "../store.js"
import { kernelRetryPolicy } from "../navigator/kernel-retry-policy.js"
import { applyDirectory, applyLinkStatus, noKernels } from "../navigator/kernels-store.js"
import assert from "node:assert/strict"
import test from "node:test"
import { KernelRefusal, type KernelEventRecord, type KernelLink, type KernelRequest, type KernelSendOptions } from "../platform/kernel-link.js"
import { FakeLink, kernelId, entry } from "../navigator/test-support.js"
import { shareKernelLinks } from "../platform/shared-kernel-links.js"
import { startRoomSession } from "./room-session.js"
import { sudoDecision } from "./test-support.js"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"

const turn = (id: string, sequence: number, text: string) => ({ turn_id: id, started_at_ms: sequence, lifecycle: "completed", user_prompt: { entry_index: sequence, entry: { kind: "user_prompt", text: `prompt ${id}` } }, summary: { entry_index: sequence + 1, entry: { kind: "provider_output", text } } })
const outline = (older = false) => ({ SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [turn(older ? "first" : "last", older ? 1 : 10, older ? "first answer" : "last answer")], next_cursor: older ? null : { before_sequence: 10 } }] } })
let activeInteractions: unknown[] = []
const state = (workspace = false) => recordedSessionStateReply({ session: { id: "r1", active_interactions: activeInteractions, ...(workspace ? { directory: "/repo", worktree_id: "/worktree" } : { directory: undefined, worktree_id: undefined }), agents: [{ id: "a1", alias: "Agent", provider: "codex", model: "gpt-0-demo" }], prompt_states: { a1: { queued_prompts: [{ id: "q", prompt: "queued text" }] } }, agent_work: [{ work_id: "t", agent_id: "a1", state: "waiting", reason: "waiting for reply", goal: { id: "g", objective: "ship change", paused: true }, wait: { deadline_ms: 9999 } }], agent_prompt_schedules: [{ id: "s", agent_id: "a1", kind: "once", prompt: "scheduled text", next_run_at_ms: 8888 }] }, agent_activity: { a1: { unread_idle_output: true } } })
function harness(workspace = false, wrap?: (link: FakeLink) => KernelLink) {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 572 }
  let acknowledgements = 0
  link.answer = request => {
    if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: state(workspace), history: outline() } }
    if ("GetSessionState" in request) return state(workspace)
    if ("GetSessionHistoryOutline" in request) return outline(Boolean((request.GetSessionHistoryOutline as { cursor?: unknown }).cursor))
    if ("GetWorkspaceFileContent" in request) return { WorkspaceFileContent: { content: { path: "artifacts/screen.png", content_base64: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", size_bytes: 70, truncated: false } } }
    if ("ListKernelAccessGrants" in request) return link.accessReply
    return {}
  }
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => wrap?.(link) ?? link, acknowledge: async () => { acknowledgements++; return { acknowledged: true } } })
  return { link, room, acknowledged: () => acknowledgements }
}
const settle = async () => { for (let i = 0; i < 20; i++) await Promise.resolve() }

test("MP-08 answering a kernel permission verifies the interaction and Room before refreshing", async () => {
  const h = harness(); await settle()
  const original = h.link.answer
  h.link.answer = request => {
    if ("GetSessionState" in request) {
      const value = state()
      Object.assign(value.SessionState.session, { active_interactions: [{ surface: "card", card_type: "provider_native_permission", id: "i", agent_id: "a1", kind: "permission", message: "pnpm test", requested_at_ms: 1000, choices: [{ id: "yes", label: "Allow once" }] }] })
      return value
    }
    if ("RespondToInteraction" in request) return { InteractionResponded: { interaction_id: "wrong", choice_id: (request.RespondToInteraction as { choice_id: string }).choice_id, outcome: "answered" } }
    return original(request)
  }
  await h.room.refresh()
  await assert.rejects(h.room.respondToInteraction("i", { choiceId: "yes" }), /did not confirm/)
  h.link.answer = request => "RespondToInteraction" in request ? { InteractionResponded: { interaction_id: "i", choice_id: "another", outcome: "answered" } } : original(request)
  await assert.rejects(h.room.respondToInteraction("i", { choiceId: "yes" }), /did not confirm/)
  await assert.rejects(h.room.respondToInteraction("i", { choiceId: "invented" }), /question has changed/)
  h.link.answer = request => "RespondToInteraction" in request ? { InteractionResponded: { interaction_id: "i", choice_id: (request.RespondToInteraction as { choice_id: string }).choice_id, outcome: "answered" } } : original(request)
  await h.room.respondToInteraction("i", { choiceId: "yes" })
  assert.equal(h.room.state.get().agents[0]?.interactions, undefined)
  await h.room.close()
})

test("the owner's chosen files answer an App's file request by its operation, and the Room refreshes", async () => {
  const h = harness(); await settle()
  const sent: KernelRequest[] = []
  const original = h.link.answer
  h.link.answer = request => {
    if ("GrantAppFile" in request) { sent.push(request); return { AppFileGranted: { operation_id: "file-pick-op1", files: 1 } } }
    return original(request)
  }
  await h.room.grantAppFile("file-pick-op1", [{ name: "Notes.md", contentsBase64: "IyBoaQ==" }])
  assert.deepEqual(sent, [{ GrantAppFile: { session_id: "r1", operation_id: "file-pick-op1", files: [{ name: "Notes.md", contents_base64: "IyBoaQ==" }] } }])
  h.link.answer = request => "GrantAppFile" in request ? { AppFileGranted: { operation_id: "another", files: 1 } } : original(request)
  await assert.rejects(h.room.grantAppFile("file-pick-op1", [{ name: "a.md", contentsBase64: "" }]), /did not take the files/)
  await h.room.close()
})

test("Accept takes an App's offer by its operation and gives the action to the client; Save gives the file", async () => {
  const h = harness(); await settle()
  const sent: KernelRequest[] = []
  const original = h.link.answer
  h.link.answer = request => {
    if ("AcceptAppHostAction" in request) { sent.push(request); return { AppHostActionAccepted: { operation_id: "op1", action: { kind: "open_link", url: "https://example.org/a" } } } }
    if ("SaveAppFileExport" in request) { sent.push(request); return { AppFileExport: { operation_id: "op2", name: "Notes.md", contents_base64: "IyBoaQ==" } } }
    return original(request)
  }
  assert.deepEqual(await h.room.acceptAppHostAction("op1"), { kind: "open_link", url: "https://example.org/a" })
  assert.deepEqual(await h.room.saveAppFileExport("op2"), { name: "Notes.md", contentsBase64: "IyBoaQ==" })
  assert.deepEqual(sent, [{ AcceptAppHostAction: { session_id: "r1", operation_id: "op1" } }, { SaveAppFileExport: { session_id: "r1", operation_id: "op2" } }])
  h.link.answer = request => "AcceptAppHostAction" in request ? { AppHostActionAccepted: { operation_id: "other", action: { kind: "clipboard_write", text: "x" } } } : original(request)
  await assert.rejects(h.room.acceptAppHostAction("op1"), /did not take the offer/)
  await h.room.close()
})

// PCD-02 (live, orch10-cards): after a kernel outage the card was shown and the kernel dot was connected, but the Room was
// still attaching again; the person's Cancel was refused and the card stayed. An answer given while the Room reconnects
// waits for it and goes to the kernel once the Room is back.
test("an answer given while the Room reconnects is sent once the Room is back", async () => {
  activeInteractions = [{ surface: "card", card_type: "provider_native_permission", id: "i", agent_id: "a1", kind: "choice", message: "Pick a fruit", requested_at_ms: 1, choices: [{ id: "cancel", label: "Cancel", reply: "cancel" }] }]
  try {
    const h = harness(); await settle()
    h.link.setStatus({ state: "reconnecting", reason: "kernel restarting" }); await settle()
    assert.equal(h.room.state.get().phase, "offline")
    const answering = h.room.answerInteraction("i", "cancel")
    await settle()
    assert.ok(!h.link.requests.some(request => "RespondToInteraction" in request), "nothing is sent while the Room is away")
    const original = h.link.answer
    h.link.answer = request => "RespondToInteraction" in request ? { InteractionResponded: { interaction_id: "i", choice_id: (request.RespondToInteraction as { choice_id: string }).choice_id, outcome: "answered" } } : original(request)
    h.link.setStatus({ state: "ready", protocol: 572 })
    assert.deepEqual(await answering, { answered: true })
    assert.ok(h.link.requests.some(request => "RespondToInteraction" in request), "the answer reached the kernel")
    await h.room.close()
  } finally { activeInteractions = [] }
})

// PCD-02 (live, orch10-cards): after a kernel restart the link came back at once, but the Room waited its retry pause
// (seconds, longer after a long outage) before attaching again, and a Cancel waited with it.
test("a Room whose attachment the kernel dropped attaches again at once when its link is up", async () => {
  const h = harness(); await settle()
  const attaches = () => h.link.requests.filter(request => "AttachSessionView" in request).length
  const before = attaches()
  h.link.emit({ event: "transport_closed", session_id: "r1", message: "attachment `attachment` was not found", recoverable: false } as unknown as KernelEventRecord, { attachmentId: "attachment" })
  await settle()
  assert.equal(attaches(), before + 1, "the Room attached again without waiting")
  assert.equal(h.room.state.get().phase, "ready")
  await h.room.close()
})

test("A custom reply goes to the kernel with its choice id after the length rule passes", async () => {
  const h = harness(); await settle()
  const original = h.link.answer
  const sent: unknown[] = []
  h.link.answer = request => {
    if ("GetSessionState" in request) {
      const value = state()
      Object.assign(value.SessionState.session, { active_interactions: [{ surface: "card", card_type: "provider_native_permission", id: "i", agent_id: "a1", kind: "choice", message: "Enter the passphrase", requested_at_ms: 1, choices: [{ id: "cancel", label: "Cancel", reply: "cancel" }], custom_choice: { id: "passphrase", label: "Passphrase", min_length: 4, max_length: 6, input_kind: "secret" } }] })
      return value
    }
    if ("RespondToInteraction" in request) { sent.push(request.RespondToInteraction); return { InteractionResponded: { interaction_id: "i", choice_id: (request.RespondToInteraction as { choice_id: string }).choice_id, outcome: "answered" } } }
    return original(request)
  }
  await h.room.refresh()
  await assert.rejects(h.room.respondToInteraction("i", { choiceId: "passphrase", reply: "abc" }), /at least 4 characters/)
  await assert.rejects(h.room.respondToInteraction("i", { choiceId: "passphrase", reply: "abcdefg" }), /at most 6 characters/)
  await assert.rejects(h.room.respondToInteraction("i", { choiceId: "passphrase" }), /at least 4 characters/)
  assert.equal(sent.length, 0)
  await h.room.respondToInteraction("i", { choiceId: "passphrase", reply: "🔑abc" })
  await h.room.respondToInteraction("i", { choiceId: "cancel" })
  assert.deepEqual(sent, [
    { session_id: "r1", interaction_id: "i", choice_id: "passphrase", custom_reply: "🔑abc" },
    { session_id: "r1", interaction_id: "i", choice_id: "cancel", custom_reply: null },
  ])
  await h.room.close()
})

test("Room attachment loads a transcript without moving kernel focus or acknowledging unseen output", async () => {
  const h = harness()
  await settle()
  assert.equal(h.room.state.get().phase, "ready")
  assert.equal(h.room.state.get().transcripts.a1?.turns[0]?.turn_id, "last")
  assert.equal(h.acknowledged(), 0)
  assert.ok(!h.link.requests.some(request => "FocusAgent" in request))
  await h.room.close()
  assert.ok(h.link.closed)
})
test("archiving retains the loaded transcript for immediate restore and deletion releases it", async () => {
  const h = harness(); await settle()
  const loaded = h.room.state.get().transcripts.a1
  let archived = true
  let removed = false
  const original = h.link.answer
  h.link.answer = request => {
    if ("GetSessionHistoryOutline" in request && (archived || removed)) return { SessionHistoryOutline: { agents: [] } }
    if ("GetSessionState" in request) {
      const value = state()
      if (removed) value.SessionState.session.agents = []
      else Object.assign(value.SessionState.session.agents[0]!, { archived })
      return value
    }
    return original(request)
  }
  await h.room.refresh()
  assert.equal(h.room.state.get().agents.length, 0)
  assert.ok(h.room.state.get().transcripts.a1 === loaded, "archiving keeps the already presented history")
  archived = false
  let releaseHistory!: () => void
  const historyPending = new Promise<void>(resolve => { releaseHistory = resolve })
  const answer = h.link.answer
  h.link.answer = request => "GetSessionHistoryOutline" in request ? historyPending.then(() => outline()) : answer(request)
  const restoring = h.room.refresh()
  await settle()
  assert.equal(h.room.state.get().agents[0]?.id, "a1")
  assert.ok(h.room.state.get().transcripts.a1 === loaded, "restoring draws cached history before its fresh read answers")
  releaseHistory(); await restoring
  removed = true
  await h.room.refresh()
  assert.equal(h.room.state.get().transcripts.a1, undefined, "deleting the Room member releases its cached history")
  await h.room.close()
})
test("paging keeps both the first and latest turns and ends at the kernel cursor", async () => {
  const h = harness(); await settle()
  await h.room.pageOlder("a1")
  const transcript = h.room.state.get().transcripts.a1!
  assert.deepEqual(transcript.turns.map(t => t.turn_id), ["first", "last"])
  assert.equal(transcript.cursor, null)
  await h.room.close()
})
test("only the presented transcript revision can acknowledge output; repeated presentations do not resend", async () => {
  const h = harness(); await settle()
  assert.equal((await h.room.presentOutput("a1", "stale")).acknowledged, false)
  assert.equal(h.acknowledged(), 0)
  const revision = h.room.state.get().transcripts.a1!.revision
  assert.equal((await h.room.presentOutput("a1", revision)).acknowledged, true)
  await h.room.presentOutput("a1", revision)
  assert.equal(h.acknowledged(), 1)
  await h.room.close()
})
test("a hidden agent stays in the Room's agents, flagged, and its history keeps loading", async () => {
  const h = harness(); await settle()
  assert.equal(h.room.state.get().agents[0]?.hidden, false)
  const original = h.link.answer
  h.link.answer = request => {
    if ("GetSessionState" in request) { const value = state(); Object.assign(value.SessionState.session.agents[0]!, { hidden: true }); return value }
    return original(request)
  }
  const before = h.room.state.get().transcripts.a1
  await h.room.refresh()
  assert.equal(h.room.state.get().agents.length, 1)
  assert.equal(h.room.state.get().agents[0]?.hidden, true)
  assert.ok(h.room.state.get().transcripts.a1 !== undefined && before !== undefined, "the transcript is still held")
  h.link.answer = original
  await h.room.refresh()
  assert.equal(h.room.state.get().agents[0]?.hidden, false, "the kernel clearing the flag brings the agent back")
  await h.room.close()
})
test("kernel loss keeps the Room and its transferred attachment on the Desk", async () => {
  const h = harness(); await settle()
  h.link.setStatus({ state: "reconnecting", reason: "relay lost" })
  assert.equal(h.room.state.get().phase, "offline")
  assert.equal(h.room.state.get().transcripts.a1?.turns[0]?.turn_id, "last")
  h.link.setStatus({ state: "ready", protocol: 572 }); await settle()
  assert.equal(h.room.state.get().phase, "ready")
  assert.equal(h.link.requests.filter(r => "AttachSessionView" in r).length, 1)
  await h.room.close()
})
test("Room status retains queued prompts and goals; schedules and waits create no automatic row", async () => {
  const h = harness(); await settle()
  const banners = h.room.state.get().agents[0]!.banners.map(b => `${b.label} ${b.text}`).join(" ")
  for (const text of ["queued text", "ship change"]) assert.ok(banners.includes(text), text)
  for (const removed of ["scheduled text", "/wait-in"]) assert.ok(!banners.includes(removed), "schedule updates are silent")
  assert.ok(!banners.includes("waiting for reply"), "the kernel writes the wait into the agent's transcript")
  await h.room.close()
})

test("a refused Room event subscription is retried before the Room becomes ready", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 572 }
  let watches = 0
  link.watchSession = async () => { watches++; if (watches === 1) throw new Error("subscription refused") }
  link.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: state(), history: outline() } } : "GetSessionState" in request ? state() : outline()
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }) })
  await settle()
  assert.equal(room.state.get().phase, "failed")
  await room.refresh()
  assert.equal(watches, 2)
  assert.equal(room.state.get().phase, "ready")
  await room.close()
})

test("Room activity reads the kernel's status enum, including an error without an active prompt", async () => {
  const h = harness(); await settle()
  h.link.answer = request => {
    if ("GetSessionState" in request) {
      const snapshot = state()
      Object.assign(snapshot.SessionState.agent_activity.a1, { unread_idle_output: false, status: "error", active_prompt_count: 0 })
      return snapshot
    }
    return outline()
  }
  await h.room.refresh()
  assert.equal(h.room.state.get().agents[0]!.status, "error")
  await h.room.close()
})

test("a fresh answer that says the same leaves the Room's agents and lists the same objects, so nothing shown from them is drawn again", async () => {
  const h = harness(); await settle()
  const before = h.room.state.get()
  let working = false
  h.link.answer = request => {
    if (!("GetSessionState" in request)) return outline()
    const snapshot = state()
    if (working) Object.assign(snapshot.SessionState.agent_activity.a1, { working: true })
    return snapshot
  }
  await h.room.refresh()
  const same = h.room.state.get()
  for (const part of ["agents", "interactions", "decisions", "sudoWindows", "setup"] as const) assert.equal(same[part], before[part], part)
  working = true
  await h.room.refresh()
  assert.notEqual(h.room.state.get().agents[0], before.agents[0], "an agent that changed is a new one")
  assert.equal(h.room.state.get().decisions, before.decisions)
  await h.room.close()
})

test("a Room opened while its kernel is offline retries the link and loads when it returns", async () => {
  const offline = new FakeLink(kernelId("k1")), online = new FakeLink(kernelId("k1"))
  offline.statusValue = { state: "unreachable", reason: "kernel offline" }
  offline.answer = () => { throw new Error("kernel offline") }
  online.statusValue = { state: "ready", protocol: 572 }
  online.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: state(), history: outline() } } : "GetSessionState" in request ? state() : outline()
  let opens = 0
  const retries: (() => void)[] = []
  const room = startRoomSession({ kernelId: offline.kernelId, roomId: "r1", openKernelLink: () => opens++ === 0 ? offline : online, acknowledge: async () => ({ acknowledged: true }), schedule: run => { retries.push(run); return () => {} } })
  await settle()
  assert.equal(room.state.get().phase, "offline")
  assert.equal(retries.length, 1)
  retries.shift()!(); await settle()
  assert.ok(offline.closed)
  assert.equal(room.state.get().phase, "ready")
  assert.equal(room.state.get().transcripts.a1?.turns[0]?.turn_id, "last")
  await room.close()
})

// PCD-02 (live, orch10-cards): after a 30 s outage the other views attached within a second of the kernel's return, but
// the Room waited out the retry pause it had scheduled while the kernel was away, and a Cancel waited with it.
for (const awayDelay of [30_000, null]) test(`a Room retries immediately when fresh presence ends an outage (away delay ${awayDelay})`, async () => {
  const away = new FakeLink(kernelId("k1")), back = new FakeLink(kernelId("k1"))
  away.statusValue = { state: "ready", protocol: 572 }
  back.statusValue = { state: "ready", protocol: 572 }
  for (const link of [away, back]) link.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: state(), history: outline() } } : "GetSessionState" in request ? state() : outline()
  let opens = 0, delay: number | null = 0
  const listeners = new Set<() => void>()
  const pauses: number[] = []
  const room = startRoomSession({ kernelId: away.kernelId, roomId: "r1", openKernelLink: () => opens++ === 0 ? away : back, acknowledge: async () => ({ acknowledged: true }),
    retry: { delay: () => delay, connected: () => delay === 0, subscribe: listener => { listeners.add(listener); return () => { listeners.delete(listener) } } },
    schedule: (_run, ms) => { pauses.push(ms); return () => {} } })
  await settle()
  assert.equal(room.state.get().phase, "ready")
  delay = awayDelay; for (const listener of listeners) listener()
  away.setStatus({ state: "unreachable", reason: "kernel offline" }); await settle()
  assert.equal(pauses.length > 0, awayDelay !== null, "a known-away kernel waits for fresh presence, without a retry timer")
  delay = 0; for (const listener of listeners) listener()
  await settle()
  assert.equal(opens, 2, "the Room opened its link again without waiting out the pause")
  assert.equal(room.state.get().phase, "ready")
  await room.close()
})

test("reconnecting leaves stale attachment retirement to the kernel and detaches the replacement on close", async () => {
  const h = harness(); await settle()
  h.link.emit({ event: "session_unavailable", session_id: "r1" } as KernelEventRecord)
  h.link.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "replacement", session_id: "r1" }, state: state(), history: outline() } } : "GetSessionState" in request ? state() : outline()
  h.link.setStatus({ state: "ready", protocol: 572 }); await settle()
  assert.ok(!h.link.requests.some(request => (request.DetachFromSession as { attachment_id?: string } | undefined)?.attachment_id === "attachment"))
  assert.ok(!h.link.requests.some(request => (request.DetachFromSession as { attachment_id?: string } | undefined)?.attachment_id === "replacement"))
  await h.room.close()
  assert.ok(h.link.requests.some(request => (request.DetachFromSession as { attachment_id?: string } | undefined)?.attachment_id === "replacement"))
})

// PCD-12: a detach the kernel answers with `attachment_not_found` ended as asked, so the transport must not log it
// as a failed request. A reconnect sends none for the attachment the kernel already replaced.
test("a Room's detach of an attachment the kernel already dropped is an expected answer", async () => {
  const detaches: { readonly id: string; readonly expected: boolean }[] = []
  const h = harness(false, link => new Proxy(link, { get(target, property) {
    if (property !== "send") { const value = Reflect.get(target, property); return typeof value === "function" ? value.bind(target) : value }
    return async (request: KernelRequest, options?: KernelSendOptions) => {
      const id = (request.DetachFromSession as { attachment_id?: string } | undefined)?.attachment_id
      if (id === undefined) return target.send(request)
      target.requests.push(request)
      detaches.push({ id, expected: options?.expectedFailure?.(`attachment \`${id}\` was not found`, "attachment_not_found") === true })
      throw Object.assign(new Error(`attachment \`${id}\` was not found`), { code: "attachment_not_found" })
    }
  } }))
  await settle()
  h.link.emit({ event: "session_unavailable", session_id: "r1" } as KernelEventRecord)
  h.link.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "replacement", session_id: "r1" }, state: state(), history: outline() } } : "GetSessionState" in request ? state() : outline()
  h.link.setStatus({ state: "ready", protocol: 572 }); await settle()
  await h.room.close()
  assert.deepEqual(detaches, [{ id: "replacement", expected: true }])
})

test("a reattached Room continues without asking to detach the attachment the kernel already replaced", async () => {
  const h = harness(); await settle()
  let release!: () => void
  const retiring = new Promise<void>(resolve => { release = resolve })
  let cleanupStarted = false
  const original = h.link.answer
  h.link.answer = request => {
    if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: "replacement", session_id: "r1" }, state: state(), history: { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [turn("fresh", 20, "stream continued")], next_cursor: null }] } } } }
    if ((request.DetachFromSession as { attachment_id?: string } | undefined)?.attachment_id === "attachment") { cleanupStarted = true; return retiring.then(() => ({})) }
    return original(request)
  }
  try {
    h.link.emit({ event: "session_unavailable", session_id: "r1" } as KernelEventRecord); await settle()
    h.link.setStatus({ state: "ready", protocol: 572 }); await settle()
    assert.equal(cleanupStarted, false, "the kernel already retired this client's old attachment")
    assert.equal(h.room.state.get().transcripts.a1?.turns.at(-1)?.turn_id, "fresh", "a stale attachment must not hold back the new stream")
    assert.ok(h.link.subscriptions.has("replacement"), "the new stream is watched before old cleanup finishes")
  } finally { release(); await settle(); await h.room.close() }
})

test("reconnecting a Room retires the old event subscription so its end does not fail the new attachment", async () => {
  const h = harness(); await settle()
  assert.deepEqual([...h.link.subscriptions], ["attachment"])
  h.link.emit({ event: "session_unavailable", session_id: "r1" } as KernelEventRecord)
  h.link.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "replacement", session_id: "r1" }, state: state(), history: outline() } } : "GetSessionState" in request ? state() : outline()
  h.link.setStatus({ state: "ready", protocol: 572 }); await settle()
  assert.deepEqual([...h.link.subscriptions], ["replacement"])
  assert.equal(h.room.state.get().phase, "ready")
  await h.room.close()
})

test("Room unwatches the retired view before the kernel replaces its same-client attachment", async () => {
  const h = harness(); await settle()
  h.link.emit({ event: "session_unavailable", session_id: "r1" } as KernelEventRecord)
  h.link.answer = request => {
    if ("AttachSessionView" in request) {
      // The real kernel retires the previous view during AttachSessionView.
      if (h.link.subscriptions.has("attachment")) h.link.emit({ event: "session_unavailable", session_id: "r1", message: "Current session is no longer available." } as unknown as Parameters<typeof h.link.emit>[0])
      return { SessionViewAttached: { attachment: { id: "replacement", session_id: "r1" }, state: state(), history: outline() } }
    }
    return "GetSessionState" in request ? state() : outline()
  }
  try {
    h.link.setStatus({ state: "ready", protocol: 567 }); await settle()
    assert.equal(h.room.state.get().phase, "ready")
    assert.equal(h.room.state.get().error, null)
    assert.deepEqual([...h.link.subscriptions], ["replacement"])
    assert.ok(!h.link.requests.some(request => (request.DetachFromSession as { attachment_id?: string } | undefined)?.attachment_id === "replacement"))
  } finally { await h.room.close() }
})

for (const signal of ["transport_closed", "session_unavailable", "transport_resumed", "transport_reconnect_completed", "replay_gap"]) test(`Room reconciles an event-lane ${signal} without control loss`, async () => {
  const h = harness(); await settle()
  const before = h.link.requests.filter(request => "AttachSessionView" in request).length
  const phases: string[] = []
  const stop = h.room.state.subscribe(() => phases.push(h.room.state.get().phase))
  h.link.emit({ event: signal, session_id: "r1", message: "event subscription interrupted" } as unknown as import("../platform/kernel-link.js").KernelEventRecord)
  if (signal === "transport_closed" || signal === "session_unavailable") {
    assert.notEqual(h.room.state.get().phase, "ready")
    h.link.emit({ event: "transport_resumed", session_id: "r1" } as unknown as import("../platform/kernel-link.js").KernelEventRecord)
  }
  await settle()
  assert.equal(h.room.state.get().phase, "ready")
  const lost = signal === "transport_closed" || signal === "session_unavailable"
  assert.equal(h.link.requests.filter(request => "AttachSessionView" in request).length, before + (lost ? 1 : 0))
  assert.ok(!phases.includes("failed"), `Recoverable attachment emitted ${phases}`)
  assert.equal(h.room.state.get().transcripts.a1?.turns[0]?.turn_id, "last")
  stop()
  await h.room.close()
})

test("a reconnect completion preserves the replacement attachment and the history already in flight", async () => {
  const h = harness(); await settle()
  const original = h.link.answer
  let release!: () => void
  const replacement = new Promise<void>(resolve => { release = resolve })
  let attaches = 0
  h.link.answer = request => {
    if ("AttachSessionView" in request) {
      attaches++
      return replacement.then(() => ({ SessionViewAttached: { attachment: { id: "replacement", session_id: "r1" }, state: state(), history: outline() } }))
    }
    return original(request)
  }
  try {
    h.link.emit({ event: "transport_closed", session_id: "r1" } as KernelEventRecord)
    h.link.emit({ event: "transport_resumed", session_id: "r1" } as KernelEventRecord)
    await settle()
    assert.equal(attaches, 1)
    h.link.emit({ event: "transport_reconnect_completed", session_id: "r1" } as KernelEventRecord)
    await settle()
    assert.equal(attaches, 1, "completion must not discard the baseline being restored")
    release(); await settle()
    assert.equal(h.room.state.get().phase, "ready")
    assert.ok(h.link.subscriptions.has("replacement"))
    assert.ok(!h.link.requests.some(request => (request.DetachFromSession as { attachment_id?: string } | undefined)?.attachment_id === "replacement"))
  } finally { release(); await settle(); await h.room.close() }
})

// Attaching to an ended Room reopens it on the kernel, so a view that lost its attachment reads first.
test("a Room that ended while the view was away is not attached again: the view goes quiet and the Room stays ended", async () => {
  const h = harness(); await settle()
  const attaches = () => h.link.requests.filter(request => "AttachSessionView" in request).length
  const before = attaches()
  const original = h.link.answer
  h.link.answer = request => {
    if ("GetSessionState" in request) { const value = state(); Object.assign(value.SessionState.session, { status: "Ended" }); return value }
    return original(request)
  }
  h.link.emit({ event: "session_unavailable", session_id: "r1", message: "The Room ended." } as unknown as import("../platform/kernel-link.js").KernelEventRecord)
  h.link.emit({ event: "transport_resumed", session_id: "r1" } as unknown as import("../platform/kernel-link.js").KernelEventRecord)
  await settle()
  assert.equal(h.room.state.get().phase, "archived")
  assert.equal(attaches(), before, "no attach reopened the Room")
  await h.room.close()
})

test("a Room whose state could not be read is asked again before the view attaches: it finds the Room ended and never attaches", async () => {
  const h = harness(); await settle()
  const attaches = () => h.link.requests.filter(request => "AttachSessionView" in request).length
  const before = attaches()
  const original = h.link.answer
  let reads = 0
  h.link.answer = request => {
    if ("GetSessionState" in request) {
      if (reads++ === 0) return new Error("The machine did not answer in time.")
      const value = state(); Object.assign(value.SessionState.session, { status: "Ended" }); return value
    }
    return original(request)
  }
  h.link.emit({ event: "session_unavailable", session_id: "r1", message: "The link dropped." } as unknown as import("../platform/kernel-link.js").KernelEventRecord)
  h.link.emit({ event: "transport_resumed", session_id: "r1" } as unknown as import("../platform/kernel-link.js").KernelEventRecord)
  await new Promise(resolve => setTimeout(resolve, 1_200))
  assert.ok(reads >= 2, "the state was read again after the failed read")
  assert.equal(h.room.state.get().phase, "archived")
  assert.equal(attaches(), before, "no attach reopened the Room")
  await h.room.close()
})

test("Room refresh resets a disjoint history baseline so every missing turn stays pageable", async () => {
  const h = harness(); await settle(); await h.room.pageOlder("a1")
  h.link.answer = request => {
    if ("GetSessionState" in request) return state()
    if ("GetSessionHistoryOutline" in request) return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [7, 8, 9, 10].map(n => turn(`new-${n}`, n * 10, `answer ${n}`)), next_cursor: { before_sequence: 70 } }] } }
    return {}
  }
  await h.room.refresh()
  const transcript = h.room.state.get().transcripts.a1!
  assert.deepEqual(transcript.turns.map(turn => turn.turn_id), ["new-7", "new-8", "new-9", "new-10"])
  assert.deepEqual(transcript.cursor, { before_sequence: 70 })
  await h.room.close()
})

test("Room loss clears interrupted paging and blob requests before recovery", async () => {
  const h = harness(); await settle()
  let finishPage: ((value: unknown) => void) | undefined, finishBlob: ((value: unknown) => void) | undefined
  const answer = h.link.answer
  h.link.answer = request => {
    if ("GetSessionHistoryOutline" in request && (request.GetSessionHistoryOutline as { cursor?: unknown }).cursor) return new Promise(resolve => { finishPage = resolve })
    if ("GetSessionHistoryBlobContent" in request) return new Promise(resolve => { finishBlob = resolve })
    if ("GetSessionHistoryOutline" in request) {
      const response = outline()
      Object.assign(response.SessionHistoryOutline.agents[0]!.turns[0]!, { blobs: [{ blob_id: "pending-blob", kind: "provider_tool", title: "Shell", summary: "Read a file", sequence_start: 11, sequence_end: 11, entry_count: 1, total_chars: 8, timestamp_ms: 2 }] })
      return response
    }
    return answer(request)
  }
  await h.room.refresh()
  const paging = h.room.pageOlder("a1"), blob = h.room.loadBlob("a1", "pending-blob")
  await settle()
  assert.equal(h.room.state.get().transcripts.a1?.paging, true)
  assert.deepEqual(h.room.state.get().transcripts.a1?.loadingBlobs, ["pending-blob"])
  h.link.setStatus({ state: "reconnecting", reason: "lost" })
  assert.equal(h.room.state.get().transcripts.a1?.paging, false)
  assert.deepEqual(h.room.state.get().transcripts.a1?.loadingBlobs, [])
  h.link.setStatus({ state: "ready", protocol: 572 }); await settle()
  finishPage?.(outline(true)); finishBlob?.({}); await Promise.all([paging, blob]); await settle()
  assert.equal(h.room.state.get().phase, "ready")
  assert.equal(h.room.state.get().transcripts.a1?.paging, false)
  assert.deepEqual(h.room.state.get().transcripts.a1?.loadingBlobs, [])
  await h.room.close()
})

test("a workflow delta refreshes its data without generating an agent-pane row", async () => {
  const h = harness(); await settle()
  let status = "running"
  const withWorkflow = () => recordedSessionStateReply({ session: { id: "r1", agents: [{ id: "a1", alias: "Agent", provider: "codex", model: "gpt-0-demo" }], workflows: [{ id: "w1", alias: "Ship", nodes: [{ id: "n", agent_id: "a1" }] }], workflow_runs: [{ id: "run1", workflow_id: "w1", status, invocation_prompt: "ship it" }] }, agent_activity: {} })
  h.link.answer = request => {
    if ("GetSessionState" in request) return withWorkflow()
    if ("GetSessionHistoryOutline" in request) return outline()
    return {}
  }
  const banner = () => h.room.state.get().agents[0]!.banners.map(b => b.text).find(text => text.includes("ship it")) ?? null
  h.link.emit({ event: "workflow_run_updated", session_id: "r1", workflow_run: { id: "run1" } } as never); await settle()
  assert.equal(banner(), null, "workflow progress belongs to Workflows")
  assert.deepEqual(h.room.state.get().agents[0]!.banners, [])
  status = "completed"
  h.link.emit({ event: "room_workflows_changed", inventory: { session_id: "r1" } } as never); await settle()
  assert.equal(banner(), null, "a completed workflow leaves the banners")
  const requests = h.link.requests.length
  h.link.emit({ event: "room_workflows_changed", inventory: { session_id: "another-room" } } as never); await settle()
  assert.equal(h.link.requests.length, requests, "another Room's workflow change does not refresh this one")
  await h.room.close()
})

test("WT-07 a refresh of a Room whose agents are known asks for the state and the history together", async () => {
  const h = harness(); await settle()
  const inFlight: string[] = []
  let release!: () => void
  const gate = new Promise<void>(resolve => { release = resolve })
  const send = h.link.send.bind(h.link) as (request: Record<string, unknown>, options?: unknown) => Promise<unknown>
  ;(h.link as unknown as { send: typeof send }).send = async (request, options) => { inFlight.push(Object.keys(request)[0]!); await gate; return send(request, options) }
  const refreshing = h.room.refresh()
  await settle()
  assert.deepEqual(inFlight.sort(), ["GetSessionHistoryOutline", "GetSessionState", "ListKernelAccessGrants"], "history, state and finite access windows are read concurrently")
  release(); await refreshing
  assert.equal(h.room.state.get().transcripts.a1?.turns[0]?.turn_id, "last")
  assert.equal(h.room.state.get().phase, "ready")
  await h.room.close()
})

test("MP-10 a refresh while a reply streams reads only the latest two turns and keeps the turns the Room already holds", async () => {
  const h = harness(); await settle()
  const pages: number[] = []
  h.link.answer = request => {
    if ("GetSessionState" in request) return state()
    if ("GetSessionHistoryOutline" in request) { pages.push((request.GetSessionHistoryOutline as { latest_prompt_count: number }).latest_prompt_count); return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [turn("last", 10, "last answer"), turn("next", 20, "streaming")], next_cursor: { before_sequence: 10 } }] } } }
    return {}
  }
  await h.room.refresh()
  assert.deepEqual(pages, [2], "the open turn and the one before it, not a full page each time")
  assert.deepEqual(h.room.state.get().transcripts.a1?.turns.map(item => item.turn_id), ["last", "next"])
  assert.deepEqual(h.room.state.get().transcripts.a1?.cursor, { before_sequence: 10 }, "older history stays pageable")
  await h.room.close()
})

test("WT-07 an agent that joined the Room since the last read gets its history in a follow-up read", async () => {
  const h = harness(); await settle()
  const withNewcomer = () => { const snapshot = state(); (snapshot.SessionState.session.agents as unknown[]).push({ id: "a2", alias: "Newcomer", provider: "codex", model: "gpt-0-demo" }); return snapshot }
  const asked: string[][] = []
  h.link.answer = request => {
    if ("GetSessionState" in request) return withNewcomer()
    if ("GetSessionHistoryOutline" in request) { asked.push((request.GetSessionHistoryOutline as { agent_ids: string[] }).agent_ids); return outline() }
    return {}
  }
  await h.room.refresh()
  assert.deepEqual(asked, [["a1"], ["a1", "a2"]], "the early read for the known agent, then one for the full set")
  await h.room.close()
})

test("a Room agent carries the effort, mode and permission the kernel keeps for it, with the Room's defaults behind its own overrides", async () => {
  const h = harness()
  h.link.answer = request => {
    const session = { id: "r1", agents: [{ id: "a1", alias: "Agent", provider: "codex", model: "gpt-0-demo", effort: "low", execution_mode_override: "plan", permission_level_override: null }, { id: "a2", alias: "Other", provider: "codex", model: "gpt-0-demo", variant: "high" }], agent_defaults: { execution_mode: "build", permission_level: "required" }, prompt_states: {} }
    if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: recordedSessionStateReply({ session, agent_activity: {} }), history: outline() } }
    if ("GetSessionState" in request) return recordedSessionStateReply({ session, agent_activity: {} })
    if ("GetSessionHistoryOutline" in request) return outline()
    return {}
  }
  await h.room.refresh()
  assert.deepEqual(h.room.state.get().agents.map(agent => [agent.effort, agent.mode, agent.permission]), [["low", "plan", "required"], ["high", "build", "required"]])
})

const permission = { surface: "card", card_type: "provider_native_permission", id: "i1", agent_id: "a1", kind: "permission", level: "warning", title: "Run command", message: "Allow npm test?", requested_at_ms: 5, choices: [{ id: "allow", label: "Allow once", style: "primary" }, { id: "deny", label: "Deny", style: "danger" }, { id: "always", label: "Always", requires_passkey: true }] }
test("a pending permission prompt of an agent appears in the Room and clears when the kernel drops it", async () => {
  activeInteractions = [permission, { surface: "card", card_type: "provider_native_permission", id: "op", kernel_operation_id: "sudo:1", kind: "permission", message: "kernel-owned", choices: [{ id: "x", label: "x" }] }, { id: "bad", agent_id: "a1", kind: "choice" }]
  const h = harness(); await settle()
  const [interaction, ...others] = h.room.state.get().interactions
  assert.equal(others.length, 0, "kernel-operation and malformed entries are not agent prompts")
  assert.deepEqual({ id: interaction!.id, agentId: interaction!.agentId, kind: interaction!.kind, level: interaction!.level, title: interaction!.title, message: interaction!.message }, { id: "i1", agentId: "a1", kind: "permission", level: "warning", title: "Run command", message: "Allow npm test?" })
  assert.deepEqual(interaction!.choices.map(c => [c.id, c.requiresPasskey === true]), [["allow", false], ["deny", false], ["always", true]])
  activeInteractions = []
  h.link.emit({ event: "runtime_interactions_changed", session_id: "r1", active_interactions: [] } as never); await settle()
  assert.deepEqual(h.room.state.get().interactions, [])
  await h.room.close()
})
test("a Vault unlock question keeps the duration each of its choices unlocks for", async () => {
  activeInteractions = [{ surface: "card", card_type: "provider_native_permission", id: "u1", agent_id: "a1", kind: "choice", level: "critical", title: "Unlock Chariox Vault", message: "Needs the Vault.", requested_at_ms: 6,
    choices: [{ id: "unlock_once", label: "Just this once", vault_unlock: { kind: "once" } }, { id: "unlock_kernel", label: "Until the machine stops", style: "primary", vault_unlock: { kind: "until_kernel_stops" } }, { id: "cancel", label: "Cancel", style: "danger" }],
    custom_choice: { id: "passphrase", label: "Vault passphrase", input_kind: "secret" } }]
  const h = harness(); await settle()
  const [interaction] = h.room.state.get().interactions
  assert.deepEqual(interaction!.choices.map(c => [c.id, c.unlock]), [["unlock_once", { kind: "once" }], ["unlock_kernel", { kind: "until_kernel_stops" }], ["cancel", null]])
  assert.equal(interaction!.customChoice?.secret, true)
  await h.room.close()
})
test("answering a permission prompt sends the kernel's own choice and reads the Room again; a refusal is reported", async () => {
  activeInteractions = [permission]
  const h = harness(); await settle()
  const answered: unknown[] = []
  const before = h.link.answer
  h.link.answer = request => {
    if ("RespondToInteraction" in request) { answered.push(request.RespondToInteraction); activeInteractions = []; return { InteractionResponded: { interaction_id: "i1", choice_id: (request.RespondToInteraction as { choice_id: string }).choice_id, outcome: "answered" } } }
    return before(request)
  }
  const result = await h.room.answerInteraction("i1", "allow")
  assert.deepEqual(result, { answered: true })
  assert.deepEqual(answered, [{ session_id: "r1", interaction_id: "i1", choice_id: "allow", custom_reply: null }])
  await settle()
  assert.deepEqual(h.room.state.get().interactions, [])
  assert.deepEqual(await h.room.answerInteraction("gone", "allow"), { answered: false, reason: "This prompt is no longer waiting for an answer." })
  activeInteractions = [permission]; await h.room.refresh()
  h.link.answer = request => { if ("RespondToInteraction" in request) throw new Error("PASSKEY_REQUIRED"); return before(request) }
  const refused = await h.room.answerInteraction("i1", "always")
  assert.equal(refused.answered, false)
  activeInteractions = []
  await h.room.close()
})
test("losing the race to answer a decision is an expected outcome: respondToInteraction declares interaction_closed expected, settles as closed and the decision leaves with the next read", async () => {
  activeInteractions = [permission]
  const h = harness(); await settle()
  const before = h.link.answer
  const sent: Array<{ readonly expectedFailure?: (message: string, code?: string | null) => boolean }> = []
  const send = h.link.send.bind(h.link) as (request: Record<string, unknown>, options?: unknown) => Promise<unknown>
  ;(h.link as unknown as { send: typeof send }).send = async (request, options) => { if ("RespondToInteraction" in request) sent.push(options as never); return send(request, options) }
  h.link.answer = request => {
    if ("RespondToInteraction" in request) { activeInteractions = []; throw Object.assign(new Error("interaction_closed: someone else answered or it expired (retryable=false)"), { code: "interaction_closed", kernelRefused: true }) }
    return before(request)
  }
  assert.equal(await h.room.respondToInteraction("i1", { choiceId: "allow" }), "closed")
  assert.ok(sent[0]?.expectedFailure?.("anything", "interaction_closed") === true, "the request declares interaction_closed expected")
  assert.ok(sent[0]?.expectedFailure?.("anything", "local_transport_error") === false, "any other failure stays a failure")
  await settle()
  assert.deepEqual(h.room.state.get().interactions, [])
  activeInteractions = []
  await h.room.close()
})
test("losing the race to answer a prompt is an expected outcome: the kernel's interaction_closed is not logged as a failure and the prompt leaves with the next read", async () => {
  activeInteractions = [permission]
  const h = harness(); await settle()
  const before = h.link.answer
  const sent: Array<{ readonly expectedFailure?: (message: string, code?: string | null) => boolean }> = []
  const send = h.link.send.bind(h.link) as (request: Record<string, unknown>, options?: unknown) => Promise<unknown>
  ;(h.link as unknown as { send: typeof send }).send = async (request, options) => { if ("RespondToInteraction" in request) sent.push(options as never); return send(request, options) }
  h.link.answer = request => {
    if ("RespondToInteraction" in request) { activeInteractions = []; throw Object.assign(new Error("interaction_closed: someone else answered or it expired (retryable=false)"), { code: "interaction_closed", kernelRefused: true }) }
    return before(request)
  }
  const result = await h.room.answerInteraction("i1", "allow")
  assert.deepEqual(result, { answered: false, closed: true, reason: "This prompt is no longer waiting for an answer." })
  assert.ok(sent[0]?.expectedFailure?.("anything", "interaction_closed") === true, "the request declares interaction_closed expected")
  assert.ok(sent[0]?.expectedFailure?.("anything", "local_transport_error") === false, "any other failure stays a failure")
  await settle()
  assert.deepEqual(h.room.state.get().interactions, [])
  activeInteractions = []
  await h.room.close()
})
test("a question with a typed answer keeps its free-text choice", async () => {
  activeInteractions = [{ surface: "card", card_type: "provider_native_permission", id: "q1", agent_id: "a1", kind: "choice", message: "Which branch?", choices: [{ id: "main", label: "main" }], custom_choice: { id: "other", label: "Other", placeholder: "branch name", min_length: 2, max_length: 40, input_kind: "text" } }, permission]
  const h = harness(); await settle()
  const [question, prompt] = h.room.state.get().interactions
  assert.deepEqual(question!.customChoice, { id: "other", label: "Other", placeholder: "branch name", minLength: 2, maxLength: 40, secret: false })
  assert.equal(prompt!.customChoice, null, "a permission prompt takes no typed reply")
  activeInteractions = []
  await h.room.close()
})
const sudo = { entry_id: "sudo:ab12", session_id: "r1", agent_id: "a1", expires_at_ms: 4_000_000_000_000, duration_minutes: 60, revision: 3 }
function sudoHarness() {
  const h = harness()
  const before = h.link.answer
  const calls: string[] = []
  let windows: unknown[] = [sudo, { ...sudo, entry_id: "sudo:other", session_id: "elsewhere" }, { ...sudo, entry_id: "sudo:bad", duration_minutes: 7 }]
  h.link.answer = request => {
    if ("ListKernelAccessGrants" in request) return { KernelAccessGrantsListed: { sudo_turns: windows } }
    if ("ExtendKernelSudo" in request) { calls.push(JSON.stringify(request)); windows = [{ ...sudo, revision: 4, duration_minutes: 120 }]; return { KernelSudoExtended: {} } }
    if ("RevokeKernelAccessGrant" in request) { calls.push(JSON.stringify(request)); windows = []; return { KernelAccessRevoked: {} } }
    return before(request)
  }
  return { ...h, calls }
}
test("a Room lists its own live sudo windows and extends or revokes them through the kernel", async () => {
  const h = sudoHarness(); await settle()
  assert.deepEqual(h.room.state.get().sudoWindows.map(w => [w.entryId, w.agentId, w.revision]), [["sudo:ab12", "a1", 3]])
  assert.deepEqual(await h.room.controlSudo("sudo:ab12", "extend"), { done: true })
  assert.deepEqual(JSON.parse(h.calls[0]!), { ExtendKernelSudo: { session_id: "r1", attachment_id: "attachment", entry_id: "sudo:ab12", revision: 3 } })
  assert.equal(h.room.state.get().sudoWindows[0]?.durationMinutes, 120)
  assert.deepEqual(await h.room.controlSudo("sudo:ab12", "revoke"), { done: true })
  assert.deepEqual(JSON.parse(h.calls[1]!), { RevokeKernelAccessGrant: { grant_id: "sudo:ab12" } })
  assert.deepEqual(h.room.state.get().sudoWindows, [])
  assert.equal((await h.room.controlSudo("sudo:ab12", "revoke")).done, false)
  await h.room.close()
})
test("a kernel older than sudo windows is not asked for them", async () => {
  const h = sudoHarness(); h.link.statusValue = { state: "ready", protocol: 500 }; h.link.setStatus({ state: "ready", protocol: 500 }); await settle()
  await h.room.refresh(); await settle()
  assert.ok(!h.link.requests.some(request => "ListKernelAccessGrants" in request))
  await h.room.close()
})

test("archived agents leave the active Room while their retained history remains valid", async () => {
  const h = harness()
  await settle()
  h.link.answer = request => {
    if ("GetSessionState" in request) { const reply = state(); Object.assign(reply.SessionState.session.agents[0]!, { archived: true }); return reply }
    if ("GetSessionHistoryOutline" in request) return outline()
    return undefined
  }
  h.link.emit({ event: "session_snapshot", session_id: "r1" } as Parameters<typeof h.link.emit>[0])
  await settle()
  assert.equal(h.room.state.get().phase, "ready")
  assert.equal(h.room.state.get().agents.length, 0)
  await h.room.close()
})

test("a genuinely missing Room still fails after authoritative reattachment", async () => {
  const h = harness(); await settle()
  const original = h.link.answer
  h.link.answer = request => { if ("AttachSessionView" in request) throw new Error("The Room no longer exists."); return original(request) }
  h.link.emit({ event: "session_unavailable", session_id: "r1", message: "Current session is no longer available." } as unknown as import("../platform/kernel-link.js").KernelEventRecord)
  assert.equal(h.room.state.get().phase, "offline")
  h.link.emit({ event: "transport_resumed", session_id: "r1" } as unknown as import("../platform/kernel-link.js").KernelEventRecord)
  await settle()
  assert.equal(h.room.state.get().phase, "failed")
  assert.equal(h.room.state.get().error, "The Room no longer exists.")
  await h.room.close()
})


test("MP-08 a Room refreshed before the passkey feed reaches its connection stays ready and reads task access once the feed arrives", async () => {
  const h = harness()
  h.link.feedOnWatch = false
  h.link.accessReply = { KernelAccessGrantsListed: { grants: [], sudo_turns: [{ entry_id: "window", session_id: "r1", agent_id: "a1", expires_at_ms: Date.now() + 60000 }] } }
  await settle()
  await h.room.refresh()
  assert.equal(h.room.state.get().phase, "ready", "kernel access that is not available yet does not fail the Room")
  assert.equal(h.room.state.get().error, null)
  assert.ok(!h.link.requests.some(request => "ListKernelAccessGrants" in request), "task access is not asked for before the feed")
  h.link.emit({ event: "passkey_prompts_changed", prompts: [] } as never); await settle()
  assert.ok(h.room.state.get().agents[0]?.banners.some(banner => banner.revokeId === "window"), "the feed's arrival reads the task access windows")
  await h.room.close()
})

test("MP-08 revoking task access sends only the window's exact public revoke handle", async () => {
  const h = harness(); await settle()
  h.link.accessReply = { KernelAccessGrantsListed: { grants: [], sudo_turns: [{ entry_id: "window", session_id: "r1", agent_id: "a1", expires_at_ms: Date.now() + 60000 }] } }
  await h.room.refresh()
  await assert.rejects(h.room.revokeSudo("other"), /no longer in the Room/)
  const original = h.link.answer
  h.link.answer = request => {
    if ("RevokeKernelAccessGrant" in request) { h.link.accessReply = { KernelAccessGrantsListed: { grants: [], sudo_turns: [] } }; return { KernelAccessRevoked: { revoked: 1 } } }
    return original(request)
  }
  await h.room.revokeSudo("window")
  assert.deepEqual(h.link.requests.find(request => "RevokeKernelAccessGrant" in request), { RevokeKernelAccessGrant: { grant_id: "window" } })
  assert.ok(!h.room.state.get().agents[0]?.banners.some(banner => banner.revokeId))
  await h.room.close()
})


test("A /sudo decision is answered with the passkey only on the choice that needs it, and a refused passkey says so", async () => {
  const h = harness(); await settle()
  const original = h.link.answer
  const sent: unknown[] = []
  let refuse = true
  h.link.answer = request => {
    if ("GetSessionState" in request) {
      const value = state()
      Object.assign(value.SessionState.session, { active_interactions: sent.length < 3 ? [sudoDecision] : [] })
      return value
    }
    if ("RespondToInteraction" in request) {
      sent.push(request.RespondToInteraction)
      if (refuse && (request.RespondToInteraction as { choice_id: string }).choice_id === "approve") { refuse = false; return new Error("resolve runtime interaction: PASSKEY_REJECTED") }
      return { InteractionResponded: { interaction_id: "sudo-entry-1", choice_id: (request.RespondToInteraction as { choice_id: string }).choice_id, outcome: "answered" } }
    }
    return original(request)
  }
  await h.room.refresh()
  assert.equal(h.room.state.get().decisions[0]?.id, "sudo-entry-1")
  await assert.rejects(h.room.respondToInteraction("sudo-entry-1", { choiceId: "approve" }), /Enter your Chariox passkey to approve/)
  assert.equal(sent.length, 0)
  await assert.rejects(h.room.respondToInteraction("sudo-entry-1", { choiceId: "approve", passkey: "wrong" }), /^Error: That passkey is not correct\.$/)
  await h.room.respondToInteraction("sudo-entry-1", { choiceId: "refuse", passkey: "ignored" })
  await h.room.respondToInteraction("sudo-entry-1", { choiceId: "approve", passkey: "right" })
  assert.deepEqual(sent, [
    { session_id: "r1", interaction_id: "sudo-entry-1", choice_id: "approve", custom_reply: null, passkey: "wrong" },
    { session_id: "r1", interaction_id: "sudo-entry-1", choice_id: "refuse", custom_reply: null },
    { session_id: "r1", interaction_id: "sudo-entry-1", choice_id: "approve", custom_reply: null, passkey: "right" },
  ])
  assert.deepEqual(h.room.state.get().decisions, [])
  await h.room.close()
})

test("An ordinary critical approval is sent without a passkey so the kernel's remember window can honour it, and asks for one only when the kernel does", async () => {
  const h = harness(); await settle()
  const original = h.link.answer
  const sent: Record<string, unknown>[] = []
  let windowOpen = true
  h.link.answer = request => {
    if ("GetSessionState" in request) {
      const value = state()
      Object.assign(value.SessionState.session, { active_interactions: [{ surface: "card", card_type: "provider_native_permission", id: "i", agent_id: "a1", kind: "permission", level: "critical", message: "pnpm deploy", requested_at_ms: 1, choices: [{ id: "approve", label: "Approve", requires_passkey: true }] }] })
      return value
    }
    if ("RespondToInteraction" in request) {
      sent.push(request.RespondToInteraction as Record<string, unknown>)
      if (!windowOpen) return new Error("resolve runtime interaction: PASSKEY_REQUIRED approving this critical action needs your Chariox passkey")
      return { InteractionResponded: { interaction_id: "i", choice_id: (request.RespondToInteraction as { choice_id: string }).choice_id, outcome: "answered" } }
    }
    return original(request)
  }
  await h.room.refresh()
  await h.room.respondToInteraction("i", { choiceId: "approve", passkey: "" })
  assert.deepEqual(sent, [{ session_id: "r1", interaction_id: "i", choice_id: "approve", custom_reply: null }], "no passkey travels when none was typed")
  windowOpen = false
  await assert.rejects(h.room.respondToInteraction("i", { choiceId: "approve" }), /^Error: Enter your Chariox passkey to approve\.$/)
  await h.room.respondToInteraction("i", { choiceId: "approve", passkey: "right" }).catch(() => {})
  assert.equal((sent.at(-1) as Record<string, unknown>).passkey, "right", "a typed passkey is still sent")
  await h.room.close()
})

test("PANE-09 a Room workspace image is read through the kernel for its agent", async () => {
  const h = harness(); await settle()
  const png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="
  let content: Record<string, unknown> = { path: "artifacts/screen.png", content_base64: png, size_bytes: 70, truncated: false }
  const previous = h.link.answer
  h.link.answer = request => {
    if ("GetSessionState" in request) return state(true)
    if ("GetWorkspaceFileContent" in request) return { WorkspaceFileContent: { content } }
    return previous(request)
  }
  await h.room.refresh()
  const image = await h.room.readImage("a1", "/worktree/artifacts/screen.png")
  assert.equal(image.mime, "image/png")
  assert.deepEqual([...image.bytes], [...Buffer.from(png, "base64")])
  assert.deepEqual(h.link.requests.find(request => "GetWorkspaceFileContent" in request), { GetWorkspaceFileContent: { workspace_id: "/repo", worktree_id: "/worktree", path: "artifacts/screen.png", compare_ref: null, known_fingerprint: null, max_bytes: 1000000 } })
  content = { path: "plot.svg", content_text: '<?xml version="1.0"?>\n<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><circle cx="5" cy="5" r="4"/></svg>', size_bytes: 100, truncated: false }
  const svg = await h.room.readImage("a1", "plot.svg")
  assert.equal(svg.mime, "image/svg+xml")
  content = { path: "notes.png", content_text: "not an image", size_bytes: 12, truncated: false }
  await assert.rejects(h.room.readImage("a1", "notes.png"), /not a PNG, JPEG, GIF, WebP or SVG image/)
  content = { path: "big.png", content_base64: png, size_bytes: 2000000, truncated: true }
  await assert.rejects(h.room.readImage("a1", "big.png"), /larger than 1 MB/)
  await assert.rejects(h.room.readImage("a1", "/elsewhere/../screen.png"), /outside/)
  await h.room.close()
})

test("PANE-09 an image the agent drew into a temp directory is read with the kernel's own file read", async () => {
  const h = harness(); await settle()
  const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64")
  let file = Buffer.concat([png, Buffer.alloc(300 * 1024)])
  const previous = h.link.answer
  h.link.answer = request => {
    if ("GetSessionState" in request) return state(true)
    if ("ReadKernelFile" in request) {
      const { path, offset, length } = request.ReadKernelFile as { path: string; offset: number; length: number }
      const data = file.subarray(offset, offset + length)
      return { KernelFileChunk: { path, offset, data_base64: data.toString("base64"), size: file.length, eof: offset + data.length >= file.length } }
    }
    return previous(request)
  }
  await h.room.refresh()
  const image = await h.room.readImage("a1", "/tmp/cost_chart/cost_by_model.png")
  assert.equal(image.mime, "image/png")
  assert.equal(image.bytes.length, file.length, "every chunk arrives in order")
  assert.ok(image.bytes.subarray(0, png.length).every((byte, index) => byte === png[index]))
  const reads = h.link.requests.filter(request => "ReadKernelFile" in request).map(request => request.ReadKernelFile as { path: string; offset: number; length: number })
  assert.deepEqual(reads.map(read => [read.path, read.offset, read.length]), [["/tmp/cost_chart/cost_by_model.png", 0, 262144], ["/tmp/cost_chart/cost_by_model.png", 262144, 262144]])
  assert.equal(h.link.requests.some(request => "GetWorkspaceFileContent" in request), false)
  file = Buffer.alloc(1_000_001)
  await assert.rejects(h.room.readImage("a1", "/var/tmp/big.png"), /larger than 1 MB/)
  await assert.rejects(h.room.readImage("a1", "/tmp/../etc/shadow.png"), /outside/)
  file = Buffer.concat([png])
  assert.equal((await h.room.readImage("a1", "/home/me/.cache/agent-tmp/plot.png")).mime, "image/png", "any full path outside the worktree goes through the kernel's file read")
  await h.room.close()
})

test("MP-08 a visual page the agent wrote is read as text, from its worktree or with the kernel's own file read", async () => {
  const h = harness(); await settle()
  const page = '<div id="chart"></div><script>document.getElementById("chart").textContent = "42"</script>'
  let kernelFile = Buffer.from(page)
  const previous = h.link.answer
  h.link.answer = request => {
    if ("GetSessionState" in request) return state(true)
    if ("GetWorkspaceFileContent" in request) return { WorkspaceFileContent: { content: { path: "tmp/chart.html", content_text: page, size_bytes: page.length, truncated: false } } }
    if ("ReadKernelFile" in request) {
      const { path, offset, length } = request.ReadKernelFile as { path: string; offset: number; length: number }
      const data = kernelFile.subarray(offset, offset + length)
      return { KernelFileChunk: { path, offset, data_base64: data.toString("base64"), size: kernelFile.length, eof: offset + data.length >= kernelFile.length } }
    }
    return previous(request)
  }
  await h.room.refresh()
  assert.deepEqual(await h.room.readVisual("a1", "/worktree/tmp/chart.html"), { path: "tmp/chart.html", html: page })
  assert.deepEqual(h.link.requests.find(request => "GetWorkspaceFileContent" in request), { GetWorkspaceFileContent: { workspace_id: "/repo", worktree_id: "/worktree", path: "tmp/chart.html", compare_ref: null, known_fingerprint: null, max_bytes: 1000000 } })
  assert.deepEqual(await h.room.readVisual("a1", "/Users/me/project/tmp/aa-index.html"), { path: "/Users/me/project/tmp/aa-index.html", html: page })
  kernelFile = Buffer.alloc(1_000_001, 0x20)
  await assert.rejects(h.room.readVisual("a1", "/tmp/big.html"), /larger than 1 MB/)
  await assert.rejects(h.room.readVisual("a1", "/tmp/../etc/page.html"), /outside/)
  await h.room.close()
})

test("PANE-09 a workspace image asked for while the Room connects is read once it is ready", async () => {
  const h = harness(true)
  assert.notEqual(h.room.state.get().phase, "ready")
  const image = h.room.readImage("a1", "artifacts/screen.png")
  await settle()
  assert.equal(h.room.state.get().phase, "ready")
  assert.equal((await image).mime, "image/png")
  await h.room.close()
})

test("UX-REQUEST-STORM new output re-reads the history alone, and a burst of events costs one follow-up read", async () => {
  const h = harness(); await settle()
  const before = h.link.requests.length
  h.link.emit({ event: "terminal_output", session_id: "r1" } as never)
  await settle()
  assert.deepEqual(h.link.requests.slice(before).map(request => Object.keys(request)[0]), ["GetSessionHistoryOutline"], "output does not change the Room, so its state is not read again")
  const calm = h.link.requests.length
  let release = (_: unknown) => {}
  h.link.answer = request => "GetSessionHistoryOutline" in request ? new Promise(resolve => { release = resolve }) : state()
  for (let i = 0; i < 5; i++) h.link.emit({ event: "terminal_output", session_id: "r1" } as never)
  h.link.emit({ event: "agent_activity_changed", session_id: "r1" } as never)
  await settle()
  release(outline())
  await settle()
  release(outline())
  await settle()
  assert.deepEqual(h.link.requests.slice(calm).map(request => Object.keys(request)[0]), ["GetSessionHistoryOutline", "GetSessionHistoryOutline", "GetSessionState"], "one read in flight, one follow-up (history with state) because an event changed the Room")
  await h.room.close()
})

function pacedRoom(agents: string[] = ["a1"]) {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 572 }
  const held: { run: () => void; delay: number }[] = []
  const releases: (() => void)[] = []
  let clock = 0
  const roomState = () => { const value = state(); value.SessionState.session.agents = agents.map(id => ({ id, alias: id, provider: "codex", model: "gpt-0-demo" })) as never; return value }
  link.answer = request => {
    if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: roomState(), history: outline() } }
    if ("GetSessionState" in request) return roomState()
    if ("GetSessionHistoryOutline" in request) return new Promise(resolve => { releases.push(() => resolve(outline())) })
    return {}
  }
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }), now: () => clock, schedule: (run, delay) => { const entry = { run, delay }; held.push(entry); return () => { held.splice(held.indexOf(entry), 1) } } })
  const outlineReads = () => link.requests.filter(request => "GetSessionHistoryOutline" in request).map(request => (request.GetSessionHistoryOutline as { agent_ids: string[] }).agent_ids)
  /** Answers the read in flight after it has taken `ms`. */
  const answerAfter = (ms: number) => { clock += ms; releases.shift()!() }
  return { link, room, held, outlineReads, answerAfter, at: { attachmentId: "attachment" } }
}

test("UX-REQUEST-STORM output is read one request at a time, the next no sooner than the last one took", async () => {
  const h = pacedRoom(); await settle()
  const calm = h.outlineReads().length
  h.link.emit({ event: "terminal_output", session_id: "r1", records: [{ agent_id: "a1" }] } as unknown as KernelEventRecord, h.at)
  await settle()
  for (let i = 0; i < 5; i++) h.link.emit({ event: "terminal_output", session_id: "r1", records: [{ agent_id: "a1" }] } as unknown as KernelEventRecord, h.at)
  h.answerAfter(120); await settle()
  assert.equal(h.outlineReads().length - calm, 1, "the output that arrived during the read waits for the pause")
  assert.deepEqual(h.held.map(entry => entry.delay), [120], "the pause is as long as the read before it took")
  h.link.emit({ event: "terminal_output", session_id: "r1", records: [{ agent_id: "a1" }] } as unknown as KernelEventRecord, h.at)
  await settle()
  assert.equal(h.outlineReads().length - calm, 1, "output during the pause joins the follow-up read")
  h.held[0].run(); await settle()
  assert.equal(h.outlineReads().length - calm, 2)
  h.answerAfter(10); await settle()
  assert.equal(h.held.length, 0, "nothing arrived during the follow-up, so nothing is read again")
  assert.equal(h.outlineReads().length - calm, 2)
  await h.room.close()
})

test("UX-REQUEST-STORM a change of the Room during the pause is read at once, and a closed Room reads nothing more", async () => {
  const h = pacedRoom(); await settle()
  const calm = h.outlineReads().length
  h.link.emit({ event: "terminal_output", session_id: "r1", records: [{ agent_id: "a1" }] } as unknown as KernelEventRecord, h.at)
  await settle()
  h.link.emit({ event: "terminal_output", session_id: "r1", records: [{ agent_id: "a1" }] } as unknown as KernelEventRecord, h.at)
  h.answerAfter(80); await settle()
  assert.equal(h.held.length, 1)
  h.link.emit({ event: "session_metadata_changed", session_id: "r1" } as unknown as KernelEventRecord, h.at)
  await settle()
  assert.equal(h.held.length, 0, "the state is not worth pausing for")
  assert.equal(h.outlineReads().length - calm, 2)
  h.answerAfter(5); await settle()
  h.link.emit({ event: "terminal_output", session_id: "r1", records: [{ agent_id: "a1" }] } as unknown as KernelEventRecord, h.at)
  await settle()
  h.link.emit({ event: "terminal_output", session_id: "r1", records: [{ agent_id: "a1" }] } as unknown as KernelEventRecord, h.at)
  h.answerAfter(50); await settle()
  assert.equal(h.held.length, 1)
  await h.room.close()
  assert.equal(h.held.length, 0, "closing the Room cancels the pause")
})

test("UX-REQUEST-STORM output is read for the agents that produced it", async () => {
  const h = pacedRoom(["a1", "a2"]); await settle()
  const calm = h.outlineReads().length
  h.link.emit({ event: "terminal_output", session_id: "r1", records: [{ agent_id: "a2" }, { agent_id: "a2" }] } as unknown as KernelEventRecord, h.at)
  await settle()
  assert.deepEqual(h.outlineReads().slice(calm), [["a2"]])
  h.link.emit({ event: "assistant_message_completed", session_id: "r1", agent_id: "a1" } as unknown as KernelEventRecord, h.at)
  h.link.emit({ event: "terminal_output", session_id: "r1", records: [{ agent_id: "a2" }] } as unknown as KernelEventRecord, h.at)
  h.answerAfter(5); await settle()
  h.held[0].run(); await settle()
  assert.deepEqual(h.outlineReads().slice(calm + 1).map(ids => [...ids].sort()), [["a1", "a2"]], "output of both agents while a read was in flight is read together")
  h.answerAfter(5); await settle()
  h.link.emit({ event: "terminal_output", session_id: "r1" } as unknown as KernelEventRecord, h.at)
  await settle()
  assert.deepEqual(h.outlineReads().slice(calm + 2).map(ids => [...ids].sort()), [["a1", "a2"]], "output that names no agent is read for all of them")
  await h.room.close()
})

test("UX-REQUEST-STORM a follow-up read keeps naming only the agent that produced the output", async () => {
  const h = pacedRoom(["a1", "a2", "a3"]); await settle()
  const calm = h.outlineReads().length
  h.link.emit({ event: "terminal_output", session_id: "r1", records: [{ agent_id: "a2" }] } as unknown as KernelEventRecord, h.at)
  await settle()
  h.link.emit({ event: "terminal_output", session_id: "r1", records: [{ agent_id: "a2" }] } as unknown as KernelEventRecord, h.at)
  h.answerAfter(5); await settle()
  h.held[0].run(); await settle()
  assert.deepEqual(h.outlineReads().slice(calm).map(ids => [...ids].sort()), [["a2"], ["a2"]], "only a2 streamed, so neither read asks for a1 or a3")
  await h.room.close()
})

test("a long last message is whole when the Room first shows, not swapped in under the reader", async () => {
  const row = (index: number, text: string, total: number) => ({ entry_index: index, fragment_start: 0, fragment_end: text.length, total_chars: total, entry: { kind: "provider_output", text } })
  const long = { ...turn("last", 10, ""), summary: row(11, "START", 12), blobs: [{ blob_id: "whole", kind: "provider_output", title: "Assistant", summary: "1 entry", sequence_start: 11, sequence_end: 11, entry_count: 1, total_chars: 12, timestamp_ms: 2 }] }
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 572 }
  link.answer = request => {
    if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: state(), history: { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [long], next_cursor: null }] } } } }
    if ("GetSessionHistoryBlobContent" in request) return { SessionHistoryBlobContent: { blob_id: "whole", entries: [row(11, "START and END", 12)] } }
    return {}
  }
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }) })
  const readyWith: (string | undefined)[] = []
  room.state.subscribe(() => { if (room.state.get().phase === "ready") readyWith.push(Object.keys(room.state.get().transcripts.a1?.blobs ?? {}).join()) })
  await settle()
  assert.ok(readyWith.length > 0 && readyWith.every(blobs => blobs === "whole"), `ready with ${JSON.stringify(readyWith)}`)
  await room.close()
})

test("a reattached Room subscribes while its truncated message is still loading", async () => {
  const h = harness(); await settle()
  const original = h.link.answer
  const long = { ...turn("last", 10, "START"), summary: { entry_index: 11, fragment_start: 0, fragment_end: 5, total_chars: 12, entry: { kind: "provider_output", text: "START" } }, blobs: [{ blob_id: "whole", kind: "provider_output", title: "Assistant", summary: "1 entry", sequence_start: 11, sequence_end: 11, entry_count: 1, total_chars: 12, timestamp_ms: 2 }] }
  let release!: (reply: unknown) => void
  const loading = new Promise(resolve => { release = resolve })
  h.link.answer = request => {
    if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: "replacement", session_id: "r1" }, state: state(), history: { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [long], next_cursor: null }] } } } }
    if ("GetSessionHistoryBlobContent" in request) return loading
    if ("GetSessionHistoryOutline" in request) return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [turn("fresh", 20, "stream continued")], next_cursor: null }] } }
    return original(request)
  }
  try {
    h.link.emit({ event: "session_unavailable", session_id: "r1" } as KernelEventRecord); await settle()
    h.link.setStatus({ state: "ready", protocol: 572 }); await settle()
    assert.ok(h.link.subscriptions.has("replacement"), "output events must be followed while the long message loads")
    h.link.emit({ event: "assistant_message_completed", session_id: "r1", agent_id: "a1" } as unknown as KernelEventRecord)
    release({ SessionHistoryBlobContent: { blob_id: "whole", entries: [{ entry_index: 11, entry: { kind: "provider_output", text: "START and END" } }] } }); await settle()
    await h.room.refreshHistory()
    assert.equal(h.room.state.get().transcripts.a1?.turns.at(-1)?.turn_id, "fresh")
  } finally { release({}); await settle(); await h.room.close() }
})

test("a Room closed while its attach is still on the way detaches the attachment the kernel then grants", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 572 }
  let grant = (_: unknown) => {}
  link.answer = request => "AttachSessionView" in request ? new Promise(resolve => { grant = resolve }) : {}
  const open = shareKernelLinks(() => link)
  const holder = open(kernelId("k1"))
  const room = startRoomSession({ kernelId: kernelId("k1"), roomId: "r1", openKernelLink: open, acknowledge: async () => ({ acknowledged: true }) })
  await settle()
  const closing = room.close()
  grant({ SessionViewAttached: { attachment: { id: "late", session_id: "r1" }, state: state(), history: outline() } })
  await closing
  assert.ok(link.requests.some(request => "DetachFromSession" in request && JSON.stringify(request).includes("late")), "the kernel is told to drop the attachment")
  await holder.close()
})

test("a Room closed while its attach is still on the way keeps cleanup access past the close wait until the attach settles", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 572 }
  let grant = (_: unknown) => {}
  link.answer = request => "AttachSessionView" in request ? new Promise(resolve => { grant = resolve }) : {}
  const open = shareKernelLinks(() => link)
  const holder = open(kernelId("k1"))
  const deadlines: (() => void)[] = []
  const room = startRoomSession({ kernelId: kernelId("k1"), roomId: "r1", openKernelLink: open, acknowledge: async () => ({ acknowledged: true }), schedule: run => { deadlines.push(run); return () => {} } })
  await settle()
  const closing = room.close()
  await settle()
  for (const run of deadlines) run()
  await closing
  grant({ SessionViewAttached: { attachment: { id: "late", session_id: "r1" }, state: state(), history: outline() } })
  await settle()
  assert.ok(link.requests.some(request => "DetachFromSession" in request && JSON.stringify(request).includes("late")), "the kernel is told to drop the attachment that arrived after the wait")
  await holder.close()
  assert.ok(link.closed, "the lease is released once the attach has settled")
})

function embedded(protocol: number, schedule?: (run: () => void, delayMs: number) => () => void) {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol }
  const stateAt = (revision: number, status = "idle"): { SessionState: Record<string, unknown> } => {
    const reply = state() as { SessionState: Record<string, unknown> }
    reply.SessionState.agent_activity = { a1: { status, prompt_status: status === "idle" ? "none" : "running", active_prompt_count: status === "idle" ? 0 : 1, queued_prompt_count: 0, unread_idle_output: false } }
    reply.SessionState.agent_activity_revision = revision
    return reply
  }
  let held = stateAt(10)
  link.answer = request => {
    if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: held, history: outline() } }
    if ("GetSessionState" in request) return held
    if ("GetSessionHistoryOutline" in request) return outline()
    return {}
  }
  const room = startRoomSession({ ...(schedule ? { schedule } : {}), kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }) })
  const snapshot = (revision: number, status = "idle", sessionId = "r1") => {
    const next = stateAt(revision, status).SessionState
    link.emit({ event: "session_snapshot", session: { ...(next.session as object), id: sessionId }, room_workflows: undefined, provider_run: null, agent_activity: next.agent_activity, agent_activity_revision: revision } as unknown as KernelEventRecord, { attachmentId: "attachment" })
  }
  const reads = (name: string) => link.requests.filter(request => name in request).length
  return { link, room, snapshot, stateAt, reads, answer: (next: ReturnType<typeof stateAt>) => { held = next } }
}

test("row 2628: new output clears a released disk wait even before the next activity event", async () => {
  const h = embedded(596)
  await settle()
  const at = { attachmentId: "attachment" }
  const waiting = h.stateAt(11, "working")
  const activity = waiting.SessionState.agent_activity as Record<string, object>
  activity.a1 = { ...activity.a1, liveness: { waiting_on: { kind: "provider", resource: "disk", since_ms: 100 } } }
  h.answer(waiting)
  h.link.emit({ event: "agent_activity_changed", session_id: "r1", agent_activity: activity, agent_activity_revision: 11 } as unknown as KernelEventRecord, at)
  await settle()
  assert.equal(h.room.state.get().agents[0]?.liveness?.waitingOn?.resource, "disk")
  h.answer(h.stateAt(12))
  const before = h.reads("GetSessionState")
  const output = { event: "terminal_output", session_id: "r1", records: [{ agent_id: "a1" }] } as unknown as KernelEventRecord
  h.link.emit(output, at)
  await settle()
  assert.equal(h.room.state.get().agents[0]?.liveness?.waitingOn, undefined)
  assert.equal(h.room.state.get().agents[0]?.status, "idle")
  h.link.emit(output, at)
  await settle()
  assert.equal(h.reads("GetSessionState"), before + 1)
  await h.room.close()
})

test("row 2628: repeated output during a disk wait keeps incremental reads", async () => {
  const h = embedded(596)
  await settle()
  const at = { attachmentId: "attachment" }
  const waiting = h.stateAt(11, "working")
  const activity = waiting.SessionState.agent_activity as Record<string, object>
  activity.a1 = { ...activity.a1, liveness: { waiting_on: { kind: "provider", resource: "disk", since_ms: 100 } } }
  h.answer(waiting)
  h.link.emit({ event: "agent_activity_changed", session_id: "r1", agent_activity: activity, agent_activity_revision: 11 } as unknown as KernelEventRecord, at)
  await settle()
  const before = h.reads("GetSessionState")
  const start = h.link.requests.length
  for (let i = 0; i < 3; i++) {
    h.link.emit({ event: "terminal_output", session_id: "r1", records: [{ agent_id: "a1" }] } as unknown as KernelEventRecord, at)
    await settle()
  }
  assert.equal(h.reads("GetSessionState"), before + 1)
  const reads = h.link.requests.slice(start).filter(request => "GetSessionHistoryOutline" in request)
  assert.ok(reads.length > 0)
  for (const read of reads) {
    const { GetSessionHistoryOutline: outline } = read as { GetSessionHistoryOutline: { agent_ids: string[], include_prefetched_content?: boolean } }
    assert.deepEqual(outline.agent_ids, ["a1"])
    assert.ok(!outline.include_prefetched_content)
  }
  await h.room.close()
})

test("row 2628: recheck once when the first outline after a released disk wait is still open", async () => {
  const timers = new Set<() => void>()
  const h = embedded(596, run => { timers.add(run); return () => { timers.delete(run) } })
  await settle()
  const at = { attachmentId: "attachment" }
  const waiting = h.stateAt(11, "working")
  const activity = waiting.SessionState.agent_activity as Record<string, object>
  activity.a1 = { ...activity.a1, liveness: { waiting_on: { kind: "provider", resource: "disk", since_ms: 100 } } }
  h.answer(waiting)
  h.link.emit({ event: "agent_activity_changed", session_id: "r1", agent_activity: activity, agent_activity_revision: 11 } as unknown as KernelEventRecord, at)
  await settle()
  const answer = h.link.answer
  let settled = false
  h.link.answer = request => {
    if ("GetSessionHistoryOutline" in request && !settled) {
      return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [{ ...turn("last", 10, "answer"), lifecycle: "open" }], next_cursor: null }] } }
    }
    return answer(request)
  }
  h.answer(h.stateAt(12))
  await h.room.refresh()
  assert.equal(h.room.state.get().transcripts.a1?.turns.at(-1)?.lifecycle, "open")
  settled = true
  const before = h.reads("GetSessionState")
  for (const run of [...timers]) run()
  await settle()
  assert.equal(h.room.state.get().transcripts.a1?.turns.at(-1)?.lifecycle, "completed")
  assert.equal(h.reads("GetSessionState"), before + 1)
  await h.room.close()
})

test("UX-REQUEST-STORM the kernel is asked for the turns a pane needs with the attach", async () => {
  const h = embedded(596); await settle()
  const attach = h.link.requests.find(request => "AttachSessionView" in request) as { AttachSessionView: Record<string, unknown> }
  assert.equal(attach.AttachSessionView.latest_prompt_count, 4)
  await h.room.close()
})

test("UX-REQUEST-STORM a session_snapshot that follows the state held is applied without asking the kernel", async () => {
  const h = embedded(596); await settle()
  const before = h.link.requests.length
  h.snapshot(11)
  await settle()
  assert.equal(h.link.requests.length, before, "no state read and no history read")
  assert.equal(h.room.state.get().phase, "ready")
  await h.room.close()
})

test("UX-REQUEST-STORM a snapshot applies the state it carries, and an older one is ignored", async () => {
  const h = embedded(596); await settle()
  h.snapshot(12, "working")
  await settle()
  assert.equal(h.room.state.get().agents[0]?.status, "working")
  h.snapshot(11, "idle")
  await settle()
  assert.equal(h.room.state.get().agents[0]?.status, "working", "a snapshot older than the state held changes nothing")
  await h.room.close()
})

test("UX-REQUEST-STORM history is read when the state shows a prompt started or ended, and not otherwise", async () => {
  const h = embedded(596); await settle()
  h.snapshot(11, "working"); await settle()
  assert.equal(h.reads("GetSessionHistoryOutline"), 1, "a prompt started")
  assert.equal(h.reads("GetSessionState"), 0)
  h.snapshot(12, "working"); await settle()
  assert.equal(h.reads("GetSessionHistoryOutline"), 1, "nothing changed in the prompts")
  h.snapshot(13, "idle"); await settle()
  assert.equal(h.reads("GetSessionHistoryOutline"), 2, "the prompt ended")
  await h.room.close()
})

test("UX-REQUEST-STORM a snapshot for another Room is not applied", async () => {
  const h = embedded(596); await settle()
  const before = h.link.requests.length
  h.snapshot(11, "working", "other"); await settle()
  assert.equal(h.link.requests.length, before)
  assert.equal(h.room.state.get().agents[0]?.status, "idle")
  await h.room.close()
})

test("UX-REQUEST-STORM a task update is applied by its own revision without asking the kernel", async () => {
  const h = embedded(596); await settle()
  const before = h.link.requests.length
  const task = (revision: number, objective: string) => ({ event: "agent_work_updated", session_id: "r1", work: { work_id: "t", revision, agent_id: "a1", state: "waiting", goal: { id: "g", objective } } }) as unknown as KernelEventRecord
  h.link.emit(task(2, "new objective"), { attachmentId: "attachment" }); await settle()
  const banners = () => h.room.state.get().agents[0]?.banners.map(banner => banner.text) ?? []
  assert.ok(banners().includes("new objective"))
  h.link.emit(task(1, "stale objective"), { attachmentId: "attachment" }); await settle()
  assert.ok(banners().includes("new objective") && !banners().includes("stale objective"), "an older revision never replaces a newer one")
  assert.equal(h.link.requests.length, before)
  await h.room.close()
})

// The kernel sends `agent_activity_changed` alone when only the prompt runtime changed beside the activity, so the queue is read again.
const controls = (ids: string[]) => Object.fromEntries(ids.map(id => [id, { prompt_id: id, status: "queued", can_steer: true, can_cancel: true }]))
const queueAt = (h: ReturnType<typeof embedded>, revision: number, ids: string[]) => {
  const reply = h.stateAt(revision)
  const next = reply.SessionState
  const session = next.session as Record<string, unknown>
  next.session = { ...session, prompt_states: { a1: { queued_prompts: ids.map(id => ({ id, prompt: `prompt ${id}` })) } } }
  next.agent_activity = { a1: { status: "idle", prompt_status: "none", active_prompt_count: 0, queued_prompt_count: ids.length, queued_prompt_controls: controls(ids), unread_idle_output: false } }
  h.answer(reply)
  return next.agent_activity
}
const queuedIds = (h: ReturnType<typeof embedded>) => h.room.state.get().agents[0]?.banners.flatMap(banner => banner.queuedPromptId ? [banner.queuedPromptId] : []) ?? []

test("UX-REQUEST-STORM a prompt queued or cancelled arrives as an activity delta and the queue shown follows it", async () => {
  const h = embedded(596); await settle()
  assert.deepEqual(queuedIds(h), ["q"])
  const at = { attachmentId: "attachment" }
  const delta = (revision: number, activity: unknown) => h.link.emit({ event: "agent_activity_changed", session_id: "r1", agent_activity: activity, agent_activity_revision: revision } as unknown as KernelEventRecord, at)
  delta(11, queueAt(h, 11, ["q", "q2"])); await settle()
  assert.deepEqual(queuedIds(h), ["q", "q2"], "the added prompt appears with its controls")
  delta(12, queueAt(h, 12, ["q2"])); await settle()
  assert.deepEqual(queuedIds(h), ["q2"], "the cancelled prompt is gone")
  await h.room.close()
})

test("UX-REQUEST-STORM a queued prompt replaced by another at the same count is shown as the replacement", async () => {
  const h = embedded(596); await settle()
  const at = { attachmentId: "attachment" }
  const delta = (revision: number, activity: unknown) => h.link.emit({ event: "agent_activity_changed", session_id: "r1", agent_activity: activity, agent_activity_revision: revision } as unknown as KernelEventRecord, at)
  // q is cancelled and q2 submitted before the next projection: the count stays 1 and only the controls' keys change.
  delta(11, queueAt(h, 11, ["q2"])); await settle()
  assert.deepEqual(queuedIds(h), ["q2"])
  assert.equal(h.reads("GetSessionState"), 1, "read once, not again")
  await h.room.close()
})

test("a partial queue cancellation applies while a history read is in flight", async () => {
  const h = embedded(596); await settle()
  const delta = (revision: number, activity: unknown) => h.link.emit({ event: "agent_activity_changed", session_id: "r1", agent_activity: activity, agent_activity_revision: revision } as unknown as KernelEventRecord, { attachmentId: "attachment" })
  delta(11, queueAt(h, 11, ["q", "q2"])); await settle()
  assert.deepEqual(queuedIds(h), ["q", "q2"])
  const answer = h.link.answer
  let release = () => {}
  const held = new Promise<void>(resolve => { release = resolve })
  h.link.answer = request => "GetSessionHistoryOutline" in request ? held.then(() => outline()) : answer(request)
  try {
    h.link.emit({ event: "terminal_output", session_id: "r1", records: [{ agent_id: "a1" }] } as unknown as KernelEventRecord, { attachmentId: "attachment" })
    await settle()
    delta(12, queueAt(h, 12, ["q2"])); await settle()
    assert.deepEqual(queuedIds(h), ["q2"], "the activity already identifies the cancelled prompt")
  } finally {
    release(); await settle(); await h.room.close()
  }
})

test("a newly queued prompt is read while turn history is still in flight", async () => {
  const h = embedded(596); await settle()
  const answer = h.link.answer
  let release = () => {}
  const held = new Promise<void>(resolve => { release = resolve })
  h.link.answer = request => "GetSessionHistoryOutline" in request ? held.then(() => outline()) : answer(request)
  try {
    h.link.emit({ event: "terminal_output", session_id: "r1", records: [{ agent_id: "a1" }] } as unknown as KernelEventRecord, { attachmentId: "attachment" })
    await settle()
    h.link.emit({ event: "agent_activity_changed", session_id: "r1", agent_activity: queueAt(h, 11, ["q", "q2"]), agent_activity_revision: 11 } as unknown as KernelEventRecord, { attachmentId: "attachment" })
    await settle()
    assert.deepEqual(queuedIds(h), ["q", "q2"], "queue text does not wait for transcript history")
  } finally { release(); await settle(); await h.room.close() }
})

test("queue events crossing a state read coalesce and discard the older reply", async () => {
  const h = embedded(596); await settle()
  const answer = h.link.answer
  let release!: (value: unknown) => void
  const held = new Promise(resolve => { release = resolve })
  let reads = 0
  h.link.answer = request => "GetSessionState" in request && ++reads === 1 ? held : answer(request)
  const delta = (revision: number, ids: string[]) => h.link.emit({ event: "agent_activity_changed", session_id: "r1", agent_activity: queueAt(h, revision, ids), agent_activity_revision: revision } as unknown as KernelEventRecord, { attachmentId: "attachment" })
  try {
    delta(11, ["q", "q2"]); await settle()
    delta(12, ["q", "q3"])
    delta(13, ["q", "q4"])
    assert.equal(reads, 1, "one state read stays in flight")
    release(h.stateAt(11)); await settle()
    assert.equal(reads, 2, "crossing events need only one newer read")
    assert.deepEqual(queuedIds(h), ["q", "q4"], "a stale reply cannot overwrite the newest announced queue")
    assert.equal(h.reads("GetSessionHistoryOutline"), 0)
  } finally { release(h.stateAt(11)); await settle(); await h.room.close() }
})

test("workflow changes refresh state without reading transcript history", async () => {
  const h = embedded(596); await settle()
  try {
    for (const event of ["room_workflows_changed", "workflow_run_updated"]) {
      h.link.emit({ event, session_id: "r1", inventory: { session_id: "r1" }, workflow_run: { id: "run" } } as unknown as KernelEventRecord, { attachmentId: "attachment" })
      await settle()
    }
    assert.equal(h.reads("GetSessionState"), 2)
    assert.equal(h.reads("GetSessionHistoryOutline"), 0, "workflow metadata does not invalidate agent output")
  } finally { await h.room.close() }
})

test("queue-only activity changes read queue state without rereading turn history", async () => {
  const h = embedded(596); await settle()
  try {
    for (const [index, ids] of [["q", "q2"], ["q2"]].entries()) {
      h.link.emit({ event: "agent_activity_changed", session_id: "r1", agent_activity: queueAt(h, 11 + index, ids), agent_activity_revision: 11 + index } as unknown as KernelEventRecord, { attachmentId: "attachment" })
      await settle()
      assert.deepEqual(queuedIds(h), ids)
    }
    assert.equal(h.reads("GetSessionHistoryOutline"), 0, "queued prompts are shown from state, not turn history")
  } finally { await h.room.close() }
})

test("UX-REQUEST-STORM a queue the kernel names is read again by every activity delta, since the delta cannot say whether a prompt's text changed", async () => {
  const h = embedded(596); await settle()
  const at = { attachmentId: "attachment" }
  const before = h.reads("GetSessionState")
  h.link.emit({ event: "agent_activity_changed", session_id: "r1", agent_activity: { a1: { status: "idle", prompt_status: "none", active_prompt_count: 0, queued_prompt_count: 1, queued_prompt_controls: controls(["q"]), unread_idle_output: true } }, agent_activity_revision: 11 } as unknown as KernelEventRecord, at); await settle()
  assert.equal(h.reads("GetSessionState"), before + 1)
  await h.room.close()
})

test("UX-REQUEST-STORM a queue the activity says is empty is emptied without asking the kernel, and deltas after it need no read", async () => {
  const h = embedded(596); await settle()
  const at = { attachmentId: "attachment" }
  const empty = (revision: number, unread: boolean) => h.link.emit({ event: "agent_activity_changed", session_id: "r1", agent_activity: { a1: { status: "idle", prompt_status: "none", active_prompt_count: 0, queued_prompt_count: 0, unread_idle_output: unread } }, agent_activity_revision: revision } as unknown as KernelEventRecord, at)
  const before = h.reads("GetSessionState")
  empty(11, false); await settle()
  assert.deepEqual(queuedIds(h), [])
  empty(12, true); await settle()
  assert.equal(h.reads("GetSessionState"), before)
  assert.equal(h.room.state.get().agents[0]?.unread, true)
  await h.room.close()
})

test("UX-REQUEST-STORM acknowledging output on a protocol 596 kernel does not read the state: the kernel announces the cleared mark", async () => {
  const h = embedded(596); await settle()
  h.link.emit({ event: "agent_activity_changed", session_id: "r1", agent_activity: { a1: { status: "idle", prompt_status: "none", active_prompt_count: 0, queued_prompt_count: 1, queued_prompt_controls: controls(["q"]), unread_idle_output: true } }, agent_activity_revision: 11 } as unknown as KernelEventRecord, { attachmentId: "attachment" }); await settle()
  const revision = h.room.state.get().transcripts.a1!.revision
  assert.equal(h.room.state.get().agents[0]?.unread, true)
  const before = h.reads("GetSessionState")
  assert.equal((await h.room.presentOutput("a1", revision)).acknowledged, true); await settle()
  assert.equal(h.reads("GetSessionState"), before)
  await h.room.close()
})

test("UX-REQUEST-STORM a provider run that changes alone changes nothing the Room shows, so the kernel is not asked", async () => {
  const h = embedded(596); await settle()
  const before = h.link.requests.length
  h.link.emit({ event: "provider_run_changed", session_id: "r1", provider_run_id: "run", agent_id: "a1", state: "completed", provider_run: null } as unknown as KernelEventRecord, { attachmentId: "attachment" }); await settle()
  assert.equal(h.link.requests.length, before)
  await h.room.close()
})

test("UX-REQUEST-STORM a state reply that crossed a newer task event does not bring back the older task or drop the newer one", async () => {
  const h = embedded(596); await settle()
  const at = { attachmentId: "attachment" }
  const task = (id: string, revision: number, objective: string) => ({ work_id: id, revision, agent_id: "a1", state: "waiting", goal: { id: `g-${id}`, objective } })
  const reply = (tasks: unknown[]) => { const value = h.stateAt(10); value.SessionState.session = { ...(value.SessionState.session as object), agent_work: tasks }; return value }
  const banners = () => h.room.state.get().agents[0]?.banners.map(banner => banner.text) ?? []
  const emitTask = (value: unknown) => h.link.emit({ event: "agent_work_updated", session_id: "r1", work: value } as unknown as KernelEventRecord, at)
  emitTask(task("t", 1, "old objective")); await settle()
  assert.ok(banners().includes("old objective"))
  // The kernel answers a state read from before the events that follow, and the answer arrives after them.
  let release = (_reply: unknown) => {}
  h.link.answer = request => {
    if ("GetSessionState" in request) return new Promise(resolve => { release = resolve })
    if ("GetSessionHistoryOutline" in request) return outline()
    return {}
  }
  h.link.emit({ event: "session_metadata_changed", session_id: "r1" } as unknown as KernelEventRecord, at); await settle()
  emitTask(task("t", 2, "new objective")); emitTask(task("u", 1, "added objective")); await settle()
  assert.ok(banners().includes("new objective") && banners().includes("added objective"))
  release(reply([task("t", 1, "old objective")])); await settle()
  assert.ok(banners().includes("new objective") && !banners().includes("old objective"), "the older revision does not come back")
  assert.ok(banners().includes("added objective"), "a task the reply does not know yet is not dropped")
  await h.room.close()
})

test("UX-REQUEST-STORM a task update that cannot be applied reads the Room's state and not its history", async () => {
  const h = embedded(596); await settle()
  h.link.emit({ event: "agent_work_updated", session_id: "r1", work: { revision: 2 } } as unknown as KernelEventRecord, { attachmentId: "attachment" })
  await settle()
  assert.equal(h.reads("GetSessionState"), 1)
  assert.equal(h.reads("GetSessionHistoryOutline"), 0)
  await h.room.close()
})

test("UX-REQUEST-STORM the events that end a turn read the history at most twice and never the state", async () => {
  const h = embedded(596); await settle()
  const at = { attachmentId: "attachment" }
  h.snapshot(11, "running"); await settle()
  const before = h.link.requests.length
  h.link.emit({ event: "terminal_output", session_id: "r1", agent_id: "a1" } as unknown as KernelEventRecord, at)
  h.snapshot(12, "running")
  h.link.emit({ event: "assistant_message_completed", session_id: "r1", agent_id: "a1" } as unknown as KernelEventRecord, at)
  h.link.emit({ event: "agent_work_updated", session_id: "r1", work: { work_id: "t", revision: 2, agent_id: "a1", state: "completed" } } as unknown as KernelEventRecord, at)
  h.snapshot(13, "idle")
  h.link.emit({ event: "runtime_notices", session_id: "r1" } as unknown as KernelEventRecord, at)
  h.snapshot(14, "idle")
  await settle(); await settle()
  const requests = h.link.requests.slice(before)
  assert.equal(requests.filter(request => "GetSessionState" in request).length, 0)
  assert.ok(requests.filter(request => "GetSessionHistoryOutline" in request).length <= 2, JSON.stringify(requests.map(request => Object.keys(request)[0])))
  await h.room.close()
})

test("an agent notice refreshes only the named sender's transcript", async () => {
  const h = embedded(596); await settle()
  const at = { attachmentId: "attachment" }
  h.link.emit({ event: "runtime_notices", notices: [
    { session_id: "other-room", agent_id: "a2" },
    { session_id: "r1" },
  ] } as unknown as KernelEventRecord, at)
  await settle()
  assert.equal(h.reads("GetSessionHistoryOutline"), 0)
  h.link.emit({ event: "runtime_notices", notices: [
    { session_id: "r1", agent_id: "a1" },
  ] } as unknown as KernelEventRecord, at)
  await settle(); await settle()
  assert.equal(h.reads("GetSessionHistoryOutline"), 1)
  assert.equal(h.reads("GetSessionState"), 0)
  await h.room.close()
})

test("UX-REQUEST-STORM refreshHistory reads the history and not the state", async () => {
  const h = embedded(596); await settle()
  await h.room.refreshHistory()
  assert.equal(h.reads("GetSessionHistoryOutline"), 1)
  assert.equal(h.reads("GetSessionState"), 0)
  await h.room.close()
})

test("UX-REQUEST-STORM other views of the Room take its state from the session; fresh asks the kernel once more", async () => {
  const h = embedded(596); await settle()
  const first = await h.room.sessionState()
  assert.equal(h.reads("GetSessionState"), 0)
  assert.ok(first && "SessionState" in first)
  h.snapshot(12, "working"); await settle()
  assert.equal(((await h.room.sessionState()) as Record<string, { agent_activity_revision: number }>).SessionState.agent_activity_revision, 12)
  h.answer(h.stateAt(13, "working"))
  await h.room.sessionState(true)
  assert.equal(h.reads("GetSessionState"), 1)
  assert.equal(((await h.room.sessionState()) as Record<string, { agent_activity_revision: number }>).SessionState.agent_activity_revision, 13)
  await h.room.close()
})

test("a fresh read of the state that fails is reported to its caller, and the Room keeps failing until a read succeeds", async () => {
  const h = harness(); await settle()
  assert.ok(await h.room.sessionState(true))
  const answer = h.link.answer
  h.link.answer = request => "GetSessionState" in request ? new Error("The machine did not answer in time.") : answer(request)
  await assert.rejects(h.room.sessionState(true), /did not answer in time/)
  assert.equal(h.room.state.get().phase, "failed")
  await assert.rejects(h.room.sessionState(), /did not answer in time/, "the state held before the failure is not handed out as current")
  h.link.answer = answer
  assert.ok(await h.room.sessionState())
  assert.equal(h.room.state.get().phase, "ready")
  await h.room.close()
})

test("the end of an attachment a Room has already retired does not fail the Room while it re-attaches", async () => {
  const h = harness(); await settle()
  h.link.setStatus({ state: "reconnecting", reason: "relay lost" })
  h.link.emit({ event: "session_unavailable", session_id: "r1", message: "Current session is no longer available." } as unknown as KernelEventRecord, { attachmentId: "attachment" })
  assert.notEqual(h.room.state.get().phase, "failed")
  h.link.setStatus({ state: "ready", protocol: 572 }); await settle()
  assert.equal(h.room.state.get().phase, "ready")
  await h.room.close()
})

test("R-02 a ready relay with no kernel target leaves the Room offline and retries", async () => {
  const link = new FakeLink(kernelId("k1")), retries: (() => void)[] = []
  link.statusValue = { state: "ready", protocol: 572 }
  link.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: state(), history: outline() } } : "GetSessionState" in request ? state() : outline()
  link.watchSession = async () => { throw new Error("No local relay kernel target matches the requested daemon id or alias.") }
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }), schedule: run => { retries.push(run); return () => {} } })
  try {
    await settle()
    assert.equal(room.state.get().phase, "offline")
    assert.equal(retries.length, 1)
  } finally { await room.close() }
})


test("a slow-link warning keeps the Room attachment when the transport is still ready", async () => {
  let time = 10_000, tick = () => {}, fail = (_error: Error) => {}
  const h = harness(false, link => {
    const answer = link.answer
    link.answer = request => "GetDaemonHealth" in request ? new Promise((_resolve, reject) => { fail = reject }) : answer(request)
    const shared = shareKernelLinks(() => link, { quietMs: 1000, answerMs: 1000, tickMs: 250, now: () => time, every: run => { tick = run; return () => {} } })
    return shared(link.kernelId)
  })
  try {
    await settle()
    assert.equal(h.link.requests.filter(request => "AttachSessionView" in request).length, 1)
    time += 1250; tick(); await settle(); fail(new Error("kernel request timed out")); await settle()
    h.link.emit({ event: "heartbeat" } as KernelEventRecord)
    await settle()
    assert.equal(h.link.requests.filter(request => "AttachSessionView" in request).length, 1, "a health warning must not replace a valid attachment")
    assert.equal(h.room.state.get().phase, "ready")
  } finally { await h.room.close() }
})

test("MP-08 EA2-80 a pushed shared state retains the completed turn outcome", async () => {
  const h = embedded(642)
  try {
    await settle()
    const outcome = { kind: "interrupted_by_restart", retryable: true, reason: "The kernel restarted" }
    h.link.emit({ event: "agent_activity_changed", session_id: "r1", agent_activity: { a1: { status: "error", prompt_status: "none", active_prompt_count: 0, queued_prompt_count: 0, last_completed_turn: { turn_id: "t", outcome } } }, agent_activity_revision: 11 } as unknown as KernelEventRecord, { attachmentId: "attachment" })
    await settle()
    assert.deepEqual(h.room.state.get().agents[0]!.outcome, outcome)
    assert.equal(h.room.state.get().agents[0]!.status, "error")
  } finally { await h.room.close() }
})

test("MP-08 EA2-80 a new completed turn refreshes history even if activity stays idle", async () => {
  const h = embedded(642)
  try {
    await settle()
    const before = h.reads("GetSessionHistoryOutline")
    h.link.emit({ event: "agent_activity_changed", session_id: "r1", agent_activity: { a1: { status: "idle", prompt_status: "none", active_prompt_count: 0, queued_prompt_count: 0, unread_idle_output: false, last_completed_turn: { turn_id: "new", outcome: { kind: "completed", retryable: false, reason: "" } } } }, agent_activity_revision: 11 } as unknown as KernelEventRecord, { attachmentId: "attachment" })
    await settle()
    assert.equal(h.reads("GetSessionHistoryOutline"), before + 1)
  } finally { await h.room.close() }
})

test("OF-04 a command waiting for room becomes a Queued stripe from the process event alone, and leaves when it runs", async () => {
  const h = harness(); await settle()
  const requests = h.link.requests.length
  const held = { process_id: "p-1", owner: { kind: "agent", id: "a1" }, pid: 42, command: "sh", resident_set_bytes: 1, cpu_millis: 0, age_ms: 0, sampled_at_ms: 0, state: { kind: "held", reason: "memory", position: 2, need_bytes: 6 * 2 ** 30, free_bytes: 2 ** 30, command_line: "cargo build --release" } }
  const stripes = () => h.room.state.get().agents[0]!.banners.filter(banner => banner.processId).map(banner => banner.text)
  h.link.emit({ event: "session_processes_changed", session_id: "r1", processes: [held] } as never); await settle()
  assert.deepEqual(stripes(), ["cargo build --release · waiting for memory, 2nd in line"])
  h.link.emit({ event: "session_processes_changed", session_id: "r1", processes: [{ ...held, state: { kind: "running" } }] } as never); await settle()
  assert.deepEqual(stripes(), [])
  assert.equal(h.link.requests.length, requests, "the process event is applied without asking the kernel")
})

test("row 647 a remote job is a tool row of its agent's transcript: a jobs event adds nothing to the agent pane and asks the kernel nothing", async () => {
  const h = harness(); await settle()
  const requests = h.link.requests.length
  const before = h.room.state.get()
  const job = { job_id: "j-1", agent_id: "a1", command: "cargo build", state: "finished", placement: "remote", machine_label: "offload-1234", deleted: false, started_at_ms: 1000 }
  h.link.emit({ event: "session_jobs_changed", session_id: "r1", jobs: [job] } as never); await settle()
  assert.equal("remoteJobs" in h.room.state.get().agents[0]!, false)
  assert.equal(h.room.state.get(), before, "the Room state is unchanged")
  assert.equal(h.link.requests.length, requests)
  await h.room.close()
})


test("MP-08 cold Room preview is read-only until attach and replaced by authoritative history", async () => {
  const h = harness(); await settle()
  const preview = h.room.state.get()
  await h.room.close()
  let release!: (value: unknown) => void
  const attached = new Promise(resolve => { release = resolve })
  const link = new FakeLink(kernelId("k1")); link.statusValue = { state: "ready", protocol: 572 }
  link.answer = request => "AttachSessionView" in request ? attached : "GetSessionState" in request ? state() : "GetSessionHistoryOutline" in request ? { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [turn("fresh", 40, "new answer")], next_cursor: null }] } } : {}
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }), ...{ preview } })
  assert.equal(room.state.get().phase, "loading")
  assert.deepEqual(room.state.get().transcripts, preview.transcripts)
  assert.equal(room.knownSessionState(), null)
  assert.deepEqual(room.state.get().decisions, [])
  await settle()
  release({ SessionViewAttached: { attachment: { id: "new", session_id: "r1" }, state: state(), history: { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [turn("fresh", 40, "new answer")], next_cursor: null }] } } } })
  await settle(); await room.refresh()
  assert.deepEqual(room.state.get().transcripts.a1?.turns.map(t => t.turn_id), ["fresh"])
  await room.close()
})

test("a sub-agent's decision shown in the room agent is answered with its own interaction id", async () => {
  const h = harness(); await settle()
  const original = h.link.answer
  const asked = { surface: "card", card_type: "provider_native_permission", id: "card-c", agent_id: "a-hidden", shown_in_agent_id: "a1", kind: "permission", message: "pnpm test", requested_at_ms: 1000, choices: [{ id: "yes", label: "Allow once" }] }
  h.link.answer = request => {
    if ("GetSessionState" in request) { const value = state(); Object.assign(value.SessionState.session, { active_interactions: [asked] }); return value }
    return original(request)
  }
  await h.room.refresh()
  assert.deepEqual(h.room.state.get().agents[0]?.interactions?.map(item => item.id), ["card-c"])
  const sent: unknown[] = []
  h.link.answer = request => {
    if ("RespondToInteraction" in request) { sent.push(request.RespondToInteraction); return { InteractionResponded: { interaction_id: "card-c", choice_id: (request.RespondToInteraction as { choice_id: string }).choice_id, outcome: "answered" } } }
    return original(request)
  }
  await h.room.respondToInteraction("card-c", { choiceId: "yes" })
  assert.equal((sent[0] as { interaction_id: string }).interaction_id, "card-c")
  await h.room.close()
})

// TR-12: the kernel replaces a background call's row in place, so its blob keeps its id and only the outline shows the change.
test("TR-12 a loaded blob of an older turn is read again when its outline changes, and only then", async () => {
  const h = harness(); await settle()
  const blob = (preview: string) => ({ blob_id: "history:302:304", kind: "provider_tool", title: "1 tool called", summary: "$ sleep 40", sequence_start: 302, sequence_end: 304, entry_count: 2, total_chars: 684, timestamp_ms: 1, preview })
  let preview = "running", prefetched = false, content = "running", reads = 0, fail = false
  const pending: ((value: unknown) => void)[] = []
  h.link.answer = request => {
    if ("GetSessionState" in request) return state()
    if ("GetSessionHistoryOutline" in request) return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [{ ...turn("launch", 300, "started"), blobs: [blob(preview)] }, turn("newer", 330, "ok")], next_cursor: null, ...prefetched ? { prefetched_blobs: [{ blob_id: "history:302:304", entries: [content] }] } : {} }] } }
    if ("GetSessionHistoryBlobContent" in request) {
      reads++
      const reply = { SessionHistoryBlobContent: { blob_id: "history:302:304", entries: [content] } }
      if (fail) return new Error("kernel request timed out")
      return pending.length === 0 && reads === 3 ? new Promise(resolve => pending.push(resolve)) : reply
    }
    return {}
  }
  const held = () => h.room.state.get().transcripts.a1?.blobs["history:302:304"]?.entries
  await h.room.refresh(); await h.room.loadBlob("a1", "history:302:304"); await settle()
  assert.deepEqual([reads, held()], [1, ["running"]])
  await h.room.refresh(); await settle()
  assert.equal(reads, 1, "an unchanged outline reads nothing again")
  prefetched = true; preview = "prefetched"; content = "prefetched"
  await h.room.refresh(); await settle()
  assert.deepEqual([reads, held()], [1, ["prefetched"]], "a blob the outline brought is not read again")
  prefetched = false; preview = "finished"; content = "finished"
  await h.room.refresh(); await settle()
  assert.deepEqual([reads, held()], [2, ["finished"]], "a changed blob is read again in place")

  // The newest read wins: a reply that lands after a newer one never brings back the rows it replaced.
  preview = "slow"; content = "slow"
  await h.room.refresh(); await settle()
  preview = "newest"; content = "newest"
  await h.room.refresh(); await settle()
  pending[0]!({ SessionHistoryBlobContent: { blob_id: "history:302:304", entries: ["slow"] } }); await settle()
  assert.deepEqual([reads, held()], [4, ["newest"]])

  // A failed read keeps nothing stale: the outline's own newer preview stands for the call until its row is opened again.
  fail = true; preview = "failed read"
  await h.room.refresh(); await settle()
  assert.equal(held(), undefined)
  assert.equal(h.room.state.get().phase, "ready", "a background read failure is not the Room's failure")
  await h.room.close()
})

// TR-12: a re-read requested by one outline must not replace a copy a later outline brought with the blob.
for (const outcome of ["succeeds", "fails"] as const) test(`TR-12 a delayed re-read that ${outcome} after a newer prefetched copy keeps that copy`, async () => {
  const h = harness(); await settle()
  const blob = (preview: string) => ({ blob_id: "history:302:304", kind: "provider_tool", title: "1 tool called", summary: "$ sleep 40", sequence_start: 302, sequence_end: 304, entry_count: 2, total_chars: 684, timestamp_ms: 1, preview })
  let preview = "running", prefetched: string | null = null
  const pending: { resolve: (value: unknown) => void; reject: (error: Error) => void }[] = []
  h.link.answer = request => {
    if ("GetSessionState" in request) return state()
    if ("GetSessionHistoryOutline" in request) return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [{ ...turn("launch", 300, "started"), blobs: [blob(preview)] }, turn("newer", 330, "ok")], next_cursor: null, ...prefetched ? { prefetched_blobs: [{ blob_id: "history:302:304", entries: [prefetched] }] } : {} }] } }
    if ("GetSessionHistoryBlobContent" in request) return { SessionHistoryBlobContent: { blob_id: "history:302:304", entries: ["running"] } }
    return {}
  }
  const held = () => h.room.state.get().transcripts.a1?.blobs["history:302:304"]?.entries
  await h.room.refresh(); await h.room.loadBlob("a1", "history:302:304"); await settle()
  // Every later read of the blob waits until the test lets it answer.
  h.link.answer = (answer => request => "GetSessionHistoryBlobContent" in request ? new Promise((resolve, reject) => pending.push({ resolve, reject })) : answer(request))(h.link.answer)
  preview = "slow"
  await h.room.refresh(); await settle()
  assert.equal(pending.length, 1, "the changed blob is read again")
  preview = "fresh"; prefetched = "fresh"
  await h.room.refresh(); await settle()
  assert.deepEqual(held(), ["fresh"])
  if (outcome === "succeeds") pending[0]!.resolve({ SessionHistoryBlobContent: { blob_id: "history:302:304", entries: ["slow"] } })
  else pending[0]!.reject(new Error("kernel request timed out"))
  await settle()
  assert.deepEqual(held(), ["fresh"], "the older read neither replaces nor drops the newer copy")
  await h.room.refresh(); await settle()
  assert.deepEqual(held(), ["fresh"])
  await h.room.close()
})

// TR-12: newer turns push the launching turn out of the latest page the kernel answers with, so the outline no longer shows the call.
test("TR-12 a held turn outside the latest page is read while its background call runs, and no longer once it ended", async () => {
  const h = harness(); await settle()
  const call = (end: number | null) => JSON.stringify({ id: "exec-1", tool: "bash", status: end ? "completed" : "running", background: true, finished_at_ms: end })
  const launch = { ...turn("launch", 300, "started"), blobs: [{ blob_id: "history:302:304", kind: "provider_tool", title: "1 tool called", summary: "$ sleep 40", sequence_start: 302, sequence_end: 304, entry_count: 2, total_chars: 684, timestamp_ms: 1, preview: call(null) }] }
  const turns = [launch, turn("newer", 330, "ok")]
  let stored = call(null), reads = 0
  h.link.answer = request => {
    if ("GetSessionState" in request) return state()
    if ("GetSessionHistoryOutline" in request) return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: turns.slice(-(request.GetSessionHistoryOutline as { latest_prompt_count: number }).latest_prompt_count), next_cursor: null }] } }
    if ("GetSessionHistoryBlobContent" in request) { reads++; return { SessionHistoryBlobContent: { blob_id: "history:302:304", entries: [{ entry: { kind: "provider_tool", text: stored } }] } } }
    return {}
  }
  const held = () => h.room.state.get().transcripts.a1?.blobs["history:302:304"]?.entries
  await h.room.refresh(); await settle()
  assert.equal(reads, 0, "a turn in the page shows its call from the outline")
  turns.push(turn("latest", 340, "done"))
  const answers: (() => void)[] = [], reply = h.link.answer
  h.link.answer = request => "GetSessionHistoryBlobContent" in request ? new Promise(resolve => answers.push(() => resolve(reply(request)))) : reply(request)
  await h.room.refresh(); await settle()
  await h.room.refresh(); await settle()
  assert.equal(answers.length, 1, "a read in flight is not asked for again")
  h.link.answer = reply; answers[0]!(); await settle()
  assert.equal(reads, 2, "the call still runs as far as this client knows, so its blob is read; the outline that overlapped adds one follow-up read")
  stored = call(2)
  await h.room.refresh(); await settle()
  assert.deepEqual([reads, held()], [3, [{ entry: { kind: "provider_tool", text: call(2) } }]])
  await h.room.refresh(); await settle()
  assert.equal(reads, 3, "an ended call is not read again")
  await h.room.close()
})

// TR-12: an outline that arrives while the blob read is in flight skips it; the read that settles must be followed by one newer read.
for (const outcome of ["answers", "fails"] as const) test(`TR-12 a completion outline that arrives during a running read of an outside call is followed by one newer read (${outcome})`, async () => {
  const h = harness(); await settle()
  const call = (end: number | null) => JSON.stringify({ id: "exec-1", tool: "bash", status: end ? "completed" : "running", background: true, finished_at_ms: end })
  const launch = { ...turn("launch", 300, "started"), blobs: [{ blob_id: "history:302:304", kind: "provider_tool", title: "1 tool called", summary: "$ sleep 40", sequence_start: 302, sequence_end: 304, entry_count: 2, total_chars: 684, timestamp_ms: 1, preview: call(null) }] }
  const turns = [launch, turn("newer", 330, "ok")]
  let stored = call(null), reads = 0
  const held: { answer: () => void; fail: () => void }[] = []
  const reply = (request: Record<string, unknown>) => {
    if ("GetSessionState" in request) return state()
    if ("GetSessionHistoryOutline" in request) return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: turns.slice(-(request.GetSessionHistoryOutline as { latest_prompt_count: number }).latest_prompt_count), next_cursor: null }] } }
    return {}
  }
  let holding = false
  h.link.answer = request => {
    if (!("GetSessionHistoryBlobContent" in request)) return reply(request)
    reads++
    const snapshot = { SessionHistoryBlobContent: { blob_id: "history:302:304", entries: [{ entry: { kind: "provider_tool", text: stored } }] } }
    if (!holding) return snapshot
    return new Promise((resolve, reject) => held.push({ answer: () => resolve(snapshot), fail: () => reject(new Error("kernel request timed out")) }))
  }
  const shown = () => h.room.state.get().transcripts.a1?.blobs["history:302:304"]?.entries
  await h.room.refresh(); await settle()
  turns.push(turn("latest", 340, "done"))
  holding = true
  await h.room.refresh(); await settle()
  assert.deepEqual([reads, held.length], [1, 1], "the running call is read, and the reply is held")
  // The command finishes; its completion refreshes the outline while the first reply is still on its way.
  stored = call(2)
  await h.room.refresh(); await settle()
  assert.equal(reads, 1, "the read in flight is not asked for again")
  holding = false
  if (outcome === "answers") held[0]!.answer(); else held[0]!.fail()
  await settle()
  assert.equal(reads, 2, "one newer read follows the read that settled")
  assert.deepEqual(shown(), [{ entry: { kind: "provider_tool", text: call(2) } }], "the finished call is shown without another event")
  await h.room.refresh(); await settle()
  assert.equal(reads, 2, "an ended call is not read again")
  await h.room.close()
})

test("TR-12 an outline that finds no read in flight starts no follow-up read", async () => {
  const h = harness(); await settle()
  const call = JSON.stringify({ id: "exec-1", tool: "bash", status: "running", background: true, finished_at_ms: null })
  const launch = { ...turn("launch", 300, "started"), blobs: [{ blob_id: "history:302:304", kind: "provider_tool", title: "1 tool called", summary: "$ sleep 40", sequence_start: 302, sequence_end: 304, entry_count: 2, total_chars: 684, timestamp_ms: 1, preview: call }] }
  const turns = [launch, turn("newer", 330, "ok")]
  let reads = 0
  h.link.answer = request => {
    if ("GetSessionState" in request) return state()
    if ("GetSessionHistoryOutline" in request) return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: turns.slice(-(request.GetSessionHistoryOutline as { latest_prompt_count: number }).latest_prompt_count), next_cursor: null }] } }
    if ("GetSessionHistoryBlobContent" in request) { reads++; return { SessionHistoryBlobContent: { blob_id: "history:302:304", entries: [{ entry: { kind: "provider_tool", text: call } }] } } }
    return {}
  }
  await h.room.refresh(); await settle()
  turns.push(turn("latest", 340, "done"))
  await h.room.refresh(); await settle()
  assert.equal(reads, 1)
  await h.room.refresh(); await settle()
  assert.equal(reads, 2, "each outline reads a still-running call once, with no extra follow-up")
  await h.room.close()
})

test("the Room reads the kernel's setup steps, and retry and dismiss go to the kernel", async () => {
  const h = harness(); await settle()
  assert.deepEqual(h.room.state.get().setup, [], "a Room with no setup shows none")
  const original = h.link.answer
  let setup: unknown = { steps: [{ id: "worktree", state: "running" }, { id: "publish", state: "pending" }, { id: "unknown", state: "running" }] }
  h.link.answer = request => {
    if ("GetSessionState" in request) { const value = state(); Object.assign(value.SessionState.session, { room_setup: setup }); return value }
    if ("RetryRoomSetup" in request || "DismissRoomSetup" in request) { setup = undefined; return { RoomSetupUpdated: { session: { id: "r1" } } } }
    return original(request)
  }
  await h.room.refresh()
  assert.deepEqual(h.room.state.get().setup, [{ id: "worktree", state: "running", message: null }, { id: "publish", state: "pending", message: null }])
  setup = { steps: [{ id: "publish", state: "failed", message: "Sign in to GitHub on this machine, then retry." }] }
  await h.room.refresh()
  assert.deepEqual(h.room.state.get().setup, [{ id: "publish", state: "failed", message: "Sign in to GitHub on this machine, then retry." }])
  await h.room.retrySetup()
  assert.ok(h.link.requests.some(request => "RetryRoomSetup" in request && (request.RetryRoomSetup as { session_id: string }).session_id === "r1"))
  assert.deepEqual(h.room.state.get().setup, [], "the cleared setup leaves the Room")
  await h.room.dismissSetup()
  assert.ok(h.link.requests.some(request => "DismissRoomSetup" in request))
  await h.room.close()
})

test("dp-S1 attaching over a cold preview merges: the transcript never empties between preview and attach", async () => {
  const h = harness(); await settle()
  const preview = h.room.state.get()
  assert.deepEqual(preview.transcripts.a1?.turns.map(t => t.turn_id), ["last"])
  await h.room.close()
  let release!: (value: unknown) => void
  const attached = new Promise(resolve => { release = resolve })
  const link = new FakeLink(kernelId("k1")); link.statusValue = { state: "ready", protocol: 572 }
  const fresh = { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [turn("last", 10, "last answer"), turn("newer", 20, "newer answer")], next_cursor: null }] } }
  link.answer = request => "AttachSessionView" in request ? attached : "GetSessionState" in request ? state() : "GetSessionHistoryOutline" in request ? fresh : {}
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }), ...{ preview } })
  const seen: string[][] = []
  room.state.subscribe(() => seen.push(room.state.get().transcripts.a1?.turns.map(t => t.turn_id) ?? []))
  await settle()
  release({ SessionViewAttached: { attachment: { id: "new", session_id: "r1" }, state: state(), history: fresh } })
  await settle(); await room.refresh()
  assert.ok(seen.length > 0, "the attach changed the state")
  assert.ok(seen.every(turns => turns.includes("last")), `the held turn stayed on screen in every state: ${JSON.stringify(seen)}`)
  assert.deepEqual(room.state.get().transcripts.a1?.turns.map(t => t.turn_id), ["last", "newer"], "the new turn joins in order")
  await room.close()
})

test("a remembered stripe survives a Room attach that finishes before its window follows it", async () => {
  const h = harness(); await settle()
  const held = h.room.state.get()
  await h.room.close()
  const preview = { ...held, transcripts: { ...held.transcripts, child: held.transcripts.a1! } }
  const link = h.link
  const original = link.answer
  link.answer = request => "GetSessionHistoryOutline" in request && (request.GetSessionHistoryOutline as { agent_ids: string[] }).agent_ids.includes("child") ? new Promise(() => {}) : original(request)
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }), preview })
  await settle()
  const view = room.followAgents(["child"])
  assert.equal(room.state.get().transcripts.child?.turns[0]?.turn_id, "last")
  view.release()
  assert.equal(room.state.get().transcripts.child, undefined)
  await room.close()
})

// Landing 9 sub-panes: the kernel's Room lists no sub-agent, yet a pane shows one: the Room reads its history when a pane follows it.
test("followAgents reads the history of an agent the Room does not list, and keeps it with the Room's transcripts", async () => {
  const h = harness(); await settle()
  const asked: unknown[] = []
  h.link.answer = request => {
    if ("GetSessionState" in request) return state(false)
    if ("GetSessionHistoryOutline" in request) {
      const ids = (request.GetSessionHistoryOutline as { agent_ids: string[] }).agent_ids
      asked.push(ids)
      return { SessionHistoryOutline: { agents: ids.map(id => ({ agent_id: id, turns: [turn("t", 3, `answer of ${id}`)], next_cursor: null })) } }
    }
    return {}
  }
  assert.equal(h.room.state.get().transcripts["sub-1"], undefined, "not listed, not read")
  const follow = h.room.followAgents(["sub-1"])
  await settle(); await new Promise(resolve => setTimeout(resolve, 20))
  assert.ok(asked.some(ids => (ids as string[]).includes("sub-1")), `the history request names the followed agent: ${JSON.stringify(asked)}`)
  assert.equal(h.room.state.get().transcripts["sub-1"]!.turns.length, 1)
  assert.equal(h.room.state.get().agents.some(agent => agent.id === "sub-1"), false, "it is still not an agent of the Room")
  follow.release()
  await settle()
  assert.equal(h.room.state.get().transcripts["sub-1"], undefined, "a pane that is gone releases the transcript")
  await h.room.close()
})

// R1-MULTI (live, staging, 2026-11-19): a sub-agent opened from the Sub-agents list drew "Start of conversation" for 15 s and
// longer, and on a long-lived page no request for its history left the page at all. A newly followed agent's history is read
// at once, whatever the Room's own reads are doing.
const subAgentHistory = (h: ReturnType<typeof harness>, roomRead: () => unknown) => {
  const asked: string[][] = []
  h.link.answer = request => {
    if ("GetSessionState" in request) return state(false)
    if ("GetSessionHistoryOutline" in request) {
      const ids = (request.GetSessionHistoryOutline as { agent_ids: string[] }).agent_ids
      asked.push(ids)
      return ids.includes("sub-1") ? { SessionHistoryOutline: { agents: ids.map(id => ({ agent_id: id, turns: [turn("t", 3, `answer of ${id}`)], next_cursor: null })) } } : roomRead()
    }
    return {}
  }
  return asked
}

test("R1-MULTI F1 a Room history read that is never answered does not stop a newly followed agent's history read", async () => {
  const h = harness(); await settle()
  const asked = subAgentHistory(h, () => new Promise(() => {}))
  void h.room.refreshHistory()
  await settle()
  assert.ok(asked.some(ids => !ids.includes("sub-1")), "the Room's own history read is in flight")
  const follow = h.room.followAgents(["sub-1"])
  await settle(); await new Promise(resolve => setTimeout(resolve, 20))
  assert.ok(asked.some(ids => ids.includes("sub-1")), `the followed agent's history is asked for: ${JSON.stringify(asked)}`)
  assert.equal(h.room.state.get().transcripts["sub-1"]?.turns.length, 1, "its transcript shows while the Room's read is still unanswered")
  follow.release()
  await h.room.close()
})

test("R1-MULTI first open: a slow Room history read does not delay a newly followed agent's first entries", async () => {
  const h = harness(); await settle()
  const asked = subAgentHistory(h, () => new Promise(resolve => setTimeout(() => resolve({ SessionHistoryOutline: { agents: [] } }), 3_000)))
  void h.room.refreshHistory()
  await settle()
  const opened = performance.now()
  const follow = h.room.followAgents(["sub-1"])
  while (!h.room.state.get().transcripts["sub-1"]?.turns.length && performance.now() - opened < 2_000) await new Promise(resolve => setTimeout(resolve, 10))
  const shownAfter = performance.now() - opened
  assert.ok(shownAfter <= 100, `the followed agent's first entries show ${Math.round(shownAfter)} ms after it opens (the Room's read takes 3 s; budget 100 ms): ${JSON.stringify(asked)}`)
  follow.release()
  await h.room.close()
})

test("a newly followed stripe stays unread until its own bounded history reply confirms empty", async () => {
  const h = harness(); await settle()
  let reply = (_: unknown) => {}
  let outline: { agent_ids: string[]; include_prefetched_content?: boolean } | undefined
  const original = h.link.answer
  h.link.answer = request => {
    if (!("GetSessionHistoryOutline" in request)) return original(request)
    outline = request.GetSessionHistoryOutline as typeof outline
    return new Promise(resolve => { reply = resolve })
  }
  const follow = h.room.followAgents(["sub-1"])
  await settle()
  assert.deepEqual(outline?.agent_ids, ["sub-1"])
  assert.equal(Boolean(outline?.include_prefetched_content), false, "the outline does not need eagerly fetched blobs")
  assert.equal(h.room.state.get().transcripts["sub-1"], undefined, "there is no transcript to label empty yet")
  reply({ SessionHistoryOutline: { agents: [{ agent_id: "sub-1", turns: [], next_cursor: null }] } })
  await settle()
  assert.deepEqual(h.room.state.get().transcripts["sub-1"]?.turns, [])
  assert.equal(h.room.state.get().transcripts["sub-1"]?.cursor, null)
  follow.release()
  await h.room.close()
})

// A pane that goes away while the Room reads its agent's history is not a failure of the Room.
test("followAgents([]) while a history read of the followed agent is in flight leaves the Room ready", async () => {
  const h = harness(); await settle()
  const answer = (request: Parameters<typeof h.link.answer>[0]) => {
    if ("GetSessionState" in request) return state(false)
    if ("GetSessionHistoryOutline" in request) {
      const ids = (request.GetSessionHistoryOutline as { agent_ids: string[] }).agent_ids
      return { SessionHistoryOutline: { agents: ids.map(id => ({ agent_id: id, turns: [turn("t", 3, `answer of ${id}`)], next_cursor: null })) } }
    }
    return {}
  }
  h.link.answer = answer
  const follow = h.room.followAgents(["sub-1"])
  await settle(); await new Promise(resolve => setTimeout(resolve, 20))
  assert.equal(h.room.state.get().transcripts["sub-1"]!.turns.length, 1)
  const phases: string[] = []
  h.room.state.subscribe(() => { phases.push(h.room.state.get().phase) })

  let release = () => {}
  const held = new Promise<void>(resolve => { release = resolve })
  h.link.answer = request => "GetSessionHistoryOutline" in request ? held.then(() => answer(request)) : answer(request)
  h.link.emit({ event: "terminal_output", session_id: "r1", records: [{ agent_id: "sub-1" }] } as unknown as KernelEventRecord)
  await settle()
  follow.release()
  release()
  await settle(); await new Promise(resolve => setTimeout(resolve, 20))

  assert.ok(!phases.includes("failed"), `the Room never failed: ${phases.join()}`)
  assert.equal(h.room.state.get().error, null)
  assert.equal(h.room.state.get().transcripts["sub-1"], undefined, "the agent that is no longer followed keeps no transcript")
  await h.room.close()
})

test("follow leases union different agent sets and keep overlapping transcripts until the last lease releases", async () => {
  const h = harness(); await settle()
  h.link.answer = request => {
    if ("GetSessionState" in request) return state(false)
    if ("GetSessionHistoryOutline" in request) {
      const ids = (request.GetSessionHistoryOutline as { agent_ids: string[] }).agent_ids
      return { SessionHistoryOutline: { agents: ids.map(id => ({ agent_id: id, turns: [turn("t", 3, `answer of ${id}`)], next_cursor: null })) } }
    }
    return {}
  }
  const roomWindow = h.room.followAgents(["sub-1", "shared"])
  const workflowWindow = h.room.followAgents(["sub-2", "shared"])
  await h.room.refreshHistory(); await settle()
  for (const id of ["sub-1", "sub-2", "shared"]) assert.ok(h.room.state.get().transcripts[id], id)
  const shared = h.room.state.get().transcripts.shared
  roomWindow.update(["sub-1"])
  assert.equal(h.room.state.get().transcripts.shared, shared, "another window still holds the shared transcript")
  workflowWindow.release()
  workflowWindow.release()
  workflowWindow.update(["sub-2"])
  await h.room.refreshHistory(); await settle()
  assert.ok(h.room.state.get().transcripts["sub-1"])
  assert.equal(h.room.state.get().transcripts["sub-2"], undefined)
  assert.equal(h.room.state.get().transcripts.shared, undefined)
  roomWindow.release()
  assert.equal(h.room.state.get().transcripts["sub-1"], undefined)
  await h.room.close()
})


// Switching sub-agents in the Sub-agents view keeps what the person already read: the way back shows it at once.
test("a followed agent that stays listed keeps its transcript while another is followed, and loses it once it is gone", async () => {
  const h = harness(); await settle()
  h.link.answer = request => {
    if ("GetSessionState" in request) return state(false)
    if ("GetSessionHistoryOutline" in request) {
      const ids = (request.GetSessionHistoryOutline as { agent_ids: string[] }).agent_ids
      return { SessionHistoryOutline: { agents: ids.map(id => ({ agent_id: id, turns: [turn("t", 3, `answer of ${id}`)], next_cursor: null })) } }
    }
    return {}
  }
  const listed = ["sub-1", "sub-2"]
  const follow = h.room.followAgents(["sub-1"], listed)
  await settle(); await new Promise(resolve => setTimeout(resolve, 20))
  const first = h.room.state.get().transcripts["sub-1"]
  assert.equal(first!.turns.length, 1)
  follow.update(["sub-2"], listed)
  await settle(); await new Promise(resolve => setTimeout(resolve, 20))
  assert.equal(h.room.state.get().transcripts["sub-1"], first, "the sub-agent that is only listed keeps what was read")
  assert.equal(h.room.state.get().transcripts["sub-2"]!.turns.length, 1)
  follow.update(["sub-1"], listed)
  assert.equal(h.room.state.get().transcripts["sub-1"], first, "switching back shows the output at once, before any reread")
  follow.update(["sub-2"], ["sub-2"])
  assert.equal(h.room.state.get().transcripts["sub-1"], undefined, "a sub-agent that is no longer listed releases its transcript")
  follow.release()
  await h.room.close()
})


test("long visible outputs are batched by size as well as by blob count", async () => {
  const h = harness(); await settle()
  const original = h.link.answer
  const blobs = Array.from({ length: 6 }, (_, i) => ({ blob_id: `long-${i}`, kind: "provider_output", title: "Reply", summary: "", sequence_start: i + 20, sequence_end: i + 20, entry_count: 1, total_chars: 64_000, timestamp_ms: 1 }))
  h.link.answer = request => {
    if ("GetSessionHistoryOutline" in request) return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [{ ...turn("long", 10, "reply"), blobs }] }] } }
    if ("GetSessionHistoryBlobContents" in request) {
      const { blob_ids } = request.GetSessionHistoryBlobContents as { blob_ids: string[] }
      assert.ok(blob_ids.length <= 2, "the estimated reply fits under the relay ceiling")
      return { SessionHistoryBlobContents: { blobs: blob_ids.map(blob_id => ({ blob_id, entries: [] })) } }
    }
    return original(request)
  }
  await h.room.refresh()
  await Promise.all(blobs.map(blob => h.room.loadBlob("a1", blob.blob_id)))
  assert.equal(Object.keys(h.room.state.get().transcripts.a1!.blobs).length, 6)
  await h.room.close()
})

for (const count of [32, 130]) test(`GATES-LOAF loads ${count} opening outputs in bounded history requests`, async () => {
  const h = harness(); await settle()
  const original = h.link.answer
  const blobs = Array.from({ length: count }, (_, i) => ({ blob_id: `output-${i}`, kind: "provider_output", title: "Reply", summary: "", sequence_start: i + 30, sequence_end: i + 30, entry_count: 1, total_chars: 100, timestamp_ms: 1 }))
  h.link.answer = request => {
    if ("GetSessionHistoryOutline" in request) return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [{ ...turn("outputs", 10, "reply"), blobs }], next_cursor: null }] } }
    if ("GetSessionHistoryBlobContents" in request) return { SessionHistoryBlobContents: { blobs: (request.GetSessionHistoryBlobContents as { blob_ids: string[] }).blob_ids.map(blob_id => ({ blob_id, entries: [{ entry: { kind: "provider_output", text: blob_id } }] })) } }
    if ("GetSessionHistoryBlobContent" in request) return { SessionHistoryBlobContent: { blob_id: (request.GetSessionHistoryBlobContent as { blob_id: string }).blob_id, entries: [] } }
    return original(request)
  }
  await h.room.refresh()
  const before = h.link.requests.length
  await Promise.all(blobs.map(blob => h.room.loadBlob("a1", blob.blob_id)))
  const reads = h.link.requests.slice(before)
  assert.equal(reads.length, Math.ceil(count / 64), "one round trip per bounded page")
  assert.ok("GetSessionHistoryBlobContents" in reads[0]!)
  assert.ok(reads.every(request => (request.GetSessionHistoryBlobContents as { blob_ids: string[] }).blob_ids.length <= 64))
  assert.equal(Object.keys(h.room.state.get().transcripts.a1!.blobs).length, count)
  await h.room.close()
})


test("GATES-LOAF an incomplete history batch installs nothing and can be retried", async () => {
  const h = harness(); await settle()
  const original = h.link.answer
  const ids = ["first", "second"]
  let malformed = true
  h.link.answer = request => {
    if ("GetSessionHistoryOutline" in request) return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [{ ...turn("outputs", 10, "reply"), blobs: ids.map(blob_id => ({ blob_id, kind: "provider_output", title: "Reply", summary: "", sequence_start: 30, sequence_end: 30, entry_count: 1, total_chars: 100, timestamp_ms: 1 })) }], next_cursor: null }] } }
    if ("GetSessionHistoryBlobContents" in request) return { SessionHistoryBlobContents: { blobs: (malformed ? ids.slice(0, 1) : [...ids].reverse()).map(blob_id => ({ blob_id, entries: [] })) } }
    return original(request)
  }
  await h.room.refresh()
  await Promise.all(ids.map(id => h.room.loadBlob("a1", id)))
  let transcript = h.room.state.get().transcripts.a1!
  assert.deepEqual(transcript.blobs, {})
  assert.equal(Object.keys(transcript.blobErrors).length, 2)
  assert.deepEqual(transcript.loadingBlobs, [])
  malformed = false
  await Promise.all(ids.map(id => h.room.loadBlob("a1", id)))
  transcript = h.room.state.get().transcripts.a1!
  assert.deepEqual(Object.keys(transcript.blobs).sort(), ids)
  assert.equal(transcript.blobs.first!.blob_id, "first", "responses match by id, not position")
  await h.room.close()
})

test("a Room ends a wait through the kernel and says so plainly when the kernel refuses", async () => {
  const h = harness(); await settle()
  const before = h.link.answer
  const calls: string[] = []
  let refuse = false
  h.link.answer = request => {
    if ("CancelAgentWait" in request) {
      calls.push(JSON.stringify(request))
      if (refuse) throw new Error("the wait has already ended; reload its current state")
      return { AgentWorkUpdated: { session_id: "r1", work: {} } }
    }
    return before(request)
  }
  assert.deepEqual(await h.room.cancelWait("task-1", 1234), { done: true })
  assert.deepEqual(JSON.parse(calls[0]!), { CancelAgentWait: { session_id: "r1", attachment_id: "attachment", work_id: "task-1", started_at_ms: 1234 } })
  refuse = true
  assert.deepEqual(await h.room.cancelWait("task-1", 1234), { done: false, reason: "the wait has already ended; reload its current state" })
  await h.room.close()
})

test("row 3046: cancelWait and cancelWake surface typed kernel error codes and mark them expectedFailure", async () => {
  const h = harness(); await settle()
  const before = h.link.answer
  const seenExpected: Array<{ readonly kind: string; readonly code: string; readonly expected: boolean }> = []
  let failCode = "wait_already_ended"
  const origSend = h.link.send.bind(h.link)
  h.link.send = async <T = unknown>(request: KernelRequest, options?: KernelSendOptions): Promise<T> => {
    const rec = request as Record<string, unknown>
    if ("CancelAgentWait" in rec || "CancelAgentWake" in rec) {
      const kind = "CancelAgentWait" in rec ? "wait" : "wake"
      const check = options?.expectedFailure
      const expected = typeof check === "function" ? check("opaque", failCode) : false
      seenExpected.push({ kind, code: failCode, expected })
      const err = Object.assign(new Error("opaque kernel text"), { code: failCode })
      throw err
    }
    return origSend(request) as Promise<T>
  }
  assert.deepEqual(await h.room.cancelWait("task-1", 1234), { done: false, code: "wait_already_ended", reason: "opaque kernel text" })
  failCode = "wait_has_other_open_work"
  assert.deepEqual(await h.room.cancelWait("task-1", 1234), { done: false, code: "wait_has_other_open_work", reason: "opaque kernel text" })
  failCode = "wait_already_ended"
  assert.deepEqual(await h.room.cancelWake("wake-1"), { done: false, code: "wait_already_ended", reason: "opaque kernel text" })
  assert.deepEqual(seenExpected, [
    { kind: "wait", code: "wait_already_ended", expected: true },
    { kind: "wait", code: "wait_has_other_open_work", expected: true },
    { kind: "wake", code: "wait_already_ended", expected: true },
  ])
  h.link.answer = before
  await h.room.close()
})

test("the pane renders the kernel waiting state, a later completion, and cancellation", async () => {
  const h = embedded(596); await settle()
  const at = { attachmentId: "attachment" }
  const activity = (revision: number, fields: Record<string, unknown>) => h.link.emit({ event: "agent_activity_changed", session_id: "r1", agent_activity: { a1: { status: "idle", prompt_status: "none", active_prompt_count: 0, queued_prompt_count: 0, unread_idle_output: false, ...fields } }, agent_activity_revision: revision } as unknown as KernelEventRecord, at)
  const status = () => h.room.state.get().agents.find(agent => agent.id === "a1")?.status
  activity(11, { waiting: true }); await settle()
  assert.equal(status(), "waiting")
  activity(12, { waiting: false, unread_idle_output: true }); await settle()
  assert.equal(status(), "unread")
  activity(13, { waiting: false }); await settle()
  assert.equal(status(), "idle")
  await h.room.close()
})

for (const outageMs of [1, 10_000]) test(`a retired Room link recovers while the retry minimum stays zero (outage ${outageMs}ms)`, async () => {
  const away = new FakeLink(kernelId("k1")), back = new FakeLink(kernelId("k1"))
  for (const link of [away, back]) {
    link.statusValue = { state: "ready", protocol: 1006 }
    link.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: state(), history: outline() } } : "GetSessionState" in request ? state() : outline()
  }
  const kernels = createStore(applyLinkStatus(applyDirectory(noKernels, [entry("k1")], 0), away.kernelId, away.status(), 0))
  const policy = kernelRetryPolicy(kernels, away.kernelId)
  let opens = 0
  const room = startRoomSession({ kernelId: away.kernelId, roomId: "r1", openKernelLink: () => opens++ === 0 ? away : back,
    retry: policy, acknowledge: async () => ({ acknowledged: true }), schedule: () => () => {} })
  await settle()
  kernels.update(current => applyLinkStatus(current, away.kernelId, { state: "reconnecting", reason: "kernel restarting", transportReady: true }, 1))
  kernels.update(current => applyLinkStatus(current, away.kernelId, { state: "reconnecting", reason: "kernel restarting", transportReady: true }, outageMs + 1))
  assert.equal(kernels.get().byId.k1!.connectivity.state, outageMs < 5_000 ? "connected" : "reconnecting", "a short outage on an unchanged transport stays green during its display grace")
  away.setStatus({ state: "unreachable", reason: "retired kernel connection" }); await settle()
  assert.equal(policy.delay(), 0, "a reconnecting kernel still permits retries")
  kernels.update(current => applyLinkStatus(current, back.kernelId, back.status(), outageMs + 2))
  await settle()
  assert.equal(policy.delay(), 0, "connected changes no retry minimum")
  assert.equal(opens, 2, "the connected transition ends the old Room's retry pause")
  assert.equal(room.state.get().phase, "ready")
  kernels.update(current => ({ ...current }))
  await settle()
  assert.equal(opens, 2, "ordinary connected updates do not reopen the Room")
  await room.close()
})

test("row 2296: a lost Room link turns reconnecting immediately at 1ms and still recovers when back", async () => {
  const away = new FakeLink(kernelId("k1")), back = new FakeLink(kernelId("k1"))
  for (const link of [away, back]) {
    link.statusValue = { state: "ready", protocol: 1006 }
    link.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: state(), history: outline() } } : "GetSessionState" in request ? state() : outline()
  }
  const kernels = createStore(applyLinkStatus(applyDirectory(noKernels, [entry("k1")], 0), away.kernelId, away.status(), 0))
  const policy = kernelRetryPolicy(kernels, away.kernelId)
  let opens = 0
  const room = startRoomSession({ kernelId: away.kernelId, roomId: "r1", openKernelLink: () => opens++ === 0 ? away : back,
    retry: policy, acknowledge: async () => ({ acknowledged: true }), schedule: () => () => {} })
  await settle()
  kernels.update(current => applyLinkStatus(current, away.kernelId, { state: "reconnecting", reason: "kernel restarting" }, 1))
  kernels.update(current => applyLinkStatus(current, away.kernelId, { state: "reconnecting", reason: "kernel restarting" }, 2))
  assert.equal(kernels.get().byId.k1!.connectivity.state, "reconnecting", "a lost link shows reconnecting at once without waiting for the 5 s display grace")
  away.setStatus({ state: "unreachable", reason: "retired kernel connection" }); await settle()
  assert.equal(policy.delay(), 0, "a reconnecting kernel still permits retries")
  kernels.update(current => applyLinkStatus(current, back.kernelId, back.status(), 3))
  await settle()
  assert.equal(opens, 2, "the connected transition ends the old Room's retry pause")
  assert.equal(room.state.get().phase, "ready")
  await room.close()
})

test("a Room whose own link recovered keeps that lease when the central connection reports ready", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1006 }
  link.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: state(), history: outline() } } : "GetSessionState" in request ? state() : outline()
  const kernels = createStore(applyLinkStatus(applyDirectory(noKernels, [entry("k1")]), link.kernelId, link.status()))
  let opens = 0
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => { opens++; return link }, retry: kernelRetryPolicy(kernels, link.kernelId), acknowledge: async () => ({ acknowledged: true }), schedule: () => () => {} })
  await settle()
  const interrupted = { state: "unreachable", reason: "connection interrupted" } as const
  kernels.update(current => applyLinkStatus(current, link.kernelId, interrupted))
  link.setStatus(interrupted)
  await settle()
  // Shared links report the new central state before notifying their leases' status listeners.
  link.statusValue = { state: "ready", protocol: 1006 }
  kernels.update(current => applyLinkStatus(current, link.kernelId, link.status()))
  await settle()
  assert.equal(opens, 1, "a recovered lease is refreshed in place")
  assert.equal(link.closed, false)
  assert.equal(room.state.get().phase, "ready")
  await room.close()
})

test("LOAF-ONE-ATTACH a Room's collaborators come with its own state and its snapshots, without reads of their own", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1030 }
  const members = [{ user_id: "owner", display_name: "Owner" }, { user_id: "u2", display_name: "Ada" }]
  const session = (people: readonly object[]) => ({ id: "r1", owner_user_id: "owner", members: people, agents: [{ id: "a1", alias: "A" }] })
  link.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: recordedSessionStateReply({ session: session(members), agent_activity: { a1: { status: "idle" } }, agent_activity_revision: 1 }), history: outline() } }
    : "ListKernelAccessGrants" in request ? link.accessReply : {}
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }) })
  assert.equal(room.state.get().collaborators, null, "unknown until the kernel answers")
  await settle()
  assert.deepEqual(room.state.get().collaborators, ["Ada"], "the owner is not a collaborator")
  link.emit({ event: "session_snapshot", session: session([...members, { user_id: "u3" }]), agent_activity: { a1: { status: "idle" } }, agent_activity_revision: 2 } as unknown as KernelEventRecord, { attachmentId: "attachment" })
  await settle()
  assert.deepEqual(room.state.get().collaborators, ["Ada", "u3"])
  assert.deepEqual(link.requests.map(request => Object.keys(request)[0]).filter(method => method === "GetSessionState" || method === "AttachToSession"), [])
  await room.close()
})

test("LOAF-ONE-ATTACH a Room opened while its link still connects attaches for its latest turns, so its pane needs no older page to fill", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "connecting" }
  link.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: recordedSessionStateReply({ session: { id: "r1", agents: [{ id: "a1", alias: "A" }] }, agent_activity: { a1: { status: "idle" } }, agent_activity_revision: 1 }), history: outline() } }
    : "ListKernelAccessGrants" in request ? link.accessReply : {}
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }) })
  link.setStatus({ state: "ready", protocol: 1030 })
  await settle()
  const attach = link.requests.find(request => "AttachSessionView" in request)!.AttachSessionView as { latest_prompt_count?: number }
  assert.equal(attach.latest_prompt_count, 4)
  await room.close()
})

test("LOAF-ONE-ATTACH a Room snapshot that arrives while the Room attaches is applied by its revision once attached, with no read of its own", async () => {
  for (const [revision, status] of [[9, "idle"], [11, "working"]] as const) {
    const link = new FakeLink(kernelId("k1"))
    link.statusValue = { state: "ready", protocol: 1030 }
    const activity = (state: string) => ({ a1: { status: state, prompt_status: state === "idle" ? "none" : "running", active_prompt_count: state === "idle" ? 0 : 1, queued_prompt_count: 0, unread_idle_output: false } })
    const session = { id: "r1", agents: [{ id: "a1", alias: "A" }] }
    let attached = (_reply: unknown) => {}
    link.answer = request => "AttachSessionView" in request ? new Promise(resolve => { attached = resolve })
      : "GetSessionHistoryOutline" in request ? outline() : "ListKernelAccessGrants" in request ? link.accessReply : {}
    const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }) })
    await settle()
    // Another view's attachment joining makes the kernel announce the Room before this view's own attach answers.
    link.emit({ event: "session_snapshot", session, agent_activity: activity(status), agent_activity_revision: revision } as unknown as KernelEventRecord)
    await settle()
    attached({ SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: recordedSessionStateReply({ session, agent_activity: activity("idle"), agent_activity_revision: 10 }), history: outline() } })
    await settle()
    assert.equal(room.state.get().phase, "ready")
    assert.equal(link.requests.filter(request => "GetSessionState" in request).length, 0, `revision ${revision}: no state read`)
    assert.equal(room.state.get().agents[0]?.status, status === "working" ? "working" : "idle", `revision ${revision}: the newer of the two states shows`)
    if (revision < 10) assert.equal(link.requests.filter(request => "GetSessionHistoryOutline" in request).length, 0, "an older snapshot changes nothing")
    await room.close()
  }
})

test("LOAF-ONE-ATTACH a Room snapshot that arrives after the attach answered but before the view watches is applied, with no read of its own", async () => {
  let watched = () => {}
  class SlowWatch extends FakeLink { override async watchSession(roomId: string, attachmentId: string) { await new Promise<void>(resolve => { watched = resolve }); await super.watchSession(roomId, attachmentId) } }
  const link = new SlowWatch(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1030 }
  const activity = (state: string) => ({ a1: { status: state, prompt_status: state === "idle" ? "none" : "running", active_prompt_count: state === "idle" ? 0 : 1, queued_prompt_count: 0, unread_idle_output: false } })
  const session = { id: "r1", agents: [{ id: "a1", alias: "A" }] }
  link.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: recordedSessionStateReply({ session, agent_activity: activity("idle"), agent_activity_revision: 10 }), history: outline() } }
    : "GetSessionHistoryOutline" in request ? outline() : "ListKernelAccessGrants" in request ? link.accessReply : {}
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }) })
  await settle()
  link.emit({ event: "session_snapshot", session, agent_activity: activity("working"), agent_activity_revision: 11 } as unknown as KernelEventRecord)
  await settle()
  watched()
  await settle()
  assert.equal(room.state.get().phase, "ready")
  assert.equal(link.requests.filter(request => "GetSessionState" in request).length, 0, "no state read")
  assert.equal(room.state.get().agents[0]?.status, "working", "the newer announced state shows")
  await room.close()
})

test("LOAF-ONE-ATTACH a link that becomes ready while the Room attaches asks for nothing more once the attach answers, and retries one that failed", async () => {
  for (const outcome of ["answers", "fails"] as const) {
    const link = new FakeLink(kernelId("k1"))
    link.statusValue = { state: "connecting" }
    const session = { id: "r1", agents: [{ id: "a1", alias: "A" }] }
    const state = recordedSessionStateReply({ session, agent_activity: { a1: { status: "idle" } }, agent_activity_revision: 10 })
    let attached = (_reply: unknown) => {}, attaches = 0
    link.answer = request => "AttachSessionView" in request ? (++attaches === 1 ? new Promise(resolve => { attached = resolve }) : { SessionViewAttached: { attachment: { id: "attachment-2", session_id: "r1" }, state, history: outline() } })
      : "GetSessionState" in request ? state : "GetSessionHistoryOutline" in request ? outline() : "ListKernelAccessGrants" in request ? link.accessReply : {}
    const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }) })
    await settle()
    link.setStatus({ state: "ready", protocol: 1030 })
    await settle()
    attached(outcome === "answers" ? { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state, history: outline() } } : new Error("relay request failed"))
    await settle()
    const reads = link.requests.map(request => Object.keys(request)[0]).filter(method => ["AttachSessionView", "GetSessionState", "GetSessionHistoryOutline"].includes(method!))
    if (outcome === "answers") assert.deepEqual(reads, ["AttachSessionView"], "the attach's own state and history are the newest")
    else assert.deepEqual(reads, ["AttachSessionView", "AttachSessionView"], "an attach that failed is tried again on the ready link")
    assert.equal(room.state.get().phase, "ready")
    await room.close()
  }
})

test("LOAF-ONE-ATTACH a snapshot that names the last turn's outcome with its fields in another order reads no history", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1030 }
  const session = { id: "r1", agents: [{ id: "a1", alias: "A" }] }
  const activity = (outcome: Record<string, unknown>) => ({ a1: { status: "idle", prompt_status: "none", active_prompt_count: 0, queued_prompt_count: 0, last_completed_turn: { turn_id: "t1", outcome } } })
  link.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: recordedSessionStateReply({ session, agent_activity: activity({ kind: "completed", reason: "", retryable: false }), agent_activity_revision: 10 }), history: outline() } }
    : "GetSessionHistoryOutline" in request ? outline() : "ListKernelAccessGrants" in request ? link.accessReply : {}
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }) })
  await settle()
  link.emit({ event: "session_snapshot", session, agent_activity: activity({ kind: "completed", retryable: false, reason: "" }), agent_activity_revision: 10 } as unknown as KernelEventRecord, { attachmentId: "attachment" })
  await settle()
  assert.equal(link.requests.filter(request => "GetSessionHistoryOutline" in request).length, 0)
  await room.close()
})

test("recoverable transport loss keeps the kernel-transferred Room attachment", async () => {
  const h = harness(); await settle()
  h.link.emit({ event: "transport_closed", session_id: "r1", recoverable: true } as KernelEventRecord)
  h.link.setStatus({ state: "reconnecting", reason: "kernel reload" })
  h.link.setStatus({ state: "ready", protocol: 572 })
  h.link.emit({ event: "transport_resumed", session_id: "r1" } as KernelEventRecord)
  await settle()
  assert.equal(h.link.requests.filter(request => "AttachSessionView" in request).length, 1, "transport loss does not revoke the kernel's attachment")
  assert.ok(h.link.subscriptions.has("attachment"))
  assert.equal(h.room.state.get().phase, "ready")
  await h.room.close()
})

test("a Room releases a retired lease reported after the central connection recovered", async () => {
  const away = new FakeLink(kernelId("k1")), back = new FakeLink(kernelId("k1"))
  for (const link of [away, back]) {
    link.statusValue = { state: "ready", protocol: 1006 }
    link.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: state(), history: outline() } } : "GetSessionState" in request ? state() : outline()
  }
  const kernels = createStore(applyLinkStatus(applyDirectory(noKernels, [entry("k1")]), back.kernelId, back.status()))
  let opens = 0
  const room = startRoomSession({ kernelId: away.kernelId, roomId: "r1", openKernelLink: () => opens++ === 0 ? away : back,
    retry: kernelRetryPolicy(kernels, away.kernelId), acknowledge: async () => ({ acknowledged: true }), schedule: () => () => {} })
  await settle()
  away.setStatus({ state: "unreachable", reason: "retired kernel connection" })
  await settle()
  assert.equal(opens, 2, "the Room uses the already-recovered connection without a retry pause")
  assert.equal(room.state.get().phase, "ready")
  kernels.update(current => ({ ...current }))
  await settle()
  assert.equal(opens, 2, "ordinary ready notifications do not reopen the recovered Room")
  await room.close()
})

test("a dropped Room attachment reattaches while the live transport is finishing recovery", async t => {
  const h = harness(); t.after(() => h.room.close()); await settle()
  const attaches = () => h.link.requests.filter(request => "AttachSessionView" in request).length
  const before = attaches()
  h.link.setStatus({ state: "reconnecting", reason: "late health probe", transportReady: true })
  h.link.emit({ event: "transport_closed", session_id: "r1", message: "attachment was not found", recoverable: false } as unknown as KernelEventRecord, { attachmentId: "attachment" })
  await settle()
  assert.equal(attaches(), before + 1, "the missing attachment is replaced without a retry pause")
  assert.equal(h.room.state.get().phase, "ready")
  await h.room.close()
})

test("a retired attachment's definitive rejection ends the Room retry pause when no replacement exists", async t => {
  const h = harness(); t.after(() => h.room.close()); await settle()
  const attaches = () => h.link.requests.filter(request => "AttachSessionView" in request).length
  const before = attaches(), source = { attachmentId: "attachment" }
  h.link.emit({ event: "transport_closed", session_id: "r1", message: "kernel restarting", recoverable: true } as unknown as KernelEventRecord, source)
  await settle()
  assert.equal(attaches(), before, "the disconnected Room is waiting to recover")
  h.link.emit({ event: "transport_closed", session_id: "r1", message: "attachment was not found", recoverable: false } as unknown as KernelEventRecord, source)
  await settle()
  assert.equal(attaches(), before + 1, "the kernel's rejection starts a fresh attachment without the retry pause")
  assert.equal(h.room.state.get().phase, "ready")
})

test("a recovery retry armed during reattachment cannot replace the recovered Room", async t => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 572 }
  const kernels = createStore(applyDirectory(noKernels, [entry("k1")]))
  kernels.update(current => applyLinkStatus(current, link.kernelId, link.status()))
  const scheduled = new Set<() => void>()
  let release: (() => void) | null = null
  let pauseAttach = false
  link.answer = async request => {
    if ("AttachSessionView" in request) {
      if (pauseAttach) await new Promise<void>(resolve => { release = resolve })
      return { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: state(), history: outline() } }
    }
    if ("GetSessionState" in request) return state()
    return outline()
  }
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }), retry: kernelRetryPolicy(kernels, link.kernelId), schedule: run => { scheduled.add(run); return () => { scheduled.delete(run) } } })
  t.after(() => room.close())
  await settle()
  pauseAttach = true
  // A rejected attachment is replaced; a carrier loss keeps it (the kernel hands it over).
  link.emit({ event: "transport_closed", session_id: "r1", recoverable: false } as unknown as KernelEventRecord)
  link.emit({ event: "transport_resumed", session_id: "r1" } as unknown as KernelEventRecord)
  await settle()
  // Fresh kernel traffic updates the central connection while this Room is still attaching.
  kernels.update(current => ({ ...current }))
  await settle()
  assert.ok(release)
  pauseAttach = false
  ;(release as () => void)()
  await settle()
  assert.equal(room.state.get().phase, "ready")
  const before = link.requests.filter(request => "AttachSessionView" in request).length
  for (const run of [...scheduled]) run()
  await settle()
  assert.equal(link.requests.filter(request => "AttachSessionView" in request).length, before, "an obsolete retry must not replace a recovered attachment")
  assert.equal(room.state.get().phase, "ready")
})

test("fresh kernel traffic resumes a dropped Room while the control connection stayed ready", async t => {
  let shared!: ReturnType<typeof shareKernelLinks>
  const h = harness(false, link => { shared = shareKernelLinks(() => link); return shared(link.kernelId) })
  const probe = shared(h.link.kernelId)
  t.after(async () => { await h.room.close(); await probe.close() })
  await settle()
  const attaches = () => h.link.requests.filter(request => "AttachSessionView" in request).length
  const before = attaches()
  h.link.emit({ event: "transport_closed", session_id: "r1", recoverable: true } as unknown as KernelEventRecord, { attachmentId: "attachment" })
  await settle()
  assert.equal(probe.status().state, "ready", "losing the Room stream does not declare the control connection lost")
  assert.equal(attaches(), before)
  await probe.send({ GetDaemonHealth: null })
  await settle()
  assert.equal(h.room.state.get().phase, "ready", "fresh kernel traffic ends the dropped Room's retry pause")
  assert.equal(attaches(), before, "a carrier loss keeps the attachment the kernel hands over")
  await probe.send({ GetDaemonHealth: null })
  await settle()
  assert.equal(attaches(), before, "ordinary traffic does not replace the recovered Room")
})

for (const interactions of [[], [permission]]) test(`person cards follow their event during a stalled history read: ${interactions.length} remaining`, async () => {
  activeInteractions = [permission]
  const h = harness(); await settle()
  const original = h.link.answer
  let release!: (reply: unknown) => void
  h.link.answer = request => "GetSessionHistoryOutline" in request ? new Promise(resolve => { release = resolve }) : original(request)
  const reading = h.room.refreshHistory()
  await settle()
  activeInteractions = interactions
  h.link.emit({ event: "runtime_interactions_changed", session_id: "other", active_interactions: [] } as never)
  await settle()
  assert.equal(h.room.state.get().interactions.length, 1, "another Room changes nothing")
  h.link.emit({ event: "runtime_interactions_changed", session_id: "r1", active_interactions: interactions } as never)
  await settle()
  try {
    assert.equal(h.room.state.get().interactions.length, interactions.length, "a person card never waits for transcript output")
    assert.equal(h.link.requests.filter(request => "GetSessionState" in request).length, 0, "the kernel event already carries every interaction")
  } finally {
    h.link.answer = original
    release(outline())
    await reading
    await settle()
    await h.room.close()
    activeInteractions = []
  }
})

test("a state read that crossed a card closure cannot reopen the answered card", async () => {
  activeInteractions = [permission]
  const h = harness(); await settle()
  const original = h.link.answer, stale = state()
  let release!: (reply: unknown) => void
  h.link.answer = request => "GetSessionState" in request ? new Promise(resolve => { release = resolve }) : original(request)
  const reading = h.room.refresh()
  await settle()
  activeInteractions = []
  h.link.emit({ event: "runtime_interactions_changed", session_id: "r1", active_interactions: [] } as never)
  await settle()
  assert.equal(h.room.state.get().interactions.length, 0)
  release(stale)
  await reading
  assert.equal(h.room.state.get().interactions.length, 0, "the newer closure wins over a stale reply")
  await h.room.close()
})

// Cell (b) (staging, 2026-11-19: the executor's log shows 190 Room state replies over the relay's 1 MiB ceiling, never sent, and
// clients asking again): a Room whose state read fails is not asked again by every event; its reads back off, then recover.
test("(b) a Room whose state read fails is not asked again by every event: its reads back off", async () => {
  let clock = 0
  const timers: { at: number; run: () => void }[] = []
  const schedule = (run: () => void, delayMs: number) => { const timer = { at: clock + delayMs, run }; timers.push(timer); return () => { const at = timers.indexOf(timer); if (at >= 0) timers.splice(at, 1) } }
  const advance = async (ms: number) => {
    const end = clock + ms
    for (;;) {
      timers.sort((a, b) => a.at - b.at)
      const next = timers[0]
      if (!next || next.at > end) break
      timers.shift(); clock = next.at; next.run(); await settle()
    }
    clock = end
  }
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 572 }
  let failing = false, reads = 0
  const tooLarge = () => { reads++; throw new Error("The Room's state is larger than the relay carries.") }
  link.answer = request => {
    if ("AttachSessionView" in request) return failing ? tooLarge() : { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: state(), history: outline() } }
    if ("GetSessionState" in request) return failing ? tooLarge() : state()
    if ("GetSessionHistoryOutline" in request) return outline()
    return {}
  }
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }), now: () => clock, schedule })
  await settle()
  assert.equal(room.state.get().phase, "ready")
  failing = true
  await room.refresh().catch(() => {})
  reads = 0
  // Ten seconds of a busy Room: an event every 100 ms.
  for (let i = 0; i < 100; i++) {
    link.emit({ event: "session_metadata_changed", session_id: "r1" } as unknown as KernelEventRecord)
    await settle(); await advance(100)
  }
  assert.ok(reads <= 3, `the failed read is asked again at most once per pause (2 s, 4 s, 8 s ...), not per event: ${reads} reads in 10 s`)
  failing = false
  await advance(30_000)
  assert.equal(room.state.get().phase, "ready", "after the pause it reads again and recovers")
  await room.close()
})

// UI-OPTIMISTIC-01 (view-action baseline: room-transcript cancelWait, cancelWake): a wait or one of its timers the person stops ends at
// once in every view; a refusal brings it back.
test("stopping a wait or one of its timers shows at once, and a refusal brings it back", async () => {
  const h = harness(); await settle()
  let refuse = (_error: Error) => {}
  h.link.answer = request => "CancelAgentWait" in request || "CancelAgentWake" in request ? new Promise((_resolve, reject) => { refuse = reject }) : state()
  const stopping = h.room.cancelWait("task-1", 100)
  assert.deepEqual(h.room.stops.get().waits, ["task-1@100"], "the wait ends at once")
  refuse(new Error("the wait already ended"))
  assert.equal((await stopping).done, false)
  assert.deepEqual(h.room.stops.get().waits, [], "a refusal brings it back")
  const waking = h.room.cancelWake("wake-1")
  assert.deepEqual(h.room.stops.get().wakes, ["wake-1"], "the timer ends at once")
  refuse(new Error("refused"))
  await waking
  assert.deepEqual(h.room.stops.get().wakes, [])
  await h.room.close()
})

// UI-OPTIMISTIC-01 (view-action baseline: agent-pane retrySetup, dismissSetup): Retry shows the failed step running again at once,
// Dismiss takes the setup away at once; a refusal brings the failed step back.
test("retrying or dismissing the Room's setup shows at once, and a refusal brings the failed step back", async () => {
  const h = harness(); await settle()
  const original = h.link.answer
  const failed = { steps: [{ id: "publish", state: "failed", message: "Sign in to GitHub on this machine, then retry." }] }
  let refuse = (_error: Error) => {}
  h.link.answer = request => {
    if ("GetSessionState" in request) { const value = state(); Object.assign(value.SessionState.session, { room_setup: failed }); return value }
    if ("RetryRoomSetup" in request || "DismissRoomSetup" in request) return new Promise((_resolve, reject) => { refuse = reject })
    return original(request)
  }
  await h.room.refresh()
  const retrying = h.room.retrySetup()
  await settle()
  assert.deepEqual(h.room.state.get().setup.map(step => step.state), ["running"], "the failed step runs again at once")
  refuse(new Error("the kernel is busy"))
  await assert.rejects(retrying)
  assert.deepEqual(h.room.state.get().setup.map(step => step.state), ["failed"], "a refusal brings the failed step back")
  const dismissing = h.room.dismissSetup()
  await settle()
  assert.deepEqual(h.room.state.get().setup, [], "Dismiss takes the setup away at once")
  refuse(new Error("refused"))
  await assert.rejects(dismissing)
  assert.deepEqual(h.room.state.get().setup.map(step => step.state), ["failed"])
  await h.room.close()
})

// b3, 2026-11-18: on a reconnect every open Room read its whole history outline, shown or not,
// and the kernel answered 59 outline reads in two minutes. A Room on no visible desk reads its
// history once, when it shows again.
test("a Room that is not shown reads its history only when it shows again", async () => {
  const h = harness(); await settle()
  let outlines = 0
  h.link.answer = request => {
    if ("GetSessionState" in request) return state(false)
    if ("GetSessionHistoryOutline" in request) { outlines += 1; return { SessionHistoryOutline: { agents: [] } } }
    return {}
  }
  h.room.showing(false)
  await h.room.refreshHistory(); await h.room.refreshHistory(); await settle()
  assert.equal(outlines, 0, "a Room that is not shown read its history")
  h.room.showing(true)
  await settle(); await new Promise(resolve => setTimeout(resolve, 20))
  assert.equal(outlines, 1, "showing again reads the held history once")
  await h.room.close()
})

// Review of c#678: a Room that is not shown and loses its attachment must not attach again before it
// shows, because attaching reads its history outline. Every path that replaces the attachment.
const replacements: [string, (h: ReturnType<typeof harness>) => void][] = [
  ["the kernel rejects the attachment", h => h.link.emit({ event: "transport_closed", session_id: "r1", message: "attachment was not found", recoverable: false } as unknown as KernelEventRecord, { attachmentId: "attachment" })],
  ["the event lane is lost and resumes", h => {
    h.link.emit({ event: "session_unavailable", session_id: "r1" } as KernelEventRecord)
    h.link.emit({ event: "transport_resumed", session_id: "r1" } as KernelEventRecord)
  }],
  ["the kernel was out of reach and is back", h => {
    h.link.setStatus({ state: "unreachable", reason: "kernel offline" })
    h.link.setStatus({ state: "ready", protocol: 572 })
  }],
]
for (const [path, replace] of replacements) test(`a Room that is not shown attaches again only when it shows: ${path}`, async t => {
  const h = harness(); t.after(() => h.room.close()); await settle()
  const historyReads = () => h.link.requests.filter(request => "AttachSessionView" in request || "GetSessionHistoryOutline" in request).length
  h.room.showing(false)
  const before = historyReads()
  replace(h); await settle()
  assert.equal(historyReads(), before, "a Room that is not shown read its history to replace its attachment")
  h.room.showing(true); await settle()
  assert.equal(h.link.requests.filter(request => "AttachSessionView" in request).length - before, 1, "showing again attaches once")
  assert.equal(historyReads(), before + 1, "the attach alone reads the history")
  assert.equal(h.room.state.get().phase, "ready")
})

test("a skills_changed event reaches the Skills listener without reading the Room again", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 572 }
  link.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: state(false), history: outline() } } : "GetSessionState" in request ? state(false) : "GetSessionHistoryOutline" in request ? outline() : {}
  const changes: unknown[] = []
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }), skillsChanged: change => changes.push(change) })
  try {
    await settle()
    const requests = link.requests.length
    const change = { kind: "changed", revision: 4, scope: { kind: "chariox" }, changed_skill_ids: ["s1"], removed_skill_ids: [] }
    link.emit({ event: "skills_changed", session_id: "r1", change } as never); await settle()
    link.emit({ event: "skills_changed", session_id: "other", change } as never)
    link.emit({ event: "skills_changed", session_id: "r1", change: { kind: "unknown" } } as never)
    assert.deepEqual(changes, [change])
    assert.equal(link.requests.length, requests)
  } finally { await room.close() }
})

// Item 2 (S1 load lab, 2026-11-20): output from an agent this view neither shows nor follows (a streaming sub-agent with no pane)
// re-read the history of every agent the view does show, which had not changed. Output is read only for the agents it names that the
// view holds; output that names none of them reads nothing.
test("output of an agent the view does not hold reads no history; output of a held agent reads that agent", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1030 }
  const page = { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [turn("last", 10, "answer")], next_cursor: null }] } }
  const reads: string[][] = []
  link.answer = request => {
    if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: state(), history: page } }
    if ("GetSessionHistoryOutline" in request) { reads.push((request.GetSessionHistoryOutline as { agent_ids: string[] }).agent_ids); return page }
    if ("GetSessionState" in request) return state()
    if ("ListKernelAccessGrants" in request) return link.accessReply
    return {}
  }
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }) })
  await settle()
  const output = async (agentId: string) => { link.emit({ event: "terminal_output", session_id: "r1", records: [{ agent_id: agentId }] } as unknown as KernelEventRecord, { attachmentId: "attachment" }); await settle() }
  await output("sub-elsewhere")
  assert.deepEqual(reads, [], "nothing the view shows changed")
  await output("a1")
  assert.deepEqual(reads, [["a1"]], "the held agent's output reads that agent")
  await room.close()
})

// W-O1 (orch12-r1 on staging L12, 2026-11-20): while an agent worked, every output event re-read its latest 2 turns with every blob's
// content inline: 690 KB a read, 52 MB/min. An output event reads the page without blob contents; the page's new and changed blobs are
// read once each, and the held turns stay.
test("W-O1 an output event re-reads the agent's latest turns without blob contents, and reads its new and changed blobs once", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1030 }
  const blob = (id: string, chars: number) => ({ blob_id: id, kind: "provider_tool", title: "Shell", summary: "1 entry", sequence_start: 11, sequence_end: 11, entry_count: 1, total_chars: chars, timestamp_ms: 2 })
  let page: unknown[] = [turn("first", 1, "first answer"), { ...turn("last", 10, "working"), lifecycle: "open" }]
  const reads: Record<string, unknown>[] = [], blobReads: string[] = []
  link.answer = request => {
    if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: state(), history: { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: page, next_cursor: null }] } } } }
    if ("GetSessionHistoryOutline" in request) {
      const ask = request.GetSessionHistoryOutline as Record<string, unknown>
      reads.push(ask)
      return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: page.slice(-(ask.latest_prompt_count as number)), next_cursor: null }] } }
    }
    if ("GetSessionHistoryBlobContent" in request) {
      const id = (request.GetSessionHistoryBlobContent as { blob_id: string }).blob_id
      blobReads.push(id)
      return { SessionHistoryBlobContent: { blob_id: id, entries: [{ entry_index: 11, entry: { kind: "provider_tool", text: `output of ${id}` } }] } }
    }
    if ("GetSessionState" in request) return state()
    if ("ListKernelAccessGrants" in request) return link.accessReply
    return {}
  }
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }) })
  await settle()
  const output = async () => { link.emit({ event: "terminal_output", session_id: "r1", records: [{ agent_id: "a1" }] } as unknown as KernelEventRecord, { attachmentId: "attachment" }); await settle() }
  const turnIds = () => room.state.get().transcripts.a1?.turns.map(held => held.turn_id)
  page = [page[0]!, { ...turn("last", 10, "working"), lifecycle: "open", blobs: [blob("out-1", 100)] }]
  await output()
  assert.equal(reads.at(-1)?.latest_prompt_count, 2, "the latest turns, as before")
  assert.equal(reads.at(-1)?.include_prefetched_content, undefined, "without blob contents")
  assert.deepEqual(turnIds(), ["first", "last"], "the turns held before stay")
  assert.deepEqual(blobReads, ["out-1"], "the latest turn's new blob is read")
  assert.equal(room.state.get().transcripts.a1?.blobs["out-1"] !== undefined, true, "and shows whole")
  await output()
  assert.deepEqual(blobReads, ["out-1"], "an unchanged blob is not read again")
  page = [page[0]!, { ...turn("last", 10, "working"), lifecycle: "open", blobs: [blob("out-1", 250)] }]
  await output()
  assert.deepEqual(blobReads, ["out-1", "out-1"], "a blob that grew is read again")
  const before = reads.length
  page = [page[0]!, { ...turn("last", 10, "done"), lifecycle: "completed", blobs: [blob("out-1", 250)] }, { ...turn("next", 20, "next answer"), lifecycle: "open" }]
  await output()
  assert.deepEqual(reads.slice(before).map(ask => ask.include_prefetched_content), [undefined], "one read, without blob contents")
  assert.deepEqual(turnIds(), ["first", "last", "next"], "no held turn is dropped")
  await room.close()
})

// W-R1 (orch12-r1 on staging L12, 2026-11-20): after a reload the Room's state and history were in at 4.3 s, but "ready" waited until
// 7.2 s for the Room's event subscription, whose direct data channel was still being set up. The Room is ready once the attach reply
// is applied; the subscription goes on, and a subscription that fails still fails the Room and is tried again.
test("W-R1 a Room is ready once its attach reply is applied, without waiting for its event subscription", async () => {
  for (const outcome of ["subscribes", "fails"] as const) {
    let watched = () => {}, refuse = (_error: Error) => {}
    let watches = 0
    class SlowWatch extends FakeLink {
      override async watchSession(roomId: string, attachmentId: string) {
        if (++watches === 1) await new Promise<void>((resolve, reject) => { watched = resolve; refuse = reject })
        await super.watchSession(roomId, attachmentId)
      }
    }
    const link = new SlowWatch(kernelId("k1"))
    link.statusValue = { state: "ready", protocol: 1030 }
    const session = { id: "r1", agents: [{ id: "a1", alias: "A" }] }
    link.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: recordedSessionStateReply({ session, agent_activity: { a1: { status: "idle" } }, agent_activity_revision: 1 }), history: outline() } }
      : "GetSessionState" in request ? recordedSessionStateReply({ session, agent_activity: { a1: { status: "idle" } }, agent_activity_revision: 1 })
      : "GetSessionHistoryOutline" in request ? outline() : "ListKernelAccessGrants" in request ? link.accessReply : {}
    const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }) })
    await settle()
    assert.equal(room.state.get().phase, "ready", `${outcome}: ready while the subscription is still on its way`)
    assert.equal(room.state.get().agents[0]?.name, "A")
    if (outcome === "subscribes") {
      watched(); await settle()
      assert.equal(room.state.get().phase, "ready")
      assert.equal(link.subscriptions.has("attachment"), true, "the subscription is in")
    } else {
      refuse(new Error("kernel subscription timed out")); await settle()
      assert.notEqual(room.state.get().phase, "ready", "a subscription that fails is not hidden behind ready")
    }
    await room.close()
  }
})

// Review #738 P2: every phase=ready cleared the state-read backoff, also a successful history-only read, so a failing GetSessionState was
// asked again by the next event while output read fine; and the paused retry could take an output-only read and drop the failed state
// read. A failed read stays required, with its pause, until a read of that kind succeeds.
test("(b) a failing state read keeps its pause across successful output reads, and its retry still reads the state", async () => {
  let clock = 0
  const timers: { at: number; run: () => void }[] = []
  const schedule = (run: () => void, delayMs: number) => { const timer = { at: clock + delayMs, run }; timers.push(timer); return () => { const at = timers.indexOf(timer); if (at >= 0) timers.splice(at, 1) } }
  const advance = async (ms: number) => {
    const end = clock + ms
    for (;;) {
      timers.sort((a, b) => a.at - b.at)
      const next = timers[0]
      if (!next || next.at > end) break
      timers.shift(); clock = next.at; next.run(); await settle()
    }
    clock = end
  }
  const output = { event: "terminal_output", session_id: "r1", records: [{ agent_id: "a1" }] } as unknown as KernelEventRecord
  const roomEvent = { event: "session_metadata_changed", session_id: "r1" } as unknown as KernelEventRecord
  const open = () => {
    const link = new FakeLink(kernelId("k1"))
    link.statusValue = { state: "ready", protocol: 572 }
    const kernel = { failing: false, stateReads: 0, stateAnswers: 0 }
    link.answer = request => {
      if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: state(), history: outline() } }
      if ("GetSessionState" in request) { kernel.stateReads++; if (kernel.failing) throw new Error("The Room's state is larger than the relay carries."); kernel.stateAnswers++; return state() }
      if ("GetSessionHistoryOutline" in request) return outline()
      return {}
    }
    const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }), now: () => clock, schedule })
    return { link, room, kernel }
  }
  // (i) Output reads succeed between the failed state reads: the pauses still grow (2 s, 4 s, 8 s, 16 s).
  const busy = open()
  await settle()
  busy.kernel.failing = true
  await busy.room.refresh().catch(() => {})
  busy.kernel.stateReads = 0
  // 40 seconds: output every 100 ms, a Room event every 5 s (at 2.5 s, 7.5 s, ...), so some retries ask for output only.
  for (let i = 0; i < 400; i++) {
    busy.link.emit(i % 50 === 25 ? roomEvent : output)
    await settle(); await advance(100)
  }
  assert.ok(busy.kernel.stateReads <= 4, `a successful output read does not end the failed state read's pause: ${busy.kernel.stateReads} state reads in 40 s`)
  await busy.room.close()
  // (ii) Only output arrives after a failed state read: the retry after the pause still reads the state.
  const quiet = open()
  await settle()
  quiet.kernel.failing = true
  await quiet.room.refresh().catch(() => {})
  quiet.kernel.failing = false
  quiet.kernel.stateAnswers = 0
  for (let i = 0; i < 100; i++) {
    quiet.link.emit(output)
    await settle(); await advance(100)
  }
  assert.ok(quiet.kernel.stateAnswers >= 1, "the retry reads the state that failed, though only output events arrived")
  assert.equal(quiet.room.state.get().phase, "ready")
  await quiet.room.close()
})

// Review c#799 P2: the output-only history read dropped its success bookkeeping, so a history read that failed once and then succeeded
// left its pause growing: the next isolated failure waited 4 s instead of 2 s, and so on up to 30 s, with streaming reads succeeding between.
test("a history read that recovers restarts the pause at its first length, so the next failure waits 2 s again", async () => {
  let clock = 0
  const timers: { at: number; run: () => void }[] = []
  const pauses: number[] = []
  const schedule = (run: () => void, delayMs: number) => { if (delayMs >= 1_000) pauses.push(delayMs); const timer = { at: clock + delayMs, run }; timers.push(timer); return () => { const at = timers.indexOf(timer); if (at >= 0) timers.splice(at, 1) } }
  const advance = async (ms: number) => {
    const end = clock + ms
    for (;;) {
      timers.sort((a, b) => a.at - b.at)
      const next = timers[0]
      if (!next || next.at > end) break
      timers.shift(); clock = next.at; next.run(); await settle()
    }
    clock = end
  }
  const output = { event: "terminal_output", session_id: "r1", records: [{ agent_id: "a1" }] } as unknown as KernelEventRecord
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 572 }
  let failHistory = false, historyReads = 0
  link.answer = request => {
    if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: state(), history: outline() } }
    if ("GetSessionState" in request) return state()
    if ("GetSessionHistoryOutline" in request) { historyReads++; if (failHistory) throw new Error("The history is larger than the relay carries."); return outline() }
    return {}
  }
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }), now: () => clock, schedule })
  await settle()
  assert.equal(room.state.get().phase, "ready")
  const failOnce = async () => {
    failHistory = true
    link.emit(output); await settle(); await advance(500)
    assert.equal(room.state.get().phase, "failed", "the output's history read failed")
  }
  const recover = async (pause: number) => {
    failHistory = false
    await advance(pause)
    assert.equal(room.state.get().phase, "ready", "the paused retry read the history again and recovered")
  }
  const pausedFor = (count: number) => assert.deepEqual(pauses, Array(count).fill(2_000), `each isolated failure after a recovery waits the first pause, not a longer one (saw ${pauses.join(", ")})`)
  await failOnce()
  pausedFor(1)
  await recover(2_000)
  // A streaming read succeeds between the failures.
  link.emit(output); await settle(); await advance(500)
  assert.equal(room.state.get().phase, "ready")
  await failOnce()
  pausedFor(2)
  await recover(2_000)
  link.emit(output); await settle(); await advance(500)
  await failOnce()
  pausedFor(3)
  await room.close()
})

test("Room output applies replacements from an outline delta and resumes from a fresh page", async () => {
  const h = harness()
  const cursor = { after_sequence: 12, revision: "first" }
  const deltaCursor = { after_sequence: 12, revision: "settled" }
  const pending = {
    ...turn("last", 10, "working"),
    lifecycle: "open",
    entries: [{ entry_index: 12, entry: { kind: "notice", text: "Choose an option" } }],
  }
  const full = { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [pending], delta_cursor: cursor }] } }
  const asks: unknown[] = []
  const answer = h.link.answer
  let response: Record<string, unknown> = full
  h.link.answer = request => {
    if ("GetSessionHistoryOutline" in request) {
      asks.push((request.GetSessionHistoryOutline as { after_sequence?: unknown }).after_sequence)
      return response
    }
    return answer(request)
  }
  try {
    await settle()
    await h.room.refreshHistory()
    assert.deepEqual(asks.at(-1), {})
    response = {
      SessionHistoryOutline: {
        agents: [{
          agent_id: "a1",
          turns: [],
          delta_cursor: deltaCursor,
          turn_deltas: [{
            header: { ...pending, lifecycle: "completed", entries: [], summary: undefined, blobs: [] },
            summary: { ...pending.summary, entry: { kind: "provider_output", text: "settled" } },
            entries: [{ entry_index: 12, entry: { kind: "notice", text: "Option chosen" } }],
            blobs: [],
          }],
        }],
      },
    }
    await h.room.refreshHistory()
    assert.deepEqual(asks.at(-1), { a1: cursor })
    const settled = h.room.state.get().transcripts.a1?.turns.at(-1)
    assert.equal(settled?.lifecycle, "completed")
    assert.deepEqual(settled?.entries, [{ entry_index: 12, entry: { kind: "notice", text: "Option chosen" } }])
    assert.deepEqual(settled?.summary, { ...pending.summary, entry: { kind: "provider_output", text: "settled" } })

    const recovered = { after_sequence: 21, revision: "current" }
    const next = turn("next", 20, "current")
    response = { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [next], delta_cursor: recovered }] } }
    h.link.emit({ event: "replay_gap", session_id: "r1" } as unknown as KernelEventRecord)
    await settle()
    assert.deepEqual(asks.at(-1), {})
    response = { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [], turn_deltas: [{ header: 0, summary: 1, entries: [], blobs: [] }], delta_cursor: recovered }] } }
    await h.room.refreshHistory()
    assert.deepEqual(asks.at(-1), { a1: recovered })
    assert.equal(h.room.state.get().transcripts.a1?.turns.at(-1)?.turn_id, "next")
    response = {
      SessionHistoryOutline: {
        agents: [{
          agent_id: "a1",
          turns: [],
          delta_cursor: { after_sequence: 22, revision: "grown" },
          turn_deltas: [{
            header: 0,
            summary: { append_to: 1, suffix: { ...next.summary, sequence_end: 22, entry: { kind: "provider_output", text: " 🌱" } } },
            entries: [],
            blobs: [],
          }],
        }],
      },
    }
    await h.room.refreshHistory()
    assert.deepEqual(h.room.state.get().transcripts.a1?.turns.at(-1)?.summary, {
      ...next.summary,
      sequence_end: 22,
      entry: { kind: "provider_output", text: "current 🌱" },
    })
  } finally { await h.room.close() }
})

test("row325 late Room attach receives pre-existing turn-less agent and room notices once", async () => {
  const agentNotice = {
    entry_index: 4,
    fragment_start: 0,
    fragment_end: 47,
    total_chars: 47,
    entry: { kind: "notice", agent_id: "a1", text: "Chariox trusted /work/proj for Claude Code.", timestamp_ms: 100 },
  }
  const roomNotice = {
    entry_index: 3,
    fragment_start: 0,
    fragment_end: 67,
    total_chars: 67,
    entry: { kind: "notice", agent_id: null, text: "Kernel storage has space again. The kernel is saving changes again.", timestamp_ms: 90 },
  }
  const history = {
    SessionHistoryOutline: {
      notices: [roomNotice],
      agents: [{ agent_id: "a1", turns: [], notices: [agentNotice], next_cursor: null }],
    },
  }
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1024 }
  link.answer = request => {
    if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: state(), history } }
    if ("GetSessionState" in request) return state()
    if ("GetSessionHistoryOutline" in request) return history
    return {}
  }
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }) })
  try {
    await settle()
    assert.deepEqual(room.state.get().roomNotices?.map(n => n.entry.text), [roomNotice.entry.text])
    assert.deepEqual(room.state.get().transcripts.a1?.notices?.map(n => n.entry.text), [agentNotice.entry.text])
    assert.deepEqual(room.state.get().transcripts.a1?.turns, [])

    // Mixed batch containing an unfollowed sub-agent notice + a Room-wide notice must still refresh roomNotices.
    const lateRoomNotice = {
      entry_index: 5,
      fragment_start: 0,
      fragment_end: 24,
      total_chars: 24,
      entry: { kind: "notice", agent_id: null, text: "Kernel storage is full.", timestamp_ms: 120 },
    }
    history.SessionHistoryOutline.notices = [roomNotice, lateRoomNotice]
    link.emit({
      event: "runtime_notices",
      notices: [
        { session_id: "r1", agent_id: "unfollowed-sub", message: "sub notice" },
        { session_id: "r1", agent_id: null, message: "Kernel storage is full." },
      ],
    } as never)
    await settle()
    assert.deepEqual(room.state.get().roomNotices?.map(n => n.entry.text), [roomNotice.entry.text, lateRoomNotice.entry.text])
  } finally { await room.close() }
})

test("row325 outline parser rejects malformed notices entries at the boundary", async () => {
  const { parseSessionHistoryOutlineResponse } = await import("./history.js")
  assert.throws(() => parseSessionHistoryOutlineResponse({
    SessionHistoryOutline: { notices: [null], agents: [{ agent_id: "a1", turns: [], next_cursor: null }] },
  }), /malformed/)
  assert.throws(() => parseSessionHistoryOutlineResponse({
    SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [], notices: [{ entry_index: "bad", entry: {} }], next_cursor: null }] },
  }), /malformed/)
})

test("A6 preparing a Room joins its first attach: once the Room is ready it acknowledges the output it shows while its subscription is still on its way", async () => {
  let watched = () => {}
  class SlowWatch extends FakeLink { override async watchSession(roomId: string, attachmentId: string) { await new Promise<void>(resolve => { watched = resolve }); await super.watchSession(roomId, attachmentId) } }
  const link = new SlowWatch(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1030 }
  link.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: state(), history: outline() } }
    : "GetSessionHistoryOutline" in request ? outline() : "GetSessionState" in request ? state() : "ListKernelAccessGrants" in request ? link.accessReply : {}
  let acknowledged = 0
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => { acknowledged++; return { acknowledged: true } } })
  // What the shell's prepared Rooms do as soon as the Room starts (prepared-rooms.ts).
  let open = false
  void room.opened().then(() => { open = true })
  await settle()
  assert.equal(open, true, "the Room is open on its state and history")
  assert.equal(room.state.get().phase, "ready")
  const revision = room.state.get().transcripts.a1!.revision
  assert.equal((await room.presentOutput("a1", revision)).acknowledged, true, "the output it shows is acknowledged, not held by a second read")
  assert.equal(acknowledged, 1)
  assert.equal(link.requests.filter(request => "GetSessionState" in request).length, 0, "and no second full read was asked for")
  watched()
  await settle()
  await room.close()
})

test("a Room reopened while its event carrier recovers (control link ready) reads its state again and opens, not left offline", async () => {
  const h = harness(); await settle()
  assert.equal(h.room.state.get().phase, "ready")
  h.link.emit({ event: "transport_closed", session_id: "r1", recoverable: true } as KernelEventRecord)
  await settle()
  assert.equal(h.room.state.get().phase, "offline", "the carrier is lost; the attachment is kept")
  const reads = () => h.link.requests.filter(request => "GetSessionState" in request || "GetSessionHistoryOutline" in request).length
  const before = reads()
  await h.room.opened()
  assert.ok(reads() > before, "opening it reads the Room over the control link")
  assert.equal(h.room.state.get().phase, "ready", "and the Room opens")
  await h.room.close()
})

test("A6 a done agent's output is acknowledged while another agent of the Room streams: only a read of its own history holds it", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1030 }
  const session = { id: "r1", agents: [{ id: "a1", alias: "Done" }, { id: "a2", alias: "Busy" }] }
  const roomState = recordedSessionStateReply({ session, agent_activity: { a1: { unread_idle_output: true }, a2: { status: "working" } } })
  let hold = false, release = () => {}
  link.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: roomState, history: outline() } }
    : "GetSessionState" in request ? roomState : "ListKernelAccessGrants" in request ? link.accessReply
    : "GetSessionHistoryOutline" in request ? (hold ? new Promise(resolve => { release = () => resolve(outline()) }) : outline()) : {}
  let acknowledged = 0
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => { acknowledged++; return { acknowledged: true } } })
  await settle()
  const revision = room.state.get().transcripts.a1!.revision
  // The busy agent's output arrives, and the read of its history is still on its way (as it is all the time while it streams).
  hold = true
  link.emit({ event: "assistant_message_completed", session_id: "r1", agent_id: "a2" } as unknown as KernelEventRecord)
  await settle()
  assert.equal((await room.presentOutput("a1", revision)).acknowledged, true, "the done agent's output is acknowledged")
  assert.equal(acknowledged, 1)
  release(); await settle()
  await room.close()
})

test("a done agent's acknowledgement waits while its own output read is held for the paced follow-up, then goes out once that read ends", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1030 }
  const session = { id: "r1", agents: [{ id: "a1", alias: "Done" }, { id: "a2", alias: "Busy" }] }
  const roomState = recordedSessionStateReply({ session, agent_activity: { a1: { unread_idle_output: true }, a2: { status: "working" } } })
  let hold = false, release = () => {}
  link.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: roomState, history: outline() } }
    : "GetSessionState" in request ? roomState : "ListKernelAccessGrants" in request ? link.accessReply
    : "GetSessionHistoryOutline" in request ? (hold ? new Promise(resolve => { release = () => { hold = false; resolve(outline()) } }) : outline()) : {}
  let clock = 0, acknowledged = 0
  const scheduled: (() => void)[] = []
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, now: () => clock, schedule: (run: () => void) => { scheduled.push(run); return () => {} }, acknowledge: async () => { acknowledged++; return { acknowledged: true } } })
  await settle()
  const revision = room.state.get().transcripts.a1!.revision
  // The busy agent's history read is on its way when the done agent's own output event arrives: that read is queued behind it.
  hold = true
  link.emit({ event: "assistant_message_completed", session_id: "r1", agent_id: "a2" } as unknown as KernelEventRecord)
  await settle()
  link.emit({ event: "assistant_message_completed", session_id: "r1", agent_id: "a1" } as unknown as KernelEventRecord)
  clock = 500
  release(); await settle()
  // The busy agent's read ended; the done agent's read is held for the pause (as long as the read before it took).
  assert.equal((await room.presentOutput("a1", revision)).acknowledged, false, "not while the done agent's own read is held")
  assert.equal(acknowledged, 0, "its unseen output is not cleared")
  for (const run of scheduled.splice(0)) run()
  await settle()
  assert.equal(acknowledged, 1, "the held read ended with the same output: the presentation is acknowledged then")
  await room.close()
})

test("a subscribed Room opened again reads its history before it opens: what the kernel added meanwhile is in the pane it shows", async () => {
  const h = harness(); await settle()
  assert.equal(h.room.state.get().phase, "ready")
  const before = h.room.state.get().transcripts.a1!.revision
  // The kernel's history moved on while no window showed the Room (a parked Room's output read waits for a window).
  const original = h.link.answer
  const newer = { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [turn("later", 20, "the later answer")], next_cursor: { before_sequence: 20 } }] } }
  h.link.answer = request => "GetSessionHistoryOutline" in request && !(request.GetSessionHistoryOutline as { cursor?: unknown }).cursor ? newer : original(request)
  await h.room.opened()
  assert.notEqual(h.room.state.get().transcripts.a1!.revision, before, "the Room opens on the history the kernel holds now")
  await h.room.close()
})

/** A Room of eight agents whose attach brings history for one six-agent group only, as the kernel's attach does (session_view.rs). */
function largeRoom(preferred?: string) {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1030 }
  const ids = ["a1", "a2", "a3", "a4", "a5", "a6", "a7", "a8"]
  const agentOutline = (id: string) => ({ agent_id: id, turns: [turn(`${id}-t`, 10, `answer of ${id}`)], next_cursor: null })
  const roomState = recordedSessionStateReply({ session: { id: "r1", agents: ids.map(id => ({ id, alias: id })) }, agent_activity: { a8: { unread_idle_output: true } } })
  let attachAsked: unknown = undefined
  link.answer = request => {
    if ("AttachSessionView" in request) {
      attachAsked = (request.AttachSessionView as { preferred_agent_id: unknown }).preferred_agent_id
      const group = attachAsked === "a8" ? ids.slice(6) : ids.slice(0, 6)
      return { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: roomState, history: { SessionHistoryOutline: { agents: group.map(agentOutline) } } } }
    }
    if ("GetSessionHistoryOutline" in request) return { SessionHistoryOutline: { agents: (request.GetSessionHistoryOutline as { agent_ids: string[] }).agent_ids.map(agentOutline) } }
    return "GetSessionState" in request ? roomState : "ListKernelAccessGrants" in request ? link.accessReply : {}
  }
  let acknowledged = 0
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, ...(preferred ? { preferredAgentId: preferred } : {}), acknowledge: async () => { acknowledged++; return { acknowledged: true } } })
  return { link, room, acknowledged: () => acknowledged, attachAsked: () => attachAsked }
}

test("a Room opened on an agent outside the attach's first six asks the kernel for that agent's group, so its history comes with the attach", async () => {
  const h = largeRoom("a8")
  await settle()
  assert.equal(h.attachAsked(), "a8")
  assert.deepEqual(h.room.state.get().transcripts.a8?.turns.map(entry => entry.turn_id), ["a8-t"])
  const revision = h.room.state.get().transcripts.a8!.revision
  assert.equal((await h.room.presentOutput("a8", revision)).acknowledged, true)
  await h.room.close()
})

test("an agent whose history the attach did not bring is read next and not acknowledged until it is: no pane is taken as loaded and empty", async () => {
  const h = largeRoom()
  await settle()
  // The attach brought a1..a6; a8's history is read right after it (paced as long as the attach took).
  await new Promise(resolve => setTimeout(resolve, 30)); await settle()
  assert.deepEqual(h.room.state.get().transcripts.a8?.turns.map(entry => entry.turn_id), ["a8-t"], "a8's history is in the Room")
  assert.ok(h.link.requests.some(request => "GetSessionHistoryOutline" in request && (request.GetSessionHistoryOutline as { agent_ids: string[] }).agent_ids.includes("a8")))
  const revision = h.room.state.get().transcripts.a8!.revision
  assert.equal((await h.room.presentOutput("a8", revision)).acknowledged, true)
  assert.equal(h.acknowledged(), 1)
  await h.room.close()
})

test("a Room of eight agents opened on agent 8 opens while its event subscription is still connecting: the other agents' read does not hold it", async () => {
  let subscribed = () => {}
  class SlowWatch extends FakeLink { override async watchSession(roomId: string, attachmentId: string) { await new Promise<void>(resolve => { subscribed = resolve }); await super.watchSession(roomId, attachmentId) } }
  const link = new SlowWatch(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1030 }
  const ids = ["a1", "a2", "a3", "a4", "a5", "a6", "a7", "a8"]
  const agentOutline = (id: string) => ({ agent_id: id, turns: [turn(`${id}-t`, 10, `answer of ${id}`)], next_cursor: null })
  const roomState = recordedSessionStateReply({ session: { id: "r1", agents: ids.map(id => ({ id, alias: id })) }, agent_activity: { a8: { unread_idle_output: true } } })
  link.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: roomState, history: { SessionHistoryOutline: { agents: ids.slice(6).map(agentOutline) } } } }
    : "GetSessionHistoryOutline" in request ? { SessionHistoryOutline: { agents: (request.GetSessionHistoryOutline as { agent_ids: string[] }).agent_ids.map(agentOutline) } }
    : "GetSessionState" in request ? roomState : "ListKernelAccessGrants" in request ? link.accessReply : {}
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, preferredAgentId: "a8", acknowledge: async () => ({ acknowledged: true }) })
  let open = false
  void room.opened("a8").then(() => { open = true })
  await new Promise(resolve => setTimeout(resolve, 30)); await settle()
  assert.equal(open, true, "the Room opens on agent 8 while the subscription connects")
  assert.deepEqual(room.state.get().transcripts.a8?.turns.map(entry => entry.turn_id), ["a8-t"])
  subscribed(); await settle()
  await room.close()
})

test("a parked Room on a busy kernel opens only after a read of the selected agent, however many other agents' reads come first", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1030 }
  const turns: Record<string, string[]> = { a1: ["t1"], a2: ["b1"] }
  const outlineOf = (ids: readonly string[]) => ({ SessionHistoryOutline: { agents: ids.map(id => ({ agent_id: id, turns: turns[id]!.map((t, i) => turn(t, (i + 1) * 10, `answer ${t}`)), next_cursor: null })) } })
  const roomState = recordedSessionStateReply({ session: { id: "r1", agents: [{ id: "a1", alias: "A1" }, { id: "a2", alias: "A2" }] }, agent_activity: { a1: { unread_idle_output: true } } })
  let busy = 0
  link.answer = request => {
    if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: roomState, history: outlineOf(["a1", "a2"]) } }
    if ("GetSessionHistoryOutline" in request) {
      const asked = (request.GetSessionHistoryOutline as { agent_ids: string[] }).agent_ids
      // The other agent streams: each read of it brings news of more output from it.
      if (busy < 10) { busy++; turns.a2!.push(`b${turns.a2!.length + 1}`); queueMicrotask(() => link.emit({ event: "assistant_message_completed", session_id: "r1", agent_id: "a2" } as unknown as KernelEventRecord)) }
      return outlineOf(asked)
    }
    return "GetSessionState" in request ? roomState : "ListKernelAccessGrants" in request ? link.accessReply : {}
  }
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, now: () => 0, acknowledge: async () => ({ acknowledged: true }) })
  await settle()
  room.showing(false)
  // While parked: a1 finished a new turn, and a2 keeps streaming.
  turns.a1!.push("t2")
  link.emit({ event: "assistant_message_completed", session_id: "r1", agent_id: "a1" } as unknown as KernelEventRecord)
  link.emit({ event: "assistant_message_completed", session_id: "r1", agent_id: "a2" } as unknown as KernelEventRecord)
  await settle()
  await room.opened("a1")
  assert.deepEqual(room.state.get().transcripts.a1?.turns.map(entry => entry.turn_id), ["t1", "t2"], "the selected agent's newest turn is there when the Room opens")
  await room.close()
})

test("a parked Room reopens on an agent that keeps streaming: a read that started after the open covers it, whatever output comes during each read", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1030 }
  const turns: string[] = ["t1"]
  const outlineOf = (ids: readonly string[]) => ({ SessionHistoryOutline: { agents: ids.map(id => ({ agent_id: id, turns: (id === "a1" ? turns : ["b1"]).map((t, i) => turn(t, (i + 1) * 10, `answer ${t}`)), next_cursor: null })) } })
  const roomState = recordedSessionStateReply({ session: { id: "r1", agents: [{ id: "a1", alias: "A1" }, { id: "a2", alias: "A2" }] }, agent_activity: {} })
  let streaming = false, reads = 0
  link.answer = request => {
    if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: roomState, history: outlineOf(["a1", "a2"]) } }
    if ("GetSessionHistoryOutline" in request) {
      const asked = (request.GetSessionHistoryOutline as { agent_ids: string[] }).agent_ids
      // The selected agent streams: during every read of it, it adds output and the kernel says so.
      if (streaming && asked.includes("a1") && reads++ < 200) { const next = `t${turns.length + 1}`; queueMicrotask(() => { turns.push(next); link.emit({ event: "assistant_message_completed", session_id: "r1", agent_id: "a1" } as unknown as KernelEventRecord) }) }
      return outlineOf(asked)
    }
    return "GetSessionState" in request ? roomState : "ListKernelAccessGrants" in request ? link.accessReply : {}
  }
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, now: () => 0, acknowledge: async () => ({ acknowledged: true }) })
  await settle()
  room.showing(false)
  turns.push("t2")
  streaming = true
  link.emit({ event: "assistant_message_completed", session_id: "r1", agent_id: "a1" } as unknown as KernelEventRecord)
  await settle()
  const readsBefore = reads
  await room.opened("a1")
  assert.ok(reads - readsBefore <= 3, `the Room opened after ${reads - readsBefore} reads of its streaming agent`)
  assert.ok(room.state.get().transcripts.a1?.turns.some(entry => entry.turn_id === "t2"), "what the agent had when the Room was opened is there")
  streaming = false
  await room.close()
})

test("a Room stops waiting to open on an agent that leaves it: the agent's read held, the Room's state without it", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1030 }
  const outlineOf = (ids: readonly string[]) => ({ SessionHistoryOutline: { agents: ids.map(id => ({ agent_id: id, turns: [turn(`${id}-t`, 10, `answer of ${id}`)], next_cursor: null })) } })
  const roomState = recordedSessionStateReply({ session: { id: "r1", agents: [{ id: "a1", alias: "A1" }, { id: "a2", alias: "A2" }] }, agent_activity: {} })
  let release = () => {}
  const held = new Promise<void>(resolve => { release = resolve })
  let holding = false
  link.answer = request => {
    if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: roomState, history: outlineOf(["a1", "a2"]) } }
    if ("GetSessionHistoryOutline" in request) {
      const asked = (request.GetSessionHistoryOutline as { agent_ids: string[] }).agent_ids
      return holding && asked.includes("a1") ? held.then(() => outlineOf(asked)) : outlineOf(asked)
    }
    return "GetSessionState" in request ? roomState : "ListKernelAccessGrants" in request ? link.accessReply : {}
  }
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, now: () => 0, acknowledge: async () => ({ acknowledged: true }) })
  try {
    await settle()
    room.showing(false)
    holding = true
    let open = false
    void room.opened("a1").then(() => { open = true })
    await settle()
    assert.equal(open, false, "the Room waits for the read of a1")
    link.emit({ event: "session_snapshot", session: { id: "r1", agents: [{ id: "a2", alias: "A2" }] }, agent_activity: {}, agent_activity_revision: 5 } as unknown as KernelEventRecord, { attachmentId: "attachment" })
    await settle()
    assert.deepEqual(room.state.get().agents.map(agent => agent.id), ["a2"], "a1 left the Room")
    assert.equal(open, true, "the Room no longer waits for an agent it does not show")
  } finally { release(); await settle(); await room.close() }
})

test("row 1290 agent_turn_changed settles a running step after an early outline read with no reload", async () => {
  const h = harness(); await settle()
  const runningCall = JSON.stringify({ id: "call-1", tool: "Bash", status: "running", input: { command: "sleep 10" }, started_at_ms: 1000, finished_at_ms: null })
  const finishedCall = JSON.stringify({ id: "call-1", tool: "Bash", status: "completed", input: { command: "sleep 10" }, output: "done", started_at_ms: 1000, finished_at_ms: 11000 })
  const runningBlob = { blob_id: "history:11:11", revision: "rev-1", kind: "provider_tool", title: "1 tool called", summary: "$ sleep 10", sequence_start: 11, sequence_end: 11, entry_count: 1, total_chars: runningCall.length, timestamp_ms: 1000, preview: runningCall }
  const finishedBlob = { blob_id: "history:11:11", revision: "rev-2", kind: "provider_tool", title: "1 tool called", summary: "$ sleep 10", sequence_start: 11, sequence_end: 11, entry_count: 1, total_chars: finishedCall.length, timestamp_ms: 11000, preview: finishedCall }
  const openTurn = { ...turn("t-long", 10, ""), lifecycle: "open" as const, blobs: [runningBlob] }
  const settledTurn = { ...turn("t-long", 10, "Done."), lifecycle: "completed" as const, completed_at_ms: 11000, blobs: [finishedBlob] }
  let currentTurn: Record<string, unknown> = openTurn
  let storedCall = runningCall
  h.link.answer = request => {
    if ("GetSessionState" in request) return state()
    if ("GetSessionHistoryOutline" in request) return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [currentTurn], next_cursor: null }] } }
    if ("GetSessionHistoryBlobContent" in request) return { SessionHistoryBlobContent: { blob_id: "history:11:11", entries: [{ entry: { kind: "provider_tool", text: storedCall } }] } }
    return {}
  }
  await h.room.refresh(); await settle()
  await h.room.loadBlob("a1", "history:11:11"); await settle()
  assert.equal(h.room.state.get().transcripts.a1?.turns.at(-1)?.lifecycle, "open")
  assert.match(String((h.room.state.get().transcripts.a1?.blobs["history:11:11"]?.entries?.[0] as { entry?: { text?: string } })?.entry?.text ?? ""), /"status":"running"/)

  // Activity turns idle slightly before history settles: the immediate outline read still sees the open/running step.
  h.link.emit({ event: "agent_activity_changed", session_id: "r1", agent_activity: { a1: { status: "idle", last_completed_turn: { turn_id: "t-long", outcome: { kind: "completed" } } } }, agent_activity_revision: 5 } as unknown as KernelEventRecord, { attachmentId: "attachment" })
  await settle()
  assert.equal(h.room.state.get().transcripts.a1?.turns.at(-1)?.lifecycle, "open", "early outline read saw pre-settlement history")

  // History now settles and the kernel's AgentTurnFeed pushes agent_turn_changed.
  currentTurn = settledTurn
  storedCall = finishedCall
  h.link.emit({ event: "agent_turn_changed", session_id: "r1", agent_id: "a1", history_revision: 12, turn: settledTurn } as unknown as KernelEventRecord, { attachmentId: "attachment" })
  await settle()
  assert.equal(h.room.state.get().transcripts.a1?.turns.at(-1)?.lifecycle, "completed", "agent_turn_changed refreshes the settled turn without reload")
  assert.match(String((h.room.state.get().transcripts.a1?.blobs["history:11:11"]?.entries?.[0] as { entry?: { text?: string } })?.entry?.text ?? ""), /"status":"completed"/, "changed tool blob is re-read and cleared from running")

  // Re-emitting an identical agent_turn_changed does not trigger a redundant outline read.
  const readsBefore = h.link.requests.filter(r => "GetSessionHistoryOutline" in r).length
  h.link.emit({ event: "agent_turn_changed", session_id: "r1", agent_id: "a1", history_revision: 12, turn: settledTurn } as unknown as KernelEventRecord, { attachmentId: "attachment" })
  await settle()
  assert.equal(h.link.requests.filter(r => "GetSessionHistoryOutline" in r).length, readsBefore, "identical agent_turn_changed skips redundant outline read")
  await h.room.close()
})

test("row 1290 a finished chariox.jobs.run outside the latest 2 turns refreshes when session_jobs_changed arrives", async () => {
  const h = harness(); await settle()
  const runningJob = JSON.stringify({ id: "job:j-1", tool: "chariox.jobs.run", status: "running", input: { command: "cargo test" }, started_at_ms: 1000, finished_at_ms: null })
  const finishedJob = JSON.stringify({ id: "job:j-1", tool: "chariox.jobs.run", status: "completed", input: { command: "cargo test" }, output: "ok", started_at_ms: 1000, finished_at_ms: 5000 })
  const launch = { ...turn("launch", 300, "started"), blobs: [{ blob_id: "history:302:302", kind: "provider_tool", title: "1 tool called", summary: "$ cargo test", sequence_start: 302, sequence_end: 302, entry_count: 1, total_chars: runningJob.length, timestamp_ms: 1000, preview: runningJob }] }
  const turns = [launch, turn("newer", 330, "ok")]
  let stored = runningJob
  h.link.answer = request => {
    if ("GetSessionState" in request) return state()
    if ("GetSessionHistoryOutline" in request) return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: turns.slice(-(request.GetSessionHistoryOutline as { latest_prompt_count: number }).latest_prompt_count), next_cursor: null }] } }
    if ("GetSessionHistoryBlobContent" in request) return { SessionHistoryBlobContent: { blob_id: "history:302:302", entries: [{ entry: { kind: "provider_tool", text: stored } }] } }
    return {}
  }
  await h.room.refresh(); await settle()
  await h.room.loadBlob("a1", "history:302:302"); await settle()
  // Two newer turns push the job's turn outside the latest 2 turns.
  turns.push(turn("latest", 340, "done"))
  await h.room.refresh(); await settle()
  stored = finishedJob
  h.link.emit({ event: "session_jobs_changed", session_id: "r1", jobs: [{ job_id: "j-1", agent_id: "a1", command: "cargo test", state: "finished", placement: "remote", machine_label: "box", deleted: false, started_at_ms: 1000 }] } as unknown as KernelEventRecord, { attachmentId: "attachment" })
  await settle()
  assert.match(String((h.room.state.get().transcripts.a1?.blobs["history:302:302"]?.entries?.[0] as { entry?: { text?: string } })?.entry?.text ?? ""), /"status":"completed"/, "finished job row outside the latest 2 turns is re-read without reload")
  await h.room.close()
})

test("row 1290 mid-turn steer keeps receiving subsequent tool steps and messages live without reload", async () => {
  const h = harness(); await settle()
  const steerEntry = { entry_index: 12, fragment_start: 0, fragment_end: 18, total_chars: 18, entry: { kind: "user_prompt", text: "Check the logs too", merge_key: "steering-prompt:s-1", timestamp_ms: 1500 } }
  const postSteerRunning = JSON.stringify({ id: "call-post", tool: "Bash", status: "running", input: { command: "tail -n 5 app.log" }, started_at_ms: 1600, finished_at_ms: null })
  const postSteerDone = JSON.stringify({ id: "call-post", tool: "Bash", status: "completed", input: { command: "tail -n 5 app.log" }, output: "all green", started_at_ms: 1600, finished_at_ms: 2100 })
  const blobRunning = { blob_id: "history:13:13", revision: "ps-1", kind: "provider_tool", title: "1 tool called", summary: "$ tail -n 5 app.log", sequence_start: 13, sequence_end: 13, entry_count: 1, total_chars: postSteerRunning.length, timestamp_ms: 1600, preview: postSteerRunning }
  const blobDone = { blob_id: "history:13:13", revision: "ps-2", kind: "provider_tool", title: "1 tool called", summary: "$ tail -n 5 app.log", sequence_start: 13, sequence_end: 13, entry_count: 1, total_chars: postSteerDone.length, timestamp_ms: 2100, preview: postSteerDone }
  const steeredOnly = { ...turn("t-steer", 10, ""), lifecycle: "open" as const, entries: [steerEntry], blobs: [] as unknown[] }
  const withRunningStep = { ...turn("t-steer", 10, ""), lifecycle: "open" as const, entries: [steerEntry], blobs: [blobRunning] }
  const withFinishedAndReply = { ...turn("t-steer", 10, "Logs are all green."), lifecycle: "open" as const, entries: [steerEntry], blobs: [blobDone] }
  let currentTurn: Record<string, unknown> = steeredOnly
  let storedCall = postSteerRunning
  h.link.answer = request => {
    if ("GetSessionState" in request) return state()
    if ("GetSessionHistoryOutline" in request) return { SessionHistoryOutline: { agents: [{ agent_id: "a1", turns: [currentTurn], next_cursor: null }] } }
    if ("GetSessionHistoryBlobContent" in request) return { SessionHistoryBlobContent: { blob_id: "history:13:13", entries: [{ entry: { kind: "provider_tool", text: storedCall } }] } }
    return {}
  }
  await h.room.refresh(); await settle()
  assert.equal(h.room.state.get().transcripts.a1?.turns.at(-1)?.blobs?.length ?? 0, 0, "pane initially holds only the steer in the open turn")

  // Post-steer tool call starts (delivered via agent_turn_changed even with no status/prompt_id change and no terminal_output).
  currentTurn = withRunningStep
  h.link.emit({ event: "agent_turn_changed", session_id: "r1", agent_id: "a1", history_revision: 21, turn: withRunningStep } as unknown as KernelEventRecord, { attachmentId: "attachment" })
  await settle()
  assert.equal(h.room.state.get().transcripts.a1?.turns.at(-1)?.blobs?.length, 1, "post-steer tool step appears live")
  assert.match(String((h.room.state.get().transcripts.a1?.blobs["history:13:13"]?.entries?.[0] as { entry?: { text?: string } })?.entry?.text ?? ""), /"status":"running"/)

  // Post-steer tool call finishes and assistant writes a reply.
  currentTurn = withFinishedAndReply
  storedCall = postSteerDone
  h.link.emit({ event: "agent_turn_changed", session_id: "r1", agent_id: "a1", history_revision: 22, turn: withFinishedAndReply } as unknown as KernelEventRecord, { attachmentId: "attachment" })
  await settle()
  assert.match(String((h.room.state.get().transcripts.a1?.blobs["history:13:13"]?.entries?.[0] as { entry?: { text?: string } })?.entry?.text ?? ""), /"status":"completed"/, "post-steer tool step completion appears live")
  assert.equal((h.room.state.get().transcripts.a1?.turns.at(-1)?.summary as { entry?: { text?: string } } | undefined)?.entry?.text, "Logs are all green.", "post-steer message appears live without reload")
  await h.room.close()
})

test("row 1428: room-session drops a reaped attachment when watchSession rejects with attachment_not_found and re-attaches cleanly", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1041 }
  let attachCount = 0
  const watchedAttachments: string[] = []
  link.answer = request => {
    if ("AttachSessionView" in request) {
      attachCount += 1
      return { SessionViewAttached: { attachment: { id: `att-${attachCount}`, session_id: "r1" }, state: state(), history: outline() } }
    }
    if ("GetSessionState" in request) return state()
    if ("GetSessionHistoryOutline" in request) return outline()
    return {}
  }
  const origWatch = link.watchSession.bind(link)
  link.watchSession = async (roomId: string, attachmentId: string) => {
    watchedAttachments.push(attachmentId)
    if (attachmentId === "att-1") {
      throw Object.assign(new KernelRefusal("attachment `att-1` was not found"), { code: "attachment_not_found", retryable: false })
    }
    await origWatch(roomId, attachmentId)
  }
  const scheduled: Array<{ run: () => void; delayMs: number }> = []
  const room = startRoomSession({
    kernelId: link.kernelId,
    roomId: "r1",
    openKernelLink: () => link,
    acknowledge: async () => ({ acknowledged: true }),
    schedule: (run, delayMs) => {
      const item = { run, delayMs }
      scheduled.push(item)
      return () => {
        const idx = scheduled.indexOf(item)
        if (idx >= 0) scheduled.splice(idx, 1)
      }
    },
  })
  await settle()
  // Flush any zero-delay recovery micro-timer.
  while (scheduled.length > 0 && scheduled[0]!.delayMs === 0) {
    scheduled.shift()!.run()
    await settle()
  }
  assert.equal(attachCount, 2, "must re-attach with a fresh attachment after attachment_not_found")
  assert.deepEqual(watchedAttachments, ["att-1", "att-2"], "must never retry watchSession on the dead attachment id")
  assert.equal(room.attachment(), "att-2")
  assert.equal(room.state.get().phase, "ready")
  await room.close()
})

test("row 1428: consecutive attachment_not_found watch failures still invalidate the dead id and back off cleanly", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1041 }
  let attachCount = 0
  const watchedAttachments: string[] = []
  link.answer = request => {
    if ("AttachSessionView" in request) {
      attachCount += 1
      return { SessionViewAttached: { attachment: { id: `att-${attachCount}`, session_id: "r1" }, state: state(), history: outline() } }
    }
    if ("GetSessionState" in request) return state()
    if ("GetSessionHistoryOutline" in request) return outline()
    return {}
  }
  const origWatch = link.watchSession.bind(link)
  link.watchSession = async (roomId: string, attachmentId: string) => {
    watchedAttachments.push(attachmentId)
    if (attachmentId === "att-1" || attachmentId === "att-2") {
      throw Object.assign(new KernelRefusal(`attachment \`${attachmentId}\` was not found`), { code: "attachment_not_found", retryable: false })
    }
    await origWatch(roomId, attachmentId)
  }
  const scheduled: Array<{ run: () => void; delayMs: number }> = []
  let clock = 1_000
  const room = startRoomSession({
    kernelId: link.kernelId,
    roomId: "r1",
    openKernelLink: () => link,
    acknowledge: async () => ({ acknowledged: true }),
    now: () => clock,
    schedule: (run, delayMs) => {
      const item = { run, delayMs }
      scheduled.push(item)
      return () => {
        const idx = scheduled.indexOf(item)
        if (idx >= 0) scheduled.splice(idx, 1)
      }
    },
  })
  await settle()
  while (scheduled.length > 0 && scheduled[0]!.delayMs === 0) {
    scheduled.shift()!.run()
    await settle()
  }
  // Second failure must NOT tight-loop; it backs off and still cleared att-2.
  assert.deepEqual(watchedAttachments, ["att-1", "att-2"], "each attempt gets a fresh attachment id")
  assert.equal(scheduled.length, 1, "consecutive stale failure backs off on a timer")
  assert.ok(scheduled[0]!.delayMs >= 2_000, "backoff delay is bounded")
  clock += scheduled[0]!.delayMs
  scheduled.shift()!.run()
  await settle()
  assert.equal(attachCount, 3, "backed-off retry creates att-3 instead of retrying dead att-2")
  assert.deepEqual(watchedAttachments, ["att-1", "att-2", "att-3"])
  assert.equal(room.attachment(), "att-3")
  assert.equal(room.state.get().phase, "ready")
  await room.close()
})

test("row 2255: a completed agent_work_updated event notifies room.state subscribers even when agent banners are unchanged", async () => {
  const h = embedded(596); await settle()
  let notifications = 0
  const stop = h.room.state.subscribe(() => { notifications += 1 })
  try {
    h.link.emit(
      { event: "agent_work_updated", session_id: "r1", work: { work_id: "w-hist-1", revision: 2, agent_id: "a1", state: "completed", completed_at_ms: 1234 } } as unknown as KernelEventRecord,
      { attachmentId: "attachment" },
    )
    await settle()
    assert.ok(notifications > 0, "room.state must notify subscribers so useRoomTaskHistory refreshes")
    const work = (h.room.knownSessionState() as { SessionState?: { session?: { agent_work?: Array<{ work_id: string; state: string }> } } } | null)?.SessionState?.session?.agent_work ?? []
    assert.ok(work.some(item => item.work_id === "w-hist-1" && item.state === "completed"))
  } finally {
    stop()
    await h.room.close()
  }
})

test("row 2335: transport_resumed followed immediately by transport_reconnect_completed refreshes the Room once", async () => {
  const h = harness(); await settle()
  const count = (kind: string) => h.link.requests.filter(request => kind in request).length
  const statesBefore = count("GetSessionState")
  const historiesBefore = count("GetSessionHistoryOutline")
  try {
    h.link.emit({ event: "transport_closed", session_id: "r1", recoverable: true } as unknown as KernelEventRecord, { attachmentId: "attachment" })
    h.link.emit({ event: "transport_resumed", session_id: "r1", resumed_from_event_id: 4, source: "client_reconnect" } as unknown as KernelEventRecord, { attachmentId: "attachment" })
    h.link.emit({ event: "transport_reconnect_completed", session_id: "r1" } as unknown as KernelEventRecord, { attachmentId: "attachment" })
    await settle()
    assert.equal(count("GetSessionState") - statesBefore, 1, "one GetSessionState per reconnect pair")
    assert.equal(count("GetSessionHistoryOutline") - historiesBefore, 1, "one GetSessionHistoryOutline per reconnect pair")
  } finally {
    await h.room.close()
  }
})

test("row 2162: opening a Room on a link that is already reconnecting or needs an update reports its offline reason right away", async () => {
  const reconnecting = new FakeLink(kernelId("k1"))
  reconnecting.statusValue = { state: "reconnecting", reason: "The connection to the relay was lost." }
  reconnecting.answer = () => new Promise(() => {})
  const room = startRoomSession({ kernelId: reconnecting.kernelId, roomId: "r1", openKernelLink: () => reconnecting, acknowledge: async () => ({ acknowledged: true }) })
  assert.equal(room.state.get().phase, "offline")
  assert.equal(room.state.get().error, "The connection to the relay was lost.")
  await room.close()

  const outdated = new FakeLink(kernelId("k2"))
  outdated.statusValue = { state: "needs-update", protocol: 900 }
  outdated.answer = () => new Promise(() => {})
  const outdatedRoom = startRoomSession({ kernelId: outdated.kernelId, roomId: "r1", openKernelLink: () => outdated, acknowledge: async () => ({ acknowledged: true }) })
  assert.equal(outdatedRoom.state.get().phase, "offline")
  assert.equal(outdatedRoom.state.get().error, "This machine needs an update, so this Room cannot be opened. Update Chariox on this machine.")
  await outdatedRoom.close()
})

test("row 2162: an open Room on a retired needs-update or access-expired link recovers once the machine reconnects or refresh runs", async () => {
  for (const terminal of [
    { state: "needs-update", protocol: 900 } as const,
    { state: "access-expired", issuer: "local" } as const,
  ]) {
    const retired = new FakeLink(kernelId("k1"))
    retired.statusValue = terminal
    retired.answer = () => { throw new Error("retired") }
    const fresh = new FakeLink(kernelId("k1"))
    fresh.statusValue = { state: "ready", protocol: 1041 }
    fresh.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "att-fresh", session_id: "r1" }, state: state(), history: outline() } } : "GetSessionState" in request ? state() : outline()
    let opens = 0
    let connected = false
    let delay: number | null = null
    const listeners = new Set<() => void>()
    const retry = {
      delay: () => delay,
      connected: () => connected,
      subscribe: (listener: () => void) => { listeners.add(listener); return () => { listeners.delete(listener) } },
    }
    const room = startRoomSession({
      kernelId: retired.kernelId,
      roomId: "r1",
      openKernelLink: () => opens++ === 0 ? retired : fresh,
      retry,
      acknowledge: async () => ({ acknowledged: true }),
    })
    await settle()
    assert.equal(room.state.get().phase, "offline")

    // Machine updates/reconnects: retry policy reports connected=true.
    connected = true
    delay = 0
    for (const listener of [...listeners]) listener()
    await settle()
    assert.ok(retired.closed, `${terminal.state}: retired link closed on recovery`)
    assert.equal(room.state.get().phase, "ready", `${terminal.state}: Room recovers automatically`)
    assert.equal(room.state.get().error, null)
    await room.close()
  }

  // Explicit refresh on a retired needs-update lease when delay() === 0 also replaces the lease.
  const retired = new FakeLink(kernelId("k3"))
  retired.statusValue = { state: "needs-update", protocol: 900 }
  retired.answer = () => { throw new Error("retired") }
  const fresh = new FakeLink(kernelId("k3"))
  fresh.statusValue = { state: "ready", protocol: 1041 }
  fresh.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "att-refreshed", session_id: "r1" }, state: state(), history: outline() } } : "GetSessionState" in request ? state() : outline()
  let opens = 0
  const room = startRoomSession({
    kernelId: retired.kernelId,
    roomId: "r1",
    openKernelLink: () => opens++ === 0 ? retired : fresh,
    retry: { delay: () => 0, connected: () => false, subscribe: () => () => {} },
    acknowledge: async () => ({ acknowledged: true }),
  })
  await settle()
  assert.equal(room.state.get().phase, "offline")
  await room.refresh()
  assert.ok(retired.closed)
  assert.equal(room.state.get().phase, "ready")
  assert.equal(room.state.get().error, null)
  await room.close()
})
