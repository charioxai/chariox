// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { mount } from "./shell-test-support.js"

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

test("row 1808: typing outside the prompt preserves the first letter and Ctrl/Cmd+A selects only the prompt", async t => {
  const shell = await mount(t)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  const area = input(shell)
  const ViewKey = shell.doc.defaultView!.KeyboardEvent

  // Focus on body: pressing the first letter focuses the prompt and inserts it instead of dropping it.
  area.blur()
  const firstKey = new ViewKey("keydown", { key: "H", bubbles: true, cancelable: true })
  await act(async () => { shell.doc.body.dispatchEvent(firstKey) })
  assert.equal(firstKey.defaultPrevented, true, "routed first character prevents stray button/page default")
  assert.equal(shell.doc.activeElement, area)
  assert.equal(area.value, "H", "first letter typed while unfocused must not be dropped")

  // Focus on a button with text already in the prompt: Ctrl+A selects only the prompt text, never the whole page.
  const plusBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='prompt-plus']")!
  plusBtn.focus()
  assert.equal(shell.doc.activeElement, plusBtn)
  const selectAll = new ViewKey("keydown", { key: "a", ctrlKey: true, bubbles: true, cancelable: true })
  await act(async () => { plusBtn.dispatchEvent(selectAll) })
  assert.equal(selectAll.defaultPrevented, true, "Ctrl+A outside text entry must not select whole screen")
  assert.equal(shell.doc.activeElement, area)
  assert.equal(area.selectionStart, 0)
  assert.equal(area.selectionEnd, 1)

  // Cmd+A also routes to the prompt and leaves other text inputs untouched.
  plusBtn.focus()
  const cmdA = new ViewKey("keydown", { key: "a", metaKey: true, bubbles: true, cancelable: true })
  await act(async () => { plusBtn.dispatchEvent(cmdA) })
  assert.equal(cmdA.defaultPrevented, true)
  assert.equal(shell.doc.activeElement, area)

  const otherInput = shell.doc.createElement("input")
  otherInput.type = "text"
  shell.doc.body.append(otherInput)
  otherInput.focus()
  const otherKey = new ViewKey("keydown", { key: "x", bubbles: true, cancelable: true })
  await act(async () => { otherInput.dispatchEvent(otherKey) })
  assert.equal(otherKey.defaultPrevented, false)
  assert.equal(area.value, "H")
  otherInput.remove()
})

test("row 1808: folded compact prompt unfolds synchronously before focusing or selecting", async t => {
  const shell = await mount(t, { compact: true })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const area = input(shell)
  const ViewKey = shell.doc.defaultView!.KeyboardEvent

  // Fold the phone prompt via + menu -> Hide prompt
  await act(async () => { shell.doc.querySelector<HTMLButtonElement>("[data-action='prompt-plus']")!.click() })
  await act(async () => { shell.doc.querySelector<HTMLButtonElement>("[data-action='hide-prompt']")!.click() })
  assert.equal(bar.getAttribute("data-phone-folded"), "true")

  // Spy on focus() to verify data-phone-folded is ALREADY false when focus() executes (otherwise display:none drops focus).
  let foldedAtFocus: string | null = null
  const origFocus = area.focus.bind(area)
  area.focus = ((opts?: FocusOptions) => {
    foldedAtFocus = bar.getAttribute("data-phone-folded")
    origFocus(opts)
  }) as typeof area.focus

  const key = new ViewKey("keydown", { key: "A", bubbles: true, cancelable: true })
  await act(async () => { shell.doc.body.dispatchEvent(key) })
  assert.equal(foldedAtFocus, "false", "prompt bar must unfold synchronously before textarea.focus() runs on first letter")
  assert.equal(area.value, "A")
  assert.equal(shell.doc.activeElement, area)

  // Fold again and press Ctrl+A: must unfold synchronously before focus() and select() run.
  await act(async () => { shell.doc.querySelector<HTMLButtonElement>("[data-action='prompt-plus']")!.click() })
  await act(async () => { shell.doc.querySelector<HTMLButtonElement>("[data-action='hide-prompt']")!.click() })
  assert.equal(bar.getAttribute("data-phone-folded"), "true")
  foldedAtFocus = null
  const ctrlA = new ViewKey("keydown", { key: "a", ctrlKey: true, bubbles: true, cancelable: true })
  await act(async () => { shell.doc.body.dispatchEvent(ctrlA) })
  assert.equal(foldedAtFocus, "false", "prompt bar must unfold synchronously before textarea.focus()/select() runs on Ctrl+A")
  assert.equal(shell.doc.activeElement, area)
  assert.equal(area.selectionStart, 0)
  assert.equal(area.selectionEnd, 1)
})

test("row 1808: clicking Show prompt unfolds synchronously and focuses the prompt without rAF stealing focus to +", async t => {
  const shell = await mount(t, { compact: true })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const area = input(shell)

  await act(async () => { shell.doc.querySelector<HTMLButtonElement>("[data-action='prompt-plus']")!.click() })
  await act(async () => { shell.doc.querySelector<HTMLButtonElement>("[data-action='hide-prompt']")!.click() })
  assert.equal(bar.getAttribute("data-phone-folded"), "true")

  const showBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='show-prompt']")!
  await act(async () => { showBtn.click() })
  assert.equal(bar.getAttribute("data-phone-folded"), "false", "Show prompt unfolds synchronously")
  assert.equal(shell.doc.activeElement, area, "Show prompt focuses the prompt textarea immediately")
  // Wait past rAF to confirm focus is never stolen back to the + button while typing
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
  assert.equal(shell.doc.activeElement, area, "focus stays in the prompt textarea after rAF")
})
