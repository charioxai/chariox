// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { cleanup, render } from "@testing-library/react"
import type { KernelId, PendingUserPrompt } from "@chariox/terminal-domain"
import { mount } from "./shell-test-support.js"
import { PendingPrompts, placePendingPrompts } from "./pending-prompts.js"

test.afterEach(cleanup)
const agent = { kernelId: "k1" as KernelId, sessionId: "room-1", agentId: "agent-1" }

test("row 2067: while the agent's program starts, the agent reads as working everywhere and Stop is there and works", async t => {
  let release = () => {}
  const shell = await mount(t, { beforeStart: ({ kernel }) => { kernel.working = false; kernel.activePrompt = null; kernel.submitGate = new Promise<void>(resolve => { release = resolve }) } })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await shell.openRoom()
  const button = () => shell.doc.querySelector("[data-action='stop-turn'], [data-action='send-prompt']")
  const row = () => shell.doc.querySelector("[data-pending-prompt]")
  const listed = () => shell.navigator.agents.get().k1?.["room-1"]?.find(item => item.id === "agent-1")
  assert.equal(button()?.getAttribute("data-action"), "send-prompt")
  const before = listed()?.status
  assert.notEqual(before, "working")

  let sent: Promise<unknown> = Promise.resolve()
  await act(async () => { sent = shell.navigator.prompts.submit({ kind: "agent", source: "explicit", agent }, "Add up the list", []); await new Promise(resolve => setTimeout(resolve, 0)) })
  assert.ok(row(), "the message is in the conversation, not in the queue")
  assert.equal(button()?.getAttribute("data-action"), "stop-turn")
  assert.equal(listed()?.status, "working")

  await shell.click("[data-action='stop-turn']")
  assert.equal(button()?.getAttribute("aria-label"), "Stopping…")
  assert.match(row()?.textContent ?? "", /stopping…/)
  assert.doesNotMatch(row()?.textContent ?? "", /sending…/)
  const cancel = shell.kernel.requests.find(request => "CancelActivePrompt" in request)?.CancelActivePrompt as { target_agent_id: string; expected_prompt_id?: string } | undefined
  assert.equal(cancel?.target_agent_id, "agent-1")
  assert.equal(cancel?.expected_prompt_id, undefined)

  await act(async () => { release(); await sent.catch(() => {}); await new Promise(resolve => setTimeout(resolve, 0)) })
  assert.equal(listed()?.status, before, "the list says again what the machine says")
})

test("row 2067: the message says that the agent is starting, not that it is still being sent", () => {
  const prompt: PendingUserPrompt = { id: "p1", agent, text: "Add up the list", attachments: [], state: "sending", sentAtMs: Date.now() - 5_000 }
  const page = render(<PendingPrompts rows={[prompt]} starting />)
  assert.match(page.container.textContent ?? "", /agent is starting…/)
  page.rerender(<PendingPrompts rows={[prompt]} />)
  assert.match(page.container.textContent ?? "", /sending…/)
  page.rerender(<PendingPrompts rows={[prompt]} starting stopping />)
  assert.match(page.container.textContent ?? "", /list\s*stopping…$/)
  assert.deepEqual(placePendingPrompts([prompt], [], [], false, new Map()).turn, [prompt])
})

test("row 2296: a prompt waiting on a reconnecting link visibly says sending at once", () => {
  const waiting: PendingUserPrompt = { id: "p-wait", agent, text: "hello during restart", attachments: [], state: "waiting", sentAtMs: Date.now() }
  const page = render(<PendingPrompts rows={[waiting]} />)
  assert.match(page.container.textContent ?? "", /sending…/, "waiting prompt shows sending immediately without a 2s blank delay")
  const freshSending: PendingUserPrompt = { ...waiting, state: "sending", sentAtMs: Date.now() }
  page.rerender(<PendingPrompts rows={[freshSending]} />)
  assert.doesNotMatch(page.container.textContent ?? "", /sending…/, "normal connected send keeps the 2s quiet window")
})
