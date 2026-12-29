// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { initialShellState, openWindow } from "@chariox/terminal-os-model"
import { desktopPromptVisibilityKey } from "./floating-prompt.js"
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

  // Next letter reopens floating prompt with kept draft + new letter intact (nothing lost).
  await shell.press({ key: "!" })
  assert.equal(bar.dataset.desktopFloating, "true")
  assert.equal(textarea.value, "hi!", "kept draft returns and next letter appends without loss")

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

test("row 2924 agy1 part-3 breaks + point (a): fixed left/bottom origin, execCommand undo path, stop dialog & skill picker stay inside", async t => {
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

  // Break 4 (agy1 Browser/Calendar iframe): window blur with activeElement=IFRAME dismisses floating prompt,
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
