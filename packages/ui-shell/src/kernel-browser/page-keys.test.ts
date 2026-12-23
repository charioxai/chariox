// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { BrowserMirror2Renderer } from "../kernel/browser-mirror2.js"
import { notePageSite, shownPageOfTab } from "../kernel/mirror-input-page.js"
import { bindBrowserCanvasInput } from "./canvas-text-input.js"
import { startBrowserPage } from "./page-runtime.js"

const settle = (ms = 5) => new Promise<void>(resolve => setTimeout(resolve, ms))
for (const [id, url] of [["old", "https://shop.example/"], ["new", "https://shop.example/film"], ["third", "https://third.example/"]] as const) notePageSite(id, url)

/** A Browser window on the copy of page "old", with the person's keys in it. */
async function onPage(name: string, retryMs = 60_000) {
  const dom = new JSDOM("<!doctype html><section data-room-browser tabindex='-1'><div></div><canvas tabindex='0'></canvas></section><input>", { pretendToBeVisual: true })
  const { document } = dom.window, container = document.querySelector("div")!, canvas = document.querySelector("canvas")!
  canvas.hidden = true
  let chat = (_event: KeyboardEvent) => {}
  document.addEventListener("keydown", event => { chat(event) }) // the app's own listener is there before the page's
  const got: string[] = [], frames: ((changed: boolean) => void)[] = []
  let sequence = 0, handlers: any, video: string | undefined, latest: any, waiting: { action: object; page: string }[] = [], copies = 0
  const note = (page: string | undefined, action: any) => { got.push(`${page} ${action.modifiers === 8 ? "Shift+" : ""}${action.text ?? action.key}`) }
  const frame = document.createElement("iframe"); container.append(frame)
  const renderer: any = { frame, painted: true, acceptsInput: true, documentId: "old", typeFor: note, readyForHandover: async () => true, handover() {}, takeTypeAhead: () => waiting.splice(0) }
  const runtime = startBrowserPage(
    { client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) }, binding: { tab_id: `keys-${name}`, generation: 1, device_scale_factor: 1 }, container, canvas, transientFallbackRetryMs: retryMs, shownPage: shownPageOfTab(`keys-${name}`), onMode() {}, onMirror() {}, onError() {} },
    {
      mirror: async () => assert.fail("not used"),
      mirror2: (async (_t: any, _c: any, _b: any, h: any) => { copies++; handlers = h; return { renderer, close: async () => {}, input: async () => {}, synchronize: async () => latest, wake() {} } }) as any,
      display: (async () => ({ tabDisplay: true, viewport: { width: 910, height: 460 }, get documentId() { return video }, park: async () => {}, next: () => new Promise<boolean>(resolve => { frames.push(resolve) }), input: async (action: object) => { note(video, action) }, close: async () => {} })) as any,
    },
  )
  canvas.addEventListener("keydown", event => { runtime.input(event.key.length > 1 ? { kind: "key", key: event.key } as any : { kind: "text", text: event.key }) })
  await settle()
  const packet = (page: string, more: object = {}) => ({ wire: 2, sequence: ++sequence, document_id: page, reset: true, css_width: 910, css_height: 460, scroll: [0, 0], resources: [], tiles: [], ...more })
  handlers.packet(packet("old", { snapshot_complete: true })); await settle()
  frame.focus(); assert.ok(document.activeElement === frame)
  // A browser does not focus anything inside an inert element; jsdom does.
  const focus = frame.focus.bind(frame)
  frame.focus = () => { if (!(container as any).inert) focus() }
  return {
    first: (listener: typeof chat) => { chat = listener },
    got, document, canvas, frame, copies: () => copies,
    /** The link was followed: the old copy goes inert, and a browser takes the focus out of an inert frame. */
    follow: async (page = "new", url?: string, blurred = true) => { renderer.documentId = page; latest = packet(page, url ? { url } : {}); handlers.preparing(latest); if (blurred) { frame.blur(); assert.ok(document.activeElement === document.body); await settle() } },
    /** Typed while nothing has the focus and the next page's copy is on its way: that copy keeps it. */
    ahead: (key: string, page = "old") => { waiting.push({ action: { kind: "key", key }, page }) },
    noCopy: async () => { handlers.packet({ wire: 2, sequence: ++sequence, fallback: "byte_budget" }); await settle() },
    paint: async (page = "new") => { video = page; for (let count = 0; count < 2; count++) { for (let i = 0; !frames.length && i < 100; i++) await settle(); for (const resolve of frames.splice(0)) resolve(true) } await settle() },
    copy: async (page = "new") => { latest = packet(page, { snapshot_complete: true }); handlers.packet(latest); for (let i = 0; i < 60 && !canvas.hidden; i++) await settle() },
    type: (text: string) => { for (const key of text) document.activeElement!.dispatchEvent(new dom.window.KeyboardEvent("keydown", { key, bubbles: true, cancelable: true })) },
    close: async () => { const closing = runtime.close(); for (const resolve of frames) resolve(false); await closing; dom.window.close() },
  }
}

test("row 1754: after a followed link the first letters reach the page that is shown as video", async () => {
  const b = await onPage("video")
  try {
    await b.follow(); await b.noCopy(); await b.paint(); b.type("abc")
    assert.deepEqual(b.got, ["new a", "new b", "new c"]); assert.ok(b.document.activeElement === b.canvas)
  } finally { await b.close() }
})

test("row 1754: letters typed on the way to that page come first, in order", async () => {
  const b = await onPage("way"), chat: string[] = []
  // The chat takes a letter typed on nothing unless somebody took it before (terminal-os/prompt-bar.tsx).
  b.first(event => { if (!event.defaultPrevented && event.target === b.document.body) chat.push(event.key) })
  try {
    await b.follow(); b.ahead("a"); b.ahead("Shift+Enter"); await b.noCopy(); b.type("b"); assert.deepEqual(b.got, [])
    await b.paint(); b.type("c")
    assert.deepEqual(b.got, ["new a", "new Shift+Enter", "new b", "new c"]); assert.deepEqual(chat, [])
  } finally { await b.close() }
})

test("row 1754: letters typed on the old page do not reach a page of another site; the next ones do", async () => {
  const b = await onPage("site")
  try {
    await b.follow("third"); b.ahead("a"); await b.noCopy(); await b.paint("third"); b.type("b")
    assert.deepEqual(b.got, ["third b"])
  } finally { await b.close() }
})

for (const [url, arrives] of [["https://shop.example/clip", true], ["https://third.example/clip", false]] as const) test(`row 1754: a page that never got a copy is known by its address: letters typed before it ${arrives ? "reach it within the site" : "do not reach another site"}`, async () => {
  const b = await onPage(`address-${arrives}`), page = `unseen-${arrives}`
  try {
    await b.follow(page, url); b.ahead("a"); await b.noCopy(); await b.paint(page); b.type("b")
    assert.deepEqual(b.got, arrives ? [`${page} a`, `${page} b`] : [`${page} b`])
  } finally { await b.close() }
})

test("row 1754: a preview that stays takes the keys, with what waited for its copy", async () => {
  const b = await onPage("preview")
  try {
    await b.follow(); await b.paint(); b.ahead("a", "new"); assert.ok(b.document.activeElement === b.document.body, "its copy may still come")
    await settle(2_600); b.type("b"); await settle()
    assert.deepEqual(b.got, ["new a", "new b"])
  } finally { await b.close() }
})

test("row 1754: a preview whose picture keeps changing takes the keys just as soon", async () => {
  const b = await onPage("moving")
  try {
    await b.follow(); await b.paint(); b.ahead("a", "new")
    for (let count = 0; count < 9; count++) { await settle(300); await b.paint() }
    b.type("b"); await settle(); assert.deepEqual(b.got, ["new a", "new b"])
  } finally { await b.close() }
})

test("row 1754: a click on the preview keeps the keys with the page", async () => {
  const b = await onPage("click"), unbind = bindBrowserCanvasInput(b.canvas, () => {})
  try {
    await b.follow(); await b.paint(); b.ahead("a", "new")
    b.canvas.dispatchEvent(new b.document.defaultView!.Event("pointerdown", { bubbles: true })); b.canvas.focus()
    const input = b.document.activeElement as HTMLTextAreaElement
    assert.equal(input.localName, "textarea", "the video's own text input has the focus"); input.value = "half a word"
    await settle(2_600); assert.deepEqual(b.got, ["new a"])
    assert.ok(b.document.activeElement === input); assert.equal(input.value, "half a word")
  } finally { unbind(); await b.close() }
})

test("row 1754: a page without a copy that comes before the browser took the focus away still gets the keys", async () => {
  const b = await onPage("fast")
  try {
    await b.follow("new", undefined, false); await b.noCopy(); await b.paint(); b.type("ab")
    assert.deepEqual(b.got, ["new a", "new b"]); assert.ok(b.document.activeElement === b.canvas)
  } finally { await b.close() }
})

test("row 1754: a copy that replaces the video has the person's keys", async () => {
  const b = await onPage("back", 50)
  try {
    await b.follow(); await b.noCopy(); await b.paint(); assert.ok(b.document.activeElement === b.canvas)
    for (let i = 0; i < 100 && b.copies() < 2; i++) { await b.paint(); await settle(10) }
    assert.equal(b.copies(), 2); await b.copy(); assert.ok(b.canvas.hidden); assert.ok(b.document.activeElement === b.frame)
  } finally { await b.close() }
})

test("row 1754: the copy that follows the preview has the person's keys", async () => {
  const b = await onPage("copy")
  try { await b.follow(); await b.paint(); await b.copy(); assert.ok(b.canvas.hidden); assert.ok(b.document.activeElement === b.frame) } finally { await b.close() }
})

for (const [what, move] of [["typed elsewhere", "focus"], ["pressed elsewhere", "press"]] as const) test(`row 1754: a person who ${what} on the way keeps their keys there`, async () => {
  const b = await onPage(move), field = b.document.querySelector("input")!
  try {
    await b.follow(); if (move === "focus") field.focus(); else field.dispatchEvent(new b.document.defaultView!.Event("pointerdown", { bubbles: true }))
    const before = b.document.activeElement
    await b.noCopy(); await b.paint(); b.type("a")
    assert.ok(b.document.activeElement === before); assert.deepEqual(b.got, [])
  } finally { await b.close() }
})

test("row 1754: a touch screen's keyboard stays closed", async () => {
  const b = await onPage("touch")
  try {
    (b.document.defaultView as any).matchMedia = () => ({ matches: true })
    await b.follow(); await b.noCopy(); await b.paint(); assert.ok(b.document.activeElement === b.document.body)
  } finally { await b.close() }
})

test("row 1754: what waited leaves the copy once, in order", () => {
  const copy = { typeAhead: [{ action: { kind: "key", key: "a" }, page: "old", at: 1 }, { action: { kind: "key", key: "b" }, page: "new", at: 2 }] }
  const take = () => BrowserMirror2Renderer.prototype.takeTypeAhead.call(copy as never).map(({ action, page }: any) => `${page} ${action.key}`)
  assert.deepEqual(take(), ["old a", "new b"]); assert.deepEqual(take(), [])
})
