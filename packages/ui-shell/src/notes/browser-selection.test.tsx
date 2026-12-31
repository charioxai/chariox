// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { JSDOM } from "jsdom"
import { NotesController } from "./controller.js"
import { mountNotesOverlay } from "./overlay.js"
import { notifyNoteSelectionChanged, registerNoteSurface, type NoteSurface } from "./registry.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

test("row 2925: NotesController.refresh(true) settles and captures even when hasSelection is still false, while idle refresh stays silent", async () => {
  const order: string[] = []
  let hasSelection = false
  let captureResponse: { event: "selection_changed"; selection: unknown } = {
    event: "selection_changed",
    selection: {
      anchor: {
        window: { kind: "kernel_browser", tab_id: "t1", generation: 1 },
        url: "https://elpais.com/",
        document_id: "d1",
        hint: '{"start":0,"end":12}',
        quote: { exact: "Headline text", prefix: "", suffix: "" },
      },
      box_css: { x: 20, y: 40, width: 140, height: 22 },
    },
  }
  const client = {
    localDaemonProtocolVersion: 1041,
    send: async () => {
      order.push("capture_selection")
      return { Notes: { result: captureResponse } }
    },
  }
  const surface = (): NoteSurface => ({
    client: client as never,
    window: { kind: "kernel_browser", tab_id: "t1", generation: 1 },
    page: { width: 1440, height: 900 },
    rendered: { x: 0, y: 0, width: 1440, height: 900 },
    hasSelection,
    settleSelection: async () => {
      order.push("settleSelection")
    },
  })
  const controller = new NotesController({ client: () => client as never, binding: () => "b1", surface })

  // Idle poll with hasSelection === false must make zero RPCs.
  await controller.refresh(false)
  assert.deepEqual(order, [], "idle refresh with hasSelection=false must not call settleSelection or capture_selection")

  // Post-gesture refresh(true) must settle and capture even before the mirror packet flips hasSelection to true.
  await controller.refresh(true)
  assert.deepEqual(order, ["settleSelection", "capture_selection"])
  assert.equal(controller.selection?.anchor.quote.exact, "Headline text")

  // Plain click on a selected page: press -> collapsed old range -> release (gesture=false) must NOT revive the bubble.
  hasSelection = true
  controller.setSelecting(true)
  controller.clearLocalSelection()
  assert.equal(controller.selection, null)
  order.length = 0
  controller.setSelecting(false, false)
  await controller.refresh(true)
  assert.deepEqual(order, [], "plain click after clearLocalSelection must not capture a stale kernel selection")
  assert.equal(controller.selection, null, "plain click must keep the bubble hidden")

  // New drag over a selected page: press -> collapsed old range -> drag release (gesture=true) must settle and show the new bubble.
  controller.setSelecting(true)
  controller.clearLocalSelection()
  controller.setSelecting(false, true)
  await controller.refresh(true)
  assert.deepEqual(order, ["settleSelection", "capture_selection"])
  const second = controller.selection as { anchor: { quote: { exact: string } } } | null
  assert.equal(second?.anchor.quote.exact, "Headline text")
})

test("row 2925: NotesOverlay refreshes immediately when hasSelection flips true or a mirrored iframe emits non-collapsed selectionchange", async t => {
  const dom = new JSDOM(
    '<!doctype html><html><body><div id="pane" class="kernel-browser-layer"><iframe id="f1"></iframe></div></body></html>',
    { url: "https://app.test/terminal", pretendToBeVisual: true },
  )
  const prev = {
    window: globalThis.window,
    document: globalThis.document,
    Element: globalThis.Element,
    HTMLElement: globalThis.HTMLElement,
    HTMLDialogElement: globalThis.HTMLDialogElement,
    HTMLInputElement: globalThis.HTMLInputElement,
    HTMLTextAreaElement: globalThis.HTMLTextAreaElement,
    MutationObserver: globalThis.MutationObserver,
    getComputedStyle: globalThis.getComputedStyle,
    innerWidth: (globalThis as { innerWidth?: number }).innerWidth,
    innerHeight: (globalThis as { innerHeight?: number }).innerHeight,
    requestAnimationFrame: globalThis.requestAnimationFrame,
    cancelAnimationFrame: globalThis.cancelAnimationFrame,
  }
  const win = dom.window as unknown as Window & typeof globalThis
  win.requestAnimationFrame = cb => setTimeout(() => cb(performance.now()), 0) as unknown as number
  win.cancelAnimationFrame = id => clearTimeout(id as unknown as ReturnType<typeof setTimeout>)
  Object.assign(globalThis, {
    window: win,
    document: win.document,
    Element: win.Element,
    HTMLElement: win.HTMLElement,
    HTMLDialogElement: win.HTMLDialogElement ?? win.HTMLElement,
    HTMLInputElement: win.HTMLInputElement,
    HTMLTextAreaElement: win.HTMLTextAreaElement,
    MutationObserver: win.MutationObserver,
    getComputedStyle: win.getComputedStyle.bind(win),
    innerWidth: 390,
    innerHeight: 844,
    requestAnimationFrame: win.requestAnimationFrame,
    cancelAnimationFrame: win.cancelAnimationFrame,
  })
  win.HTMLElement.prototype.showPopover = function () { this.setAttribute("data-popover-open", "1") }
  win.HTMLElement.prototype.hidePopover = function () { this.removeAttribute("data-popover-open") }

  const pane = win.document.getElementById("pane")!
  pane.getBoundingClientRect = () => ({ left: 0, top: 0, right: 390, bottom: 700, width: 390, height: 700, x: 0, y: 0, toJSON() {} })
  win.document.elementFromPoint = () => pane
  const iframe = win.document.getElementById("f1") as HTMLIFrameElement
  const frameDoc = iframe.contentDocument!
  frameDoc.body.innerHTML = "<p id='art'>Touch selected text</p>"

  let hasSelection = false
  let captures = 0
  const client = {
    localDaemonProtocolVersion: 1041,
    send: async () => {
      captures++
      return {
        Notes: {
          result: {
            event: "selection_changed",
            selection: {
              anchor: {
                window: { kind: "kernel_browser", tab_id: "t1", generation: 1 },
                url: "https://elpais.com/",
                document_id: "d1",
                hint: '{"start":0,"end":19}',
                quote: { exact: "Touch selected text", prefix: "", suffix: "" },
              },
              box_css: { x: 10, y: 20, width: 120, height: 20 },
            },
          },
        },
      }
    },
  }
  const unregister = registerNoteSurface(pane, () => ({
    client: client as never,
    window: { kind: "kernel_browser", tab_id: "t1", generation: 1 },
    page: { width: 390, height: 700 },
    rendered: { x: 0, y: 0, width: 390, height: 700 },
    hasSelection,
    settleSelection: async () => {},
  }))

  let dispose: (() => void) | undefined
  await act(async () => {
    dispose = mountNotesOverlay({
      client: () => client as never,
      binding: () => "b1",
      attach: async () => {},
    })
  })
  t.after(async () => {
    await act(async () => { dispose?.() })
    unregister()
    Object.assign(globalThis, prev)
    dom.window.close()
  })

  // Let initial rAF hook the iframe.
  await act(async () => { await new Promise(r => setTimeout(r, 30)) })
  assert.equal(captures, 0, "idle mount with hasSelection=false must not capture")

  // Mirror packet flipping hasSelection false -> true must trigger an immediate capture without waiting for the 1s poll.
  hasSelection = true
  await act(async () => {
    notifyNoteSelectionChanged(true)
    await new Promise(r => setTimeout(r, 30))
  })
  assert.ok(captures >= 1, "notifyNoteSelectionChanged(true) must immediately capture selection")

  // Collapsing the mirrored selection (e.g. plain click on empty space) sets locallyCleared and must NOT trigger a capture.
  hasSelection = true
  const sel = frameDoc.defaultView!.getSelection()!
  const beforeClear = captures
  await act(async () => {
    sel.removeAllRanges()
    sel.collapse(frameDoc.body, 0)
    frameDoc.dispatchEvent(new frameDoc.defaultView!.Event("selectionchange"))
    await new Promise(r => setTimeout(r, 180))
  })
  assert.equal(captures, beforeClear, "collapsed selectionchange must clear locally without triggering capture")

  // Phone touch selectionchange (non-collapsed) after a local clear still clears locallyCleared and captures.
  const beforeTouch = captures
  const range = frameDoc.createRange()
  range.selectNodeContents(frameDoc.getElementById("art")!)
  sel.removeAllRanges()
  sel.addRange(range)
  await act(async () => {
    frameDoc.dispatchEvent(new frameDoc.defaultView!.Event("selectionchange"))
    await new Promise(r => setTimeout(r, 180))
  })
  assert.ok(captures > beforeTouch, "non-collapsed selectionchange in mirrored iframe must trigger capture")
})
