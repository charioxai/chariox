// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { readDomNoteTarget } from "./dom-selection.js"
import { NoteSelectionLayer } from "./selection-layer.js"

function withDom(html: string, run: (doc: Document) => void | Promise<void>) {
  const dom = new JSDOM(html, { url: "https://app.test/terminal" })
  const w = dom.window
  const values = {
    window: w,
    document: w.document,
    Element: w.Element,
    HTMLElement: w.HTMLElement,
    HTMLInputElement: w.HTMLInputElement,
    HTMLTextAreaElement: w.HTMLTextAreaElement,
    location: w.location,
    getComputedStyle: w.getComputedStyle.bind(w),
    innerWidth: 390,
    innerHeight: 844,
  }
  const before = new Map(Object.keys(values).map(key => [key, Object.getOwnPropertyDescriptor(globalThis, key)]))
  for (const [key, value] of Object.entries(values)) Object.defineProperty(globalThis, key, { configurable: true, value })
  w.HTMLElement.prototype.getBoundingClientRect = () => ({ x: 10, y: 20, width: 120, height: 24 } as DOMRect)
  w.HTMLElement.prototype.getClientRects = () => [{ x: 10, y: 20, width: 120, height: 24 }] as unknown as DOMRectList
  w.Range.prototype.getBoundingClientRect = () => ({ x: 10, y: 20, width: 120, height: 24 } as DOMRect)
  return Promise.resolve().then(() => run(w.document)).finally(() => {
    for (const [key, descriptor] of before) {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor)
      else Reflect.deleteProperty(globalThis, key)
    }
    w.close()
  })
}

function selectNode(doc: Document, selector: string) {
  const range = doc.createRange()
  range.selectNodeContents(doc.querySelector(selector)!)
  const selection = doc.defaultView!.getSelection()!
  selection.removeAllRanges()
  selection.addRange(range)
}

test("row 1842: text selected inside a phone sheet input or title does not produce a Leave a note target", () =>
  withDom(
    `<div class="shell-overlay app-popup-layer" data-has-phone-sheet="true">
      <div class="app-popup work-editor-popup" role="dialog" aria-modal="true" aria-label="Instructions for agent-1" data-phone-sheet>
        <header><h2>Instructions for agent-1</h2></header>
        <div class="app-popup-body"><textarea id="sheet-field">Follow the brief carefully</textarea></div>
      </div>
    </div>`,
    doc => {
      const textarea = doc.querySelector<HTMLTextAreaElement>("#sheet-field")!
      textarea.focus()
      textarea.setSelectionRange(0, 16)
      assert.equal(readDomNoteTarget("room-1"), null, "textarea selection inside phone sheet must not show Leave a note")
      textarea.blur()
      selectNode(doc, "h2")
      assert.equal(readDomNoteTarget("room-1"), null, "text selection inside phone sheet must not show Leave a note")
    },
  ))

test("row 1842: desktop popup suppresses Leave a note for popup fields and for background Settings selections", () =>
  withDom(
    `<section class="window-frame"><div class="settings-shell"><p id="settings-copy">Settings copy behind popup</p></div></section>
     <div class="shell-overlay app-popup-layer" hidden>
       <div class="app-popup work-editor-popup" role="dialog" aria-modal="true" aria-label="Instructions for agent-1">
         <div class="app-popup-body"><input id="popup-input" value="Popup instruction value" /></div>
       </div>
     </div>`,
    async doc => {
      const overlay = doc.querySelector<HTMLElement>(".shell-overlay")!
      const layer = new NoteSelectionLayer({ binding: () => "owner", scope: () => "owner", changed: () => {} })
      const unmount = layer.mount(() => false)
      try {
        // Before the popup opens, selecting text in Settings produces a normal note target.
        selectNode(doc, "#settings-copy")
        assert.equal(readDomNoteTarget("room-1")?.native.anchor.quote.exact, "Settings copy behind popup")
        doc.dispatchEvent(new doc.defaultView!.Event("selectionchange"))
        await new Promise(resolve => setTimeout(resolve, 0))
        assert.ok(layer.surface(), "surface is active before popup opens")

        // Once the desktop popup opens, both background Settings and popup inputs stay free of Leave a note.
        overlay.hidden = false
        assert.equal(readDomNoteTarget("room-1"), null, "background selection must not show Leave a note while popup is open")
        assert.equal(layer.surface(), null, "selection layer must drop surface while modal popup is open")

        const input = doc.querySelector<HTMLInputElement>("#popup-input")!
        input.focus()
        input.setSelectionRange(0, 17)
        assert.equal(readDomNoteTarget("room-1"), null, "input selection inside desktop popup must not show Leave a note")
      } finally {
        unmount()
      }
    },
  ))

test("row 1842: native modal dialog and popover menus suppress Leave a note while non-modal windows keep working", () =>
  withDom(
    `<dialog id="ds-dialog" class="ds-modal" open><textarea id="dialog-text">Modal text</textarea></dialog>
     <div class="provider-menu" role="dialog"><input id="menu-input" value="Menu search" /></div>
     <article class="freeform-agent-pane" data-agent-id="a1"><p id="agent-msg">Agent reply text</p></article>`,
    doc => {
      const dialogText = doc.querySelector<HTMLTextAreaElement>("#dialog-text")!
      dialogText.focus()
      dialogText.setSelectionRange(0, 5)
      assert.equal(readDomNoteTarget("room-1"), null, "native open dialog suppresses Leave a note")

      doc.querySelector("#ds-dialog")!.removeAttribute("open")
      const menuInput = doc.querySelector<HTMLInputElement>("#menu-input")!
      menuInput.focus()
      menuInput.setSelectionRange(0, 4)
      assert.equal(readDomNoteTarget("room-1"), null, "popover menu input suppresses Leave a note")

      menuInput.blur()
      selectNode(doc, "#agent-msg")
      assert.equal(readDomNoteTarget("room-1")?.native.anchor.quote.exact, "Agent reply text", "ordinary agent transcript keeps Leave a note")
    },
  ))

test("row 1842: an open model sheet drops the note on the text behind it", () =>
  withDom(
    `<div class="shell"><article class="freeform-agent-pane" data-agent-id="a1"><p id="agent-msg">Agent reply text</p></article></div>
     <div id="sheet-host"></div>`,
    async doc => {
      const layer = new NoteSelectionLayer({ binding: () => "owner", scope: () => "owner", changed: () => {} })
      const unmount = layer.mount(() => false)
      try {
        selectNode(doc, "#agent-msg")
        doc.dispatchEvent(new doc.defaultView!.Event("selectionchange"))
        await new Promise(resolve => setTimeout(resolve, 0))
        assert.ok(layer.surface(), "the reply is marked and offers a note")

        // The model sheet is a portal of its own, outside every overlay.
        const host = doc.querySelector<HTMLElement>("#sheet-host")!
        host.innerHTML = '<div class="phone-model-sheet-scrim"><div class="phone-model-sheet" role="dialog" aria-modal="true" aria-label="Select model"></div></div>'
        assert.equal(readDomNoteTarget("room-1"), null, "no note on the text behind the sheet")
        assert.equal(layer.surface(), null, "the note already offered goes away")

        // A sheet kept ready while it is closed blocks nothing.
        for (const closed of ["hidden", "inert", "aria-hidden"]) {
          host.setAttribute(closed, "true")
          assert.ok(readDomNoteTarget("room-1"), `a closed sheet (${closed}) keeps the note`)
          host.removeAttribute(closed)
        }
      } finally {
        unmount()
      }
    },
  ))

test("row 1929: a note is offered on content, never on a field, a control or a window's bar", () =>
  withDom(
    `<section class="window-frame">
       <header class="window-header"><span class="window-title">Browser</span></header>
       <div class="kernel-browser-toolbar"><button class="back">Back</button><input class="address" value="http://127.0.0.1:8099/article.html" /></div>
     </section>
     <div class="phone-sheet-controls"><span class="grip-word">Back</span></div>
     <article class="freeform-agent-pane" data-agent-id="a1">
       <p class="reply">Agent reply text</p><button class="copy">Copy reply</button><p class="more">More of the reply</p>
       <div class="field" contenteditable="true">Typed words</div>
       <details><summary class="step">Read a file</summary><p class="step-text">What the step said</p></details>
     </article>`,
    doc => {
      const address = doc.querySelector<HTMLInputElement>(".address")!
      const quote = () => readDomNoteTarget("room-1")?.native.anchor.quote.exact ?? null
      // The words of the page stay marked while the address has a marking of its own.
      selectNode(doc, ".reply")
      assert.equal(quote(), "Agent reply text")
      address.focus()
      address.setSelectionRange(0, address.value.length)
      assert.equal(quote(), null, "the address in the Browser")
      address.setSelectionRange(0, 0)
      address.blur()

      for (const [selector, what] of [[".window-title", "a window's title"], [".back", "a button"], [".grip-word", "a sheet's Back row"], [".field", "a text field"], [".step", "a step's opener"]] as const) {
        selectNode(doc, selector)
        assert.equal(quote(), null, what)
      }
      for (const selector of [".reply", ".more", ".step-text"]) {
        selectNode(doc, selector)
        assert.ok(quote(), selector)
      }

      const range = doc.createRange(), selection = doc.defaultView!.getSelection()!
      const mark = (from: string, start: number, to: string, end: number) => {
        range.setStart(doc.querySelector(from)!.firstChild!, start)
        range.setEnd(doc.querySelector(to)!.firstChild!, end)
        selection.removeAllRanges()
        selection.addRange(range)
      }
      // A triple click on the paragraph ends at the start of the button behind it.
      mark(".reply", 0, ".copy", 0)
      assert.equal(quote(), "Agent reply text")
      mark(".reply", 0, ".copy", 4)
      assert.equal(quote(), null, "a marking that takes in words of a button")
      // One that runs over a button from text to text is still a quote of the text.
      mark(".reply", 0, ".more", 4)
      assert.ok(quote()?.startsWith("Agent reply text"))
    },
  ))
