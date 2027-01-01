// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { NotesController } from "./controller.js"
import { readDomNoteTarget } from "./dom-selection.js"
import { isNoteBlockedGesture, isSelectionGesture } from "./selection-gesture.js"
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

test("row 2925: prompt area never produces a Leave a note target and clears stale native note state", () =>
  withDom(
    `<div class="shell">
      <section class="window-frame" data-window-id="w-room">
        <div class="window-body">
          <article class="freeform-agent-pane" data-agent-id="a1"><p id="room-msg">Room answer text</p></article>
        </div>
      </section>
      <div class="prompt-bar" data-prompt-bar>
        <p class="prompt-bar-note" role="status">Draft saved</p>
        <div class="prompt-box">
          <span class="prompt-recipient">To agent-1</span>
          <textarea data-prompt-input id="prompt-input">Draft prompt words</textarea>
          <div class="prompt-files"><span class="prompt-file-name">notes.txt</span></div>
        </div>
      </div>
    </div>`,
    async doc => {
      const layer = new NoteSelectionLayer({ binding: () => "owner", scope: () => "owner", changed: () => {} })
      const unmount = layer.mount(() => false)
      try {
        // Select inside a real window first so NoteSelectionLayer holds a live native target.
        selectNode(doc, "#room-msg")
        assert.equal(readDomNoteTarget("room-1")?.native.anchor.quote.exact, "Room answer text")
        doc.dispatchEvent(new doc.defaultView!.Event("selectionchange"))
        await new Promise(resolve => setTimeout(resolve, 0))
        assert.ok(layer.surface(), "real window text opens a native note target")

        // Selecting text inside the prompt textarea must not produce a target AND must clear the stale native surface.
        const textarea = doc.querySelector<HTMLTextAreaElement>("#prompt-input")!
        textarea.focus()
        textarea.setSelectionRange(0, 12)
        assert.equal(readDomNoteTarget("room-1"), null, "textarea selection in prompt area must not produce a note target")
        doc.dispatchEvent(new doc.defaultView!.Event("selectionchange"))
        await new Promise(resolve => setTimeout(resolve, 0))
        assert.equal(layer.surface(), null, "selecting in prompt textarea must clear stale native note surface")
        textarea.blur()

        // Selecting sibling/wrapper text anywhere inside [data-prompt-bar] must never produce a target.
        for (const selector of [".prompt-recipient", ".prompt-bar-note", ".prompt-file-name", ".prompt-box"]) {
          selectNode(doc, selector)
          assert.equal(readDomNoteTarget("room-1"), null, `prompt area ${selector} must never show Leave a note`)
        }
      } finally {
        unmount()
      }
    },
  ))

test("row 2925: Leave a note appears only inside window content, never on outside-window shell chrome", () =>
  withDom(
    `<div class="shell">
      <header class="system-row"><span id="sys-clock">09:39</span></header>
      <nav class="dock"><span class="dock-tile-label" id="dock-lbl">Browser</span></nav>
      <aside class="agents-panel pinned"><div class="agents-panel-body"><span id="roster-name">Agent One</span></div></aside>
      <main class="desktop">
        <div class="desktop-room-tile"><span id="desk-tile">General</span></div>
        <section class="window-frame" data-window-id="w-1">
          <header class="window-header"><strong id="win-title">Workflow</strong></header>
          <div class="window-body">
            <div data-workflow-node-id="n1"><p id="wf-text">Workflow node detail</p></div>
          </div>
        </section>
        <section class="window-frame" data-window-id="w-2">
          <div class="window-body">
            <div class="kernel-browser-toolbar"><span id="browser-badge">elpais.com</span></div>
            <div data-extensions-panel><p id="ext-text">Extension summary</p></div>
          </div>
        </section>
      </main>
      <div class="local-restarted-notice"><p id="restart-msg">Kernel restarted</p></div>
      <div data-notification-banner-layer><p id="banner-msg">Notification text</p></div>
      <div class="shell-toasts"><p id="toast-msg">Copied</p></div>
      <div class="device-lock-screen"><p id="lock-msg">Locked</p></div>
    </div>`,
    doc => {
      for (const [selector, label] of [
        ["#sys-clock", "top system bar"],
        ["#dock-lbl", "dock"],
        ["#roster-name", "pinned agents panel"],
        ["#desk-tile", "desktop tile outside window"],
        ["#win-title", "window header"],
        ["#browser-badge", "browser toolbar chrome"],
        ["#restart-msg", "local restarted notice"],
        ["#banner-msg", "notification banner"],
        ["#toast-msg", "shell toast"],
        ["#lock-msg", "lock screen"],
      ] as const) {
        selectNode(doc, selector)
        assert.equal(readDomNoteTarget("room-1"), null, `${label} must never show Leave a note`)
      }

      // Real window body content keeps Leave a note.
      selectNode(doc, "#wf-text")
      assert.equal(readDomNoteTarget("room-1")?.native.anchor.quote.exact, "Workflow node detail")
      selectNode(doc, "#ext-text")
      assert.equal(readDomNoteTarget("room-1")?.native.anchor.quote.exact, "Extension summary")

      // A selection spanning across two separate windows must be rejected.
      const range = doc.createRange(), selection = doc.defaultView!.getSelection()!
      range.setStart(doc.querySelector("#wf-text")!.firstChild!, 0)
      range.setEnd(doc.querySelector("#ext-text")!.firstChild!, 4)
      selection.removeAllRanges()
      selection.addRange(range)
      assert.equal(readDomNoteTarget("room-1"), null, "selection spanning two windows must not produce a note target")
    },
  ))

test("row 2925: selection gestures in prompt area or outside windows are ignored while window content and mirrored iframes remain active", () =>
  withDom(
    `<div class="shell">
      <header class="system-row"><span id="sys-text">Status</span></header>
      <aside class="agents-panel pinned"><span id="panel-text">Agent</span></aside>
      <section class="window-frame">
        <div class="window-body"><p id="win-text">Window text</p></div>
      </section>
      <div class="prompt-bar" data-prompt-bar>
        <textarea data-prompt-input id="prompt-ta">Hello</textarea>
      </div>
    </div>`,
    doc => {
      const promptTa = doc.querySelector("#prompt-ta")!
      const sysText = doc.querySelector("#sys-text")!
      const panelText = doc.querySelector("#panel-text")!
      const winText = doc.querySelector("#win-text")!
      for (const target of [promptTa, sysText, panelText]) {
        assert.equal(isSelectionGesture({ type: "pointerup", button: 0, clientX: 60, clientY: 10, target }, { x: 10, y: 10, target }), false)
        assert.equal(isSelectionGesture({ type: "pointerup", button: 0, detail: 2, clientX: 10, clientY: 10, target }, { x: 10, y: 10, target }), false)
        assert.equal(isSelectionGesture({ type: "keyup", shiftKey: true, key: "ArrowRight", target }, null), false)
        assert.equal(isSelectionGesture({ type: "keyup", ctrlKey: true, key: "a", target }, null), false)
      }
      assert.equal(isSelectionGesture({ type: "pointerup", button: 0, clientX: 60, clientY: 10, target: winText }, { x: 10, y: 10, target: winText }), true)
      assert.equal(isSelectionGesture({ type: "keyup", shiftKey: true, key: "ArrowRight", target: winText }, null), true)

      // Dragging text inside a window and releasing just past the window border must remain a valid selection gesture.
      for (const outside of [sysText, panelText, promptTa]) {
        assert.equal(isNoteBlockedGesture({ type: "pointerup", button: 0, clientX: 200, clientY: 10, target: outside }, { x: 10, y: 10, target: winText }), false)
        assert.equal(isSelectionGesture({ type: "pointerup", button: 0, clientX: 200, clientY: 10, target: outside }, { x: 10, y: 10, target: winText }), true)
      }
      // Keyboard selection when focus sits on the window frame (tabIndex=-1) must remain active.
      const frame = doc.querySelector(".window-frame")!
      assert.equal(isSelectionGesture({ type: "keyup", shiftKey: true, key: "ArrowRight", target: frame }, null), true)
      assert.equal(isSelectionGesture({ type: "keyup", ctrlKey: true, key: "a", target: frame }, null), true)
    },
  ))

test("row 2925: clearing a window selection does not dismiss that anchor when the same text is marked again with the keyboard", () =>
  withDom(
    `<section class="window-frame" tabindex="-1"><div class="window-body"><p id="note-line">Repeatable line</p></div></section>`,
    async doc => {
      const client = {
        localDaemonProtocolVersion: 1041,
        send: async (request: { Notes?: { command?: { anchor?: unknown; box_css?: unknown } } }) => ({
          Notes: {
            result: {
              event: "selection_changed",
              selection: {
                anchor: request.Notes?.command?.anchor,
                box_css: request.Notes?.command?.box_css ?? null,
              },
            },
          },
        }),
      }
      let controller!: NotesController
      const layer = new NoteSelectionLayer({
        binding: () => "owner",
        scope: () => "owner",
        client: () => client,
        sessionId: () => "room-1",
        changed: invalidate => {
          if (invalidate) controller.clearSelection()
          else void controller.refresh()
        },
      })
      controller = new NotesController({
        client: () => client as never,
        binding: () => "owner",
        surface: () => layer.surface(),
      })
      const unmount = layer.mount(() => controller.composing)
      try {
        // 1) Mark text and open the bubble.
        selectNode(doc, "#note-line")
        doc.dispatchEvent(new doc.defaultView!.Event("selectionchange"))
        await new Promise(resolve => setTimeout(resolve, 10))
        assert.equal(controller.selection?.anchor.quote.exact, "Repeatable line")

        // 2) Clear the selection with the keyboard (no pointerdown) so selectionLayer invalidates.
        doc.defaultView!.getSelection()!.removeAllRanges()
        doc.dispatchEvent(new doc.defaultView!.Event("selectionchange"))
        await new Promise(resolve => setTimeout(resolve, 10))
        assert.equal(controller.selection, null)

        // 3) Mark the exact same text again with the keyboard: the bubble must return.
        selectNode(doc, "#note-line")
        doc.dispatchEvent(new doc.defaultView!.Event("selectionchange"))
        await new Promise(resolve => setTimeout(resolve, 10))
        const remarked = controller.selection as { anchor: { quote: { exact: string } } } | null
        assert.equal(remarked?.anchor.quote.exact, "Repeatable line", "re-marking the same text with the keyboard must show Leave a note again")
      } finally {
        unmount()
        controller.dispose()
      }
    },
  ))

const windowText = `<section class="window-frame"><div class="window-body"><h2 id="heading">Contacts</h2></div></section>`
const mark = async (doc: Document, selector: string) => {
  selectNode(doc, selector)
  doc.dispatchEvent(new doc.defaultView!.Event("selectionchange"))
  await new Promise(resolve => setTimeout(resolve, 10))
}

test("row 3404: text marked in a window offers a note while the prompt's target has no connection, and keeps it when the connection comes", () =>
  withDom(windowText, async doc => {
    const sent: unknown[] = []
    const connection = { localDaemonProtocolVersion: 1160, send: async (request: { Notes: { command: { anchor: unknown; box_css: unknown } } }) => {
      sent.push(request)
      const { anchor, box_css } = request.Notes.command
      return { Notes: { result: { event: "selection_changed", selection: { anchor, box_css } } } }
    } }
    let client: typeof connection | null = null
    const deps = { client: () => client as never, binding: () => "nobody" }
    const layer: NoteSelectionLayer = new NoteSelectionLayer({ ...deps, scope: () => "person", changed: invalidate => { if (invalidate) controller.clearSelection(); else void controller.refresh() } })
    const controller = new NotesController({ ...deps, surface: () => layer.surface() })
    const unmount = layer.mount(() => controller.composing)
    try {
      await mark(doc, "#heading")
      assert.equal(controller.selection?.anchor.quote.exact, "Contacts", "the first mark offers the note")
      assert.equal(controller.error, null)
      client = connection
      controller.syncTarget()
      assert.equal(controller.selection?.anchor.quote.exact, "Contacts", "the connection that arrives is not another target")
      await controller.refresh()
      assert.equal(sent.length, 1, "and is used from then on")
      await controller.compose()
      assert.equal(controller.frozen()?.quote, "Contacts")
    } finally { unmount(); controller.dispose() }
  }))

test("row 3404: the press that brings another window, Room and machine in front marks text there at once", () =>
  withDom(windowText, async doc => {
    let front = "workflow"
    const clients: Record<string, object> = { workflow: {}, app: {} }
    const layer = new NoteSelectionLayer({ binding: () => front, client: () => clients[front], sessionId: () => front, scope: () => "person", changed: () => {} })
    const unmount = layer.mount(() => false)
    try {
      front = "app"
      await mark(doc, "#heading")
      assert.ok(layer.surface(), "the first mark after another window was in front is a note target")
    } finally { unmount() }
  }))

test("row 3404: text that is still marked follows the prompt to its new target, never to another person", () =>
  withDom(windowText, async doc => {
    let binding = "nobody", person = "person"
    const layer = new NoteSelectionLayer({ binding: () => binding, scope: () => person, changed: () => {} })
    const unmount = layer.mount(() => false)
    try {
      await mark(doc, "#heading")
      assert.ok(layer.surface())
      binding = "assistant"
      layer.retarget()
      assert.equal((await layer.surface()?.selection?.())?.anchor.quote.exact, "Contacts", "the button stays while the words stay marked")
      person = "another person"
      layer.retarget()
      assert.equal(layer.surface(), null, "somebody else's marked words are not offered")
    } finally { unmount() }
  }))

test("row 3404: while nobody can receive a note there is no button and no error; it comes when somebody can", () =>
  withDom(windowText, async doc => {
    let nobody = true
    const deps = { client: () => null, binding: () => "nobody", nobody: () => nobody }
    const layer: NoteSelectionLayer = new NoteSelectionLayer({ ...deps, scope: () => "person", changed: invalidate => { if (invalidate) controller.clearSelection(); else void controller.refresh() } })
    const controller = new NotesController({ ...deps, surface: () => layer.surface() })
    const unmount = layer.mount(() => controller.composing), offered = () => controller.selection?.anchor.quote.exact ?? null
    try {
      await mark(doc, "#heading")
      assert.equal(offered(), null, "no button while a Room loads")
      assert.equal(controller.error, null)
      nobody = false
      layer.retarget()
      await controller.refresh()
      assert.equal(offered(), "Contacts", "the words are still marked: the button comes by itself")
      nobody = true
      await controller.refresh()
      assert.equal(offered(), null, "and goes when nobody is left")
    } finally { unmount(); controller.dispose() }
  }))

test("row 3404: a page's selection waits quietly for the connection of its target", async () => {
  const requests: unknown[] = []
  const window = { kind: "kernel_browser" as const, tab_id: "tab-1", generation: 1 }
  const selection = { anchor: { window, url: "https://example.test/", document_id: "d", hint: null, quote: { exact: "Page words", prefix: "", suffix: "" } }, box_css: null }
  const client = { localDaemonProtocolVersion: 1160, send: async (request: unknown) => { requests.push(request); return { Notes: { result: { event: "selection_changed", selection } } } } }
  let connected = false
  const surface = { window, client: client as never, page: { width: 100, height: 100 }, rendered: null }
  const controller = new NotesController({ client: () => connected ? client as never : null, preparing: () => !connected, binding: () => "assistant", surface: () => surface })
  await controller.refresh(true)
  assert.equal(controller.error, null, "no refusal while the connection is on its way")
  assert.equal(requests.length, 0)
  connected = true
  await controller.refresh()
  assert.equal(controller.selection?.anchor.quote.exact, "Page words")
  controller.dispose()
})
