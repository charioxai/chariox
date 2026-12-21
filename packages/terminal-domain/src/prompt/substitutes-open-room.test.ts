// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { recordedKernelReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { FakeLink, kernelId, settle } from "../navigator/test-support.js"
import { shareKernelLinks } from "../platform/shared-kernel-links.js"
import { startRoomSession } from "../room/room-session.js"
import { startPromptService } from "./prompt-service.js"

// The kernel changes substitutes at once; an open Room view sees the change only on its next read.
function openRoom(t: TestContext) {
  const link = new FakeLink(kernelId("k"))
  link.statusValue = { state: "ready", protocol: 1016 }
  const agent = { kernelId: link.kernelId, sessionId: "r1", agentId: "a" }
  let substitutes: Record<string, unknown>[] = []
  const session = () => ({ id: "r1", agents: [{ id: "a", provider: "codex", model: "m", substitutes }] })
  const state = () => {
    const reply = recordedKernelReply("session-state")
    Object.assign(reply.SessionState.session, session())
    reply.SessionState.agent_activity = {}
    return reply
  }
  link.answer = request => {
    if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: "view", session_id: "r1" }, state: state(), history: { SessionHistoryOutline: { agents: [] } } } }
    if ("GetSessionState" in request) return state()
    if ("GetSessionHistoryOutline" in request) return { SessionHistoryOutline: { agents: [] } }
    if ("UpdateAgentSubstitutes" in request) {
      const action = (request.UpdateAgentSubstitutes as { action: Record<string, Record<string, unknown>> }).action
      substitutes = "Add" in action ? [...substitutes, action.Add!] : []
      return { AgentConfigUpdated: { session: session(), agent: session().agents[0] } }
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
  return { room, service, agent, setSubstitutes: (rows: Record<string, unknown>[]) => { substitutes = rows } }
}

const models = (rows: readonly { readonly model: string }[] | undefined) => (rows ?? []).map(row => row.model)

test("Row 722 an open Room's older state does not take back substitutes the kernel confirmed", async t => {
  const h = openRoom(t)
  await settle()
  assert.equal(h.room.state.get().phase, "ready", h.room.state.get().error ?? undefined)
  assert.deepEqual(models(await h.service.updateSubstitutes(h.agent, { Add: { provider: "claude-p", model: "sonnet" } })), ["sonnet"])
  assert.deepEqual(models((await h.service.configuration(h.agent, true)).substitutes), ["sonnet"], "the re-read after the change keeps the confirmed list")
  assert.deepEqual(models(h.service.configurationSnapshot(h.agent)?.substitutes), ["sonnet"])
  // A Room read after the change is the kernel's word again, also for a change another client made since.
  h.setSubstitutes([{ provider: "codex", model: "gpt-0-demo" }])
  await h.room.refresh()
  assert.deepEqual(models((await h.service.configuration(h.agent, true)).substitutes), ["gpt-0-demo"])
})
