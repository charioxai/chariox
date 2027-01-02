// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1671: deleting an agent shows one shell-level Undo toast (never inside .room-panel or duplicated in .agents-panel)
// and switches the Prompt bar away from the deleted agent immediately.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { prototypeStyles } from "./prototype-styles.js"
import { ShellToasts } from "./shell-toasts.js"
import { codexConfigured, id, memoryStorage, mount } from "./shell-test-support.js"

const connected = { state: "ready", protocol: 1041 } as const

test("Row 1671: a message of the shell lies over the windows and no toast, shell or .room-panel, claims grid-area: notice", () => {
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
  const shellToast = document.getElementById("shell-toast")!
  const nestedToast = document.getElementById("nested-toast")!
  assert.equal(rules.some(rule => shellToast.matches(rule.selectorText)), false, "a message of the shell takes no row that would push the windows down")
  const lies = (node: Element) => [...document.styleSheets[0]!.cssRules].some(rule => "selectorText" in rule && (rule as CSSStyleRule).style.position === "absolute" && node.matches((rule as CSSStyleRule).selectorText))
  assert.deepEqual([lies(shellToast), lies(nestedToast)], [true, false], "only a direct .shell > .toast lies over the windows")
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

  // Strictly one Undo toast in the entire document, mounted in a floating .ds-toast-region overlay
  // (never inside .room-panel, .agents-panel, or .shell > .toast grid-area: notice that shifts the window).
  const allUndoToasts = shell.doc.querySelectorAll("[data-undo-delete]")
  assert.equal(allUndoToasts.length, 1, "only one deleted/Undo toast may appear at a time")
  const undoToast = allUndoToasts[0]!
  assert.ok(undoToast.classList.contains("ds-toast"), "agent delete Undo renders as a floating ds-toast")
  assert.ok(undoToast.parentElement?.classList.contains("ds-toast-region"), "agent delete Undo mounts inside .ds-toast-region")
  assert.match(undoToast.textContent ?? "", /agent-2 deleted/, "Undo toast names the deleted agent")
  assert.equal(shellRoot().dataset.hasToast, undefined, "floating Undo ds-toast must not set data-has-toast or shift the shell grid")
  assert.ok(shell.doc.querySelector(".room-panel .toast, .room-panel [data-undo-delete]") === null, ".room-panel must not contain an Undo toast")
  assert.ok(shell.doc.querySelector(".agents-panel .toast, .agents-panel [data-undo-delete]") === null, ".agents-panel must not render a duplicate Undo toast")

  // Both the Room panel and the left Agents panel hide the deleted agent immediately during Undo.
  assert.ok(shell.doc.querySelector("[data-room-agent='agent-2']") === null, "Room panel hides agent-2 immediately during Undo")
  assert.ok(shell.doc.querySelector(".agents-panel [data-agent*='agent-2']") === null, "Agents panel hides agent-2 immediately during Undo")

  // Prompt bar immediately switches away from the deleted agent during the Undo window.
  assert.notEqual(promptInput().placeholder, "Message agent-2…", "Prompt bar must not stay addressed to the deleted agent")
  assert.equal(promptInput().placeholder, "Message reviewer…", "Prompt bar switches immediately to the remaining Room agent")

  // Clicking Undo brings the agent back in both panels and clears the floating toast.
  await shell.click("[data-action='undo-delete']")
  assert.equal(shell.doc.querySelectorAll("[data-undo-delete]").length, 0, "Undo dismisses the toast")
  assert.equal(shellRoot().dataset.hasToast, undefined, "clearing the Undo toast leaves data-has-toast unset")
  assert.ok(shell.doc.querySelector("[data-room-agent='agent-2']"), "Undo restores agent-2 in the Room panel")
  assert.equal(promptInput().placeholder, "Message agent-2…", "Undo restores the deleted agent's focus")
})

test("Undo keeps a different agent the person chose after deleting the focused one", async t => {
  const shell = await mount(t, {
    beforeStart: ({ kernel }) => { kernel.moreAgents = ["agent-2", "agent-3"] },
  })
  await act(async () => { shell.kernel.setStatus(connected) })
  await shell.openRoom()
  await shell.click("[data-room-agent='agent-2']")
  await act(async () => {
    shell.navigator.prompts.deleteAgentWithUndo({ kernelId: id("k1"), sessionId: "room-1", agentId: "agent-2" })
  })
  await shell.click("[data-room-agent='agent-3']")
  await shell.click("[data-action='undo-delete']")
  assert.ok(shell.doc.querySelector("[data-room-agent='agent-2']"))
  assert.equal(shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.placeholder, "Message agent-3…")
})

test("Row 1671: deleting the last two agents keeps one Undo toast and sends the next prompt to the first assistant", async t => {
  const shell = await mount(t, {
    storage: memoryStorage({ freshPanel: true }),
    beforeStart: parts => {
      codexConfigured(parts)
      parts.kernel.moreAgents = ["agent-2"]
    },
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
  assert.equal(promptInput().placeholder, "Ask an assistant…")
  assert.equal(shell.kernel.assistants.length, 0)
  shell.kernel.startedPromptId = "after-delete"
  await act(async () => {
    promptInput().value = "Hello"
    promptInput().dispatchEvent(new window.Event("input", { bubbles: true }))
  })
  await shell.click("[data-action=send-prompt]")
  const defaults = shell.kernel.assistants.filter(row => row.is_default)
  assert.equal(defaults.length, 1)
  const sends = shell.kernel.requests.flatMap(request => "SubmitPrompt" in request ? [request.SubmitPrompt as { session_id: string; target_agent_id: string }] : [])
  assert.deepEqual(sends.map(req => ({ session_id: req.session_id, agent_id: req.target_agent_id })), [defaults[0]!.thread])
})

test("Row 1671: floating agent Undo ds-toast coexists with a download notice without overlapping grid-area: notice", async t => {
  const shell = await mount(t, {
    storage: memoryStorage({ freshPanel: true }),
    beforeStart: ({ kernel }) => { kernel.moreAgents = ["agent-2"] },
  })
  await act(async () => { shell.kernel.setStatus(connected) })
  await shell.openRoom()

  const host = shell.doc.createElement("div")
  const shellEl = shell.doc.createElement("div")
  shellEl.className = "shell"
  host.appendChild(shellEl)
  shell.doc.body.appendChild(host)
  const root = createRoot(shellEl)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  let revealed = false
  const download = { key: "dl-1", name: "report.pdf", reveal: () => { revealed = true }, open: () => {} }
  await act(async () => {
    root.render(
      <ShellToasts
        host={host}
        navigator={shell.navigator}
        download={download}
        onDismissDownload={() => {}}
        shellNotice={undefined}
        onDismissShellNotice={() => {}}
        announcement={null}
        onDismissAnnouncement={() => {}}
      />,
    )
  })

  // Before agent delete: download toast occupies the shell notice slot.
  assert.equal(shellEl.querySelectorAll(":scope > .toast").length, 1, "exactly one shell toast before delete")
  assert.ok(shellEl.querySelector(":scope > .toast.toast-download"), "download toast is visible")
  assert.equal(shellEl.dataset.hasToast, "true")

  // Deleting an agent floats a ds-toast without duplicating or displacing the shell notice.
  await act(async () => {
    shell.navigator.prompts.deleteAgentWithUndo({ kernelId: id("k1"), sessionId: "room-1", agentId: "agent-2" })
  })
  assert.equal(shellEl.querySelectorAll(":scope > .toast").length, 1, "shell notice grid cell still holds only the download toast")
  assert.ok(shellEl.querySelector(".ds-toast-region > .ds-toast[data-undo-delete='agent-2']"), "agent Undo renders in floating .ds-toast-region")

  // Undoing the agent delete dismisses the floating ds-toast and keeps the download notice intact.
  await act(async () => {
    shell.navigator.prompts.undoDelete({ kernelId: id("k1"), sessionId: "room-1", agentId: "agent-2" })
  })
  assert.ok(shellEl.querySelector(".ds-toast-region [data-undo-delete]") === null, "floating agent Undo toast clears after Undo")
  const restored = shellEl.querySelector<HTMLElement>(":scope > .toast.toast-download")
  assert.ok(restored, "download toast remains intact after Undo")
  restored.querySelector<HTMLButtonElement>("[aria-label='Show in folder']")!.click()
  assert.equal(revealed, true, "download notice controls keep working")
})
