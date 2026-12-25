// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../terminal-os/test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { KernelBrowserDialog } from "@chariox/kernel-client/kernel-browser"
import { BrowserDialog } from "./BrowserDialog.js"
import type { KernelBrowserController } from "./controller.js"
import { Overlay } from "../terminal-os/overlay.js"
import { screenshotStyles } from "../styles/screenshot.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

function makeShellViewport(): { shellRoot: HTMLDivElement; viewport: HTMLDivElement; pageControl: HTMLButtonElement; host: HTMLDivElement } {
  const shellRoot = document.createElement("div")
  shellRoot.className = "terminal-os"
  const shell = document.createElement("div")
  shell.className = "shell"
  const viewport = document.createElement("div")
  viewport.className = "kernel-browser-page"
  const pageControl = document.createElement("button")
  pageControl.type = "button"
  pageControl.textContent = "Page control"
  const host = document.createElement("div")
  viewport.append(pageControl, host)
  shell.append(viewport)
  shellRoot.append(shell)
  document.body.append(shellRoot)
  return { shellRoot, viewport, pageControl, host }
}

test("save_password BrowserDialog waits beside the page without stealing focus or swallowing clicks", async (t) => {
  const { shellRoot, viewport, pageControl, host } = makeShellViewport()
  pageControl.focus()
  assert.equal(document.activeElement, pageControl)

  const answers: Array<{ action: "accept" | "dismiss"; promptText?: string }> = []
  const controller = {
    answerDialog: async (_dialog: KernelBrowserDialog, action: "accept" | "dismiss", promptText?: string) => {
      answers.push({ action, promptText })
    },
  } as unknown as KernelBrowserController

  const dialog: KernelBrowserDialog = {
    dialog_id: "dlg-save-1",
    tab_id: "tab-1",
    generation: 1,
    document_id: "doc-1",
    kind: "save_password",
    message: "Save password for a.test?",
    origin: "http://a.test",
    default_prompt: "a.test",
  }

  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    shellRoot.remove()
  })

  await act(async () => {
    root.render(<BrowserDialog dialog={dialog} controller={controller} viewport={viewport} />)
  })

  // Opening the offer must not pull focus away from the page.
  assert.equal(document.activeElement, pageControl)

  const layer = viewport.querySelector<HTMLElement>(".kernel-browser-offer-layer")
  assert.ok(layer, "save_password dialog renders with kernel-browser-offer-layer")

  const saveButton = viewport.querySelector<HTMLButtonElement>("[data-dialog-action='accept']")
  const dismissButton = viewport.querySelector<HTMLButtonElement>("[data-dialog-action='dismiss']")
  assert.ok(saveButton)
  assert.ok(dismissButton)
  assert.equal(saveButton.hasAttribute("data-autofocus"), false)

  // A pointerdown on the outer offer layer does not dismiss the offer.
  await act(async () => {
    layer.dispatchEvent(new window.MouseEvent("pointerdown", { bubbles: true, cancelable: true }))
  })
  assert.deepEqual(answers, [])

  // Explicit clicks on the offer actions still answer the kernel dialog.
  await act(async () => {
    saveButton.click()
  })
  assert.deepEqual(answers, [{ action: "accept", promptText: undefined }])

  // Focusing inside the offer lets Escape dismiss it.
  dismissButton.focus()
  await act(async () => {
    dismissButton.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
  })
  assert.deepEqual(answers, [
    { action: "accept", promptText: undefined },
    { action: "dismiss", promptText: undefined },
  ])

  // CSS rules keep the offer compact in the bottom-right corner and transparent to pointer events while keeping the card interactive.
  assert.match(screenshotStyles, /\.terminal-os \.shell-overlay\.kernel-browser-offer-layer\s*\{[^}]*place-items:\s*end end[^}]*pointer-events:\s*none/)
  assert.match(screenshotStyles, /\[data-browser-dialog-theme="beside"\]\s*\{[^}]*pointer-events:\s*none/)
  assert.match(screenshotStyles, /\.terminal-os \.kernel-browser-offer-layer\s*>\s*\.kernel-browser-dialog\s*\{[^}]*pointer-events:\s*auto/)
})

test("outside the shell only the host of an offer is marked to let the page take the clicks", async (t) => {
  const viewport = document.createElement("div"), host = document.createElement("div")
  document.body.append(viewport, host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    viewport.remove()
    host.remove()
  })
  const controller = { answerDialog: async () => {} } as unknown as KernelBrowserController
  const show = (kind: "save_password" | "confirm") => act(async () => {
    const dialog: KernelBrowserDialog = { dialog_id: `dlg-${kind}`, tab_id: "tab-1", generation: 1, document_id: "doc-1", kind, message: "Question", origin: "http://a.test" }
    root.render(<BrowserDialog dialog={dialog} controller={controller} viewport={viewport} />)
  })
  const mark = () => viewport.querySelector("[data-browser-dialog-theme]")?.getAttribute("data-browser-dialog-theme")

  await show("save_password")
  assert.equal(mark(), "beside")
  await show("confirm")
  assert.equal(mark(), "")
})

test("modal BrowserDialog (confirm) still takes focus and dismisses on backdrop press", async (t) => {
  const { shellRoot, viewport, pageControl, host } = makeShellViewport()
  pageControl.focus()
  assert.equal(document.activeElement, pageControl)

  const answers: Array<"accept" | "dismiss"> = []
  const controller = {
    answerDialog: async (_dialog: KernelBrowserDialog, action: "accept" | "dismiss") => {
      answers.push(action)
    },
  } as unknown as KernelBrowserController

  const dialog: KernelBrowserDialog = {
    dialog_id: "dlg-confirm-1",
    tab_id: "tab-1",
    generation: 1,
    document_id: "doc-1",
    kind: "confirm",
    message: "Continue?",
    origin: "http://a.test",
  }

  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    shellRoot.remove()
  })

  let belowPressed = 0
  const recordBelow = () => { belowPressed += 1 }
  await act(async () => {
    root.render(
      <div onClick={recordBelow}>
        <BrowserDialog dialog={dialog} controller={controller} viewport={viewport} />
      </div>,
    )
  })

  assert.equal(viewport.querySelector(".kernel-browser-offer-layer"), null)
  const acceptButton = viewport.querySelector<HTMLButtonElement>("[data-dialog-action='accept']")
  assert.ok(acceptButton)
  assert.equal(acceptButton.hasAttribute("data-autofocus"), true)
  assert.equal(document.activeElement, acceptButton)

  const layer = viewport.querySelector<HTMLElement>(".kernel-browser-dialog-layer")
  assert.ok(layer)
  pageControl.addEventListener("click", recordBelow)
  try {
    await act(async () => {
      layer.dispatchEvent(new window.MouseEvent("pointerdown", { bubbles: true, cancelable: true, button: 0, clientX: 10, clientY: 10 }))
    })
    assert.deepEqual(answers, [], "backdrop press must not dismiss on pointerdown")
    assert.equal(layer.isConnected, true, "backdrop must remain mounted on pointerdown")
    await act(async () => {
      layer.dispatchEvent(new window.MouseEvent("pointerup", { bubbles: true, cancelable: true, button: 0, clientX: 10, clientY: 10 }))
    })
    assert.deepEqual(answers, [], "backdrop press must not dismiss before click")
    assert.equal(layer.isConnected, true, "backdrop must remain mounted through pointerup so click lands on it")
    const endClick = new window.MouseEvent("click", { bubbles: true, cancelable: true, button: 0, clientX: 10, clientY: 10 })
    await act(async () => {
      layer.dispatchEvent(endClick)
    })
    assert.deepEqual(answers, ["dismiss"], "backdrop press must dismiss exactly once at gesture end")
    assert.equal(endClick.defaultPrevented, true, "backdrop dismissal click must prevent default")
    assert.equal(belowPressed, 0, "backdrop dismissal must not press controls underneath")
  } finally {
    pageControl.removeEventListener("click", recordBelow)
  }
})

test("Overlay with beside and deferFocus does not steal focus after animation frame", async (t) => {
  const { shellRoot, viewport, pageControl, host } = makeShellViewport()
  pageControl.focus()

  const queued: Array<() => void> = []
  const originalRaf = window.requestAnimationFrame
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => {
    queued.push(() => cb(0))
    return queued.length
  }) as typeof window.requestAnimationFrame

  const root = createRoot(host)
  t.after(async () => {
    window.requestAnimationFrame = originalRaf
    await act(async () => root.unmount())
    shellRoot.remove()
  })

  await act(async () => {
    root.render(
      <Overlay host={viewport} scoped beside deferFocus label="Beside overlay" className="app-popup" onClose={() => {}}>
        <button type="button" data-autofocus="">Inside</button>
      </Overlay>,
    )
  })

  for (const run of queued) run()
  assert.equal(document.activeElement, pageControl)
})
