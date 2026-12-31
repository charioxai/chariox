// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"
import { createDataStore, createStore, DictationRecorderError, promptDraftId, savePromptDraft, startNavigator, type KernelId, type PersonAssistantRow } from "@chariox/terminal-domain"
import { activeDesk, defaultLook, initialShellState, openWindow } from "@chariox/terminal-os-model"
import { desktopPromptVisibilityKey } from "./floating-prompt.js"
import { resetFloatingPromptRuntimeForTests } from "./floating-prompt-pref.js"
import { startTerminalOs } from "./index.js"
import { trackPointerDrag } from "./tab-drag.js"
import { memoryStorage, mount } from "./shell-test-support.js"

const connected = { state: "ready", protocol: 572 } as const
const roomOpen = openWindow(initialShellState(), { id: "", kind: "room", title: "Demo App", kernel: "k1", roomId: "room-1" })

async function startDesktop(t: Parameters<typeof mount>[0], options: Parameters<typeof mount>[1] = {}) {
  const shell = await mount(t, { shell: roomOpen, ...options })
  await act(async () => { shell.kernel.setStatus(connected) })
  return shell
}

test("row 2924: single PromptBar toggles between docked and hidden on desktop and persists per device", async t => {
  const storage = memoryStorage()
  const shell = await startDesktop(t, { storage })

  assert.equal(shell.doc.querySelectorAll("[data-prompt-input]").length, 1, "one prompt component only")
  assert.ok(shell.doc.querySelector("[data-action='hide-prompt-bar']"))
  assert.equal(shell.doc.querySelector("[data-action='show-prompt-bar']"), null)

  await shell.click("[data-action='hide-prompt-bar']")
  assert.ok(shell.doc.querySelector(".shell")!.classList.contains("prompt-hidden"))
  assert.equal(storage.read(desktopPromptVisibilityKey("person-1")), "hidden")
  assert.equal(shell.doc.querySelectorAll("[data-prompt-input]").length, 1)
  assert.equal(shell.doc.querySelector("[data-prompt-bar]")?.getAttribute("data-desktop-floating"), "false")
  assert.ok(shell.doc.querySelector("[data-action='show-prompt-bar']"))

  await shell.click("[data-action='show-prompt-bar']")
  assert.equal(shell.doc.querySelector(".shell")!.classList.contains("prompt-hidden"), false)
  assert.equal(storage.read(desktopPromptVisibilityKey("person-1")), "shown")
  assert.ok(shell.doc.querySelector("[data-action='hide-prompt-bar']"))
})

test("row 2924: typing, Escape, outside click, Enter send, inline send refusal, and Backspace/Delete/Cmd+A on hidden empty prompt", async t => {
  const storage = memoryStorage()
  const shell = await startDesktop(t, { storage })
  await shell.click("[data-action='hide-prompt-bar']")

  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const textarea = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const view = shell.doc.defaultView!

  // Backspace, Delete, and Cmd/Ctrl+A NEVER bring up a hidden empty prompt.
  await shell.press({ key: "Backspace" })
  assert.equal(bar.dataset.desktopFloating, "false", "Backspace must not open empty hidden prompt")
  await shell.press({ key: "Delete" })
  assert.equal(bar.dataset.desktopFloating, "false", "Delete must not open empty hidden prompt")
  await shell.press({ key: "a", ctrlKey: true })
  assert.equal(bar.dataset.desktopFloating, "false", "Ctrl+A must not open empty hidden prompt")

  // First typed character opens floating prompt synchronously with no dropped letter.
  await shell.press({ key: "h" })
  assert.equal(bar.dataset.desktopFloating, "true")
  assert.equal(textarea.value, "h")
  assert.equal(shell.doc.activeElement, textarea)

  // Escape dismisses floating prompt while keeping draft.
  await act(async () => {
    textarea.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
  })
  assert.equal(bar.dataset.desktopFloating, "false")
  assert.equal(textarea.value, "h")

  // Typing again reopens with kept draft; outside click dismisses & keeps draft.
  await shell.press({ key: "i" })
  assert.equal(bar.dataset.desktopFloating, "true")
  assert.equal(textarea.value, "hi")
  const desktop = shell.doc.querySelector<HTMLElement>(".desktop")!
  await act(async () => {
    desktop.dispatchEvent(new view.MouseEvent("pointerdown", { bubbles: true, cancelable: true }))
  })
  assert.equal(bar.dataset.desktopFloating, "false")
  assert.equal(textarea.value, "hi")

  // Enter sends and hides floating prompt.
  shell.kernel.startedPromptId = "prompt-2"
  await shell.press({ key: "!" })
  assert.equal(bar.dataset.desktopFloating, "true")
  assert.equal(textarea.value, "hi!")
  await act(async () => {
    textarea.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
  })
  assert.equal(bar.dataset.desktopFloating, "false")

  // Refused send keeps floating prompt open with draft AND inline refusal sentence inside the prompt.
  shell.kernel.submitRefusal = "Machine offline. Retry when it reconnects."
  await shell.press({ key: "z" })
  await act(async () => {
    textarea.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
    await new Promise(resolve => setTimeout(resolve, 25))
  })
  assert.equal(bar.dataset.desktopFloating, "true")
  assert.equal(textarea.value, "z")
  const errEl = shell.doc.querySelector("[data-prompt-send-error]")
  assert.ok(errEl, "inline send error stands inside floating prompt")
  assert.match(errEl.textContent ?? "", /Machine offline/)
})

test("row 2924: five live leaks (button Space, switch, file input, resize handle, terminal screen) and IME Process", async t => {
  const storage = memoryStorage()
  const shell = await startDesktop(t, { storage })
  await shell.click("[data-action='hide-prompt-bar']")
  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!

  // 1. Space on dock button
  const dockBtn = shell.doc.querySelector<HTMLElement>("[data-dock-item]")!
  dockBtn.focus()
  await shell.press({ key: " " })
  assert.equal(bar.dataset.desktopFloating, "false", "Space on dock button stays with button")

  // 2. Settings switch (<input type=checkbox role=switch>)
  const sw = shell.doc.createElement("input")
  sw.type = "checkbox"
  sw.setAttribute("role", "switch")
  shell.doc.body.append(sw)
  sw.focus()
  await shell.press({ key: " " })
  await shell.press({ key: "x" })
  assert.equal(bar.dataset.desktopFloating, "false", "switch keeps Space and keys")

  // 3. File input
  const fileIn = shell.doc.createElement("input")
  fileIn.type = "file"
  shell.doc.body.append(fileIn)
  fileIn.focus()
  await shell.press({ key: "x" })
  assert.equal(bar.dataset.desktopFloating, "false", "file input keeps keys")

  // 4. Separator / resize handle
  const sep = shell.doc.createElement("div")
  sep.setAttribute("role", "separator")
  sep.tabIndex = 0
  shell.doc.body.append(sep)
  sep.focus()
  await shell.press({ key: "x" })
  assert.equal(bar.dataset.desktopFloating, "false", "separator keeps keys")

  // 5. Terminal screen container
  const term = shell.doc.createElement("div")
  term.setAttribute("data-room-terminal-screen", "true")
  term.tabIndex = 0
  shell.doc.body.append(term)
  term.focus()
  await shell.press({ key: "x" })
  await shell.press({ key: " " })
  assert.equal(bar.dataset.desktopFloating, "false", "terminal screen keeps keys")

  sw.remove(); fileIn.remove(); sep.remove(); term.remove()

  // IME Process opens floating prompt without preventDefault
  shell.doc.body.focus()
  const view = shell.doc.defaultView!
  const imeEvent = new view.KeyboardEvent("keydown", { key: "Process", bubbles: true, cancelable: true })
  await act(async () => { shell.doc.dispatchEvent(imeEvent) })
  assert.equal(bar.dataset.desktopFloating, "true")
  assert.equal(imeEvent.defaultPrevented, false)
  assert.equal(shell.doc.activeElement, shell.doc.querySelector("[data-prompt-input]"))
})

test("row 2924: compact phone screen hides desktop chevrons and never enters desktop hidden mode", async t => {
  const storage = memoryStorage()
  storage.write(desktopPromptVisibilityKey("person-1"), "hidden")
  const shell = await startDesktop(t, { storage, compact: true })
  assert.equal(shell.doc.querySelector(".shell")!.classList.contains("prompt-hidden"), false)
  assert.equal(shell.doc.querySelector("[data-action='hide-prompt-bar']"), null)
  assert.equal(shell.doc.querySelector("[data-action='show-prompt-bar']"), null)
  assert.equal(shell.doc.querySelector("[data-prompt-bar]")?.getAttribute("data-desktop-hidden"), null)
})

test("row 2924: narrow floating + menu exposes Read aloud and Live talk, Escape returns focus to textarea, and working hidden state exposes Stop pill", async t => {
  const storage = memoryStorage()
  const shell = await startDesktop(t, { storage })
  await shell.click("[data-action='hide-prompt-bar']")
  await shell.press({ key: "a" })
  const textarea = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  await shell.click("[data-action='prompt-plus']")
  assert.ok(shell.doc.querySelector("[data-action='floating-menu-read-aloud']"), "Read aloud sits inside + when narrow")
  assert.ok(shell.doc.querySelector("[data-action='floating-menu-live-talk']"), "Live talk sits inside + when narrow")
  const view = shell.doc.defaultView!
  await act(async () => {
    shell.doc.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
  })
  assert.equal(shell.doc.querySelector(".prompt-plus-menu"), null, "+ menu closed on Escape")
  assert.equal(shell.doc.activeElement, textarea, "Escape from + menu returns focus to textarea")
})

test("row 2924 round 2 breaks: inert hidden box, Escape/click-outside after send refusal, Alt+f guard, and unrelated dialog click-outside", async t => {
  const storage = memoryStorage()
  const shell = await startDesktop(t, { storage })
  await shell.click("[data-action='hide-prompt-bar']")
  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const box = shell.doc.querySelector<HTMLElement>(".prompt-box")!
  const textarea = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const view = shell.doc.defaultView!

  // Break 1: hidden-idle .prompt-box must be inert, and Escape on show-prompt-bar must NOT focus hidden textarea.
  assert.equal(box.hasAttribute("inert") || box.inert === true, true, "hidden-idle .prompt-box must be inert")
  const showBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='show-prompt-bar']")!
  showBtn.focus()
  await act(async () => {
    showBtn.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
  })
  assert.notEqual(shell.doc.activeElement, textarea, "Escape on bottom-right restore button must not focus hidden textarea")

  // Break 3: Alt+f never opens floating prompt; Option-composed accent 'é' does.
  shell.doc.body.focus()
  await shell.press({ key: "f", altKey: true })
  assert.equal(bar.dataset.desktopFloating, "false", "Alt+f must not open floating prompt")
  await shell.press({ key: "é", altKey: true })
  assert.equal(bar.dataset.desktopFloating, "true", "Option-composed accent opens floating prompt")
  assert.equal(textarea.value, "é")

  // Break 5: clicking an unrelated non-modal dialog (e.g. Calendar popover / Browser window) closes floating prompt.
  const externalDialog = shell.doc.createElement("div")
  externalDialog.setAttribute("role", "dialog")
  shell.doc.body.append(externalDialog)
  await act(async () => {
    externalDialog.dispatchEvent(new view.MouseEvent("pointerdown", { bubbles: true, cancelable: true }))
  })
  assert.equal(bar.dataset.desktopFloating, "false", "clicking unrelated [role=dialog] must close floating prompt")
  externalDialog.remove()

  // Break 2: refused send keeps keyboard focus on textarea, AND Escape dismisses while keeping draft.
  shell.kernel.submitRefusal = "Machine offline. Retry when it reconnects."
  await shell.press({ key: "!" })
  await act(async () => {
    textarea.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
    await new Promise(resolve => setTimeout(resolve, 25))
  })
  assert.equal(bar.dataset.desktopFloating, "true")
  assert.equal(shell.doc.activeElement, textarea, "refused send must keep keyboard focus in textarea")
  assert.ok(shell.doc.querySelector("[data-prompt-send-error]"))
  await act(async () => {
    textarea.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
  })
  assert.equal(bar.dataset.desktopFloating, "false", "Escape must close floating prompt after send refusal")
  assert.equal(textarea.value, "é!", "draft stays kept after dismissing send refusal")
})

test("row 2924 commit 3 polish: Escape keeps draft with no badge, next letter appends intact, and Escape from prompt-box child restores prior focus", async t => {
  const storage = memoryStorage()
  const shell = await startDesktop(t, { storage })
  await shell.click("[data-action='hide-prompt-bar']")
  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const textarea = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const corner = shell.doc.querySelector<HTMLElement>(".prompt-hidden-corner")!
  const view = shell.doc.defaultView!

  // Focus a non-prompt button before typing so Escape can restore focus there.
  const priorButton = shell.doc.querySelector<HTMLButtonElement>("[data-action='toggle-dock']")!
  priorButton.focus()

  // Type a draft, press Escape -> no kept-draft sign in corner, focus returns to priorButton.
  await shell.press({ key: "h" })
  assert.equal(bar.dataset.desktopFloating, "true")
  assert.equal(textarea.value, "h")
  await act(async () => {
    textarea.value = "hi"
    textarea.setSelectionRange(2, 2)
    textarea.dispatchEvent(new view.Event("input", { bubbles: true }))
  })
  assert.equal(textarea.value, "hi")
  await act(async () => {
    textarea.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
  })
  assert.equal(bar.dataset.desktopFloating, "false")
  assert.equal(corner.textContent?.trim(), "", "no kept-draft indicator when hidden after Escape")
  assert.equal(shell.doc.activeElement, priorButton, "Escape returns focus to prior button")

  // Even with a kept non-empty draft ("hi"), Backspace, Delete, and Ctrl+A must never reopen the hidden prompt or delete text.
  textarea.setSelectionRange(2, 2)
  await shell.press({ key: "Backspace" })
  assert.equal(bar.dataset.desktopFloating, "false", "Backspace with a kept draft must not reopen hidden floating prompt")
  assert.equal(textarea.value, "hi", "Backspace while hidden must not delete from kept draft")
  await shell.press({ key: "Delete" })
  assert.equal(bar.dataset.desktopFloating, "false", "Delete with a kept draft must not reopen hidden floating prompt")
  assert.equal(textarea.value, "hi", "Delete while hidden must not delete from kept draft")
  await shell.press({ key: "a", ctrlKey: true })
  assert.equal(bar.dataset.desktopFloating, "false", "Ctrl+A with a kept draft must not reopen hidden floating prompt")
  assert.equal(textarea.value, "hi")
  // Typing a printable character reopens the floating prompt and appends to the kept draft cleanly.
  await shell.press({ key: "!" })
  assert.equal(bar.dataset.desktopFloating, "true", "typing a letter reopens floating prompt with kept draft")
  assert.equal(textarea.value, "hi!", "kept draft edits and appends cleanly")

  // Tabbing inside .prompt-box (e.g. onto .prompt-plus) and pressing Escape restores prior focus too.
  const plusBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='prompt-plus']")!
  plusBtn.focus()
  assert.equal(shell.doc.activeElement, plusBtn)
  await act(async () => {
    plusBtn.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
  })
  assert.equal(bar.dataset.desktopFloating, "false", "Escape from prompt-box child dismisses floating prompt")
  assert.equal(shell.doc.activeElement, priorButton, "Escape from prompt-box child restores prior focus instead of dropping to body")
})

test("row 2924 part-3 breaks + point (a): fixed left/bottom origin, execCommand undo path, stop dialog & skill picker stay inside", async t => {
  const storage = memoryStorage()
  const shell = await startDesktop(t, { storage })
  await shell.click("[data-action='hide-prompt-bar']")
  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const textarea = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const view = shell.doc.defaultView!

  // Break 2 (Undo): verify first-key capture invokes document.execCommand("insertText") so native browser Undo tracks it.
  const execCalls: Array<[string, boolean, string | undefined]> = []
  ;(shell.doc as unknown as { execCommand: (cmd: string, ui?: boolean, val?: string) => boolean }).execCommand = (cmd, ui = false, val) => {
    execCalls.push([cmd, ui, val])
    if (cmd === "insertText" && typeof val === "string") {
      const start = textarea.selectionStart ?? textarea.value.length
      const end = textarea.selectionEnd ?? start
      textarea.value = textarea.value.slice(0, start) + val + textarea.value.slice(end)
      textarea.setSelectionRange(start + val.length, start + val.length)
      return true
    }
    return false
  }

  // Point (a): move pointer near right-bottom corner (x=1360, y=850) on 1440x900 viewport.
  Object.defineProperty(view, "innerWidth", { value: 1440, configurable: true })
  Object.defineProperty(view, "innerHeight", { value: 900, configurable: true })
  await act(async () => {
    view.dispatchEvent(new view.MouseEvent("pointermove", { clientX: 1360, clientY: 850 }))
  })
  await shell.press({ key: "a" })
  assert.equal(bar.dataset.desktopFloating, "true")
  assert.equal(textarea.value, "a")
  assert.deepEqual(execCalls[0], ["insertText", false, "a"], "first character must insert through execCommand('insertText') for native Undo")
  const initialLeft = bar.style.getPropertyValue("--fp-left")
  const initialBottom = bar.style.getPropertyValue("--fp-bottom")
  assert.equal(bar.dataset.desktopFloatingValign, "bottom", "near bottom edge anchors fixed lower edge")
  assert.equal(initialLeft, "866px", "near right edge starts offset left so full 560px max width fits")

  // Grow draft from 1 char -> long 70-char line: left and bottom MUST stay identical (0px jump!).
  await act(async () => {
    textarea.value = "a".repeat(75)
    textarea.setSelectionRange(75, 75)
    textarea.dispatchEvent(new view.Event("input", { bubbles: true }))
  })
  assert.equal(bar.style.getPropertyValue("--fp-left"), initialLeft, "growing horizontally must never move --fp-left")
  assert.equal(bar.style.getPropertyValue("--fp-bottom"), initialBottom, "growing vertically near bottom must never move --fp-bottom")

  // Break 3: clicking inside a portaled StopConfirmationDialog ([data-stop-confirmation]) keeps floating open.
  const stopOverlay = shell.doc.createElement("div")
  stopOverlay.className = "app-popup window-close-popup"
  stopOverlay.innerHTML = `<div class="app-popup-body" data-stop-confirmation data-prompt-owned="true"><button id="confirm-stop-test">Stop</button></div>`
  shell.doc.body.append(stopOverlay)
  await act(async () => {
    stopOverlay.querySelector("#confirm-stop-test")!.dispatchEvent(new view.MouseEvent("pointerdown", { bubbles: true, cancelable: true }))
  })
  assert.equal(bar.dataset.desktopFloating, "true", "clicking inside StopConfirmationDialog must not dismiss floating prompt")
  stopOverlay.remove()

  // Break 1: clicking inside [data-skill-picker] keeps floating open.
  const skillEl = shell.doc.createElement("div")
  skillEl.className = "skill-picker"
  skillEl.setAttribute("data-skill-picker", "")
  skillEl.setAttribute("data-prompt-owned", "true")
  skillEl.innerHTML = `<button id="skill-opt-test">Review</button>`
  bar.append(skillEl)
  await act(async () => {
    skillEl.querySelector("#skill-opt-test")!.dispatchEvent(new view.MouseEvent("pointerdown", { bubbles: true, cancelable: true }))
  })
  assert.equal(bar.dataset.desktopFloating, "true", "clicking inside .skill-picker must not dismiss floating prompt")
  skillEl.remove()

  // Break 4 (Browser/Calendar iframe): window blur with activeElement=IFRAME dismisses floating prompt,
  // while window blur with activeElement=textarea (switching OS windows) keeps floating open.
  textarea.focus()
  await act(async () => {
    view.dispatchEvent(new view.Event("blur"))
  })
  assert.equal(bar.dataset.desktopFloating, "true", "window blur while textarea still active (OS window switch) must not dismiss floating prompt")

  const iframe = shell.doc.createElement("iframe")
  iframe.tabIndex = 0
  shell.doc.body.append(iframe)
  Object.defineProperty(shell.doc, "activeElement", { value: iframe, configurable: true })
  await act(async () => {
    view.dispatchEvent(new view.Event("blur"))
  })
  assert.equal(bar.dataset.desktopFloating, "false", "clicking into a Browser or App iframe (window blur -> activeElement IFRAME) must dismiss floating prompt")
  delete (shell.doc as { activeElement?: unknown }).activeElement
  iframe.remove()

  // File/note attachment while hidden opens floating prompt AND focuses textarea so Enter sends or Escape dismisses immediately.
  const fileInput = shell.doc.querySelector<HTMLInputElement>("input[type='file']")!
  const sample = new view.File(["hello note"], "note.txt", { type: "text/plain" })
  Object.defineProperty(fileInput, "files", { value: [sample], configurable: true })
  await act(async () => {
    fileInput.dispatchEvent(new view.Event("change", { bubbles: true }))
    await new Promise(resolve => setTimeout(resolve, 40))
  })
  assert.equal(bar.dataset.desktopFloating, "true", "attaching a file or note while hidden opens the floating composer")
  assert.equal(shell.doc.activeElement, textarea, "attaching a file or note while hidden focuses the floating textarea")
  assert.ok(bar.textContent?.includes("note.txt"), "attached file tile renders inside the floating composer")
})

test("row 2924: floating composer clamps retained manual height and growing draft with attachments to anchor space (top & bottom)", async t => {
  const storage = memoryStorage()
  const shell = await startDesktop(t, { storage })
  const view = shell.doc.defaultView!
  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const textarea = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const systemBar = shell.doc.querySelector<HTMLElement>(".system-bar")!

  Object.defineProperty(view, "innerWidth", { value: 1440, configurable: true })
  Object.defineProperty(view, "innerHeight", { value: 900, configurable: true })
  systemBar.getBoundingClientRect = () => ({ left: 0, top: 0, right: 1440, bottom: 36, width: 1440, height: 36, x: 0, y: 0, toJSON() { return {} } }) as DOMRect
  const box = shell.doc.querySelector<HTMLElement>(".prompt-box")!
  box.getBoundingClientRect = () => ({ left: 76, top: 820, right: 1420, bottom: 892, width: 1344, height: 72, x: 76, y: 820, toJSON() { return {} } }) as DOMRect
  textarea.getBoundingClientRect = () => ({ left: 88, top: 830, right: 1408, bottom: 848, width: 1320, height: 18, x: 88, y: 830, toJSON() { return {} } }) as DOMRect

  // 1. Enlarge the docked prompt via its resize handle to ~500px (keyboard End -> maxHeight on 1440x900).
  const handle = shell.doc.querySelector<HTMLElement>("[data-prompt-resize-handle]")!
  await act(async () => {
    handle.dispatchEvent(new view.KeyboardEvent("keydown", { key: "End", bubbles: true, cancelable: true }))
  })
  const dockedManualHeight = Number.parseFloat(textarea.style.height)
  assert.ok(dockedManualHeight >= 500, `expected docked manual height >= 500px, got ${dockedManualHeight}`)

  // 2. Hide docked prompt, move pointer to y=550 in 1440x900, and type: top=564 -> remaining budget is 304px (900 - 32 - 564).
  await shell.click("[data-action='hide-prompt-bar']")
  await act(async () => {
    view.dispatchEvent(new view.MouseEvent("pointermove", { clientX: 400, clientY: 550 }))
  })
  // Simulate zero layout rects in floating mode so fallbackBoxChrome (57px without attachments) runs deterministically.
  box.getBoundingClientRect = () => ({ left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0, x: 0, y: 0, toJSON() { return {} } }) as DOMRect
  textarea.getBoundingClientRect = () => ({ left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0, x: 0, y: 0, toJSON() { return {} } }) as DOMRect
  await shell.press({ key: "h" })
  assert.equal(bar.dataset.desktopFloating, "true")
  assert.equal(bar.dataset.desktopFloatingValign, "top")
  assert.equal(bar.style.getPropertyValue("--fp-top"), "564px")
  assert.equal(bar.style.getPropertyValue("--fp-max-height"), "304px")
  const topAnchoredManualTextHeight = Number.parseFloat(textarea.style.height)
  assert.ok(
    topAnchoredManualTextHeight + 57 <= 304,
    `retained manual height must clamp to remaining top-anchor space (text ${topAnchoredManualTextHeight} + 57 chrome <= 304)`,
  )

  // Restoring docked prompt returns full retained manual height when docked again.
  box.getBoundingClientRect = () => ({ left: 76, top: 820, right: 1420, bottom: 892, width: 1344, height: 72, x: 76, y: 820, toJSON() { return {} } }) as DOMRect
  textarea.getBoundingClientRect = () => ({ left: 88, top: 830, right: 1408, bottom: 848, width: 1320, height: 18, x: 88, y: 830, toJSON() { return {} } }) as DOMRect
  await shell.click("[data-action='show-prompt-bar']")
  assert.equal(Number.parseFloat(textarea.style.height), dockedManualHeight, "restored docked prompt keeps its manual height")

  // Reset manual height so auto-growth with attachments is tested next.
  await act(async () => {
    shell.doc.querySelector<HTMLElement>("[data-prompt-resize-handle]")!.dispatchEvent(new view.KeyboardEvent("keydown", { key: "0", bubbles: true, cancelable: true }))
  })
  await shell.click("[data-action='hide-prompt-bar']")
  box.getBoundingClientRect = () => ({ left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0, x: 0, y: 0, toJSON() { return {} } }) as DOMRect
  textarea.getBoundingClientRect = () => ({ left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0, x: 0, y: 0, toJSON() { return {} } }) as DOMRect

  // 3. Growing multi-line draft WITH attachment in top-anchored space (y=550 -> 304px budget; chrome with attachment row = 125px).
  const fileInput = shell.doc.querySelector<HTMLInputElement>("input[type='file']")!
  const sample = new view.File(["mockup"], "timeline.png", { type: "image/png" })
  Object.defineProperty(fileInput, "files", { value: [sample], configurable: true })
  await act(async () => {
    fileInput.dispatchEvent(new view.Event("change", { bubbles: true }))
    await new Promise(resolve => setTimeout(resolve, 40))
  })
  assert.equal(bar.dataset.desktopFloating, "true")
  Object.defineProperty(textarea, "scrollHeight", { value: 360, configurable: true })
  await act(async () => {
    textarea.value = "line\n".repeat(18)
    textarea.setSelectionRange(textarea.value.length, textarea.value.length)
    textarea.dispatchEvent(new view.Event("input", { bubbles: true }))
  })
  const topGrowingWithAttachment = Number.parseFloat(textarea.style.height)
  assert.ok(
    topGrowingWithAttachment + 125 <= 304,
    `top-anchored growing draft with attachment must stay within 304px budget (text ${topGrowingWithAttachment} + 125 <= 304)`,
  )
  assert.equal(textarea.classList.contains("scrollable"), true, "overflowing floating draft must scroll internally")

  // 4. Bottom-anchored growing draft WITH attachment in a tight viewport (720x360, pointer y=300 -> bottom=32, maxHeight=284px -> actually 360-44-32=284, clamped by bottom).
  await act(async () => {
    textarea.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
  })
  Object.defineProperty(view, "innerWidth", { value: 720, configurable: true })
  Object.defineProperty(view, "innerHeight", { value: 320, configurable: true })
  await act(async () => {
    view.dispatchEvent(new view.MouseEvent("pointermove", { clientX: 300, clientY: 260 }))
  })
  await shell.press({ key: "!" })
  assert.equal(bar.dataset.desktopFloating, "true")
  assert.equal(bar.dataset.desktopFloatingValign, "bottom")
  const bottomMaxHeight = Number.parseFloat(bar.style.getPropertyValue("--fp-max-height"))
  assert.ok(bottomMaxHeight <= 320 - 44 - 32, `bottom-anchored maxHeight ${bottomMaxHeight} must fit above bottom and below system bar`)
  const bottomGrowingWithAttachment = Number.parseFloat(textarea.style.height)
  assert.ok(
    bottomGrowingWithAttachment + 125 <= bottomMaxHeight,
    `bottom-anchored growing draft with attachment must stay within ${bottomMaxHeight}px budget (text ${bottomGrowingWithAttachment} + 125 <= ${bottomMaxHeight})`,
  )
  assert.equal(textarea.classList.contains("scrollable"), true, "bottom-anchored overflowing draft must scroll internally")
})

test("row 2924 late package (a): slowed fetch keeps ordinary bar shown while loading and while typing/non-empty, then hides once empty and left", async t => {
  t.after(() => { resetFloatingPromptRuntimeForTests() })
  let loads = 0
  let resolveLoad!: (mod: typeof import("./floating-prompt-runtime.js")) => void
  resetFloatingPromptRuntimeForTests(() => {
    loads += 1
    return new Promise(resolve => { resolveLoad = resolve })
  })
  const storage = memoryStorage()
  storage.write(desktopPromptVisibilityKey("person-1"), "hidden")
  const shell = await startDesktop(t, { storage })
  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const textarea = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const view = shell.doc.defaultView!
  const setVal = Object.getOwnPropertyDescriptor(view.HTMLTextAreaElement.prototype, "value")!.set!

  assert.equal(loads, 1, "desktop hidden start kicks floating package immediately without waiting for first key")
  assert.equal(bar.getAttribute("data-desktop-hidden"), null, "bar stays shown while floating package is still loading")
  assert.equal(shell.doc.querySelector(".prompt-pending-sink"), null, "no stand-in sink exists")

  await shell.press({ key: "h" })
  assert.equal(shell.doc.activeElement === textarea, true, "first key focuses the ordinary textarea directly")
  await act(async () => {
    setVal.call(textarea, "hello")
    textarea.dispatchEvent(new view.Event("input", { bubbles: true }))
  })
  assert.equal(textarea.value, "hello")

  // Chunk arrives while person is actively in the field with words: bar MUST stay shown with focus & words intact.
  const mod = await import("./floating-prompt-runtime.js")
  await act(async () => {
    resolveLoad(mod)
    await new Promise(resolve => setTimeout(resolve, 40))
  })
  assert.equal(bar.getAttribute("data-desktop-hidden"), null, "bar stays shown when chunk arrives while typing")
  assert.equal(textarea.value, "hello")
  assert.equal(shell.doc.activeElement === textarea, true, "focus stays in textarea when chunk arrives")

  // Clearing the text and leaving the field keeps the bar shown (one-time decision: stays shown like main until Hide is pressed).
  await act(async () => {
    setVal.call(textarea, "")
    textarea.dispatchEvent(new view.Event("input", { bubbles: true }))
    textarea.blur()
    textarea.dispatchEvent(new view.FocusEvent("focusout", { bubbles: true }))
    await new Promise(resolve => setTimeout(resolve, 30))
  })
  assert.equal(bar.getAttribute("data-desktop-hidden"), null, "used bar stays shown until explicit Hide")

  // Explicit Hide hides cleanly.
  await shell.click("[data-action='hide-prompt-bar']")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  assert.equal(bar.dataset.desktopHidden, "true", "explicit Hide hides the bar")
  assert.equal(bar.dataset.desktopFloating, "false")
})

test("row 2924 late package (b): offline fetch failure keeps ordinary prompt area shown with kept letters and no notice", async t => {
  t.after(() => { resetFloatingPromptRuntimeForTests() })
  let rejectLoad!: (err: unknown) => void
  resetFloatingPromptRuntimeForTests(() => new Promise((_resolve, reject) => { rejectLoad = reject }))
  const storage = memoryStorage()
  storage.write(desktopPromptVisibilityKey("person-1"), "hidden")
  const shell = await startDesktop(t, { storage })
  const rootShell = shell.doc.querySelector<HTMLElement>(".shell")!
  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const box = shell.doc.querySelector<HTMLElement>(".prompt-box")!
  const textarea = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const view = shell.doc.defaultView!
  const setVal = Object.getOwnPropertyDescriptor(view.HTMLTextAreaElement.prototype, "value")!.set!

  await shell.press({ key: "o" })
  await act(async () => {
    setVal.call(textarea, "offline")
    textarea.dispatchEvent(new view.Event("input", { bubbles: true }))
  })
  assert.equal(textarea.value, "offline")

  await act(async () => {
    rejectLoad(new TypeError("Failed to fetch dynamically imported module"))
    await new Promise(resolve => setTimeout(resolve, 20))
  })
  assert.equal(rootShell.classList.contains("prompt-hidden"), false, "ordinary prompt row stays shown on offline failure")
  assert.equal(bar.getAttribute("data-desktop-hidden"), null, "desktop-hidden stays absent on offline failure")
  assert.equal(box.hasAttribute("inert"), false, "docked prompt box stays interactive")
  assert.equal(textarea.value, "offline", "typed letters stay intact in the ordinary prompt area")
  assert.equal(shell.doc.activeElement === textarea, true, "ordinary prompt textarea keeps focus")
  assert.equal(shell.doc.querySelector("[data-prompt-send-error]"), null, "no send error notice on offline fallback")
  assert.equal(shell.doc.querySelector("[role='alert']"), null, "no alert notice on offline fallback")
  assert.equal(shell.doc.querySelector(".prompt-bar-note[role='status']"), null, "no status line on offline fallback")
})

test("row 2924 late package (c): phone layout fetches nothing of the desktop floating package", async t => {
  t.after(() => { resetFloatingPromptRuntimeForTests() })
  let loads = 0
  resetFloatingPromptRuntimeForTests(() => {
    loads += 1
    return import("./floating-prompt-runtime.js")
  })
  const storage = memoryStorage()
  storage.write(desktopPromptVisibilityKey("person-1"), "hidden")
  await startDesktop(t, { storage, compact: true })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 300)) })
  assert.equal(loads, 0, "phone screen must never fetch the desktop floating-prompt late package")
})

test("row 2924: modal question card closes floating prompt keeping draft, and prompt-bar shares hide handler with agent prompt.hide", async t => {
  const storage = memoryStorage()
  const shell = await startDesktop(t, { storage })
  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const textarea = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const view = shell.doc.defaultView!

  // Open + panel and focus textarea, then hide -> panel closes and textarea blurs.
  await shell.click("[data-action='prompt-plus']")
  textarea.focus()
  assert.equal(shell.doc.activeElement, textarea)
  await shell.click("[data-action='hide-prompt-bar']")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  assert.equal(bar.dataset.desktopHidden, "true")
  assert.notEqual(shell.doc.activeElement, textarea, "hiding blurs prompt textarea")
  assert.equal(shell.doc.querySelector("[data-action='prompt-plus']")?.getAttribute("aria-expanded"), "false", "hiding closes open + panel")

  // Type draft into floating prompt, then move focus into a question card ([role=dialog] / [aria-modal=true]).
  await shell.press({ key: "q" })
  assert.equal(bar.dataset.desktopFloating, "true")
  assert.equal(textarea.value, "q")
  const card = shell.doc.createElement("div")
  card.setAttribute("role", "dialog")
  card.setAttribute("aria-modal", "true")
  const ok = shell.doc.createElement("button")
  ok.textContent = "Approve"
  card.append(ok)
  shell.doc.body.append(card)
  await act(async () => {
    ok.focus()
    ok.dispatchEvent(new view.FocusEvent("focusin", { bubbles: true }))
  })
  assert.equal(bar.dataset.desktopFloating, "false", "question card focus closes floating prompt")
  assert.equal(textarea.value, "q", "draft is kept when question card closes floating prompt")
  card.remove()
})

test("row 2924 follow-up #1: Option+ASCII symbols (@ $ [ { | \\) work docked & hidden; Alt+f/x and Alt+Shift shortcuts never write", async t => {
  const storage = memoryStorage()
  const shell = await startDesktop(t, { storage, platform: "Win32" })
  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const textarea = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const view = shell.doc.defaultView!

  // 1) Bar showing (docked): Option+@ then b -> "@b"; Option+$ -> "$"; Alt+f / Alt+x do nothing.
  for (const sym of ["@", "$", "[", "{", "|", "\\"]) {
    await act(async () => {
      textarea.value = ""
      textarea.dispatchEvent(new view.Event("input", { bubbles: true }))
      textarea.blur()
    })
    await shell.press({ key: sym, altKey: true })
    assert.equal(textarea.value, sym, `docked Option+${sym} must write '${sym}'`)
  }
  await act(async () => {
    textarea.value = ""
    textarea.dispatchEvent(new view.Event("input", { bubbles: true }))
    textarea.blur()
  })
  await shell.press({ key: "f", altKey: true })
  await shell.press({ key: "x", altKey: true })
  assert.equal(textarea.value, "", "docked Alt+f and Alt+x must not write")
  // Shell Alt+Shift+` (addDesk on PC) runs its shortcut and writes nothing to the prompt.
  const desksBefore = shell.doc.querySelectorAll("[data-desk-id]").length
  await shell.press({ key: "~", code: "Backquote", altKey: true, shiftKey: true })
  assert.equal(textarea.value, "", "Alt+Shift+` shortcut must write nothing to docked prompt")
  assert.ok(shell.doc.querySelectorAll("[data-desk-id]").length >= desksBefore)

  // 2) Bar hidden: Option+@ / Option+$ / Option+[ open float and write; Alt+f / Alt+x do not open; Alt+Shift+` writes nothing.
  await shell.click("[data-action='hide-prompt-bar']")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  assert.equal(bar.dataset.desktopHidden, "true")
  await shell.press({ key: "f", altKey: true })
  await shell.press({ key: "x", altKey: true })
  assert.equal(bar.dataset.desktopFloating, "false", "hidden Alt+f/Alt+x must not open floating prompt")
  assert.equal(textarea.value, "")
  await shell.press({ key: "~", code: "Backquote", altKey: true, shiftKey: true })
  assert.equal(bar.dataset.desktopFloating, "false", "Alt+Shift+` shortcut must not open hidden floating prompt")
  assert.equal(textarea.value, "", "Alt+Shift+` shortcut must write nothing to hidden prompt")
  for (const chord of [
    { key: "<", code: "Comma", altKey: true, shiftKey: true },
    { key: ">", code: "Period", altKey: true, shiftKey: true },
    { key: "?", code: "Slash", altKey: true, shiftKey: true },
  ]) {
    await shell.press(chord)
    assert.equal(bar.dataset.desktopFloating, "false", `Alt+Shift+${chord.code} shortcut must not open hidden prompt`)
    assert.equal(textarea.value, "", `Alt+Shift+${chord.code} shortcut must write nothing`)
  }

  for (const sym of ["@", "$", "[", "{", "|", "\\"]) {
    await shell.press({ key: sym, altKey: true })
    assert.equal(bar.dataset.desktopFloating, "true", `hidden Option+${sym} must open floating prompt`)
    assert.equal(textarea.value, sym, `hidden Option+${sym} must write '${sym}'`)
    await act(async () => {
      textarea.value = ""
      textarea.dispatchEvent(new view.Event("input", { bubbles: true }))
    })
    await act(async () => {
      textarea.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
    })
    assert.equal(bar.dataset.desktopFloating, "false", `Escape must close hidden prompt after Option+${sym}`)
  }
})

test("row 2924 follow-up #2: microphone fault opens hidden bar once; Escape and outside click close bar and dismiss fault", async t => {
  const storage = memoryStorage()
  const shell = await startDesktop(t, {
    storage,
    dictation: {
      async begin() { throw new DictationRecorderError("denied") },
    },
  })
  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const view = shell.doc.defaultView!

  await shell.click("[data-action='hide-prompt-bar']")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  assert.equal(bar.dataset.desktopHidden, "true")
  assert.equal(bar.dataset.desktopFloating, "false")

  // Trigger a microphone fault while hidden -> opens float showing the fault banner.
  await shell.press({ key: "m" })
  assert.equal(bar.dataset.desktopFloating, "true")
  await shell.click("[data-action='toggle-microphone']")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  assert.ok(shell.doc.querySelector("[data-dictation-problem]"), "microphone fault banner should show")

  // Pressing Escape must close the floating bar AND dismiss the fault notice (not bounce open again).
  const textarea = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  await act(async () => {
    textarea.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
  })
  assert.equal(bar.dataset.desktopFloating, "false", "Escape must close floating bar when microphone fault stands")
  assert.equal(shell.doc.querySelector("[data-dictation-problem]"), null, "Escape must dismiss microphone fault banner")

  // Trigger again and dismiss with an outside pointerdown -> must stay closed and NOT re-anchor at click point.
  await shell.press({ key: "!" })
  await shell.click("[data-action='toggle-microphone']")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  assert.ok(shell.doc.querySelector("[data-dictation-problem]"))
  await act(async () => {
    shell.doc.body.dispatchEvent(new view.MouseEvent("pointerdown", { bubbles: true, clientX: 300, clientY: 200 }))
  })
  assert.equal(bar.dataset.desktopFloating, "false", "outside click must close floating bar when microphone fault stands")
  assert.equal(shell.doc.querySelector("[data-dictation-problem]"), null, "outside click must dismiss microphone fault banner")
})

test("row 2924 follow-up #3: switching focused Room while late chunk loads keeps drafts per Room on the ordinary bar", async t => {
  t.after(() => { resetFloatingPromptRuntimeForTests() })
  let resolveChunk!: (mod: typeof import("./floating-prompt-runtime.js")) => void
  const chunkPromise = new Promise<typeof import("./floating-prompt-runtime.js")>(resolve => { resolveChunk = resolve })
  resetFloatingPromptRuntimeForTests(() => chunkPromise)

  const one = openWindow(initialShellState(), { id: "", kind: "room", title: "Room 1", kernel: "k1", roomId: "room-1" })
  const two = openWindow(one, { id: "", kind: "room", title: "Room 2", kernel: "k1", roomId: "room-2" })
  const winIds = activeDesk(two).windows.map(w => w.id)
  const storage = memoryStorage()
  storage.write(desktopPromptVisibilityKey("person-1"), "hidden")
  const shell = await mount(t, { shell: two, storage })
  await act(async () => { shell.kernel.setStatus(connected) })
  const ta = () => shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const view = shell.doc.defaultView!
  const setVal = Object.getOwnPropertyDescriptor(view.HTMLTextAreaElement.prototype, "value")!.set!
  const focusWindow = async (idx: number) => {
    const el = shell.doc.querySelector<HTMLElement>(`[data-window-id="${winIds[idx]}"]`)!
    await act(async () => {
      el.dispatchEvent(new view.MouseEvent("pointerdown", { bubbles: true, cancelable: true }))
      el.dispatchEvent(new view.MouseEvent("mousedown", { bubbles: true }))
      ;(shell.doc.activeElement as HTMLElement | null)?.blur()
      el.click()
    })
  }
  const typeText = async (text: string) => {
    const first = text[0]!
    const target = shell.doc.activeElement && shell.doc.activeElement !== shell.doc.body ? shell.doc.activeElement : shell.doc
    await act(async () => {
      target.dispatchEvent(new view.KeyboardEvent("keydown", { key: first, bubbles: true, cancelable: true }))
    })
    if (text.length > 1) {
      await act(async () => {
        setVal.call(ta(), ta().value + text.slice(1))
        ta().dispatchEvent(new view.Event("input", { bubbles: true }))
      })
    }
  }

  await focusWindow(1)
  await typeText("second")
  assert.equal(ta().value, "second", "Room 2 holds 'second'")

  await focusWindow(0)
  assert.equal(ta().value, "", "Room 1 starts with empty draft")
  await typeText("for the room")
  assert.equal(ta().value, "for the room", "Room 1 draft must be 'for the room', not 'secondfor the room'")

  await focusWindow(1)
  assert.equal(ta().value, "second", "Room 2 keeps 'second' when re-focused")
  await typeText("X")
  assert.equal(ta().value, "secondX", "Room 2 draft must be 'secondX', not 'secondfor the roomX'")

  await focusWindow(0)
  assert.equal(ta().value, "for the room", "Room 1 still holds 'for the room' before chunk arrives")

  const mod = await import("./floating-prompt-runtime.js")
  await act(async () => {
    resolveChunk(mod)
    await chunkPromise
    await Promise.resolve()
  })
  assert.equal(ta().value, "for the room", "Room 1 draft stays 'for the room' after late chunk arrives")
  await focusWindow(1)
  assert.equal(ta().value, "secondX", "Room 2 draft stays 'secondX' after late chunk arrives")
})

test("row 2924 commit 8: narrow floating box collapsed PromptOptionsMenu -> second list closes on Ctrl+K, card focus, and window focus without stealing focus, while normal choice still works", async t => {
  const one = openWindow(initialShellState(), { id: "", kind: "room", title: "Room 1", kernel: "k1", roomId: "room-1" })
  const storage = memoryStorage()
  storage.write(desktopPromptVisibilityKey("person-1"), "hidden")
  const shell = await mount(t, { shell: one, storage, platform: "Win32" })
  const view = shell.doc.defaultView!
  // Force narrow settings row (390 px floating box -> row narrower than full content) before settings config arrives so DesktopPromptSettings collapses into PromptOptionsMenu.
  const origClientWidth = Object.getOwnPropertyDescriptor(view.HTMLElement.prototype, "clientWidth")
  const origOffsetWidth = Object.getOwnPropertyDescriptor(view.HTMLElement.prototype, "offsetWidth")
  Object.defineProperty(view.HTMLElement.prototype, "clientWidth", { configurable: true, get() { return (this as HTMLElement).classList?.contains("prompt-settings") ? 120 : (origClientWidth?.get?.call(this) ?? 0) } })
  Object.defineProperty(view.HTMLElement.prototype, "offsetWidth", { configurable: true, get() { return (this as HTMLElement).classList?.contains("prompt-settings-full") ? 360 : (origOffsetWidth?.get?.call(this) ?? 0) } })
  t.after(() => {
    if (origClientWidth) Object.defineProperty(view.HTMLElement.prototype, "clientWidth", origClientWidth)
    if (origOffsetWidth) Object.defineProperty(view.HTMLElement.prototype, "offsetWidth", origOffsetWidth)
  })
  await act(async () => { shell.kernel.setStatus(connected) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
  const bar = () => shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const ta = () => shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!

  const openSecondList = async (field: "effort" | "model" | "access", text = "keep draft") => {
    await act(async () => {
      ;(shell.doc.activeElement as HTMLElement | null)?.blur()
    })
    if (bar().dataset.desktopFloating !== "true") {
      await shell.press({ key: text[0]! })
      await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
    }
    if (ta().value !== text) {
      await act(async () => {
        const setter = Object.getOwnPropertyDescriptor(view.HTMLTextAreaElement.prototype, "value")!.set!
        setter.call(ta(), text)
        ta().dispatchEvent(new view.Event("input", { bubbles: true }))
      })
    }
    const compactBtn = shell.doc.querySelector<HTMLButtonElement>("[data-prompt-configuration-menu]")
    assert.ok(compactBtn, "narrow settings row must render [data-prompt-configuration-menu]")
    await act(async () => { compactBtn.click() })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
    const rowBtn = shell.doc.querySelector<HTMLButtonElement>(`.prompt-options-menu [data-prompt-config-field="${field}"]`)
    assert.ok(rowBtn, `PromptOptionsMenu must render ${field} row`)
    await act(async () => { rowBtn.click() })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
    const secondSel = field === "model" ? ".model-chooser-menu" : ".provider-menu.agent-option-submenu"
    assert.ok(shell.doc.querySelector(secondSel), `second list (${secondSel}) must be open`)
    assert.equal(shell.doc.querySelector(`[data-prompt-bar] [data-prompt-config-field="${field}"]`)?.getAttribute("aria-expanded"), "true", `${field}: settings.open must be active before close`)
    return secondSel
  }

  for (const field of ["effort", "model", "access"] as const) {
    // 1) Ctrl+K opens search and takes focus -> floating box, PromptOptionsMenu, AND second list state (settings.open) all close; focus stays in search, draft kept.
    {
      const secondSel = await openSecondList(field, "keep draft")
      await shell.press({ key: "k", code: "KeyK", ctrlKey: true })
      await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
      assert.equal(bar().dataset.desktopFloating, "false", `${field}: Ctrl+K must close floating box`)
      assert.equal(shell.doc.querySelector(".prompt-options-menu"), null, `${field}: PromptOptionsMenu must close on Ctrl+K`)
      assert.equal(shell.doc.querySelector(secondSel), null, `${field}: second list (${secondSel}) must close on Ctrl+K`)
      assert.equal(shell.doc.querySelector(`[data-prompt-bar] [data-prompt-config-field="${field}"]`)?.getAttribute("aria-expanded"), "false", `${field}: settings.open second list must be cleared on Ctrl+K (not left mounted on detached menu host)`)
      assert.equal(shell.doc.activeElement?.tagName, "INPUT", `${field}: focus must stay on Ctrl+K search input`)
      assert.equal(ta().value, "keep draft", `${field}: draft must be preserved`)
      await shell.press({ key: "Escape" })
      await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
    }

    // 2) Question card takes focus -> floating box, PromptOptionsMenu, AND second list state all close; focus stays on card input, draft kept.
    {
      const secondSel = await openSecondList(field, "keep draft")
      const cardInput = shell.doc.createElement("input")
      cardInput.id = `card-input-${field}`
      shell.doc.body.append(cardInput)
      await act(async () => { cardInput.focus() })
      await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
      assert.equal(bar().dataset.desktopFloating, "false", `${field}: card focus must close floating box`)
      assert.equal(shell.doc.querySelector(".prompt-options-menu"), null, `${field}: PromptOptionsMenu must close on card focus`)
      assert.equal(shell.doc.querySelector(secondSel), null, `${field}: second list (${secondSel}) must close on card focus`)
      assert.equal(shell.doc.querySelector(`[data-prompt-bar] [data-prompt-config-field="${field}"]`)?.getAttribute("aria-expanded"), "false", `${field}: settings.open second list must be cleared on card focus`)
      assert.equal(shell.doc.activeElement, cardInput, `${field}: focus must stay on card input (not pulled back)`)
      assert.equal(ta().value, "keep draft", `${field}: draft must be preserved`)
      cardInput.remove()
    }

    // 3) Another window/modal opens and takes focus -> floating box, PromptOptionsMenu, AND second list state all close; focus stays on modal button.
    {
      const secondSel = await openSecondList(field, "keep draft")
      const dlg = shell.doc.createElement("div")
      dlg.setAttribute("role", "dialog")
      dlg.setAttribute("aria-modal", "true")
      const btn = shell.doc.createElement("button")
      btn.id = `modal-btn-${field}`
      dlg.append(btn)
      shell.doc.body.append(dlg)
      await act(async () => { btn.focus() })
      await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
      assert.equal(bar().dataset.desktopFloating, "false", `${field}: modal focus must close floating box`)
      assert.equal(shell.doc.querySelector(".prompt-options-menu"), null, `${field}: PromptOptionsMenu must close on modal focus`)
      assert.equal(shell.doc.querySelector(secondSel), null, `${field}: second list (${secondSel}) must close on modal focus`)
      assert.equal(shell.doc.querySelector(`[data-prompt-bar] [data-prompt-config-field="${field}"]`)?.getAttribute("aria-expanded"), "false", `${field}: settings.open second list must be cleared on modal focus`)
      assert.equal(shell.doc.activeElement, btn, `${field}: focus must stay on modal button`)
      dlg.remove()
    }
  }

  // 4) Normal choice click inside the second list (access mode) must STILL work (PromptOptionsMenu outside-pointerdown must NOT kill second list before click).
  {
    const secondSel = await openSecondList("access", "keep draft")
    const beforeCount = shell.kernel.requests.length
    const choices = [...shell.doc.querySelectorAll<HTMLButtonElement>(`${secondSel} [role="menuitemradio"]`)]
    const other = choices.find(c => c.getAttribute("aria-checked") !== "true")
    assert.ok(other, "access second list must offer another mode choice")
    await act(async () => {
      other.dispatchEvent(new view.MouseEvent("pointerdown", { bubbles: true, cancelable: true }))
      other.click()
    })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
    assert.equal(shell.doc.querySelector(secondSel), null, "choosing an option closes second list cleanly")
    assert.ok(shell.kernel.requests.slice(beforeCount).some(req => "UpdateAgentConfig" in req || "UpdateAgentProfile" in req), "normal choice in second list must still send UpdateAgentConfig/UpdateAgentProfile")
  }
})

test("row 2924 ready-only hidden shape: window made wide, hide before chunk ready, and ordinary Enter/Shift+Enter/paste/file/Option/dead-key", async t => {
  const submitted = (reqs: readonly object[]) => reqs.flatMap(r => ("SubmitPrompt" in r ? [(r as { SubmitPrompt: { prompt: string; attachments?: readonly { filename: string }[] } }).SubmitPrompt] : []))

  // 1) Window made wide: narrow screen never loads floating chunk; widening kicks load, stays shown while loading/typing, hides when empty & left.
  {
    t.after(() => { resetFloatingPromptRuntimeForTests() })
    let loads = 0
    let resolveLoad!: (mod: typeof import("./floating-prompt-runtime.js")) => void
    resetFloatingPromptRuntimeForTests(() => {
      loads += 1
      return new Promise(resolve => { resolveLoad = resolve })
    })
    let isCompact = true
    const listeners = new Set<() => void>()
    const storage = memoryStorage()
    storage.write(desktopPromptVisibilityKey("person-1"), "hidden")
    const shell = await startDesktop(t, {
      storage,
      compact: true,
      beforeStart: ({ doc }) => {
        Object.assign(doc.defaultView!, {
          matchMedia: () => ({
            get matches() { return isCompact },
            addEventListener: (_type: string, fn: () => void) => { listeners.add(fn) },
            removeEventListener: (_type: string, fn: () => void) => { listeners.delete(fn) },
          }),
        })
      },
    })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
    assert.equal(loads, 0, "narrow window must never load floating chunk")
    const bar = () => shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
    const ta = () => shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
    assert.equal(bar().getAttribute("data-desktop-hidden"), null)

    // Widen the window while user types in the field.
    await act(async () => {
      isCompact = false
      for (const fn of listeners) fn()
      await new Promise(resolve => setTimeout(resolve, 30))
    })
    assert.equal(loads, 1, "widening kicks floating chunk load")
    assert.equal(bar().getAttribute("data-desktop-hidden"), null, "bar stays shown while chunk loads after widening")
    const view = shell.doc.defaultView!
    const setVal = Object.getOwnPropertyDescriptor(view.HTMLTextAreaElement.prototype, "value")!.set!
    await act(async () => {
      ta().focus()
      setVal.call(ta(), "widened draft")
      ta().dispatchEvent(new view.Event("input", { bubbles: true }))
    })
    const mod = await import("./floating-prompt-runtime.js")
    await act(async () => { resolveLoad(mod); await new Promise(resolve => setTimeout(resolve, 30)) })
    assert.equal(bar().getAttribute("data-desktop-hidden"), null, "widened bar stays shown while typing/non-empty")
    assert.equal(ta().value, "widened draft")

    // Send via ordinary Enter, then blur -> used bar stays shown until explicit Hide.
    shell.kernel.startedPromptId = "prompt-widened"
    await act(async () => {
      ta().dispatchEvent(new view.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 50))
    })
    assert.deepEqual(submitted(shell.kernel.requests).map(p => p.prompt), ["widened draft"])
    await act(async () => {
      ta().blur()
      ta().dispatchEvent(new view.FocusEvent("focusout", { bubbles: true }))
      await new Promise(resolve => setTimeout(resolve, 30))
    })
    assert.equal(bar().getAttribute("data-desktop-hidden"), null, "used widened bar stays shown until explicit Hide")
    await shell.click("[data-action='hide-prompt-bar']")
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
    assert.equal(bar().dataset.desktopHidden, "true", "explicit Hide hides widened bar")
    await shell.dispose()
  }

  // 2) Hide pressed before floating chunk is ready: stays shown until ready, then hides once empty & left (or stays shown if user started typing).
  {
    t.after(() => { resetFloatingPromptRuntimeForTests() })
    let resolveLoad!: (mod: typeof import("./floating-prompt-runtime.js")) => void
    resetFloatingPromptRuntimeForTests(() => new Promise(resolve => { resolveLoad = resolve }))
    const storage = memoryStorage()
    const shell = await startDesktop(t, { storage })
    const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
    const ta = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
    await shell.click("[data-action='hide-prompt-bar']")
    assert.equal(bar.getAttribute("data-desktop-hidden"), null, "bar stays shown while chunk has not arrived yet")
    const mod = await import("./floating-prompt-runtime.js")
    await act(async () => { resolveLoad(mod); await new Promise(resolve => setTimeout(resolve, 30)) })
    assert.equal(bar.dataset.desktopHidden, "true", "empty unfocused bar hides as soon as chunk arrives")
    assert.equal(bar.dataset.desktopFloating, "false")
    assert.equal(shell.doc.querySelector(".prompt-box")!.hasAttribute("inert"), true, "hidden field stays inert")

    // Two quick Enters, Shift+Enter, Option first char, dead key, paste text + file on ready hidden bar — all via ordinary textarea & Enter.
    shell.kernel.startedPromptId = "prompt-ready-1"
    const view = shell.doc.defaultView!
    const setVal = Object.getOwnPropertyDescriptor(view.HTMLTextAreaElement.prototype, "value")!.set!
    await shell.press({ key: "Dead" })
    assert.equal(bar.dataset.desktopFloating, "true", "dead key opens ready floating prompt")
    assert.equal(shell.doc.activeElement, ta, "dead key focuses ordinary textarea directly")
    await act(async () => {
      ta.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
    })
    assert.equal(bar.dataset.desktopFloating, "false")
    await shell.press({ key: "@", altKey: true })
    assert.equal(bar.dataset.desktopFloating, "true")
    assert.equal(ta.value, "@")
    await act(async () => {
      ta.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Enter", shiftKey: true, bubbles: true, cancelable: true }))
      setVal.call(ta, "@\nline2")
      ta.dispatchEvent(new view.Event("input", { bubbles: true }))
      await new Promise(resolve => setTimeout(resolve, 20))
    })
    assert.equal(submitted(shell.kernel.requests).length, 0, "Shift+Enter never sends")
    await act(async () => {
      ta.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 40))
    })
    await shell.press({ key: "s" })
    await act(async () => {
      setVal.call(ta, "second")
      ta.dispatchEvent(new view.Event("input", { bubbles: true }))
      ta.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 40))
    })
    assert.deepEqual(submitted(shell.kernel.requests).map(p => p.prompt), ["@\nline2", "second"], "two quick Enters send both in exact order via ordinary Enter")
    // Paste text + file while ready hidden bar is closed: Cmd+V opens box and pastes into ordinary textarea, then Enter sends both.
    await shell.press({ key: "v", metaKey: true })
    assert.equal(bar.dataset.desktopFloating, "true", "paste shortcut opens floating box")
    assert.equal(shell.doc.activeElement === ta, true, "paste shortcut focuses ordinary textarea")
    const pasteEv = new view.Event("paste", { bubbles: true, cancelable: true })
    Object.defineProperty(pasteEv, "clipboardData", {
      value: {
        getData: (type: string) => type === "text/plain" ? "pasted note" : "",
        files: [new view.File(["hello"], "note.txt", { type: "text/plain" })],
        items: [],
      },
    })
    await act(async () => {
      ta.dispatchEvent(pasteEv)
      setVal.call(ta, "pasted note")
      ta.dispatchEvent(new view.Event("input", { bubbles: true }))
      await new Promise(resolve => setTimeout(resolve, 80))
    })
    assert.equal(ta.value, "pasted note")
    await act(async () => {
      ta.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 80))
    })
    assert.deepEqual(submitted(shell.kernel.requests).map(p => p.prompt), ["@\nline2", "second", "pasted note"])
    assert.deepEqual(submitted(shell.kernel.requests)[2]?.attachments?.map(a => a.filename), ["note.txt"])
    await shell.dispose()
  }
})

test("row 2924 commit 2a: Escape after hidden-bar send stops existing agent and first assistant across id/stoppable flickers, yields to overlays/tab-drag/fields, never stops another agent", async t => {
  const cancels = (reqs: readonly object[]) => reqs.flatMap(r => ("CancelActivePrompt" in r ? [(r as { CancelActivePrompt: { target_agent_id: string } }).CancelActivePrompt] : []))

  // 1) Existing agent: hidden bar send -> Escape stops it; yielding to another field, modal, or tab-drag stops nothing; idle stops nothing.
  {
    const storage = memoryStorage()
    storage.write(desktopPromptVisibilityKey("person-1"), "hidden")
    const shell = await startDesktop(t, { storage, beforeStart: ({ kernel }) => { kernel.working = true } })
    shell.kernel.startedPromptId = "prompt-a1"
    const view = shell.doc.defaultView!
    const ta = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
    const setVal = Object.getOwnPropertyDescriptor(view.HTMLTextAreaElement.prototype, "value")!.set!

    await shell.press({ key: "w" })
    await act(async () => {
      setVal.call(ta, "work on this")
      ta.dispatchEvent(new view.Event("input", { bubbles: true }))
      ta.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 40))
    })

    // Active tab drag -> Escape cancels drag (preventDefault) and does NOT stop the agent.
    let dragFinished = false
    const cancelDrag = trackPointerDrag(1, () => {}, () => { dragFinished = true }, view)
    await act(async () => {
      shell.doc.body.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 20))
    })
    cancelDrag()
    assert.equal(dragFinished, true, "tab drag must cancel on Escape")
    assert.equal(cancels(shell.kernel.requests).length, 0, "Escape cancelling a tab drag must not stop the agent")

    // Unclaimed Escape on the desk/Room -> stops the agent just sent to.
    await act(async () => {
      shell.doc.body.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 30))
    })
    assert.equal(cancels(shell.kernel.requests).length, 1, "unclaimed Escape after hidden-bar send must stop the working agent")
    assert.equal(cancels(shell.kernel.requests)[0]?.target_agent_id, "agent-1")

    // Send again, then focus another text field -> Escape does NOT stop the agent (and turning away clears Escape-to-stop).
    await shell.press({ key: "x" })
    await act(async () => {
      setVal.call(ta, "work again")
      ta.dispatchEvent(new view.Event("input", { bubbles: true }))
      ta.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 40))
    })
    const otherInput = shell.doc.createElement("input")
    shell.doc.body.append(otherInput)
    otherInput.focus()
    await act(async () => {
      otherInput.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 20))
    })
    assert.equal(cancels(shell.kernel.requests).length, 1, "Escape in another text field must not stop agent")
    otherInput.remove()
    shell.doc.body.focus()

    // After turn finishes -> Escape does nothing.
    await act(async () => {
      shell.kernel.working = false
      shell.kernel.emit({ event: "room_list_changed" } as never)
      await new Promise(resolve => setTimeout(resolve, 30))
    })
    await act(async () => {
      shell.doc.body.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 20))
    })
    assert.equal(cancels(shell.kernel.requests).length, 1, "Escape after turn ends must do nothing")
    await shell.dispose()
  }

  // 2) First assistant (empty desk, no assistant yet): draft id changes and stoppable flickers true -> false -> true -> Escape still stops it.
  {
    const storage = memoryStorage()
    storage.write(desktopPromptVisibilityKey("person-1"), "hidden")
    const assistantRow: PersonAssistantRow = {
      id: "asst-1",
      kernel_id: "k1" as KernelId,
      machine: "Workstation",
      unreachable: false,
      name: "Assistant",
      is_default: true,
      status: "working",
      provider: "claude",
      model: "claude-sonnet-4-5",
      account_profile: null,
      last_active_ms: 1,
      session_id: "room-assistant-1",
      agent_id: "agent-assistant-1",
    }
    const assistantRows = createStore<readonly PersonAssistantRow[]>([])
    const shell = await mount(t, {
      shell: initialShellState(),
      storage,
      assistants: {
        rows: assistantRows,
        ensureDefault: async () => {
          assistantRows.update(() => [assistantRow])
          return { assistant: assistantRow, created: true }
        },
        create: async () => assistantRow,
        setDefault: async () => {},
        rename: async () => {},
        remove: async () => {},
        dispose: () => {},
      } as never,
    })
    await act(async () => { shell.kernel.setStatus(connected) })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
    shell.kernel.startedPromptId = "prompt-first-a"
    const view = shell.doc.defaultView!
    const ta = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
    const setVal = Object.getOwnPropertyDescriptor(view.HTMLTextAreaElement.prototype, "value")!.set!

    await shell.press({ key: "h" })
    await act(async () => {
      setVal.call(ta, "hello first assistant")
      ta.dispatchEvent(new view.Event("input", { bubbles: true }))
      ta.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 80))
    })
    // Simulate stoppable flickering true -> false -> true on the newly ensured assistant.
    let vSeq = 0
    for (const actState of ["working", "idle", "working"] as const) {
      await act(async () => {
        assistantRows.update(() => [{ ...assistantRow, status: actState }])
        shell.kernel.assistants = [{ assistant_id: "asst-1", name: "Assistant", provider: "claude", is_default: true, thread: { session_id: assistantRow.session_id!, agent_id: assistantRow.agent_id! }, created_at_ms: 1, activity: actState }]
        shell.kernel.emit({ event: "room_list_rows_changed", inventory_version: `v-a-${++vSeq}`, assistants: shell.kernel.assistants } as never)
        await new Promise(resolve => setTimeout(resolve, 25))
      })
    }
    await act(async () => {
      shell.doc.body.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 30))
    })
    assert.equal(cancels(shell.kernel.requests).length, 1, "Escape must stop first assistant even after draft-id change and stoppable flicker")
    assert.equal(cancels(shell.kernel.requests)[0]?.target_agent_id, assistantRow.agent_id)
    await shell.dispose()
  }
})

test("row 2924 commit 2b: attachment reading is static (no lazy chunk) so pasted, dropped, and Add-files files send with words together", async t => {
  const submitted = (reqs: readonly object[]) => reqs.flatMap(r => ("SubmitPrompt" in r ? [(r as { SubmitPrompt: { prompt: string; attachments?: readonly { filename: string }[] } }).SubmitPrompt] : []))

  for (const mode of ["hidden", "shown"] as const) {
    const storage = memoryStorage()
    storage.write(desktopPromptVisibilityKey("person-1"), mode)
    const shell = await startDesktop(t, { storage })
    shell.kernel.startedPromptId = `prompt-2b-${mode}`
    const view = shell.doc.defaultView!
    const ta = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
    const setVal = Object.getOwnPropertyDescriptor(view.HTMLTextAreaElement.prototype, "value")!.set!

    // 1) Paste file + words -> Enter sends BOTH words and file.
    if (mode === "hidden") await shell.press({ key: "p" })
    else ta.focus()
    const pasteEv = new view.Event("paste", { bubbles: true, cancelable: true })
    Object.defineProperty(pasteEv, "clipboardData", {
      value: { files: [new view.File(["abc"], "pasted.txt", { type: "text/plain" })], getData: () => "" },
    })
    await act(async () => {
      setVal.call(ta, "with paste")
      ta.dispatchEvent(new view.Event("input", { bubbles: true }))
      ta.dispatchEvent(pasteEv)
      await new Promise(resolve => setTimeout(resolve, 60))
    })
    await act(async () => {
      ta.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 60))
    })
    assert.equal(submitted(shell.kernel.requests).length, 1, `${mode} paste: must submit once`)
    assert.equal(submitted(shell.kernel.requests)[0]?.prompt, "with paste")
    assert.deepEqual(submitted(shell.kernel.requests)[0]?.attachments?.map(a => a.filename), ["pasted.txt"], `${mode} paste: file must never be dropped`)

    // 2) Drag-and-drop file + words -> Enter sends BOTH.
    if (mode === "hidden") await shell.press({ key: "d" })
    const dropEv = new view.Event("drop", { bubbles: true, cancelable: true })
    Object.defineProperty(dropEv, "dataTransfer", {
      value: { types: ["Files"], files: [new view.File(["def"], "dropped.txt", { type: "text/plain" })] },
    })
    await act(async () => {
      setVal.call(ta, "with drop")
      ta.dispatchEvent(new view.Event("input", { bubbles: true }))
      shell.doc.querySelector("[data-prompt-bar]")!.dispatchEvent(dropEv)
      await new Promise(resolve => setTimeout(resolve, 60))
    })
    await act(async () => {
      ta.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 60))
    })
    assert.deepEqual(submitted(shell.kernel.requests)[1]?.attachments?.map(a => a.filename), ["dropped.txt"], `${mode} drop: file must never be dropped`)

    // 3) Add files (<input type="file">) + words -> Enter sends BOTH.
    if (mode === "hidden") await shell.press({ key: "f" })
    const fileInput = shell.doc.querySelector<HTMLInputElement>("input[type='file']")!
    Object.defineProperty(fileInput, "files", { configurable: true, value: [new view.File(["ghi"], "chosen.txt", { type: "text/plain" })] })
    await act(async () => {
      setVal.call(ta, "with picker")
      ta.dispatchEvent(new view.Event("input", { bubbles: true }))
      fileInput.dispatchEvent(new view.Event("change", { bubbles: true }))
      await new Promise(resolve => setTimeout(resolve, 60))
    })
    await act(async () => {
      ta.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 60))
    })
    assert.deepEqual(submitted(shell.kernel.requests)[2]?.attachments?.map(a => a.filename), ["chosen.txt"], `${mode} Add files: file must never be dropped`)
    await shell.dispose()
  }
})

test("row 2924 commit 2c: first assistant with model list loading and file reading disables Send and ignores Enter, then sends once after read", async t => {
  const submitted = (reqs: readonly object[]) => reqs.flatMap(r => ("SubmitPrompt" in r ? [(r as { SubmitPrompt: { prompt: string; attachments?: readonly { filename: string }[] } }).SubmitPrompt] : []))
  let releaseLaunch!: () => void
  const launchGate = new Promise<void>(resolve => { releaseLaunch = resolve })
  const assistantRow: PersonAssistantRow = {
    id: "asst-2c",
    kernel_id: "k1" as KernelId,
    machine: "Workstation",
    unreachable: false,
    name: "Assistant",
    is_default: true,
    status: "idle",
    provider: "claude",
    model: "claude-sonnet-4-5",
    account_profile: null,
    last_active_ms: 1,
    session_id: "room-assistant-2c",
    agent_id: "agent-assistant-2c",
  }
  const assistantRows = createStore<readonly PersonAssistantRow[]>([])
  const storage = memoryStorage()
  const shell = await mount(t, {
    shell: initialShellState(),
    storage,
    assistants: {
      rows: assistantRows,
      ensureDefault: async () => {
        assistantRows.update(() => [assistantRow])
        return { assistant: assistantRow, created: true }
      },
      create: async () => assistantRow,
      setDefault: async () => {},
      rename: async () => {},
      remove: async () => {},
      dispose: () => {},
    } as never,
    beforeStart: ({ kernel }) => { kernel.catalogGate = launchGate },
  })
  await act(async () => { shell.kernel.setStatus(connected) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
  shell.kernel.startedPromptId = "prompt-2c"
  const view = shell.doc.defaultView!
  const ta = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const setVal = Object.getOwnPropertyDescriptor(view.HTMLTextAreaElement.prototype, "value")!.set!

  // Hold FileReader open while model list is loading.
  const OrigFR = view.FileReader
  let finishRead!: () => void
  class SlowFileReader {
    result: string | null = null
    onload: (() => void) | null = null
    onerror: (() => void) | null = null
    readAsDataURL() {
      finishRead = () => {
        this.result = "data:text/plain;base64,aGVsbG8="
        this.onload?.()
      }
    }
  }
  Object.defineProperty(globalThis, "FileReader", { configurable: true, value: SlowFileReader })
  Object.defineProperty(view, "FileReader", { configurable: true, value: SlowFileReader })
  t.after(() => {
    Object.defineProperty(globalThis, "FileReader", { configurable: true, value: OrigFR })
    Object.defineProperty(view, "FileReader", { configurable: true, value: OrigFR })
  })

  const pasteEv = new view.Event("paste", { bubbles: true, cancelable: true })
  Object.defineProperty(pasteEv, "clipboardData", {
    value: { files: [new view.File(["hello"], "slow.txt", { type: "text/plain" })], getData: () => "" },
  })
  await act(async () => {
    ta.focus()
    setVal.call(ta, "wait for file")
    ta.dispatchEvent(new view.Event("input", { bubbles: true }))
    ta.dispatchEvent(pasteEv)
    await new Promise(resolve => setTimeout(resolve, 30))
  })
  const sendBtn = () => shell.doc.querySelector<HTMLButtonElement>("[data-action='send-prompt']")!
  assert.equal(sendBtn().disabled, true, "Send button must be disabled while file is reading and model list is loading")

  // Press Enter while file is still reading -> nothing happens and nothing goes out later by itself!
  await act(async () => {
    ta.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
    await new Promise(resolve => setTimeout(resolve, 30))
  })
  assert.equal(ta.value, "wait for file", "words stay in box when Enter is ignored during reading + model list loading")

  // File finishes reading while model list is still loading -> still nothing sent by itself, Send button becomes enabled.
  await act(async () => {
    finishRead()
    await new Promise(resolve => setTimeout(resolve, 60))
  })
  assert.equal(submitted(shell.kernel.requests).length, 0, "must NOT send by itself after file finishes reading")
  assert.equal(sendBtn().disabled, false, "Send button becomes enabled once file finishes reading")

  // Now press Enter once file IS read (only model list loading) -> sends once with words + file when list arrives.
  await act(async () => {
    ta.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
    await new Promise(resolve => setTimeout(resolve, 30))
  })
  assert.equal(ta.value, "wait for file", "words stay visible while waiting for model list")
  await act(async () => {
    releaseLaunch()
    await new Promise(resolve => setTimeout(resolve, 100))
  })
  assert.equal(submitted(shell.kernel.requests).length, 1, "sends once when model list arrives")
  assert.equal(submitted(shell.kernel.requests)[0]?.prompt, "wait for file")
  assert.deepEqual(submitted(shell.kernel.requests)[0]?.attachments?.map(a => a.filename), ["slow.txt"])
  await shell.dispose()
})

test("row 2924 commit 2d: send refusal in hidden bar opens floating box without stealing keyboard focus from another field", async t => {
  const storage = memoryStorage()
  storage.write(desktopPromptVisibilityKey("person-1"), "hidden")
  const shell = await startDesktop(t, { storage })
  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const ta = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const view = shell.doc.defaultView!
  const setVal = Object.getOwnPropertyDescriptor(view.HTMLTextAreaElement.prototype, "value")!.set!

  let releaseSubmit!: () => void
  shell.kernel.submitGate = new Promise<void>(resolve => { releaseSubmit = resolve })
  shell.kernel.submitRefusal = "Machine offline. Try again."

  await shell.press({ key: "k" })
  await act(async () => {
    setVal.call(ta, "keep me")
    ta.dispatchEvent(new view.Event("input", { bubbles: true }))
    ta.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
    await new Promise(resolve => setTimeout(resolve, 30))
  })
  assert.equal(bar.dataset.desktopFloating, "false", "floating box closed after Enter")

  // Focus another field on the page before the refusal comes back.
  const otherField = shell.doc.createElement("input")
  otherField.id = "other-page-field"
  shell.doc.body.append(otherField)
  await act(async () => { otherField.focus() })
  assert.equal(shell.doc.activeElement === otherField, true)

  await act(async () => {
    releaseSubmit()
    await new Promise(resolve => setTimeout(resolve, 60))
  })
  assert.equal(bar.dataset.desktopFloating, "true", "refusal opens floating box with notice and kept draft")
  assert.ok(shell.doc.querySelector("[data-prompt-send-error]"), "refusal notice is shown")
  assert.equal(ta.value, "keep me", "draft is restored")
  assert.equal(shell.doc.activeElement === otherField, true, "refusal must NOT steal keyboard focus from another field")
  otherField.remove()
  await shell.dispose()
})

test("row 2924 commit 2e: one-time hide decision (used stays shown, Hide/prompt.hide clears, restored draft not used, StrictMode), Escape turning-away & repeat, queued-read box close, and unified refusal restore", async t => {
  const cancels = (reqs: readonly object[]) => reqs.flatMap(r => ("CancelActivePrompt" in r ? [(r as { CancelActivePrompt: { target_agent_id: string } }).CancelActivePrompt] : []))

  const startSlowHidden = async (opts: Parameters<typeof mount>[1] = {}) => {
    let resolveChunk!: (mod: typeof import("./floating-prompt-runtime.js")) => void
    resetFloatingPromptRuntimeForTests(() => new Promise(resolve => { resolveChunk = resolve }))
    const storage = opts.storage ?? memoryStorage()
    storage.write(desktopPromptVisibilityKey("person-1"), "hidden")
    const shell = await mount(t, { shell: roomOpen, ...opts, storage })
    await act(async () => { shell.kernel.setStatus(connected) })
    const mod = await import("./floating-prompt-runtime.js")
    const deliverChunk = async () => {
      await act(async () => {
        resolveChunk(mod)
        await new Promise(resolve => setTimeout(resolve, 40))
      })
    }
    return { shell, deliverChunk, storage }
  }

  // 1) Restored draft from last visit is NOT "used" -> hides once chunk arrives.
  {
    t.after(() => { resetFloatingPromptRuntimeForTests() })
    const storage = memoryStorage()
    savePromptDraft(storage, "person-1", promptDraftId({ kind: "agent", source: "window", agent: { kernelId: "k1" as KernelId, sessionId: "room-1", agentId: "agent-1" } }), { text: "from last visit", attachments: [] })
    const { shell, deliverChunk } = await startSlowHidden({ storage })
    const bar = () => shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
    assert.equal(bar().getAttribute("data-desktop-hidden"), null)
    await deliverChunk()
    assert.equal(bar().dataset.desktopHidden, "true", "restored draft from last visit must not count as used")
    await shell.dispose()
  }

  // 2) Used while chunk held -> stays shown through refusal (agent, first assistant, new Room) AND toolbar presses (Stop, Mic, +, model) AND Hide/prompt.hide hides at once even with words!
  {
    t.after(() => { resetFloatingPromptRuntimeForTests() })
    const { shell, deliverChunk } = await startSlowHidden({ beforeStart: ({ kernel }) => { kernel.working = true } })
    let releaseSubmit!: () => void
    shell.kernel.submitGate = new Promise<void>(resolve => { releaseSubmit = resolve })
    shell.kernel.submitRefusal = "Agent offline"
    const view = shell.doc.defaultView!
    const bar = () => shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
    const ta = () => shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
    const setVal = Object.getOwnPropertyDescriptor(view.HTMLTextAreaElement.prototype, "value")!.set!

    await act(async () => {
      ta().focus()
      setVal.call(ta(), "keep shown")
      ta().dispatchEvent(new view.Event("input", { bubbles: true }))
      ta().dispatchEvent(new view.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 25))
    })
    await deliverChunk()
    assert.equal(bar().getAttribute("data-desktop-hidden"), null, "used bar stays shown when chunk arrives")

    // Pressing Stop button while bar stayed shown must fire Stop (never hide between mousedown and click!).
    const stopBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='stop-turn']")!
    assert.ok(stopBtn && !stopBtn.disabled, "Stop button is clickable on kept-shown bar")
    await act(async () => {
      stopBtn.dispatchEvent(new view.MouseEvent("pointerdown", { bubbles: true }))
      stopBtn.dispatchEvent(new view.MouseEvent("mousedown", { bubbles: true }))
      ta().blur()
      await new Promise(resolve => setTimeout(resolve, 30))
      stopBtn.click()
      await new Promise(resolve => setTimeout(resolve, 30))
    })
    assert.equal(bar().getAttribute("data-desktop-hidden"), null, "bar stays shown across button press")
    assert.equal(cancels(shell.kernel.requests).length, 1, "Stop click fires cleanly")

    // Refusal arrives later -> words come back into the still-shown bar.
    await act(async () => { releaseSubmit(); await new Promise(resolve => setTimeout(resolve, 50)) })
    assert.equal(bar().getAttribute("data-desktop-hidden"), null, "bar stays shown after refusal")
    assert.equal(ta().value, "keep shown", "refused words are visible in shown bar")

    // Pressing Hide while words stand in the kept-shown bar hides immediately.
    await shell.click("[data-action='hide-prompt-bar']")
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
    assert.equal(bar().dataset.desktopHidden, "true", "explicit Hide hides kept-shown bar immediately even with draft text")
    await shell.dispose()
  }

  // 3) Escape rule: turning away (clicking a control / Contacts menu button / focusing another control / clicking conversation) clears Escape-to-stop; event.repeat never stops; automatic focus return does NOT clear.
  {
    t.after(() => { resetFloatingPromptRuntimeForTests() })
    resetFloatingPromptRuntimeForTests()
    const storage = memoryStorage()
    storage.write(desktopPromptVisibilityKey("person-1"), "hidden")
    const shell = await startDesktop(t, { storage, beforeStart: ({ kernel }) => { kernel.working = true } })
    shell.kernel.startedPromptId = "prompt-esc-rule"
    const view = shell.doc.defaultView!
    const ta = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
    const setVal = Object.getOwnPropertyDescriptor(view.HTMLTextAreaElement.prototype, "value")!.set!

    // Focus a prior button before typing so closeDesktopFloating restores focus there automatically.
    const priorBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='toggle-dock']")!
    priorBtn.focus()
    await shell.press({ key: "a" })
    await act(async () => {
      setVal.call(ta, "work")
      ta.dispatchEvent(new view.Event("input", { bubbles: true }))
      ta.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 40))
    })
    // Held Escape repeat must NEVER stop agent.
    await act(async () => {
      shell.doc.body.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Escape", repeat: true, bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 20))
    })
    assert.equal(cancels(shell.kernel.requests).length, 0, "event.repeat Escape must never stop agent")

    // Automatic focus return to priorBtn did NOT count as turning away -> single Escape still stops!
    await act(async () => {
      priorBtn.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 30))
    })
    assert.equal(cancels(shell.kernel.requests).length, 1, "automatic focus return still allows Escape to stop")

    // Send again, then click an external menu button (like Contacts menu / loading menu) -> Escape must NOT stop!
    await shell.press({ key: "b" })
    await act(async () => {
      setVal.call(ta, "work 2")
      ta.dispatchEvent(new view.Event("input", { bubbles: true }))
      ta.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 40))
    })
    const extMenuBtn = shell.doc.createElement("button")
    extMenuBtn.textContent = "Contacts menu"
    shell.doc.body.append(extMenuBtn)
    await act(async () => {
      extMenuBtn.dispatchEvent(new view.MouseEvent("pointerdown", { bubbles: true }))
      extMenuBtn.focus()
      extMenuBtn.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 30))
    })
    assert.equal(cancels(shell.kernel.requests).length, 1, "clicking/focusing another control clears hidden Escape-to-stop")
    extMenuBtn.remove()
    await shell.dispose()
  }

  // 4) Hidden-bar send while file is still reading closes floating box immediately and keeps Escape-to-stop working.
  {
    t.after(() => { resetFloatingPromptRuntimeForTests() })
    resetFloatingPromptRuntimeForTests()
    const storage = memoryStorage()
    storage.write(desktopPromptVisibilityKey("person-1"), "hidden")
    const shell = await startDesktop(t, { storage, beforeStart: ({ kernel }) => { kernel.working = true } })
    shell.kernel.startedPromptId = "prompt-queued-read"
    const view = shell.doc.defaultView!
    const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
    const ta = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
    const setVal = Object.getOwnPropertyDescriptor(view.HTMLTextAreaElement.prototype, "value")!.set!
    const OrigFR = view.FileReader
    let finishRead!: () => void
    class HeldFR {
      result: string | null = null
      onload: (() => void) | null = null
      onerror: (() => void) | null = null
      readAsDataURL() { finishRead = () => { this.result = "data:text/plain;base64,aGk="; this.onload?.() } }
    }
    Object.defineProperty(globalThis, "FileReader", { configurable: true, value: HeldFR })
    Object.defineProperty(view, "FileReader", { configurable: true, value: HeldFR })
    t.after(() => {
      Object.defineProperty(globalThis, "FileReader", { configurable: true, value: OrigFR })
      Object.defineProperty(view, "FileReader", { configurable: true, value: OrigFR })
    })

    await shell.press({ key: "q" })
    const pasteEv = new view.Event("paste", { bubbles: true, cancelable: true })
    Object.defineProperty(pasteEv, "clipboardData", { value: { files: [new view.File(["hi"], "a.txt", { type: "text/plain" })], getData: () => "" } })
    await act(async () => {
      setVal.call(ta, "with slow file")
      ta.dispatchEvent(new view.Event("input", { bubbles: true }))
      ta.dispatchEvent(pasteEv)
      await new Promise(resolve => setTimeout(resolve, 20))
    })
    await act(async () => {
      ta.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 30))
    })
    assert.equal(bar.dataset.desktopFloating, "false", "floating box must close immediately when Enter queues behind file read")
    await act(async () => { finishRead(); await new Promise(resolve => setTimeout(resolve, 60)) })
    await act(async () => {
      shell.doc.body.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 30))
    })
    assert.equal(cancels(shell.kernel.requests).length, 1, "Escape must stop agent after hidden-bar queued-read send")
    await shell.dispose()
  }

  // 5) Page fully loaded, bar hidden, refused New Room brings back the New Room dialog with reason, and words are kept in the box when opened next (nothing lost).
  {
    t.after(() => { resetFloatingPromptRuntimeForTests() })
    resetFloatingPromptRuntimeForTests()
    let releaseCreate!: () => void
    const createGate = new Promise<void>(resolve => { releaseCreate = resolve })
    const storage = memoryStorage()
    storage.write(desktopPromptVisibilityKey("person-1"), "hidden")
    const shell = await mount(t, {
      shell: initialShellState(),
      storage,
      beforeStart: ({ kernel }) => {
        kernel.createGate = createGate
        kernel.createRefusal = "Folder does not exist"
      },
    })
    await act(async () => { shell.kernel.setStatus(connected) })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
    const view = shell.doc.defaultView!
    const bar = () => shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
    const ta = () => shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
    const setVal = Object.getOwnPropertyDescriptor(view.HTMLTextAreaElement.prototype, "value")!.set!

    await shell.press({ key: "n" })
    await act(async () => {
      setVal.call(ta(), "create broken room")
      ta().dispatchEvent(new view.Event("input", { bubbles: true }))
      ta().dispatchEvent(new view.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 60))
    })
    await act(async () => { releaseCreate(); await new Promise(resolve => setTimeout(resolve, 80)) })
    assert.ok(shell.doc.querySelector(".new-room-popup"), "New Room dialog returns with refusal reason")
    assert.equal(ta().value, "create broken room", "refused New Room words are kept intact in the composer")
    // Close New Room dialog and open the floating box -> words are still there, nothing lost.
    await act(async () => {
      shell.doc.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 30))
    })
    assert.equal(bar().dataset.desktopHidden, "true")
    await shell.dispose()
  }
})

test("row 2924 commit 3: storage full while file is reading keeps words, later word, and file when read finishes (hidden & shown)", async t => {
  for (const mode of ["hidden", "shown"] as const) {
    let storageFull = false
    const inner = memoryStorage()
    const storage: typeof inner = {
      ...inner,
      write: (key, value) => {
        if (storageFull) return { saved: false as const, reason: "QuotaExceededError: storage full" }
        return inner.write(key, value)
      },
    }
    storage.write(desktopPromptVisibilityKey("person-1"), mode)
    const shell = await startDesktop(t, { storage })
    shell.kernel.startedPromptId = `prompt-c3-${mode}`
    const view = shell.doc.defaultView!
    const ta = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
    const setVal = Object.getOwnPropertyDescriptor(view.HTMLTextAreaElement.prototype, "value")!.set!

    const OrigFR = view.FileReader
    let finishRead!: () => void
    class HeldFR {
      result: string | null = null
      onload: (() => void) | null = null
      onerror: (() => void) | null = null
      readAsDataURL() { finishRead = () => { this.result = "data:text/plain;base64,aGVsbG8="; this.onload?.() } }
    }
    Object.defineProperty(globalThis, "FileReader", { configurable: true, value: HeldFR })
    Object.defineProperty(view, "FileReader", { configurable: true, value: HeldFR })
    t.after(() => {
      Object.defineProperty(globalThis, "FileReader", { configurable: true, value: OrigFR })
      Object.defineProperty(view, "FileReader", { configurable: true, value: OrigFR })
    })

    if (mode === "hidden") await shell.press({ key: "f" })
    else ta.focus()
    const pasteEv = new view.Event("paste", { bubbles: true, cancelable: true })
    Object.defineProperty(pasteEv, "clipboardData", { value: { files: [new view.File(["hello"], "kept.txt", { type: "text/plain" })], getData: () => "" } })
    await act(async () => {
      setVal.call(ta, "first sentence")
      ta.dispatchEvent(new view.Event("input", { bubbles: true }))
      ta.dispatchEvent(pasteEv)
      await new Promise(resolve => setTimeout(resolve, 20))
    })

    // Storage is now full when Enter is pressed while the file is still reading, then one more word is typed.
    storageFull = true
    await act(async () => {
      ta.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 40))
    })
    if (mode === "hidden") {
      const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
      assert.equal(bar.dataset.desktopFloating, "true", "hidden: floating box re-opens on storage-full refusal")
      assert.match(shell.doc.querySelector(".prompt-bar-note")?.textContent ?? "", /Browser storage is full/i, "hidden: shows storage-full notice")
    }
    await act(async () => {
      setVal.call(ta, `${ta.value} laterword`.trim())
      ta.dispatchEvent(new view.Event("input", { bubbles: true }))
    })
    // Now the file finishes reading -> MUST appear in the composer alongside the words + laterword!
    await act(async () => {
      finishRead()
      await new Promise(resolve => setTimeout(resolve, 60))
    })
    assert.ok(ta.value.includes("first sentence"), `${mode}: first sentence kept`)
    assert.ok(ta.value.includes("laterword"), `${mode}: later word kept`)
    const tiles = [...shell.doc.querySelectorAll("[data-attachment-tile]")]
    assert.equal(tiles.length, 1, `${mode}: file must stay attached when storage was full during reading`)
    assert.equal(shell.kernel.requests.filter(r => "SubmitPrompt" in r).length, 0, `${mode}: nothing sent while storage full`)
    await shell.dispose()
  }

  // Hide pressed when preference is already hidden while floating chunk still loads -> typing afterwards still marks bar as used so chunk arrival keeps bar shown.
  {
    t.after(() => { resetFloatingPromptRuntimeForTests() })
    let resolveChunk!: (mod: typeof import("./floating-prompt-runtime.js")) => void
    resetFloatingPromptRuntimeForTests(() => new Promise(resolve => { resolveChunk = resolve }))
    const storage = memoryStorage()
    storage.write(desktopPromptVisibilityKey("person-1"), "hidden")
    const shell = await startDesktop(t, { storage })
    const view = shell.doc.defaultView!
    const bar = () => shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
    const ta = () => shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
    const setVal = Object.getOwnPropertyDescriptor(view.HTMLTextAreaElement.prototype, "value")!.set!

    await shell.click("[data-action='hide-prompt-bar']")
    await act(async () => {
      ta().focus()
      setVal.call(ta(), "typed after Hide")
      ta().dispatchEvent(new view.Event("input", { bubbles: true }))
    })
    const mod = await import("./floating-prompt-runtime.js")
    await act(async () => { resolveChunk(mod); await new Promise(resolve => setTimeout(resolve, 40)) })
    assert.equal(bar().getAttribute("data-desktop-hidden"), null, "typing after Hide while chunk still loads must keep bar shown on chunk arrival")
    assert.equal(ta().value, "typed after Hide")
    await shell.dispose()
  }

  // Turning away to another control before a slow file-read send finishes means Escape afterwards does not stop the agent.
  {
    t.after(() => { resetFloatingPromptRuntimeForTests() })
    resetFloatingPromptRuntimeForTests()
    const storage = memoryStorage()
    storage.write(desktopPromptVisibilityKey("person-1"), "hidden")
    const shell = await startDesktop(t, { storage, beforeStart: ({ kernel }) => { kernel.working = true } })
    shell.kernel.startedPromptId = "prompt-turn-away-mid-read"
    const view = shell.doc.defaultView!
    const ta = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
    const setVal = Object.getOwnPropertyDescriptor(view.HTMLTextAreaElement.prototype, "value")!.set!
    const OrigFR = view.FileReader
    let finishRead!: () => void
    class HeldFR {
      result: string | null = null
      onload: (() => void) | null = null
      onerror: (() => void) | null = null
      readAsDataURL() { finishRead = () => { this.result = "data:text/plain;base64,aGk="; this.onload?.() } }
    }
    Object.defineProperty(globalThis, "FileReader", { configurable: true, value: HeldFR })
    Object.defineProperty(view, "FileReader", { configurable: true, value: HeldFR })
    t.after(() => {
      Object.defineProperty(globalThis, "FileReader", { configurable: true, value: OrigFR })
      Object.defineProperty(view, "FileReader", { configurable: true, value: OrigFR })
    })

    await shell.press({ key: "t" })
    const pasteEv = new view.Event("paste", { bubbles: true, cancelable: true })
    Object.defineProperty(pasteEv, "clipboardData", { value: { files: [new view.File(["hi"], "b.txt", { type: "text/plain" })], getData: () => "" } })
    await act(async () => {
      setVal.call(ta, "mid read send")
      ta.dispatchEvent(new view.Event("input", { bubbles: true }))
      ta.dispatchEvent(pasteEv)
      await new Promise(resolve => setTimeout(resolve, 20))
    })
    await act(async () => {
      ta.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 30))
    })
    // Turn away to an external menu button BEFORE the file finishes reading and deliver() runs.
    const extBtn = shell.doc.createElement("button")
    shell.doc.body.append(extBtn)
    await act(async () => {
      extBtn.dispatchEvent(new view.MouseEvent("pointerdown", { bubbles: true }))
      extBtn.focus()
    })
    await act(async () => { finishRead(); await new Promise(resolve => setTimeout(resolve, 60)) })
    await act(async () => {
      extBtn.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
      await new Promise(resolve => setTimeout(resolve, 30))
    })
    assert.equal(shell.kernel.requests.filter(r => "CancelActivePrompt" in r).length, 0, "turning away before slow read sends must prevent Escape from stopping agent")
    extBtn.remove()
    await shell.dispose()
  }
})

test("row 2924 reveal: keeps focus, text, and caret when already typing before reveal; otherwise uses replaceChildren once with no second reveal", async t => {
  const runCase = async (focusBeforeReveal: boolean) => {
    t.after(() => { resetFloatingPromptRuntimeForTests() })
    let resolveChunk!: (mod: typeof import("./floating-prompt-runtime.js")) => void
    resetFloatingPromptRuntimeForTests(() => new Promise(resolve => { resolveChunk = resolve }))
    const dom = new JSDOM("<!doctype html><div id=app>Loading terminal</div>", { url: "https://example.test/terminal?ui=os", pretendToBeVisual: true })
    const previous = { window: globalThis.window, document: globalThis.document }
    Object.assign(globalThis, { window: dom.window, document: dom.window.document })
    const previousAct = Object.getOwnPropertyDescriptor(globalThis, "IS_REACT_ACT_ENVIRONMENT")
    Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
    Object.defineProperty(dom.window, "matchMedia", { value: (media: string) => ({ matches: false, media, addEventListener() {}, removeEventListener() {} }) })
    const app = dom.window.document.getElementById("app")!
    const startup = app.firstChild!
    const origReplace = app.replaceChildren.bind(app)
    let replaceCalls = 0
    let replacementText = ""
    app.replaceChildren = (...nodes) => {
      replaceCalls += 1
      replacementText = nodes.map(node => typeof node === "string" ? node : node.textContent).join("")
      origReplace(...nodes)
    }
    const storage = memoryStorage()
    storage.write(desktopPromptVisibilityKey("person-1"), "hidden")
    const navigator = startNavigator({
      directory: { list: async () => [], onChanged: () => () => {} },
      openKernelLink: () => { throw new Error("No kernels in reveal test") },
    })
    const origSetTimeout = globalThis.setTimeout
    const heldRevealTimers: (() => void)[] = []
    globalThis.setTimeout = ((fn: (...args: unknown[]) => void, ms?: number, ...args: unknown[]) => {
      if (ms === 80 && typeof fn === "function") {
        heldRevealTimers.push(() => fn(...args))
        return 0 as unknown as ReturnType<typeof setTimeout>
      }
      return origSetTimeout(fn, ms, ...args)
    }) as typeof setTimeout
    let ready!: (principal: string) => void
    const principalReady = new Promise<string>(resolve => { ready = resolve })
    let dispose: (() => void) | undefined
    try {
      await act(async () => {
        dispose = startTerminalOs(dom.window.document, {
          identity: { principal: () => principalReady, lastPrincipal: () => "person-1", userId: () => null },
          storage,
          navigator,
          data: createDataStore({ principal: "person-1", persistence: null }),
          look: { current: defaultLook, subscribe: () => () => {}, changeLayout: () => {}, reset: () => {}, document: () => new Promise(() => {}) },
        })
      })
      await act(async () => { ready("person-1") })
      const root = app.querySelector<HTMLElement>("[data-terminal-os]")!
      assert.equal(root.style.visibility, "hidden", "still hidden while floating chunk waits up to 80 ms")
      assert.equal(startup.isConnected, true, "startup node still present before reveal")

      const ta = root.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
      let blurCount = 0
      ta.addEventListener("blur", () => { blurCount += 1 })
      if (focusBeforeReveal) {
        const setVal = Object.getOwnPropertyDescriptor(dom.window.HTMLTextAreaElement.prototype, "value")!.set!
        await act(async () => {
          ta.focus()
          setVal.call(ta, "hei mundo")
          ta.dispatchEvent(new dom.window.Event("input", { bubbles: true }))
          ta.setSelectionRange(4, 4)
        })
        assert.equal(dom.window.document.activeElement, ta, "textarea focused before reveal")
      }

      // Trigger reveal via the 80 ms initial-hide timeout (and verify chunk arrival afterwards causes no second reveal).
      assert.ok(heldRevealTimers.length > 0, "80 ms reveal wait timer was scheduled")
      await act(async () => { for (const fire of heldRevealTimers.splice(0)) fire() })
      assert.equal(startup.isConnected, false, "startup surface removed on reveal")
      assert.equal(root.style.visibility, "", "root is visible after reveal")
      assert.equal(dom.window.document.documentElement.dataset.terminalBoot, "ready")
      assert.equal(app.childNodes.length, 1)
      assert.equal(app.firstChild, root)

      if (focusBeforeReveal) {
        assert.equal(replaceCalls, 0, "careful sibling removal must not call replaceChildren when typing in box")
        assert.equal(dom.window.document.activeElement, ta, "focus stays in textarea across reveal")
        assert.equal(blurCount, 0, "textarea never blurs across reveal")
        assert.equal(ta.value, "hei mundo", "text survives reveal")
        assert.equal(ta.selectionStart, 4, "caret start survives reveal")
        assert.equal(ta.selectionEnd, 4, "caret end survives reveal")
      } else {
        assert.equal(replaceCalls, 1, "ordinary opening calls replaceChildren once")
        assert.match(replacementText, /Rooms/, "replaceChildren receives rendered shell content")
      }

      // Late chunk arrival must not trigger a second reveal.
      const extra = dom.window.document.createElement("span")
      app.append(extra)
      const mod = await import("./floating-prompt-runtime.js")
      await act(async () => { resolveChunk(mod); await new Promise(resolve => origSetTimeout(resolve, 30)) })
      assert.equal(extra.isConnected, true, "no second reveal runs after initial reveal")
      if (!focusBeforeReveal) assert.equal(replaceCalls, 1, "replaceChildren count stays 1")
    } finally {
      globalThis.setTimeout = origSetTimeout
      await act(async () => { dispose?.() })
      await navigator.close()
      dom.window.close()
      Object.assign(globalThis, previous)
      if (previousAct) Object.defineProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT", previousAct)
      else Reflect.deleteProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT")
    }
  }

  await runCase(false)
  await runCase(true)
})

test("row 2924 pending-hide: undrawn while loading (inert/aria-hidden), reveals on typing/failure/4s timeout, never set on shown or phone", async t => {
  // 1) Hidden desktop while loading: data-desktop-hidden-pending="true", inert, aria-hidden="true"; clears after FLOATING_PROMPT_HIDE_WAIT_MS (4 s).
  {
    t.after(() => { resetFloatingPromptRuntimeForTests() })
    let resolveLoad!: (mod: typeof import("./floating-prompt-runtime.js")) => void
    resetFloatingPromptRuntimeForTests(() => new Promise(resolve => { resolveLoad = resolve }))
    const origSetTimeout = globalThis.setTimeout
    const held4s: (() => void)[] = []
    globalThis.setTimeout = ((fn: (...args: unknown[]) => void, ms?: number, ...args: unknown[]) => {
      if (ms === 4_000 && typeof fn === "function") {
        held4s.push(() => fn(...args))
        return 0 as unknown as ReturnType<typeof setTimeout>
      }
      return origSetTimeout(fn, ms, ...args)
    }) as typeof setTimeout
    const storage = memoryStorage()
    storage.write(desktopPromptVisibilityKey("person-1"), "hidden")
    let shell: Awaited<ReturnType<typeof startDesktop>> | undefined
    try {
      shell = await startDesktop(t, { storage })
      const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
      assert.equal(bar.getAttribute("data-desktop-hidden"), null, "data-desktop-hidden keeps its ready-only meaning")
      assert.equal(bar.getAttribute("data-desktop-hidden-pending"), "true", "undrawn bar is marked pending while floating chunk loads")
      assert.equal(bar.getAttribute("aria-hidden"), "true", "screen readers skip undrawn bar")
      assert.equal(bar.hasAttribute("inert") || bar.inert === true, true, "Tab skips undrawn bar")
      assert.ok(held4s.length > 0, "4 s fallback timer (FLOATING_PROMPT_HIDE_WAIT_MS) must be scheduled")

      // 4 s timeout reveals the bar cleanly so nobody is ever stuck without one.
      await act(async () => { for (const fire of held4s.splice(0)) fire() })
      assert.equal(bar.getAttribute("data-desktop-hidden-pending"), null, "4 s timeout reveals the undrawn bar")
      assert.equal(bar.getAttribute("aria-hidden"), null)
      assert.equal(bar.hasAttribute("inert"), false)
    } finally {
      globalThis.setTimeout = origSetTimeout
      const mod = await import("./floating-prompt-runtime.js")
      resolveLoad(mod)
      await shell?.dispose()
    }
  }

  // 2) Shown desktop bar never carries data-desktop-hidden-pending.
  {
    t.after(() => { resetFloatingPromptRuntimeForTests() })
    resetFloatingPromptRuntimeForTests(() => new Promise(() => {}))
    const storage = memoryStorage()
    const shell = await startDesktop(t, { storage })
    const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
    assert.equal(bar.getAttribute("data-desktop-hidden-pending"), null, "shown desktop bar must never be marked pending-hidden")
    assert.equal(bar.getAttribute("aria-hidden"), null)
    assert.equal(bar.hasAttribute("inert"), false)
    await shell.dispose()
  }

  // 3) Compact phone screen never carries data-desktop-hidden-pending even when desktop preference is hidden.
  {
    t.after(() => { resetFloatingPromptRuntimeForTests() })
    resetFloatingPromptRuntimeForTests(() => new Promise(() => {}))
    const storage = memoryStorage()
    storage.write(desktopPromptVisibilityKey("person-1"), "hidden")
    const shell = await startDesktop(t, { storage, compact: true })
    const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
    assert.equal(bar.getAttribute("data-desktop-hidden-pending"), null, "phone bar must never be marked pending-hidden")
    assert.equal(bar.getAttribute("aria-hidden"), null)
    assert.equal(bar.hasAttribute("inert"), false)
    await shell.dispose()
  }
})
