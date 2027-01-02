// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { mount } from "../shell-test-support.js"
import { phoneShellStyles } from "../phone-shell-styles.js"

const connected = { state: "ready", protocol: 1051 } as const
const settle = (ms = 25) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) })

test("row 2445: phone Agents panel puts Options (Set as default, Rename, Delete) on Assistant rows and executes all three without barriers", async t => {
  const sentActions: Record<string, unknown>[] = []
  const shell = await mount(t, {
    compact: true,
    beforeStart: ({ kernel }) => {
      kernel.assistants = [
        {
          assistant_id: "asst-ada",
          name: "Ada",
          provider: "claude",
          is_default: true,
          thread: { session_id: "s-ada", agent_id: "ag-ada" },
          created_at_ms: 1,
          activity: "idle",
        },
        {
          assistant_id: "asst-bob",
          name: "Bob",
          provider: "claude",
          is_default: false,
          thread: { session_id: "s-bob", agent_id: "ag-bob" },
          created_at_ms: 2,
          activity: "idle",
        },
      ]
      const original = kernel.send.bind(kernel)
      kernel.send = async <T,>(request: Parameters<typeof original>[0]): Promise<T> => {
        if ("Assistants" in request) {
          const req = request.Assistants as { action?: string; assistant_id?: string; name?: string }
          sentActions.push(req)
          if (req.action === "set_default") {
            kernel.assistants = kernel.assistants.map(a => ({ ...a, is_default: a.assistant_id === req.assistant_id }))
            const updated = kernel.assistants.find(a => a.assistant_id === req.assistant_id)!
            return { Assistants: { result: { kind: "updated", assistant: updated } } } as T
          }
          if (req.action === "clear_default") {
            kernel.assistants = kernel.assistants.map(a => a.assistant_id === req.assistant_id ? { ...a, is_default: false, default_since_ms: null } : a)
            const updated = kernel.assistants.find(a => a.assistant_id === req.assistant_id)!
            return { Assistants: { result: { kind: "updated", assistant: updated } } } as T
          }
          if (req.action === "rename") {
            kernel.assistants = kernel.assistants.map(a => a.assistant_id === req.assistant_id ? { ...a, name: req.name! } : a)
            const updated = kernel.assistants.find(a => a.assistant_id === req.assistant_id)!
            return { Assistants: { result: { kind: "updated", assistant: updated } } } as T
          }
          if (req.action === "delete") {
            kernel.assistants = kernel.assistants.filter(a => a.assistant_id !== req.assistant_id)
            return { Assistants: { result: { kind: "deleted", assistant_id: req.assistant_id } } } as T
          }
        }
        return original<T>(request)
      }
    },
  })

  await act(async () => { shell.kernel.setStatus(connected) })
  await settle(40)

  // Phone CSS hides permanent three-dots buttons and keeps full-width touch-height rows (press-and-hold opens the menu).
  assert.match(
    phoneShellStyles,
    /\.agents-panel\[data-phone-start-panel\]\s+\.room-agent-menu-trigger\s*\{\s*display:\s*none;\s*\}/,
    "phone assistant rows hide the hover-only options trigger",
  )
  assert.match(
    phoneShellStyles,
    /\.agents-panel\[data-phone-start-panel\]\s+\.room-agent-row\s*\{\s*min-height:\s*var\(--touch-target\);\s*\}/,
    "phone assistant rows keep touch-target row height",
  )

  // Open the phone Agents panel.
  await shell.click("[data-dock-start]")
  for (let i = 0; i < 40 && !shell.doc.querySelector("[data-assistant='k1/asst-ada']"); i++) await settle(15)

  const adaRow = shell.doc.querySelector<HTMLButtonElement>("[data-assistant='k1/asst-ada']")!
  const bobRow = shell.doc.querySelector<HTMLButtonElement>("[data-assistant='k1/asst-bob']")!
  assert.ok(adaRow, "default Assistant row renders on phone")
  assert.ok(bobRow, "non-default Assistant row renders on phone")

  // 1) Press-and-hold on default Assistant (Ada) opens Clear default, Rename, and Delete (hiding redundant Set as default).
  await act(async () => {
    const down = new shell.doc.defaultView!.Event("pointerdown", { bubbles: true, cancelable: true })
    Object.assign(down, { pointerType: "touch", pointerId: 11, clientX: 80, clientY: 160 })
    adaRow.dispatchEvent(down)
  })
  await settle(480)
  await act(async () => {
    const up = new shell.doc.defaultView!.Event("pointerup", { bubbles: true, cancelable: true })
    Object.assign(up, { pointerType: "touch", pointerId: 11, clientX: 80, clientY: 160 })
    adaRow.dispatchEvent(up)
    adaRow.click()
  })
  await settle()
  assert.deepEqual(
    shell.text("[data-assistant-row-menu] [role='menuitem']"),
    ["Clear default", "Rename", "Delete"],
    "default Assistant menu offers Clear default, Rename, and Delete",
  )
  await shell.click("[data-assistant-action='clear-default']")
  await settle(40)
  assert.deepEqual(sentActions.at(-1), { action: "clear_default", assistant_id: "asst-ada" })
  assert.equal(shell.doc.querySelectorAll(".assistant-default-tag").length, 0, "clearing default leaves no assistant marked Default")

  // 2) Non-default Assistant (Bob) offers Set as default, Rename, and Delete -> Set as default updates immediately.
  await shell.click("[data-action='assistant-row-menu'][aria-label='Options for Bob']")
  await settle()
  assert.deepEqual(
    shell.text("[data-assistant-row-menu] [role='menuitem']"),
    ["Set as default", "Rename", "Delete"],
    "non-default Assistant menu offers Set as default, Rename, and Delete",
  )
  await shell.click("[data-assistant-action='set-default']")
  await settle(40)
  assert.equal(shell.doc.querySelector("[data-assistant-row-menu]"), null, "menu closes after Set as default")
  assert.deepEqual(sentActions.at(-1), { action: "set_default", assistant_id: "asst-bob" })
  assert.equal(
    shell.doc.querySelector("[data-assistant='k1/asst-bob'] .assistant-default-tag")?.textContent,
    "Default",
    "Bob is now marked Default in the list",
  )
  assert.equal(
    shell.doc.querySelector("[data-assistant='k1/asst-ada'] .assistant-default-tag"),
    null,
    "Ada is no longer marked Default",
  )

  // 3) Rename: Esc cancels only the inline rename input (UI Rule 5), then submitting renames Bob -> Ops Lead.
  await shell.click("[data-action='assistant-row-menu'][aria-label='Options for Bob']")
  await settle()
  await shell.click("[data-assistant-action='rename']")
  await settle()
  const input1 = shell.doc.querySelector<HTMLInputElement>("[data-assistant-rename-input]")
  assert.ok(input1, "inline rename field opens inside the menu")
  assert.equal(input1.value, "Bob")
  await act(async () => {
    input1.focus()
    input1.dispatchEvent(new shell.doc.defaultView!.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
  })
  await settle()
  assert.ok(shell.doc.querySelector("[data-assistant-row-menu]"), "Escape cancels rename while keeping the options menu open")
  assert.equal(shell.doc.querySelector("[data-assistant-rename-input]"), null, "rename field closed after Escape")

  await shell.click("[data-assistant-action='rename']")
  await settle()
  const input2 = shell.doc.querySelector<HTMLInputElement>("[data-assistant-rename-input]")!
  const form = input2.closest("form")!
  await act(async () => {
    input2.value = "Ops Lead"
    form.dispatchEvent(new shell.doc.defaultView!.Event("submit", { bubbles: true, cancelable: true }))
  })
  await settle(40)
  assert.equal(shell.doc.querySelector("[data-assistant-row-menu]"), null, "menu closes after Rename submit")
  assert.deepEqual(sentActions.at(-1), { action: "rename", assistant_id: "asst-bob", name: "Ops Lead" })
  assert.equal(
    shell.doc.querySelector("[data-assistant='k1/asst-bob'] strong")?.textContent,
    "Ops Lead",
    "renamed Assistant name appears in the list",
  )

  // 4) Delete removes Ada directly without a confirmation barrier.
  await shell.click("[data-action='assistant-row-menu'][aria-label='Options for Ada']")
  await settle()
  await shell.click("[data-assistant-action='delete']")
  await settle(40)
  assert.equal(shell.doc.querySelector("[data-assistant-row-menu]"), null, "menu closes after Delete")
  assert.deepEqual(sentActions.at(-1), { action: "delete", assistant_id: "asst-ada" })
  assert.equal(shell.doc.querySelector("[data-assistant='k1/asst-ada']"), null, "deleted Assistant disappears from list")
  assert.ok(shell.doc.querySelector("[data-assistant='k1/asst-bob']"), "remaining Assistant stays in list")
})
