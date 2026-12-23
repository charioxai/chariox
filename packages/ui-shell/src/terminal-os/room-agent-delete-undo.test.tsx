// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1671: deleting an agent shows one shell-level Undo toast (never inside .room-panel or duplicated in .agents-panel)
// and switches the Prompt bar away from the deleted agent immediately.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"
import { prototypeStyles } from "./prototype-styles.js"
import { id, memoryStorage, mount } from "./shell-test-support.js"

const connected = { state: "ready", protocol: 1041 } as const

test("Row 1671: grid-area: notice applies only to direct .shell > .toast notices, never nested inside .room-panel", () => {
  const { document } = new JSDOM(`<!doctype html><html><head><style>${prototypeStyles}</style></head><body>
    <div class="terminal-os">
      <div class="shell">
        <div id="shell-toast" class="toast" role="status">Room deleted</div>
        <div class="room-panel">
          <div id="nested-toast" class="toast" role="status">Agent deleted</div>
        </div>
      </div>
    </div>
  </body></html>`).window

  const rules = [...document.styleSheets[0]!.cssRules].filter(
    (rule): rule is CSSStyleRule =>
      "selectorText" in rule &&
      "style" in rule &&
      (rule as CSSStyleRule).style.getPropertyValue("grid-area").trim() === "notice",
  )
  assert.ok(rules.length >= 1, "expected a grid-area: notice rule for shell toasts")
  const shellToast = document.getElementById("shell-toast")!
  const nestedToast = document.getElementById("nested-toast")!
  assert.equal(rules.some(rule => shellToast.matches(rule.selectorText)), true, "direct .shell > .toast must claim grid-area: notice")
  assert.equal(rules.some(rule => nestedToast.matches(rule.selectorText)), false, "a .toast inside .room-panel must never claim grid-area: notice")
})

test("Row 1671: deleting a focused agent renders one shell Undo toast, leaves .room-panel untouched, and switches the Prompt bar immediately", async t => {
  const shell = await mount(t, {
    storage: memoryStorage({ freshPanel: true }),
    beforeStart: ({ kernel }) => { kernel.moreAgents = ["agent-2"] },
  })
  await act(async () => { shell.kernel.setStatus(connected) })
  await shell.openRoom()

  const promptInput = () => shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const shellRoot = () => shell.doc.querySelector<HTMLElement>(".terminal-os .shell")!

  await shell.click("[data-room-agent='agent-2']")
  assert.equal(promptInput().placeholder, "Message agent-2…", "selecting agent-2 targets it in the Prompt bar")

  await act(async () => {
    shell.navigator.prompts.deleteAgentWithUndo({ kernelId: id("k1"), sessionId: "room-1", agentId: "agent-2" })
  })

  // Strictly one Undo toast in the entire document, mounted directly on .shell, never inside .room-panel or .agents-panel.
  const allUndoToasts = shell.doc.querySelectorAll("[data-undo-delete]")
  assert.equal(allUndoToasts.length, 1, "only one deleted/Undo toast may appear at a time")
  assert.equal(allUndoToasts[0]!.parentElement, shellRoot(), "agent delete Undo toast must mount directly under .shell")
  assert.match(allUndoToasts[0]!.textContent ?? "", /agent-2 deleted/, "Undo toast names the deleted agent")
  assert.equal(shellRoot().dataset.hasToast, "true", "shell marks data-has-toast while Undo toast is visible")
  assert.equal(shell.doc.querySelector(".room-panel .toast, .room-panel [data-undo-delete]"), null, ".room-panel must not contain an Undo toast")
  assert.equal(shell.doc.querySelector(".agents-panel .toast, .agents-panel [data-undo-delete]"), null, ".agents-panel must not render a duplicate Undo toast")

  // Prompt bar immediately switches away from the deleted agent during the Undo window.
  assert.notEqual(promptInput().placeholder, "Message agent-2…", "Prompt bar must not stay addressed to the deleted agent")
  assert.equal(promptInput().placeholder, "Message reviewer…", "Prompt bar switches immediately to the remaining Room agent")

  // Clicking Undo brings the agent back and clears the shell toast.
  await shell.click("[data-action='undo-delete']")
  assert.equal(shell.doc.querySelectorAll("[data-undo-delete]").length, 0, "Undo dismisses the toast")
  assert.equal(shellRoot().dataset.hasToast, undefined, "clearing the Undo toast clears data-has-toast")
  assert.ok(shell.doc.querySelector("[data-room-agent='agent-2']"), "Undo restores agent-2 in the Room panel")
})

test("Row 1671: deleting a second agent keeps one Undo toast and clearing the last agent updates the Prompt bar", async t => {
  const shell = await mount(t, {
    storage: memoryStorage({ freshPanel: true }),
    beforeStart: ({ kernel }) => { kernel.moreAgents = ["agent-2"] },
  })
  await act(async () => { shell.kernel.setStatus(connected) })
  await shell.openRoom()

  const promptInput = () => shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!

  await act(async () => {
    shell.navigator.prompts.deleteAgentWithUndo({ kernelId: id("k1"), sessionId: "room-1", agentId: "agent-2" })
    shell.navigator.prompts.deleteAgentWithUndo({ kernelId: id("k1"), sessionId: "room-1", agentId: "agent-1" })
  })

  const allUndoToasts = shell.doc.querySelectorAll("[data-undo-delete]")
  assert.equal(allUndoToasts.length, 1, "only one agent-delete Undo toast is shown even after back-to-back deletes")
  assert.equal(allUndoToasts[0]!.getAttribute("data-undo-delete"), "agent-1", "the newest pending delete owns the Undo slot")
  assert.equal(promptInput().placeholder, "This Room has no agent yet. Add one to start.", "deleting the last agent clears the agent placeholder immediately")
})
