// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { FakeKernel, id, mount } from "./shell-test-support.js"

type Shell = Awaited<ReturnType<typeof mount>>
const input = (shell: Shell) => shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!

test("WT-07 the Prompt bar has a field with plus, mute, microphone and Send icons", async t => {
  const shell = await mount(t)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  assert.ok(shell.doc.querySelector("[data-prompt-bar]"))
  assert.equal(input(shell).placeholder, "Ask to start a new Room…")
  assert.deepEqual([...shell.doc.querySelectorAll("[data-prompt-bar] .prompt-plus, [data-prompt-bar] .prompt-toolbar button")].map(button => button.getAttribute("aria-label")), ["Add to the prompt", "Unmute", "Talk", "Use microphone", "Send prompt"])
  assert.ok(shell.doc.querySelector(".prompt-toolbar [data-action='attach-files']") === null, "files are added through plus")
  assert.ok(shell.doc.querySelector("[data-prompt-target], [data-action='capture-prompt'], [data-action='prompt-queue'], [data-action='prompt-commands'], [data-action='new-room']") === null)
})

test("the prompt of a Room whose agents are all hidden says so, not that it has none", async t => {
  const shell = await mount(t)
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1041 }))
  await shell.openRoom()
  assert.doesNotMatch(input(shell).placeholder, /hidden/)
  await act(async () => { await shell.navigator.prompts.hideAgent({ kernelId: shell.kernel.kernelId, sessionId: "room-1", agentId: "agent-1" }, true) })
  assert.equal(input(shell).placeholder, "Agent hidden. Unhide it to write to it.")
})

test("moving between two Rooms that take no message, the prompt says why for the one in front", async t => {
  const kernel = new FakeKernel(id("k1"))
  kernel.hiddenIds.add("agent-1")
  kernel.emptyRoom = { id: "room-empty", alias: "Empty", pinned: true }
  const shell = await mount(t, { kernels: [kernel] })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  // From the empty Desk: the prompt now keeps to the Room the person opened until they move.
  await shell.openRoom()
  const front = async (frame: string) => {
    await act(async () => shell.doc.querySelector(`[data-window-id='${frame}']`)!.dispatchEvent(new window.MouseEvent("pointerdown", { bubbles: true, button: 0 })))
    assert.ok(shell.doc.querySelector(`[data-window-id='${frame}'][data-focused='true']`), `${frame} is in front`)
    return input(shell).placeholder
  }
  const hidden = "Agent hidden. Unhide it to write to it."
  assert.equal(input(shell).placeholder, hidden)
  await shell.openRoom("room-empty")
  assert.equal(await front("window-2"), "This Room has no agent yet. Add one to start.")
  assert.equal(await front("window-1"), hidden)
})
