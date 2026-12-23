// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { BrowserMirror2Renderer } from "../kernel/browser-mirror2.js"
import { notePageSite, shownPageOfTab } from "../kernel/mirror-input-page.js"
import { typeAfterAddress, type OpenedPage } from "./address-typing.js"
import { BrowserNavigationTransition } from "./page-navigation.js"
import { startBrowserPage } from "./page-runtime.js"

const settle = () => new Promise<void>(resolve => setTimeout(resolve, 5))
for (const [id, url] of [["old", "https://shop.example/"], ["new", "https://bank.example/in"], ["new-next", "https://bank.example/home"], ["third", "https://third.example/"], ["old-next", "https://shop.example/b"]] as const) notePageSite(id, url)
notePageSite("blank", "about:blank")

/** The Browser window with one tab in it, and the view of that tab as the runtime makes it: a copy, or video. */
async function browser(name: string, kind: "copy" | "video", first: string | undefined) {
  const dom = new JSDOM("<!doctype html><section data-room-browser tabindex='-1'><div></div><canvas tabindex='0'></canvas></section><input>", { pretendToBeVisual: true })
  const { document } = dom.window, section = document.querySelector("section")!, container = document.querySelector("div")!, canvas = document.querySelector("canvas")!
  canvas.hidden = true
  const tab_id = `address-${name}`, got: string[] = [], lost: string[] = [], frames: ((changed: boolean) => void)[] = []
  let sequence = 0, handlers: any, video: string | undefined, refusing = false, copy: any
  const note = (page: string | undefined, action: { text?: string; key?: string; modifiers?: number }) => { got.push(`${page} ${action.modifiers === 8 ? "Shift+" : ""}${action.text ?? action.key}`) }
  const frame = document.createElement("iframe"); container.append(frame)
  const renderer = { frame, painted: true, acceptsInput: true, documentId: first, typeFor: note, readyForHandover: async () => true, handover() {} }
  const runtime = startBrowserPage(
    { client: { localDaemonProtocolVersion: kind === "copy" ? 1040 : 432, send: async <T>() => ({} as T) }, binding: { tab_id, generation: 1, device_scale_factor: 1 }, container, canvas, videoFallback: kind === "video" || undefined, shownPage: shownPageOfTab(tab_id), onMode() {}, onError: message => { if (message) lost.push(message) }, onMirror() {} },
    {
      mirror: async () => assert.fail("not used"),
      mirror2: (async (_t: any, _c: any, _b: any, h: any) => { handlers ??= h; return { renderer, close: async () => {}, input: async () => {}, synchronize: async () => copy, wake() {} } }) as any,
      display: (async () => ({ tabDisplay: true, viewport: { width: 910, height: 460 }, get documentId() { return video }, park: async () => {}, next: () => new Promise<boolean>(resolve => { frames.push(resolve) }), input: async (action: object) => { if (refusing) throw Object.assign(Error("refused"), { code: "user_domain_stale_reference" }); note(video, action) }, close: async () => {} })) as any,
    },
  )
  await settle()
  const show = async (page: string) => {
    if (kind === "copy") handlers.packet({ wire: 2, sequence: ++sequence, document_id: page, reset: true, snapshot_complete: true, css_width: 910, css_height: 460, scroll: [0, 0] })
    // The view asks for the next frame when it is ready for one: two of them prove it took the page.
    else { video = page; for (let frame = 0; frame < 2; frame++) { while (!frames.length) await settle(); for (const resolve of frames.splice(0)) resolve(true) } }
    await settle()
  }
  if (first) await show(first)
  section.focus()
  let answer = (_page: OpenedPage | undefined) => {}
  const end = typeAfterAddress(section, new Promise<OpenedPage | undefined>(resolve => { answer = resolve }))
  return {
    got, lost, show, end, tab_id, document,
    press: (key: string, shiftKey: boolean) => { section.dispatchEvent(new dom.window.KeyboardEvent("keydown", { key, shiftKey, bubbles: true, cancelable: true })) },
    type: (text: string, target: Element = section) => { for (const key of text) target.dispatchEvent(new dom.window.KeyboardEvent("keydown", { key, bubbles: true, cancelable: true })) },
    answer: async (document_id: string | undefined) => { answer(document_id ? { tab_id, document_id } : undefined); await settle() },
    answerNewTab: async (document_id?: string, url?: string, left?: string) => { answer({ tab_id, document_id, url, left }); await settle() },
    /** A navigation shows its page as video first; the copy takes over with the next packet. */
    preview: async (page: string) => {
      renderer.documentId = page; copy = { wire: 2, sequence: ++sequence, document_id: page, reset: true, css_width: 910, css_height: 460, scroll: [0, 0], resources: [], tiles: [] }
      handlers.preparing(copy); await settle(); video = page; for (const resolve of frames.splice(0)) resolve(true); await settle()
      assert.equal(canvas.hidden, false, "the preview is on screen")
    },
    handOver: async () => { copy = { ...copy, sequence: ++sequence, snapshot_complete: true }; handlers.packet(copy); for (let i = 0; i < 60 && !canvas.hidden; i++) await settle() },
    input: (text: string) => { runtime.input({ kind: "text", text }) },
    refuse: (value: boolean) => { refusing = value },
    close: async () => { end(); const closing = runtime.close(); for (const resolve of frames) resolve(false); await closing; dom.window.close() },
  }
}

for (const kind of ["copy", "video"] as const) {
  test(`row 1698, page shown as ${kind}: letters typed after an address reach the page it opens, in order, once it shows`, async () => {
    const b = await browser(`${kind}-order`, kind, "old")
    try {
      b.type("ab"); await b.show("old"); b.type("c"); await b.answer("new"); b.type("d"); await b.show("old"); b.type("e")
      assert.deepEqual(b.got, [], "the old page gets none of them")
      await b.show("new")
      assert.deepEqual(b.got, ["new a", "new b", "new c", "new d", "new e"]); assert.deepEqual(b.lost, [])
    } finally { await b.close() }
  })
  test(`row 1698, page shown as ${kind}: a waiting key keeps its Shift, so Shift+Enter does not send the form`, async () => {
    const b = await browser(`${kind}-shift`, kind, "old")
    try {
      b.type("a"); b.press("Enter", true); b.press("B", true); b.press("ArrowLeft", true); b.press("Enter", false)
      await b.answer("new"); await b.show("new")
      assert.deepEqual(b.got, ["new a", "new Shift+Enter", "new B", "new Shift+ArrowLeft", "new Enter"]); assert.deepEqual(b.lost, [])
    } finally { await b.close() }
  })
  test(`row 1698, page shown as ${kind}: the page may show before the address is answered`, async () => {
    const b = await browser(`${kind}-early`, kind, "old")
    try {
      b.type("ab"); await b.show("new"); b.type("c"); assert.deepEqual(b.got, [])
      await b.answer("new"); assert.deepEqual(b.got, ["new a", "new b", "new c"])
    } finally { await b.close() }
  })
  test(`row 1698, page shown as ${kind}: the window keeps the focus until its letters are out, then the page takes it`, async () => {
    const b = await browser(`${kind}-focus`, kind, "old"), section = b.document.querySelector("section")!
    try {
      section.focus(); b.type("a"); await b.show("new")
      assert.ok(b.document.activeElement === section, "the next letter still goes behind the first one"); b.type("b")
      await b.answer("new"); assert.deepEqual(b.got, ["new a", "new b"])
      assert.ok(b.document.activeElement === b.document.querySelector(kind === "copy" ? "iframe" : "canvas"))
    } finally { await b.close() }
  })
  test(`row 1698, page shown as ${kind}: a page of a third site gets nothing, and the person is told`, async () => {
    const b = await browser(`${kind}-third`, kind, "old")
    try {
      b.type("ab"); await b.answer("new"); await b.show("third"); await b.show("new")
      assert.deepEqual(b.got, []); assert.equal(b.lost.length, 1)
    } finally { await b.close() }
  })
  test(`row 1698, page shown as ${kind}: the page may send itself on within its site`, async () => {
    const b = await browser(`${kind}-on`, kind, "old")
    try { b.type("ab"); await b.answer("new"); await b.show("new-next"); assert.deepEqual(b.got, ["new-next a", "new-next b"]) } finally { await b.close() }
  })
  test(`row 1698, page shown as ${kind}: an address inside the old page's site still leaves the old page alone`, async () => {
    const b = await browser(`${kind}-inside`, kind, "old")
    try { b.type("ab"); await b.answer("old-next"); await b.show("old"); assert.deepEqual(b.got, []); await b.show("old-next"); assert.deepEqual(b.got, ["old-next a", "old-next b"]) } finally { await b.close() }
  })
}

test("row 1698: a new tab's blank page gets nothing, its first page gets the letters", async () => {
  const b = await browser("new-tab", "copy", undefined)
  try { b.type("ab"); await b.answerNewTab(); await b.show("blank"); assert.deepEqual(b.got, []); await b.show("new"); assert.deepEqual(b.got, ["new a", "new b"]) } finally { await b.close() }
})

test("row 1698: an address that opens no page, Escape and the next address drop what was typed for it", async () => {
  const none = await browser("none", "copy", "old"), left = await browser("escape", "copy", "old"), next = await browser("next", "copy", "old")
  try {
    none.type("ab"); await none.answer(undefined); await none.show("new"); assert.deepEqual(none.got, [])
    left.type("ab"); left.document.querySelector("section")!.dispatchEvent(new left.document.defaultView!.KeyboardEvent("keydown", { key: "Escape", bubbles: true })); await left.answer("new"); await left.show("new"); assert.deepEqual(left.got, [])
    next.type("ab"); next.end(); await next.answer("new"); await next.show("new"); assert.deepEqual(next.got, [])
  } finally { await none.close(); await left.close(); await next.close() }
})

test("row 1698: keys typed anywhere else are not taken", async () => {
  const b = await browser("elsewhere", "copy", "old")
  try { const field = b.document.querySelector("input")!; let seen = 0; field.addEventListener("keydown", event => { if (!event.defaultPrevented) seen++ }); b.type("ab", field); await b.answer("new"); await b.show("new"); assert.equal(seen, 2); assert.deepEqual(b.got, []) } finally { await b.close() }
})

for (const [name, then, arrives] of [["the same page gets it again, in order", "new", true], ["another page of the site does not", "new-next", false]] as const) test(`row 1698: a letter the ended video refused: ${name}`, async () => {
  const b = await browser(`refused-${then}`, "video", "new")
  try {
    b.input("a"); await settle(); b.refuse(true); b.input("b"); b.input("c"); await settle(); b.input("d")
    assert.deepEqual(b.got, ["new a"]); assert.deepEqual(b.lost, [])
    if (then !== "new") await b.show(then)
    b.refuse(false); await new Promise(resolve => setTimeout(resolve, 250))
    assert.deepEqual(b.got, arrives ? ["new a", "new b", "new c", "new d"] : ["new a"]); assert.equal(b.lost.length, arrives ? 0 : 1)
  } finally { await b.close() }
})

for (const [then, arrives] of [["new", true], ["third", false]] as const) test(`row 1698: an address without an answer in time: its letters ${arrives ? "reach its page once that opens" : "do not reach another site"}`, async () => {
  const b = await browser(`late-${then}`, "copy", "old")
  try {
    b.type("a"); await b.answerNewTab(undefined, "https://bank.example/in", "old"); b.type("b"); await b.show("old"); assert.deepEqual(b.got, [])
    await b.show(then); assert.deepEqual(b.got, arrives ? ["new a", "new b"] : []); assert.equal(b.lost.length, arrives ? 0 : 1)
  } finally { await b.close() }
})

test("row 1698: the page an unanswered address opened may be on screen before the answer; the page before it, of the same site, gets nothing", async () => {
  const early = await browser("late-early", "copy", "old"), same = await browser("late-same", "copy", "old")
  try {
    early.type("a"); await early.show("new"); await early.answerNewTab(undefined, "https://bank.example/in", "old"); assert.deepEqual(early.got, ["new a"])
    same.type("a"); await same.answerNewTab(undefined, "https://shop.example/b", "old"); await same.show("old"); assert.deepEqual(same.got, [])
    await same.show("old-next"); assert.deepEqual(same.got, ["old-next a"])
  } finally { await early.close(); await same.close() }
})

for (const copied of [true, false]) test(`row 1698: a preview passes the letters on to ${copied ? "the page's copy" : "nobody else when it stays: it takes them itself"}`, async () => {
  const b = await browser(`preview-${copied}`, "copy", "old")
  try {
    b.type("a"); await b.answer("new"); await b.preview("new"); b.type("b")
    assert.deepEqual(b.got, [], "not yet: the copy is on its way")
    if (copied) await b.handOver(); else await new Promise(resolve => setTimeout(resolve, 2_700))
    assert.deepEqual(b.got, ["new a", "new b"]); assert.deepEqual(b.lost, [])
  } finally { await b.close() }
})

for (const [then, arrives] of [["new", true], ["third", false]] as const) test(`row 1698: a slow new tab still names its blank page: its letters ${arrives ? "reach the site of its address" : "do not reach a third site"}`, async () => {
  const b = await browser(`slow-${then}`, "copy", undefined)
  try {
    b.type("ab"); await b.answerNewTab("blank", "https://bank.example/in"); await b.show("blank"); assert.deepEqual(b.got, [])
    await b.show(then); assert.deepEqual(b.got, arrives ? ["new a", "new b"] : []); assert.equal(b.lost.length, arrives ? 0 : 1)
  } finally { await b.close() }
})

for (const [what, holder] of [["the Browser window", "section"], ["the video", "canvas"]] as const) test(`row 1698: a page without a field of its own takes the keys from ${what} when the video hands over to its copy`, async () => {
  const dom = new JSDOM("<!doctype html><section data-room-browser tabindex='-1'><div><iframe></iframe></div><canvas tabindex='0'></canvas></section>")
  const { document } = dom.window, canvas = document.querySelector("canvas")!, frame = document.querySelector("iframe")!
  const packet = { wire: 2, document_id: "new", sequence: 2, reset: true, snapshot_complete: true, css_width: 910, css_height: 460, resources: [], tiles: [] } as any
  let next = (_changed: boolean) => {}, handed = false
  const transition = new BrowserNavigationTransition({
    canvas, container: document.querySelector("div")!, mirror: () => ({ renderer: { documentId: "new", frame, readyForHandover: async () => true, handover() { handed = true } }, synchronize: async () => packet }),
    attach: async () => ({ documentId: "new", viewport: { width: 910, height: 460 }, next: () => new Promise<boolean>(resolve => { next = resolve }), input: async () => {}, close: async () => { next(false) } }) as any,
    video() {}, mirrorPaint() {}, diagnostic() {},
  })
  try {
    transition.begin(packet); await settle(); next(true); await settle(); assert.ok(transition.showing)
    document.querySelector<HTMLElement>(holder)!.focus()
    transition.packet(packet); for (let i = 0; i < 100 && !handed; i++) await settle()
    assert.ok(handed); assert.ok(document.activeElement === frame)
  } finally { await transition.close(); dom.window.close() }
})

test("row 1698: a letter that waited reaches the copy as a key press, so a page without a field of its own hears it", () => {
  const copy = { typeAhead: [] as { action: object; page: string }[], flushTypeAhead() {} }
  for (const action of [{ kind: "text", text: "c" }, { kind: "key", key: "Enter" }, { kind: "key", key: "Enter", modifiers: 8 }, { kind: "key", key: "ArrowLeft", modifiers: 8 }, { kind: "key", key: "PageUp", modifiers: 8 }, { kind: "key", key: "PageDown", modifiers: 8 }, { kind: "key", key: "Space", modifiers: 8 }, { kind: "key", key: "Backspace", modifiers: 8 }, { kind: "text", text: "pasted words" }] as const) BrowserMirror2Renderer.prototype.typeFor.call(copy as never, "new", action)
  // Named keys only: a key that still carried its modifiers here would be sent as one of the undo and redo chords.
  assert.deepEqual(copy.typeAhead.map(({ action, page }) => ({ action, page })), [{ kind: "key", key: "c" }, { kind: "key", key: "Enter" }, { kind: "key", key: "Shift+Enter" }, { kind: "key", key: "Shift+ArrowLeft" }, { kind: "key", key: "Shift+PageUp" }, { kind: "key", key: "Shift+PageDown" }, { kind: "key", key: "Shift+Space" }, { kind: "key", key: "Backspace" }, { kind: "text", text: "pasted words" }].map(action => ({ action, page: "new" })))
})

test("row 1698: a key kept with Ctrl for the video is no undo on the page's copy", () => {
  const dropped: string[] = [], copy = { typeAhead: [] as { action: object }[], flushTypeAhead() {}, onInputDropped: (why: string) => dropped.push(why) }
  const press = (key: string, modifiers: number) => BrowserMirror2Renderer.prototype.typeFor.call(copy as never, "new", { kind: "key", key, modifiers })
  press("a", 2); press("ArrowLeft", 2); press("ArrowLeft", 10); press("x", 4); press("Tab", 1)
  assert.deepEqual(copy.typeAhead, []); assert.equal(dropped.length, 5)
  press("z", 2); press("Z", 10); press("y", 2); press("k", 2); press("Enter", 2); press("Enter", 0); press("Backspace", 2); press("Delete", 2)
  assert.deepEqual(copy.typeAhead.map(({ action }) => action), [{ kind: "key", key: "z", modifiers: 2 }, { kind: "key", key: "z", modifiers: 10 }, { kind: "key", key: "z", modifiers: 10 }, { kind: "key", key: "k", modifiers: 2 }, { kind: "key", key: "Enter", modifiers: 2 }, { kind: "key", key: "Enter" }, { kind: "key", key: "Ctrl+Backspace" }, { kind: "key", key: "Ctrl+Delete" }])
})
