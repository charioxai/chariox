// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { FakeLink, kernelId, settle } from "../navigator/test-support.js"
import { shareKernelLinks } from "../platform/shared-kernel-links.js"
import { startRoomSession } from "../room/room-session.js"
import { startPromptService } from "./prompt-service.js"

function openRoom(t: TestContext) {
  const link = new FakeLink(kernelId("k"))
  link.statusValue = { state: "ready", protocol: 1016 }
  const agent = { kernelId: link.kernelId, sessionId: "r1", agentId: "a" }
  const state = () => recordedSessionStateReply({ session: { id: "r1", agents: [{ id: "a", provider: "codex", model: "m", hidden: false }] }, agent_activity: {} })
  const history = () => ({ SessionHistoryOutline: { agents: [] } })
  const hides: (() => void)[] = []
  let readGate: Promise<void> | null = null
  link.answer = request => {
    if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: "view", session_id: "r1" }, state: state(), history: history() } }
    if ("GetSessionState" in request) {
      const gate = readGate, snapshot = state(); readGate = null
      return gate ? gate.then(() => snapshot) : snapshot
    }
    if ("GetSessionHistoryOutline" in request) return history()
    if ("HideAgent" in request) {
      const hidden = (request.HideAgent as { hidden: boolean }).hidden
      return new Promise(resolve => { hides.push(() => resolve({ AgentHidden: { session: { id: "r1" }, agent: { id: "a", hidden } } })) })
    }
    return {}
  }
  const open = shareKernelLinks(() => link)
  const room = startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: open, acknowledge: async () => ({ acknowledged: true }) })
  const service = startPromptService(open, {
    held: () => ({ state: room.knownSessionState(), attachmentId: room.attachment(), stateReadOrder: room.knownSessionStateReadOrder() }),
    onChange: listener => room.state.subscribe(() => listener(link.kernelId, "r1")),
  })
  t.after(async () => { await service.close(); await room.close() })
  return { link, room, service, agent, answerHide: () => { const answer = hides.shift(); assert.ok(answer, "a Hide request is waiting"); answer() }, holdRead: () => {
    let release = () => {}
    readGate = new Promise<void>(resolve => { release = resolve })
    return release
  } }
}

// The Room's real refresh owns the read; borrowing its state must not issue another one.
test("an open Room refresh reconciles an acknowledged hide when the intermediate hidden snapshot was missed", async t => {
  const h = openRoom(t)
  await settle()
  assert.equal(h.room.state.get().phase, "ready", h.room.state.get().error ?? undefined)
  const hiding = h.service.hideAgent(h.agent, true)
  assert.equal(h.service.hiddenNow(h.agent, false), true)
  await settle(); h.answerHide(); await hiding
  await h.room.refresh()
  const reads = h.link.requests.filter(request => "GetSessionState" in request).length
  await h.service.configuration(h.agent, true)
  assert.equal(h.link.requests.filter(request => "GetSessionState" in request).length, reads, "borrowing the refreshed Room adds no request")
  assert.equal(h.service.hiddenNow(h.agent, false), false, "the refreshed Room's authoritative unhide wins")
})

test("an open Room read started before Hide acknowledgement stays stale when it finishes after it", async t => {
  const h = openRoom(t)
  await settle()
  const hiding = h.service.hideAgent(h.agent, true)
  const release = h.holdRead()
  const reading = h.room.refresh()
  await settle(); h.answerHide(); await hiding
  release(); await reading
  assert.equal(h.service.hiddenNow(h.agent, false), true, "the stale snapshot cannot settle the prediction")
  await h.room.refresh()
  assert.equal(h.service.hiddenNow(h.agent, false), false, "a later read can settle it")
})

test("an older Hide answer and Room refresh preserve a newer unacknowledged choice", async t => {
  const h = openRoom(t)
  await settle()
  const hiding = h.service.hideAgent(h.agent, true)
  const unhiding = h.service.hideAgent(h.agent, false)
  await settle(); h.answerHide(); await hiding
  await h.room.refresh()
  const pending = h.service.pendingSettings.get().get(JSON.stringify(["k", "r1", "a"]))?.get("hidden")
  assert.equal(pending?.value, "false")
  assert.equal(pending?.answeredAt, null, "the new choice still awaits its own answer")
  h.answerHide(); await unhiding
  assert.equal(h.service.pendingSettings.get().size, 0)
})

test("the confirmed-Hide notification starts a Room refresh after acknowledgement is recorded", async t => {
  const h = openRoom(t)
  await settle()
  let refreshing: Promise<void> | null = null
  const stop = h.service.configurationChanges.subscribe(() => { refreshing = h.room.refresh() })
  t.after(stop)
  const hiding = h.service.hideAgent(h.agent, true)
  await settle(); h.answerHide(); await hiding
  assert.ok(refreshing, "the confirmed Hide asks the Room to refresh")
  await refreshing
  assert.equal(h.service.hiddenNow(h.agent, false), false, "the notification's read can settle the acknowledged prediction")
})
