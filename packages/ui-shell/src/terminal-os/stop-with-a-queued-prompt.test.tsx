// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { waitFor } from "@testing-library/react"
import { mount } from "./shell-test-support.js"

type Reply = { SessionState?: Record<string, unknown>; SessionViewAttached?: { state: Reply; history: Reply }; SessionHistoryOutline?: { agents: { agent_id: string; turns: Record<string, unknown>[] }[] } }

const queuedText = "Then write the notes"
const turn = (id: string, promptId: string, sequence: number, text: string, lifecycle: string) => ({
  turn_id: id, prompt_id: promptId, started_at_ms: Date.now(), lifecycle, ...(lifecycle === "open" ? {} : { completed_at_ms: Date.now() }),
  user_prompt: { entry_index: sequence, entry: { kind: "user_prompt", text, agent_id: "agent-1" } }, blobs: [],
})

test("after a Stop the queued prompt's turn is not also in the queue and does not say Stopping…", async t => {
  let turns = [turn("turn-a", "prompt-1", 9, "Read the report", "open")]
  // The Room's list still holds the queue entry when the transcript already has the prompt's turn.
  const queue = { queued_prompts: [{ id: "queued-1", prompt: queuedText }, { id: "queued-2", prompt: "And send them" }] }
  const shell = await mount(t, {
    beforeStart: ({ kernel }) => {
      kernel.working = true
      const send = kernel.send.bind(kernel)
      const amend = (reply: Reply) => {
        const session = reply?.SessionState?.session as Record<string, unknown> | undefined
        const states = session?.prompt_states as Record<string, object> | undefined
        if (states) states["agent-1"] = { ...states["agent-1"], ...queue }
        for (const agent of reply?.SessionHistoryOutline?.agents ?? []) if (agent.agent_id === "agent-1") agent.turns = turns
      }
      kernel.send = (async (request: never) => {
        const reply = await send(request) as Reply
        amend(reply)
        if (reply?.SessionViewAttached) { amend(reply.SessionViewAttached.state); amend(reply.SessionViewAttached.history) }
        return reply
      }) as typeof kernel.send
    },
  })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await shell.openRoom()
  const pane = shell.doc.querySelector("[data-room-pane='agent-1']")!
  const times = (text: string) => (pane.textContent ?? "").split(text).length - 1
  // A row that leaves the strip fades out first.
  const strip = () => [...pane.querySelectorAll("[data-banner-id^='queue:']:not(.ap-leave)")].map(row => row.getAttribute("data-banner-id"))
  assert.equal(times("Read the report"), 1, "the first prompt's turn is in the transcript")
  assert.deepEqual(strip(), ["queue:queued-1", "queue:queued-2"])

  let answered = () => {}
  shell.kernel.stopGate = new Promise(resolve => { answered = resolve })
  const agent = { kernelId: "k1" as never, sessionId: "room-1", agentId: "agent-1" }
  await act(async () => { shell.navigator.stops.stop(agent, { turn: true, ends: [] }) })
  assert.equal(times("Stopping…"), 1, "the running turn says it is stopping")

  shell.kernel.activePrompt = "queued-1"
  turns = [turn("turn-a", "prompt-1", 9, "Read the report", "cancelled"), turn("turn-b", "queued-1", 12, queuedText, "open")]
  await act(async () => {
    for (const attachmentId of shell.kernel.subscriptions.keys()) shell.kernel.emit({ event: "terminal_output", session_id: "room-1", records: [{ agent_id: "agent-1" }] } as never, { attachmentId })
    await new Promise(resolve => setTimeout(resolve, 50))
  })
  assert.ok(pane.querySelector(".agent-terminal")!.textContent!.includes(queuedText), "the queued prompt's turn is in the transcript")
  assert.deepEqual(strip(), ["queue:queued-2"], "a prompt that runs is no longer in the queue")
  await waitFor(() => assert.equal(times(queuedText), 1, "the prompt shows once"))
  assert.equal(times("Stopping…"), 0, "the new turn is not the one being stopped")
  await act(async () => { answered() })
})
