// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
// Preload capture-exclusions before installing a jsdom window so dom-primitives sees Node mode.
import "../screenshot/capture-exclusions.js"

const storageKey = "chariox.os.painted-view.v1"

/** A Room as its window's tab shows it. `phase` null: the frame is up, the Room inside it is not drawn yet. */
const roomTab = (id: string, phase: string | null, tab = `tab-${id}`, shown = true) => `<div class="window-body" data-tab-panel="${tab}"${shown ? "" : " hidden inert"}>${phase === null ? "" : `<section data-room-window="${id}" data-room-kernel-id="kernel-1" data-room-phase="${phase}"><div data-room-pane="agent-${id}"><div class="agent-head">Agent ${id}</div><div class="agent-terminal">Reply of ${id}</div></div><footer class="room-window-footer">Footer of ${id}</footer></section>`}</div>`
const frame = (id: string, ...tabs: string[]) => `<section data-window-id="win-${id}"><header class="window-header">Window ${id}</header>${tabs.join("")}</section>`
const shell = (...frames: string[]) => `<div data-terminal-os><main class="desktop">${frames.join("")}</main></div>`

type Page = { readonly document: Document; readonly stored: () => string | null; readonly settle: () => Promise<void>; readonly leave: () => Promise<string | null>; readonly pictures: () => string[]; readonly place: (window: string, x: number, width: number) => void; readonly leftOf: (picture: string) => string | undefined }

/** One document of the tab: what it draws, and the view the document before it left. */
async function withPage(body: string, stored: string | null, run: (page: Page) => Promise<void>): Promise<void> {
  const page = new JSDOM(`<!doctype html><body><div id="app">${body}</div></body>`, { url: "https://chariox.test/terminal", pretendToBeVisual: true }).window
  const frames: FrameRequestCallback[] = []
  Object.assign(globalThis, {
    window: page, document: page.document, localStorage: page.localStorage, sessionStorage: page.sessionStorage,
    innerWidth: page.innerWidth, innerHeight: page.innerHeight, MutationObserver: page.MutationObserver, Element: page.Element, HTMLElement: page.HTMLElement,
    getComputedStyle: page.getComputedStyle.bind(page),
    requestAnimationFrame: (callback: FrameRequestCallback) => { frames.push(callback); return frames.length },
    ResizeObserver: undefined,
    CSS: { escape: (value: string) => value },
  })
  const places = new Map<string, { x: number; width: number }>()
  page.Element.prototype.getBoundingClientRect = function (this: Element) {
    const { x, width } = places.get(this.closest("[data-window-id]")?.getAttribute("data-window-id") ?? "") ?? { x: 0, width: 400 }
    return { x, y: 0, left: x, top: 0, right: x + width, bottom: 300, width, height: 300, toJSON: () => ({}) }
  }
  page.localStorage.setItem("chariox.browser-cache-principal-v1", "principal")
  if (stored !== null) page.sessionStorage.setItem(storageKey, stored)
  const { startOsViewFirstPaint, startOsViewCache } = await import("./os-view-cache-page.js")
  const { pageRuntimeState } = await import("@chariox/kernel-transport/page-runtime-state")
  // Each document of a real tab starts with its own state.
  pageRuntimeState<{ started: boolean }>("os-view-first-paint", () => ({ started: false })).started = false
  const settle = async () => { for (let turn = 0; turn < 3; turn++) { await new Promise(resolve => setTimeout(resolve, 0)); while (frames.length) frames.shift()!(0) } }
  try {
    startOsViewFirstPaint()
    startOsViewCache(page.document)
    await run({
      document: page.document,
      stored: () => page.sessionStorage.getItem(storageKey),
      settle,
      leave: async () => { page.dispatchEvent(new page.Event("pagehide")); await settle(); return page.sessionStorage.getItem(storageKey) },
      pictures: () => [...page.document.querySelectorAll("[data-os-cached-view]")].map(picture => picture.textContent!.trim()),
      // The shell writes a window's place into its style.
      place: (window, x, width) => { places.set(window, { x, width }); page.document.querySelector(`[data-window-id="${window}"]`)?.setAttribute("style", `left:${x}px;width:${width}px`) },
      leftOf: picture => [...page.document.querySelectorAll<HTMLElement>("[data-os-cached-view]")].find(view => view.textContent!.trim() === picture)?.style.left,
    })
  } finally {
    const { terminalViewCacheInvalidatedEvent } = await import("../terminal/terminal-view-cache-store.js")
    page.dispatchEvent(new page.Event(terminalViewCacheInvalidatedEvent))
    page.close()
  }
}

/** The view a page showing these windows leaves for the reload. */
async function leftBy(body: string): Promise<string> {
  let stored: string | null = null
  await withPage(body, null, async page => { stored = await page.leave() })
  assert.ok(stored, "the leaving page stored its view")
  return stored
}

test("tracker 394: closing a Room before it is drawn takes its picture away and leaves the other Room's", async () => {
  const stored = await leftBy(shell(frame("a", roomTab("a", "ready")), frame("b", roomTab("b", "ready"))))
  await withPage("", stored, async page => {
    assert.ok(page.pictures().includes("Reply of a") && page.pictures().includes("Reply of b"), "the reload paints both Rooms")
    page.document.getElementById("app")!.innerHTML = shell(frame("a", roomTab("a", null)), frame("b", roomTab("b", "loading")))
    await page.settle()
    assert.ok(page.pictures().includes("Reply of a") && page.pictures().includes("Reply of b"), "both stay while their windows wait for their Rooms")
    page.document.querySelector('[data-window-id="win-a"]')!.remove()
    await page.settle()
    assert.deepEqual(page.pictures().filter(text => /\ba\b/.test(text)), [], "nothing of the closed Room stays")
    assert.ok(page.pictures().includes("Reply of b"), "the open Room keeps its picture until it is drawn")
    page.document.querySelector<HTMLElement>('[data-room-window="b"]')!.dataset.roomPhase = "ready"
    await page.settle()
    assert.deepEqual(page.pictures(), [], "the open Room's picture goes once the Room is drawn")
  })
})

test("tracker 394: closing a Room's tab takes its picture away while its window stays for another tab", async () => {
  const stored = await leftBy(shell(frame("a", roomTab("a", "ready"), roomTab("b", "ready", "tab-b", false))))
  await withPage("", stored, async page => {
    page.document.getElementById("app")!.innerHTML = shell(frame("a", roomTab("a", "loading"), roomTab("b", "loading", "tab-b", false)))
    await page.settle()
    assert.ok(page.pictures().includes("Reply of a"), "the reload shows the open tab's Room")
    page.document.querySelector('[data-tab-panel="tab-a"]')!.remove()
    const other = page.document.querySelector('[data-tab-panel="tab-b"]')!
    other.removeAttribute("hidden"); other.removeAttribute("inert")
    await page.settle()
    assert.deepEqual(page.pictures(), [], "the closed tab's Room does not cover the tab that took its place")
  })
})

test("tracker 394: a Room put behind another tab before it is drawn does not cover it", async () => {
  const stored = await leftBy(shell(frame("a", roomTab("a", "ready"), roomTab("b", "ready", "tab-b", false))))
  await withPage("", stored, async page => {
    page.document.getElementById("app")!.innerHTML = shell(frame("a", roomTab("a", "loading", "tab-a", false), roomTab("b", "loading")))
    await page.settle()
    assert.deepEqual(page.pictures(), [])
  })
})

test("row 1506: a picture moves with its window, and goes when the window changes size", async () => {
  const stored = await leftBy(shell(frame("a", roomTab("a", "ready")), frame("b", roomTab("b", "ready"))))
  await withPage("", stored, async page => {
    page.document.getElementById("app")!.innerHTML = shell(frame("a", roomTab("a", "loading")), frame("b", roomTab("b", "loading")))
    await page.settle()
    page.place("win-a", 120, 400)
    await page.settle()
    assert.equal(page.leftOf("Reply of a"), "120px", "the picture stands where its window stands")
    assert.equal(page.leftOf("Reply of b"), "0px", "the other Room's picture stays where it was")
    page.place("win-b", 0, 800)
    await page.settle()
    assert.deepEqual(page.pictures().filter(text => /\bb\b/.test(text)), [], "a picture of the old size does not cover the wider window")
    assert.ok(page.pictures().includes("Reply of a"), "the other Room keeps its picture")
  })
})

test("row 1506: a picture stays while the reloaded shell is still placing its window", async () => {
  const stored = await leftBy(shell(frame("a", roomTab("a", "ready"))))
  await withPage("", stored, async page => {
    page.place("win-a", 40, 300)
    page.document.getElementById("app")!.innerHTML = shell(frame("a", roomTab("a", "loading")))
    await page.settle()
    assert.equal(page.leftOf("Reply of a"), "0px")
    page.place("win-a", 0, 400)
    await page.settle()
    assert.equal(page.leftOf("Reply of a"), "0px", "the picture is still up once its window is in place")
  })
})
