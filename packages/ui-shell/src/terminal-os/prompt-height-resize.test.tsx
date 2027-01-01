// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createStore, type KernelId } from "@chariox/terminal-domain"

import { mount } from "./shell-test-support.js"

const LINE_HEIGHT = 20

function setTextareaValue(doc: Document, input: HTMLTextAreaElement, value: string) {
  const win = doc.defaultView!
  const setter = Object.getOwnPropertyDescriptor(win.HTMLTextAreaElement.prototype, "value")!.set!
  setter.call(input, value)
  input.selectionStart = value.length
  input.selectionEnd = value.length
  input.dispatchEvent(new win.Event("input", { bubbles: true }))
}

function stubComposerMetrics(doc: Document, opts: { readonly viewportHeight: number; readonly chromeHeight?: number; readonly visualViewportHeight?: number }) {
  const win = doc.defaultView!
  const chromeHeight = opts.chromeHeight ?? 64
  Object.defineProperty(win, "innerHeight", { configurable: true, value: opts.viewportHeight })
  if (opts.visualViewportHeight !== undefined) {
    Object.defineProperty(win, "visualViewport", {
      configurable: true,
      value: {
        height: opts.visualViewportHeight,
        width: 390,
        offsetTop: 0,
        addEventListener() {},
        removeEventListener() {},
      },
    })
  }
  const origComputedStyle = win.getComputedStyle.bind(win)
  win.getComputedStyle = ((el: Element, pseudo?: string | null) => {
    const base = origComputedStyle(el, pseudo)
    if (el.matches("[data-prompt-input]")) {
      return new Proxy(base, {
        get(target, prop) {
          if (prop === "lineHeight") return `${LINE_HEIGHT}px`
          const value = Reflect.get(target, prop)
          return typeof value === "function" ? value.bind(target) : value
        },
      })
    }
    return base
  }) as typeof win.getComputedStyle
  Object.defineProperty(win.HTMLTextAreaElement.prototype, "scrollHeight", {
    configurable: true,
    get() {
      const ta = this as HTMLTextAreaElement
      const lines = ta.value === "" ? 1 : ta.value.split("\n").length
      const contentH = lines * LINE_HEIGHT
      const styledH = Number.parseFloat(ta.style.height || "0") || 0
      return Math.max(contentH, styledH)
    },
  })
  Object.defineProperty(win.HTMLTextAreaElement.prototype, "clientHeight", {
    configurable: true,
    get() {
      const ta = this as HTMLTextAreaElement
      return Number.parseFloat(ta.style.height || `${LINE_HEIGHT}`) || LINE_HEIGHT
    },
  })
  win.HTMLElement.prototype.getBoundingClientRect = function (this: HTMLElement) {
    if (this.classList.contains("system-bar")) {
      return { x: 0, y: 0, left: 0, top: 0, right: 1440, bottom: 36, width: 1440, height: 36, toJSON: () => ({}) }
    }
    if (this.classList.contains("prompt-box")) {
      const textH = Number.parseFloat(this.querySelector<HTMLTextAreaElement>("[data-prompt-input]")?.style.height || `${LINE_HEIGHT}`) || LINE_HEIGHT
      const totalH = textH + chromeHeight
      return { x: 0, y: opts.viewportHeight - totalH - 10, left: 0, top: opts.viewportHeight - totalH - 10, right: 1440, bottom: opts.viewportHeight - 10, width: 1440, height: totalH, toJSON: () => ({}) }
    }
    if (this.matches("[data-prompt-input]")) {
      const h = Number.parseFloat(this.style.height || `${LINE_HEIGHT}`) || LINE_HEIGHT
      return { x: 0, y: 0, left: 0, top: 0, right: 800, bottom: h, width: 800, height: h, toJSON: () => ({}) }
    }
    return { x: 0, y: 0, left: 0, top: 0, right: 0, bottom: opts.viewportHeight, width: 0, height: 0, toJSON: () => ({}) }
  }
}

test("Row 1479 (desktop): 40-line paste caps at ~10 lines with internal scroll, drag to 3 lines holds on further typing, caret stays at bottom, handle has screen-reader ARIA, and send resets height", async t => {
  const shell = await mount(t, {
    beforeStart: ({ doc }) => stubComposerMetrics(doc, { viewportHeight: 844 }),
  })
  const doc = shell.doc
  const win = doc.defaultView!
  const input = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const box = doc.querySelector<HTMLElement>(".prompt-box")!

  // 1. 40-line paste caps at 10 lines on desktop, scrolls inside, and keeps caret at end.
  const fortyLines = Array.from({ length: 40 }, (_, i) => `Line ${i + 1}`).join("\n")
  await act(async () => { setTextareaValue(doc, input, fortyLines) })
  assert.equal(box.dataset.visibleRows, "10", "desktop 40-line paste caps at 10 visible lines")
  assert.equal(Number.parseFloat(input.style.height), 10 * LINE_HEIGHT, "desktop textarea height is 10 lines")
  assert.equal(input.classList.contains("scrollable"), true, "desktop 40-line paste enables internal scroll")
  assert.ok(input.scrollTop > 0, "caret at end scrolls textarea down so end of prompt stays visible")

  // 2. Top-edge handle exposes accessible separator role, label, orientation, controls, and line value.
  const handle = doc.querySelector<HTMLElement>("[data-prompt-resize-handle]")
  assert.ok(handle, "Prompt bar renders a top-edge resize handle")
  assert.equal(handle!.getAttribute("role"), "separator")
  assert.equal(handle!.getAttribute("aria-orientation"), "horizontal")
  assert.match(handle!.getAttribute("aria-label") ?? "", /resize prompt/i)
  assert.equal(handle!.getAttribute("tabindex"), "0")
  assert.ok(input.id && handle!.getAttribute("aria-controls") === input.id, "handle aria-controls links to prompt textarea id")
  assert.equal(handle!.getAttribute("aria-valuenow"), "10")
  assert.match(handle!.getAttribute("aria-valuetext") ?? "", /10 lines/i)

  // 3. Drag handle down by 7 lines (140px) -> 3 lines; typing more text HOLDS 3 lines and keeps caret visible.
  await act(async () => {
    handle!.dispatchEvent(new win.MouseEvent("pointerdown", { bubbles: true, clientY: 600 }))
    win.dispatchEvent(new win.MouseEvent("pointermove", { bubbles: true, clientY: 740 }))
    win.dispatchEvent(new win.MouseEvent("pointerup", { bubbles: true, clientY: 740 }))
  })
  assert.equal(Number.parseFloat(input.style.height), 3 * LINE_HEIGHT, "dragging handle down by 7 lines resizes composer to 3 lines")
  assert.equal(handle!.getAttribute("aria-valuenow"), "3")
  assert.match(handle!.getAttribute("aria-valuetext") ?? "", /3 lines/i)

  await act(async () => { setTextareaValue(doc, input, `${fortyLines}\nLine 41\nLine 42`) })
  assert.equal(Number.parseFloat(input.style.height), 3 * LINE_HEIGHT, "manual 3-line height holds after typing more text")
  assert.equal(input.classList.contains("scrollable"), true, "composer remains scrollable at 3 lines")
  assert.ok(input.scrollTop >= 42 * LINE_HEIGHT - 3 * LINE_HEIGHT, "caret stays scrolled to end while typing at 3-line manual height")

  // 4. Keyboard resize on handle works (ArrowUp -> 4 lines, Escape -> auto-grow 10 lines).
  await act(async () => {
    handle!.dispatchEvent(new win.KeyboardEvent("keydown", { bubbles: true, key: "ArrowUp" }))
  })
  assert.equal(Number.parseFloat(input.style.height), 4 * LINE_HEIGHT, "ArrowUp increases manual height by 1 line")
  assert.equal(handle!.getAttribute("aria-valuenow"), "4")

  // Drag back to 3 lines, then send while the machine is still connecting: the prompt waits with its text and height, then goes out once and the height resets.
  await act(async () => {
    handle!.dispatchEvent(new win.KeyboardEvent("keydown", { bubbles: true, key: "ArrowDown" }))
  })
  assert.equal(Number.parseFloat(input.style.height), 3 * LINE_HEIGHT)

  await act(async () => {
    const sendBtn = doc.querySelector<HTMLButtonElement>("[data-action='send-prompt']")
    if (sendBtn && !sendBtn.disabled) sendBtn.click()
    else input.dispatchEvent(new win.KeyboardEvent("keydown", { bubbles: true, key: "Enter" }))
  })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
  assert.equal(Number.parseFloat(input.style.height), 3 * LINE_HEIGHT, "while the machine is still connecting, Send waits and keeps the height and the text")

  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 80)) })

  // Paste 40 lines again -> must auto-grow to 10 lines (NOT stay stuck at 3 lines).
  await act(async () => { setTextareaValue(doc, input, fortyLines) })
  assert.equal(Number.parseFloat(input.style.height), 10 * LINE_HEIGHT, "send resets manual height back to default 10-line auto-grow")
  assert.equal(handle!.getAttribute("aria-valuenow"), "10")
})

test("Row 1479 (phone): 40-line paste caps at ~5 lines above keyboard with internal scroll and keeps drag handle accessible", async t => {
  const shell = await mount(t, {
    compact: true,
    beforeStart: ({ doc }) => stubComposerMetrics(doc, { viewportHeight: 844, visualViewportHeight: 500 }),
  })
  const doc = shell.doc
  const win = doc.defaultView!
  const input = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!

  // Focus textarea cleanly (blur first if mount auto-focused it) so phone prompt expands above keyboard.
  await act(async () => {
    input.blur()
    input.focus()
    input.dispatchEvent(new win.FocusEvent("focusin", { bubbles: true }))
  })
  const bar = doc.querySelector<HTMLElement>(".prompt-bar")!
  assert.equal(bar.dataset.phoneExpanded, "true", "phone prompt expands when focused")
  const fortyLines = Array.from({ length: 40 }, (_, i) => `Phone line ${i + 1}`).join("\n")
  await act(async () => { setTextareaValue(doc, input, fortyLines) })

  assert.equal(Number.parseFloat(input.style.height), 5 * LINE_HEIGHT, "phone 40-line paste caps at 5 lines above the keyboard")
  assert.equal(input.classList.contains("scrollable"), true, "phone 40-line paste scrolls inside")
  assert.ok(input.scrollTop > 0, "phone caret stays visible at the end")

  const handle = doc.querySelector<HTMLElement>("[data-prompt-resize-handle]")
  assert.ok(handle, "expanded phone prompt exposes the top-edge resize handle")
  assert.equal(handle!.getAttribute("role"), "separator")
  assert.equal(handle!.getAttribute("aria-valuenow"), "5")

  // Drag phone handle down by 2 lines (40px) -> 3 lines; typing more text holds 3 lines.
  await act(async () => {
    handle!.dispatchEvent(new win.MouseEvent("pointerdown", { bubbles: true, clientY: 360 }))
    win.dispatchEvent(new win.MouseEvent("pointermove", { bubbles: true, clientY: 400 }))
    win.dispatchEvent(new win.MouseEvent("pointerup", { bubbles: true, clientY: 400 }))
  })
  assert.equal(Number.parseFloat(input.style.height), 3 * LINE_HEIGHT, "phone drag to 3 lines holds")
  await act(async () => { setTextareaValue(doc, input, `${fortyLines}\nPhone line 41`) })
  assert.equal(Number.parseFloat(input.style.height), 3 * LINE_HEIGHT, "phone manual 3-line height holds after typing more text")
})

test("Row 1479: dragged prompt height is kept per window and switching windows preserves each window's own height", async t => {
  const shell = await mount(t, {
    beforeStart: ({ doc }) => {
      stubComposerMetrics(doc, { viewportHeight: 844 })
    },
  })
  const doc = shell.doc
  const win = doc.defaultView!
  const input = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const handle = doc.querySelector<HTMLElement>("[data-prompt-resize-handle]")!
  const fortyLines = Array.from({ length: 40 }, (_, i) => `Window line ${i + 1}`).join("\n")

  // In Window 1, paste 40 lines -> 10 lines, drag to 3 lines.
  await act(async () => { setTextareaValue(doc, input, fortyLines) })
  assert.equal(Number.parseFloat(input.style.height), 10 * LINE_HEIGHT)
  await act(async () => {
    handle.dispatchEvent(new win.MouseEvent("pointerdown", { bubbles: true, clientY: 600 }))
    win.dispatchEvent(new win.MouseEvent("pointermove", { bubbles: true, clientY: 740 }))
    win.dispatchEvent(new win.MouseEvent("pointerup", { bubbles: true, clientY: 740 }))
  })
  assert.equal(Number.parseFloat(input.style.height), 3 * LINE_HEIGHT, "Window 1 dragged to 3 lines")

  // Open another window (Files) so focusedWindowId changes -> Window 2 starts at default auto-grow, not 3 lines.
  await shell.click("[data-dock-item='files']")
  await act(async () => { setTextareaValue(doc, input, fortyLines) })
  assert.equal(Number.parseFloat(input.style.height), 10 * LINE_HEIGHT, "Window 2 uses default 10-line auto-grow instead of inheriting Window 1's 3-line drag")

  // Close Files to return focus to Window 1 -> Window 1 restores its 3-line dragged height.
  const closeFiles = [...doc.querySelectorAll<HTMLButtonElement>("[data-action='close-window']")].at(-1)
  assert.ok(closeFiles, "Files window has a close button")
  await act(async () => { closeFiles!.click() })
  assert.equal(Number.parseFloat(input.style.height), 3 * LINE_HEIGHT, "returning to Window 1 restores its remembered 3-line height")
})

test("Row 1479 P2: async first-assistant send resets only the sending window's height, not a window switched to mid-send", async t => {
  const k1 = "k1" as KernelId
  const assistantRows = createStore<readonly Record<string, unknown>[]>([])
  let resolveEnsure!: (result: { assistant: Record<string, unknown> }) => void
  const ensurePending = new Promise<{ assistant: Record<string, unknown> }>(resolve => { resolveEnsure = resolve })
  let ensureCalled = 0
  const shell = await mount(t, {
    assistants: {
      rows: assistantRows,
      ensureDefault: async () => { ensureCalled += 1; return await ensurePending },
      create: async () => (await ensurePending).assistant,
      setDefault: async () => {},
      rename: async () => {},
      remove: async () => {},
      dispose: () => {},
    } as never,
    beforeStart: ({ doc }) => {
      stubComposerMetrics(doc, { viewportHeight: 844 })
    },
  })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  const doc = shell.doc
  const win = doc.defaultView!
  const input = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const handle = doc.querySelector<HTMLElement>("[data-prompt-resize-handle]")!
  const fortyLines = Array.from({ length: 40 }, (_, i) => `Async line ${i + 1}`).join("\n")

  // Window A (Desk): paste 40 lines, drag to 4 lines, and start async first-assistant send.
  await act(async () => { setTextareaValue(doc, input, fortyLines) })
  await act(async () => {
    handle.dispatchEvent(new win.MouseEvent("pointerdown", { bubbles: true, clientY: 600 }))
    win.dispatchEvent(new win.MouseEvent("pointermove", { bubbles: true, clientY: 720 }))
    win.dispatchEvent(new win.MouseEvent("pointerup", { bubbles: true, clientY: 720 }))
  })
  assert.equal(Number.parseFloat(input.style.height), 4 * LINE_HEIGHT, "Window A dragged to 4 lines")
  await act(async () => {
    input.dispatchEvent(new win.KeyboardEvent("keydown", { key: "Enter", bubbles: true }))
    await new Promise(resolve => setTimeout(resolve, 40))
  })
  assert.equal(ensureCalled, 1, "first-assistant ensureDefault started for Window A")

  // While assistant creation is still pending, open Window B (existing Room) so the composer switches
  // to a different recipient & window (leaving Window A's draft untouched), then drag Window B to 3 lines.
  await shell.click("[data-dock-item='room']")
  const roomCard = doc.querySelector<HTMLElement>("[data-overview-room]")
  assert.ok(roomCard, "Rooms overview lists an existing Room to switch to")
  await act(async () => { roomCard!.click() })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
  await act(async () => { setTextareaValue(doc, input, fortyLines) })
  await act(async () => {
    handle.dispatchEvent(new win.MouseEvent("pointerdown", { bubbles: true, clientY: 600 }))
    win.dispatchEvent(new win.MouseEvent("pointermove", { bubbles: true, clientY: 740 }))
    win.dispatchEvent(new win.MouseEvent("pointerup", { bubbles: true, clientY: 740 }))
  })
  assert.equal(Number.parseFloat(input.style.height), 3 * LINE_HEIGHT, "Window B dragged to 3 lines while Window A send is pending")

  // Resolve Window A's pending assistant creation -> clearIfUntouched runs resetPromptHeight(sourceWindowKey).
  // Window B MUST keep its 3-line height!
  const createdRow = {
    kernel_id: k1,
    id: "asst-default",
    name: "Assistant",
    is_default: true,
    session_id: "room-asst-1",
    agent_id: "agent-asst-1",
    provider: "codex",
    model: "demo-model",
    account_profile: null,
    effort: null,
    created_at_ms: 1_000,
    updated_at_ms: 1_000,
  }
  await act(async () => {
    assistantRows.update(() => [createdRow])
    resolveEnsure({ assistant: createdRow })
    await new Promise(resolve => setTimeout(resolve, 60))
  })
  assert.equal(Number.parseFloat(input.style.height), 3 * LINE_HEIGHT, "Window B must keep its 3-line height when Window A's async send settles")

  // Close Window B to return to Window A (Desk) -> Window A was reset back to 10-line auto-grow (not stuck at 4 lines).
  const closeBtn = [...doc.querySelectorAll<HTMLButtonElement>("[data-action='close-window']")].at(-1)
  assert.ok(closeBtn)
  await act(async () => { closeBtn!.click() })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  await act(async () => { setTextareaValue(doc, input, fortyLines) })
  assert.equal(Number.parseFloat(input.style.height), 10 * LINE_HEIGHT, "Window A was reset back to default 10-line auto-grow by its completed send")
})
