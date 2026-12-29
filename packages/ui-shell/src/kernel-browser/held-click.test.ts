// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { captureHeldClick, captureWindowClick, heldClickState, replayHeldClick } from "./held-click.js"
import { notePageFrame, notePageSite } from "../kernel/mirror-input-page.js"

notePageSite("old", "https://a.example/one")
notePageSite("new", "https://a.example/two")
notePageSite("other", "https://b.example/one")

function rect(left: number, top: number, width: number, height: number): DOMRect {
  return { left, top, width, height, right: left + width, bottom: top + height, x: left, y: top, toJSON: () => ({}) } as DOMRect
}

function makeFrame(hostDoc: Document, pageDom: JSDOM, inert: boolean): HTMLIFrameElement {
  const frame = hostDoc.createElement("iframe")
  notePageFrame(frame, "old") // the same page, copied anew
  frame.inert = inert
  frame.style.visibility = "visible"
  Object.defineProperty(frame, "contentDocument", { configurable: true, get: () => pageDom.window.document })
  Object.defineProperty(frame, "offsetWidth", { configurable: true, value: 400 })
  Object.defineProperty(frame, "offsetHeight", { configurable: true, value: 300 })
  frame.getBoundingClientRect = () => rect(0, 0, 400, 300)
  Object.defineProperty(pageDom.window, "innerWidth", { configurable: true, value: 400 })
  Object.defineProperty(pageDom.window, "innerHeight", { configurable: true, value: 300 })
  return frame
}

test("captureHeldClick and replayHeldClick pierce open Shadow DOM and find shifted shadow targets", () => {
  const hostDom = new JSDOM("<!doctype html><html><body><div id='host'></div></body></html>")
  const host = hostDom.window.document.getElementById("host")!

  const buildPage = (btnTop: number) => {
    const dom = new JSDOM("<!doctype html><html><body></body></html>")
    const doc = dom.window.document
    const comp = doc.createElement("my-nav")
    doc.body.append(comp)
    const sr = comp.attachShadow({ mode: "open" })
    const btn = doc.createElement("button")
    btn.id = "save-btn"
    btn.textContent = "Save"
    btn.getBoundingClientRect = () => rect(80, btnTop, 100, 40)
    let clicked = false
    btn.addEventListener("click", () => { clicked = true })
    sr.append(btn)
    const other = doc.createElement("div")
    other.textContent = "Header"
    sr.append(other)
    ;(doc as unknown as { elementFromPoint: (x: number, y: number) => Element | null }).elementFromPoint = () => comp
    ;(sr as unknown as { elementFromPoint: (x: number, y: number) => Element | null }).elementFromPoint = (_x, y) =>
      y >= btnTop && y < btnTop + 40 ? btn : other
    return { dom, btn, isClicked: () => clicked }
  }

  try {
    const oldPage = buildPage(40)
    const oldFrame = makeFrame(hostDom.window.document, oldPage.dom, true)
    host.append(oldFrame)
    const held = captureHeldClick(host, new hostDom.window.MouseEvent("click", { button: 0, clientX: 120, clientY: 60 }), 100)
    assert.ok(held)
    assert.equal(held.tag, "button")
    assert.equal(held.id, "save-btn")
    assert.equal(held.text, "Save")

    // Shifted down to y=140 in the new document: must still find the unique shadow button and click it.
    const newPage = buildPage(140)
    const newFrame = makeFrame(hostDom.window.document, newPage.dom, false)
    assert.match(heldClickState(newFrame, held), /under=other;same=1/)
    assert.equal(replayHeldClick(newFrame, held, 150), true)
    assert.equal(newPage.isClicked(), true)
    oldPage.dom.window.close()
    newPage.dom.window.close()
  } finally {
    hostDom.window.close()
  }
})

test("slotted interactive target resolves shadow button and distinguishes swapped slotted labels", () => {
  const hostDom = new JSDOM("<!doctype html><html><body><div id='host'></div></body></html>")
  const host = hostDom.window.document.getElementById("host")!

  const buildSlottedPage = (labelText: string) => {
    const dom = new JSDOM("<!doctype html><html><body></body></html>")
    const doc = dom.window.document
    const comp = doc.createElement("fancy-btn")
    const span = doc.createElement("span")
    span.textContent = labelText
    comp.append(span)
    doc.body.append(comp)
    const sr = comp.attachShadow({ mode: "open" })
    const btn = doc.createElement("button")
    btn.getBoundingClientRect = () => rect(50, 50, 120, 40)
    const slot = doc.createElement("slot")
    btn.append(slot)
    sr.append(btn)
    Object.defineProperty(span, "assignedSlot", { configurable: true, get: () => slot })
    ;(slot as unknown as { assignedNodes: () => Node[] }).assignedNodes = () => [span]
    let clicked = false
    btn.addEventListener("click", () => { clicked = true })
    ;(doc as unknown as { elementFromPoint: () => Element | null }).elementFromPoint = () => span
    return { dom, btn, isClicked: () => clicked }
  }

  try {
    const oldPage = buildSlottedPage("Save")
    const oldFrame = makeFrame(hostDom.window.document, oldPage.dom, true)
    host.append(oldFrame)
    const held = captureHeldClick(host, new hostDom.window.MouseEvent("click", { button: 0, clientX: 90, clientY: 70 }), 100)
    assert.ok(held)
    assert.equal(held.tag, "button")
    assert.equal(held.text, "Save")

    // If the button at the same coordinates now holds "Cancel", replay must refuse it.
    const swappedPage = buildSlottedPage("Cancel")
    const swappedFrame = makeFrame(hostDom.window.document, swappedPage.dom, false)
    assert.equal(replayHeldClick(swappedFrame, held, 150), false)
    assert.equal(swappedPage.isClicked(), false)

    // Matching "Save" button replays cleanly.
    const matchingPage = buildSlottedPage("Save")
    const matchingFrame = makeFrame(hostDom.window.document, matchingPage.dom, false)
    assert.equal(replayHeldClick(matchingFrame, held, 150), true)
    assert.equal(matchingPage.isClicked(), true)

    oldPage.dom.window.close()
    swappedPage.dom.window.close()
    matchingPage.dom.window.close()
  } finally {
    hostDom.window.close()
  }
})

test("a held click presses the same button on its own page only, never on another page of its site or on another site", () => {
  const hostDom = new JSDOM("<!doctype html><html><body><div id='host'></div></body></html>")
  const host = hostDom.window.document.getElementById("host")!
  const buildPage = () => {
    const dom = new JSDOM("<!doctype html><html><body><button id='next'>Next</button></body></html>")
    const button = dom.window.document.getElementById("next")!
    let clicks = 0
    button.addEventListener("click", () => { clicks++ })
    button.getBoundingClientRect = () => rect(80, 40, 100, 40)
    ;(dom.window.document as unknown as { elementFromPoint: () => Element }).elementFromPoint = () => button
    return { dom, clicks: () => clicks }
  }
  const press = new hostDom.window.MouseEvent("click", { button: 0, clientX: 120, clientY: 60 })
  host.getBoundingClientRect = () => rect(0, 0, 400, 300)
  try {
    host.append(makeFrame(hostDom.window.document, buildPage().dom, true))
    const next = buildPage(), frame = makeFrame(hostDom.window.document, next.dom, false)
    for (const held of [captureHeldClick(host, press, 100)!, captureWindowClick(host, press, 100, "old")!, captureWindowClick(host, press, 100, undefined)!]) {
      for (const page of ["new", "other"]) {
        notePageFrame(frame, page)
        assert.equal(replayHeldClick(frame, held, 150), false)
        assert.equal(next.clicks(), 0)
      }
    }
    notePageFrame(frame, "old")
    assert.equal(replayHeldClick(frame, captureHeldClick(host, press, 100)!, 150), true)
    assert.equal(next.clicks(), 1)
    // Row 1840: a reload or re-open of the exact same URL (or BFCache preview -> live copy) delivers the held click to the unique matching control.
    notePageSite("old-reload", "https://a.example/one")
    notePageFrame(frame, "old-reload")
    assert.equal(replayHeldClick(frame, captureHeldClick(host, press, 100)!, 150), true)
    assert.equal(next.clicks(), 2)
    // Window clicks have no element fingerprint and must still be refused when the document id changes, even at the same URL.
    assert.equal(replayHeldClick(frame, captureWindowClick(host, press, 100, "old")!, 150), false)
    assert.equal(next.clicks(), 2)
    next.dom.window.close()
  } finally {
    hostDom.window.close()
  }
})

test("Row 1840: same-URL reload refuses repeated buttons when rows shift and refuses window clicks onto a different button", () => {
  const hostDom = new JSDOM("<!doctype html><html><body><div id='host'></div></body></html>")
  const host = hostDom.window.document.getElementById("host")!
  host.getBoundingClientRect = () => rect(0, 0, 400, 300)
  notePageSite("list-doc-1", "https://a.example/list")
  notePageSite("list-doc-2", "https://a.example/list")
  const buildList = (labels: readonly string[]) => {
    const dom = new JSDOM(`<!doctype html><html><body>${labels.map(label => `<button>${label}</button>`).join("")}</body></html>`)
    const buttons = [...dom.window.document.querySelectorAll("button")]
    const clicked: number[] = []
    buttons.forEach((btn, i) => {
      btn.getBoundingClientRect = () => rect(20, 20 + i * 50, 100, 40)
      btn.addEventListener("click", () => { clicked.push(i) })
    })
    ;(dom.window.document as unknown as { elementFromPoint: () => Element | null }).elementFromPoint = () => buttons[0] ?? null
    return { dom, clicked }
  }
  const press = new hostDom.window.MouseEvent("click", { button: 0, clientX: 50, clientY: 35 })
  try {
    const oldList = buildList(["Delete", "Delete"])
    const oldFrame = makeFrame(hostDom.window.document, oldList.dom, true)
    notePageFrame(oldFrame, "list-doc-1")
    host.append(oldFrame)
    const heldButton = captureHeldClick(host, press, 100)!
    const heldWindow = captureWindowClick(host, press, 100, "list-doc-1")!

    // Repeated Delete buttons in a new document at the same URL: row 2 shifted into row 1's spot -> must be refused.
    const movedList = buildList(["Delete", "Delete"])
    const movedFrame = makeFrame(hostDom.window.document, movedList.dom, false)
    notePageFrame(movedFrame, "list-doc-2")
    assert.equal(replayHeldClick(movedFrame, heldButton, 150), false)
    assert.deepEqual(movedList.clicked, [])

    // Two rows -> one row remaining after reload: the remaining Delete button is not unique in the source doc -> must be refused.
    const oneLeftList = buildList(["Delete"])
    const oneLeftFrame = makeFrame(hostDom.window.document, oneLeftList.dom, false)
    notePageFrame(oneLeftFrame, "list-doc-2")
    assert.equal(replayHeldClick(oneLeftFrame, heldButton, 150), false)
    assert.deepEqual(oneLeftList.clicked, [])

    // Window click over a reloaded same-URL page where a different button sits at the point -> must be refused.
    const replacedPage = buildList(["Confirm payment"])
    const replacedFrame = makeFrame(hostDom.window.document, replacedPage.dom, false)
    notePageFrame(replacedFrame, "list-doc-2")
    assert.equal(replayHeldClick(replacedFrame, heldWindow, 150), false)
    assert.deepEqual(replacedPage.clicked, [])

    // Mirror links use href="#" (unvisited) and href="" (visited): a unique link whose visited state changed still replays.
    notePageSite("story-doc-1", "https://a.example/story")
    notePageSite("story-doc-2", "https://a.example/story")
    const buildLinkPage = (href: string) => {
      const dom = new JSDOM(`<!doctype html><html><body><a href="${href}">Read story</a></body></html>`)
      const link = dom.window.document.querySelector("a")!
      let clicks = 0
      link.getBoundingClientRect = () => rect(20, 20, 120, 30)
      link.addEventListener("click", () => { clicks++ })
      ;(dom.window.document as unknown as { elementFromPoint: () => Element | null }).elementFromPoint = () => link
      return { dom, clicks: () => clicks }
    }
    const oldLinkPage = buildLinkPage("#")
    const oldLinkFrame = makeFrame(hostDom.window.document, oldLinkPage.dom, true)
    notePageFrame(oldLinkFrame, "story-doc-1")
    host.replaceChildren(oldLinkFrame)
    const heldLink = captureHeldClick(host, press, 100)!
    const visitedLinkPage = buildLinkPage("")
    const visitedLinkFrame = makeFrame(hostDom.window.document, visitedLinkPage.dom, false)
    notePageFrame(visitedLinkFrame, "story-doc-2")
    assert.equal(replayHeldClick(visitedLinkFrame, heldLink, 150), true)
    assert.equal(visitedLinkPage.clicks(), 1)

    oldList.dom.window.close()
    movedList.dom.window.close()
    oneLeftList.dom.window.close()
    replacedPage.dom.window.close()
    oldLinkPage.dom.window.close()
    visitedLinkPage.dom.window.close()
  } finally {
    hostDom.window.close()
  }
})
