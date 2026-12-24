// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { notePageSite, shownPageOfTab } from "../kernel/mirror-input-page.js"
import { startBrowserPage } from "./page-runtime.js"

const tick = () => new Promise<void>(resolve => setTimeout(resolve, 0))

function fakeSurface() {
  const doc = {
    hidden: false,
    activeElement: null,
    addEventListener() {},
    removeEventListener() {},
  }
  const container = {
    style: {
      opacity: "",
      setProperty() {},
      removeProperty() {},
    },
    inert: false,
    ownerDocument: doc,
    addEventListener() {},
    removeEventListener() {},
  } as unknown as HTMLElement
  const canvas = {
    hidden: false,
    width: 910,
    height: 460,
    ownerDocument: doc,
    focus() {},
  } as unknown as HTMLCanvasElement
  return { doc, container, canvas }
}

test("MP-08/MP-10 persistent byte_budget with viewport-first partial paint keeps live video running without flipping or resetting backoff", async () => {
  const { container, canvas } = fakeSurface()
  const modes: string[] = []
  const retryTimes: number[] = []
  let mirrors = 0
  let displays = 0
  let displayCloses = 0
  const handlers: any[] = []

  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 1 },
      container,
      canvas,
      transientFallbackRetryMs: 25,
      onMode: mode => modes.push(mode),
      onError: assert.fail,
      onMirror() {},
    },
    {
      mirror: async () => assert.fail("v2 required"),
      mirror2: (async (_t: any, _c: any, _b: any, h: any) => {
        const index = ++mirrors
        handlers.push(h)
        if (index > 1) {
          retryTimes.push(Date.now())
          // Simulate real kernel viewport-first partial paint followed immediately by byte_budget fallback.
          setTimeout(() => {
            h.packet({
              wire: 2,
              sequence: 1,
              reset: true,
              snapshot_complete: false,
              css_width: 910,
              css_height: 460,
              device_scale_factor: 1,
            })
            setTimeout(() => h.packet({ wire: 2, sequence: 2, fallback: "byte_budget" }), 5)
          }, 2)
        }
        return { renderer: { frame: {}, painted: true }, close: async () => {} }
      }) as any,
      display: async () => {
        displays++
        let closed = false
        return {
          viewport: { width: 910, height: 460 },
          documentId: "d1",
          next: async () => {
            if (closed) return false
            await new Promise(resolve => setTimeout(resolve, 10))
            return !closed
          },
          input: async () => {},
          close: async () => {
            if (!closed) {
              closed = true
              displayCloses++
            }
          },
        }
      },
    },
  )

  try {
    await tick()
    handlers[0].packet({
      wire: 2,
      sequence: 1,
      reset: true,
      snapshot_complete: true,
      css_width: 910,
      css_height: 460,
      device_scale_factor: 1,
    })
    handlers[0].packet({ wire: 2, sequence: 2, fallback: "byte_budget" })
    // Wait long enough for at least 3 background probes to fire and back off.
    for (let i = 0; i < 60 && retryTimes.length < 3; i++) {
      await new Promise(resolve => setTimeout(resolve, 15))
    }
    assert.ok(retryTimes.length >= 3, `expected >=3 probes, got ${retryTimes.length}`)
    assert.equal(displays, 1, "live fallback video must stay open across failed mirror probes")
    assert.equal(displayCloses, 0, "live fallback video must not close during failed mirror probes")
    assert.deepEqual(modes, ["mirror", "video"], "partial viewport-first probes must never flip mode back to mirror")
    assert.equal((container.style as any).opacity, "0")
    assert.equal(canvas.hidden, false)
    const gap1 = retryTimes[1]! - retryTimes[0]!
    const gap2 = retryTimes[2]! - retryTimes[1]!
    assert.ok(
      gap2 > gap1,
      `partial-paint fallback must not reset transient retry backoff (gap1=${gap1}ms, gap2=${gap2}ms)`,
    )
  } finally {
    await runtime.close()
  }
})

test("MP-08/MP-10 transient byte_budget recovery probes in background, drains video input, and promotes mirror without extra attach", async () => {
  const { container, canvas } = fakeSurface()
  const events: string[] = []
  let mirrors = 0
  let displays = 0
  let releaseInput!: () => void
  const handlers: any[] = []

  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 1 },
      container,
      canvas,
      transientFallbackRetryMs: 25,
      onMode: mode => events.push(`mode:${mode}`),
      onError: assert.fail,
      onMirror() {},
    },
    {
      mirror: async () => assert.fail("v2 required"),
      mirror2: (async (_t: any, _c: any, _b: any, h: any) => {
        const index = ++mirrors
        handlers.push(h)
        if (index === 2) {
          // First probe still hits byte_budget after partial viewport-first prefix.
          setTimeout(() => {
            h.packet({ wire: 2, sequence: 1, reset: true, snapshot_complete: false, css_width: 910, css_height: 460, device_scale_factor: 1 })
            setTimeout(() => h.packet({ wire: 2, sequence: 2, fallback: "byte_budget" }), 5)
          }, 2)
        }
        return {
          renderer: { frame: { id: `m${index}` }, painted: true },
          close: async () => {
            events.push(`mirror_close:${index}`)
          },
        }
      }) as any,
      display: async () => {
        displays++
        let closed = false
        return {
          viewport: { width: 910, height: 460 },
          documentId: "d1",
          next: async () => {
            if (closed) return false
            await new Promise(resolve => setTimeout(resolve, 10))
            return !closed
          },
          input: () =>
            new Promise<void>(resolve => {
              events.push("video_input_start")
              releaseInput = () => {
                events.push("video_input_done")
                resolve()
              }
            }),
          close: async () => {
            if (!closed) {
              closed = true
              events.push("display_close")
            }
          },
        }
      },
    },
  )

  try {
    await tick()
    handlers[0].packet({ wire: 2, sequence: 1, reset: true, snapshot_complete: true, css_width: 910, css_height: 460, device_scale_factor: 1 })
    handlers[0].packet({ wire: 2, sequence: 2, fallback: "byte_budget" })
    // Wait for probe 2 (mirror #3) to attach after probe 1 fails silently.
    for (let i = 0; i < 80 && mirrors < 3; i++) {
      await new Promise(resolve => setTimeout(resolve, 10))
    }
    assert.equal(mirrors, 3)
    assert.equal(displays, 1)
    assert.deepEqual(
      events.filter(e => e.startsWith("mode:") || e === "display_close"),
      ["mode:mirror", "mode:video"],
    )

    // Partial prefix on mirror #3 must keep live video visible and accepting input.
    handlers[2].packet({ wire: 2, sequence: 1, reset: true, snapshot_complete: false, css_width: 910, css_height: 460, device_scale_factor: 1 })
    await tick()
    assert.equal(canvas.hidden, false, "partial mirror must not hide live video")
    runtime.input({ kind: "text", text: "x" })
    await tick()
    assert.ok(events.includes("video_input_start"), "input during background probe goes to live video")

    // Now mirror #3 completes: promotion must wait for in-flight video input, then show mirror before closing display.
    handlers[2].packet({ wire: 2, sequence: 2, snapshot_complete: true, css_width: 910, css_height: 460, device_scale_factor: 1 })
    await tick()
    assert.equal(events.filter(e => e === "mode:mirror").length, 1, "promotion must wait for video input to drain")
    releaseInput()
    for (let i = 0; i < 60 && events.filter(e => e === "mode:mirror").length < 2; i++) {
      await new Promise(resolve => setTimeout(resolve, 5))
    }
    for (let i = 0; i < 60 && !events.includes("display_close"); i++) {
      await new Promise(resolve => setTimeout(resolve, 5))
    }
    assert.equal(mirrors, 3, "promoted background probe must become active mirror without a 4th subscribe")
    assert.equal(canvas.hidden, true)
    assert.equal((container.style as any).opacity, "")
    const inputDoneIdx = events.indexOf("video_input_done")
    const secondMirrorIdx = events.lastIndexOf("mode:mirror")
    const displayCloseIdx = events.indexOf("display_close")
    assert.ok(inputDoneIdx >= 0 && secondMirrorIdx > inputDoneIdx, `mirror promoted before input drained: ${events}`)
    assert.ok(displayCloseIdx > secondMirrorIdx, `display closed before mirror promoted: ${events}`)
  } finally {
    releaseInput?.()
    await runtime.close()
  }
})

test("MP-08/MP-10 runtime.close() during an active background probe closes both probe and live video cleanly", async () => {
  const { container, canvas } = fakeSurface()
  let mirrors = 0
  let probeClosed = false
  let displayClosed = false
  const handlers: any[] = []

  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 1 },
      container,
      canvas,
      transientFallbackRetryMs: 20,
      onMode() {},
      onError: assert.fail,
      onMirror() {},
    },
    {
      mirror: async () => assert.fail("v2 required"),
      mirror2: (async (_t: any, _c: any, _b: any, h: any) => {
        const index = ++mirrors
        handlers.push(h)
        return {
          renderer: { frame: {}, painted: false },
          close: async () => {
            if (index === 2) probeClosed = true
          },
        }
      }) as any,
      display: async () => {
        let closed = false
        return {
          viewport: { width: 910, height: 460 },
          documentId: "d1",
          next: async () => {
            if (closed) return false
            await new Promise(resolve => setTimeout(resolve, 10))
            return !closed
          },
          input: async () => {},
          close: async () => {
            closed = true
            displayClosed = true
          },
        }
      },
    },
  )

  await tick()
  handlers[0].packet({ wire: 2, sequence: 1, fallback: "byte_budget" })
  for (let i = 0; i < 60 && mirrors < 2; i++) {
    await new Promise(resolve => setTimeout(resolve, 10))
  }
  assert.equal(mirrors, 2)
  await runtime.close()
  assert.equal(displayClosed, true, "live video must close on runtime.close()")
  assert.equal(probeClosed, true, "in-flight background probe must close on runtime.close()")
})

for (const site of ["same", "other", "unknown"] as const) test(`row 1667: typing kept while the video reconnects ${site === "same" ? "goes on to the same page" : `never reaches ${site === "other" ? "another site" : "a page whose site is unknown"}, and the person is told`}`, async () => {
  const { container, canvas } = fakeSurface()
  Object.assign(canvas, { hidden: true, focus() {} })
  const sent: string[] = [], lost: string[] = [], shown: ((changed: boolean) => void)[] = []
  let handlers: any, document: string | undefined = "kept-1"
  notePageSite("kept-1", "https://shop.example/"); notePageSite("kept-2", "https://bank.example/")
  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 1 }, container, canvas, onMode() {}, onError: message => { if (message) lost.push(message) }, onMirror() {},
    },
    {
      mirror: async () => assert.fail("v2 required"),
      mirror2: (async (_t: any, _c: any, _b: any, h: any) => {
        handlers ??= h
        return { renderer: { frame: { focus() {} }, painted: true, documentId: "kept-1" }, close: async () => {}, input: async () => {}, synchronize: async () => {}, wake() {} }
      }) as any,
      display: (async () => ({
        tabDisplay: true, region: {}, viewport: { width: 910, height: 460 }, get documentId() { return document }, park: async () => {},
        next: () => new Promise<boolean>(resolve => { shown.push(resolve) }),
        input: async (value: { text?: string }) => { sent.push(String(value.text)) }, close: async () => {},
      })) as any,
    },
  )
  await tick()
  handlers.packet({ wire: 2, sequence: 1, document_id: "kept-1", reset: true, snapshot_complete: true, css_width: 910, css_height: 460, scroll: [0, 0] })
  await new Promise(resolve => setTimeout(resolve, 260))
  handlers.packet({ wire: 2, sequence: 2, fallback: "byte_budget" })
  await tick(); shown.at(-1)!(true); await tick(); await tick()
  document = undefined
  runtime.input({ kind: "text", text: "secret" }); await tick()
  assert.deepEqual(sent, [], "the video has no page now")
  document = { same: "kept-1", other: "kept-2", unknown: "kept-3" }[site]
  for (let i = 0; i < 40 && !sent.length && !lost.length; i++) { shown.at(-1)!(true); await new Promise(resolve => setTimeout(resolve, 20)) }
  assert.deepEqual(sent, site === "same" ? ["secret"] : [])
  assert.equal(lost.length, site === "same" ? 0 : 1)
  const closing = runtime.close(); for (const resolve of shown) resolve(false); await closing
})

for (const [name, before, arrives] of [["a tab that showed no page yet: its first page gets what was typed", undefined, true], ["a view started anew keeps the tab's last page: another site gets nothing", "kept-1", false], ["a view started anew on the same page: typing goes on", "kept-2", true]] as const) test(`row 1667: ${name}`, async () => {
  const { container, canvas } = fakeSurface()
  notePageSite("kept-1", "https://shop.example/"); notePageSite("kept-2", "https://bank.example/")
  const shownPage = shownPageOfTab(`tab-${name}`)
  if (before) shownPage.document_id = before
  const sent: string[] = [], lost: string[] = []
  let document: string | undefined, release = (_changed: boolean) => {}
  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 432, send: async <T>() => ({} as T) }, binding: { tab_id: "t", generation: 1, device_scale_factor: 1 }, container, canvas,
      shownPage: shownPageOfTab(`tab-${name}`), onMode() {}, onError: message => { if (message) lost.push(message) }, onMirror() {},
    },
    {
      mirror: async () => assert.fail("a 432 machine never mirrors"),
      display: (async () => ({
        viewport: { width: 910, height: 460 }, get documentId() { return document },
        next: () => new Promise<boolean>(resolve => { release = resolve }),
        input: async (value: { text?: string }) => { sent.push(String(value.text)) }, close: async () => { release(false) },
      })) as any,
    },
  )
  try {
    await tick(); await tick()
    for (const text of "abcdef") runtime.input({ kind: "text", text })
    await tick(); assert.deepEqual(sent, [])
    document = "kept-2"; release(true)
    for (let i = 0; i < 40 && sent.length < 6 && !lost.length; i++) await new Promise(resolve => setTimeout(resolve, 5))
    runtime.input({ kind: "text", text: "g" }); await tick()
    assert.equal(sent.join(""), arrives ? "abcdefg" : "g")
    assert.equal(lost.length, arrives ? 0 : 1)
    assert.equal(shownPage.document_id, "kept-2", "the next view of the tab starts from this page")
  } finally { await runtime.close() }
})

test("row 1667: the document the person sees is the copy's, and the video's once the video is over it", async () => {
  const { container, canvas } = fakeSurface()
  Object.assign(canvas, { hidden: true })
  const renderer: { frame: object; painted: boolean; shownDocument: string; seenDocument?: () => string | undefined } = { frame: { focus() {} }, painted: true, shownDocument: "seen-copy" }
  let handlers: any
  const frames: ((changed: boolean) => void)[] = []
  const runtime = startBrowserPage(
    { client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) }, binding: { tab_id: "t", generation: 1, device_scale_factor: 1 }, container, canvas, onMode() {}, onError() {}, onMirror() {} },
    {
      mirror: async () => assert.fail("v2 required"),
      mirror2: (async (_t: any, _c: any, _b: any, h: any) => { handlers ??= h; return { renderer, close: async () => {}, input: async () => {}, synchronize: async () => {}, wake() {} } }) as any,
      display: (async () => ({ tabDisplay: true, viewport: { width: 910, height: 460 }, documentId: "seen-video", park: async () => {}, next: () => new Promise<boolean>(resolve => { frames.push(resolve) }), input: async () => {}, close: async () => {} })) as any,
    },
  )
  await tick()
  handlers.packet({ wire: 2, sequence: 1, document_id: "seen-copy", reset: true, snapshot_complete: true, css_width: 910, css_height: 460, scroll: [0, 0] })
  assert.equal(renderer.seenDocument!(), "seen-copy")
  await new Promise(resolve => setTimeout(resolve, 260))
  handlers.packet({ wire: 2, sequence: 2, fallback: "byte_budget" })
  await tick(); frames.at(-1)!(true); await tick(); await tick()
  assert.equal(canvas.hidden, false)
  assert.equal(renderer.seenDocument!(), "seen-video")
  const closing = runtime.close(); for (const resolve of frames) resolve(false); await closing
})

/** A page copy that falls back to video, and videos whose input the test answers. */
function videoView(refuse: (area: number, value: any) => boolean, pending: { action: any; page?: string; at?: { x: number; y: number } }[] = [], documents: (string | undefined)[] = [], reopenMs = 0, closeMs = 0, sizes: { width: number; height: number }[] = []) {
  const { container, canvas } = fakeSurface()
  Object.assign(canvas, { hidden: true, focus() {} })
  const sent: { area: number; value: any }[] = [], errors: string[] = [], closes: number[] = [], areas: { show(): void; fail(): void }[] = []
  let handlers: any, probes = 0
  notePageSite("video-1", "https://shop.example/"); notePageSite("video-2", "https://bank.example/")
  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 1 }, container, canvas, onMode() {}, onError: message => { if (message) errors.push(message) }, onMirror() {},
      transientFallbackRetryMs: 60_000,
    },
    {
      mirror: async () => assert.fail("v2 required"),
      mirror2: (async (_t: any, _c: any, _b: any, h: any) => {
        if (probes++) return { renderer: { frame: {}, painted: false }, close: async () => {} }
        handlers = h
        return { renderer: { frame: { focus() {} }, painted: true, documentId: "video-1", holdPendingTyping(hold: any) { for (const { action, page, at } of pending.splice(0)) hold(action, page, undefined, at) } }, close: async () => {}, input: async () => {}, synchronize: async () => {}, wake() {} }
      }) as any,
      display: (async () => {
        if (reopenMs && areas.length) await new Promise(resolve => setTimeout(resolve, reopenMs))
        const area = areas.length, waiting: ((changed: boolean) => void)[] = []
        let closed = false, closing = false, failed = false
        areas.push({ show() { for (const resolve of waiting.splice(0)) resolve(true) }, fail() { failed = true; for (const resolve of waiting.splice(0)) resolve(true) } })
        return {
          tabDisplay: true, viewport: sizes[area] ?? { width: 910, height: 460 }, get documentId() { return area < documents.length ? documents[area] : "video-1" }, park: async () => {},
          next: () => new Promise<boolean>((resolve, reject) => { const end = () => reject(Error(failed ? "MD-DISPLAY: push pump failed" : "closed")); if (closed || failed) end(); else waiting.push(changed => closed || failed ? end() : resolve(changed)) }),
          input: async (value: any) => { if (closing) throw Error("MD-DISPLAY: no displayed document"); if (failed || refuse(area, value)) throw Object.assign(new Error("stale reference"), { code: "user_domain_stale_reference" }); sent.push({ area, value }) },
          close: async () => { closing = true; if (closeMs) await new Promise(resolve => setTimeout(resolve, closeMs)); if (!closed) { closed = true; closes.push(area) } for (const resolve of waiting.splice(0)) resolve(false) },
        }
      }) as any,
    },
  )
  const until = async (done: () => boolean, ms = 3000) => { for (const end = Date.now() + ms; !done() && Date.now() < end;) { for (const area of areas) area.show(); await new Promise(resolve => setTimeout(resolve, 10)) } }
  const start = async () => {
    await tick()
    handlers.packet({ wire: 2, sequence: 1, document_id: "video-1", reset: true, snapshot_complete: true, css_width: 910, css_height: 460, scroll: [0, 0] })
    handlers.packet({ wire: 2, sequence: 2, fallback: "byte_budget" })
    await until(() => areas.length > 0 && canvas.hidden === false)
  }
  return { runtime, sent, errors, closes, areas, until, start }
}

test("row 2099: keys caught while the copy went away go to the video that took over, in order", async () => {
  const view = videoView(() => false, [
    { action: { kind: "text", text: "a" }, page: "video-1" }, { action: { kind: "key", key: "Ctrl+Z" }, page: "video-1" },
    { action: { kind: "key", key: "Ctrl+Shift+Z" }, page: "video-1" }, { action: { kind: "key", key: "Shift+Tab" }, page: "video-1" }, { action: { kind: "key", key: "Enter" }, page: "video-1" },
  ])
  await view.start()
  view.runtime.input({ kind: "text", text: "b" })
  await view.until(() => view.sent.length >= 6, 1500)
  assert.deepEqual(view.sent.map(entry => entry.value), [
    { kind: "text", text: "a" }, { kind: "key", key: "z", modifiers: 2 }, { kind: "key", key: "Z", modifiers: 10 }, { kind: "key", key: "Tab", modifiers: 8 }, { kind: "key", key: "Enter" }, { kind: "text", text: "b" },
  ])
  assert.deepEqual(view.errors.filter(message => !message.startsWith("Reconnecting")), [])
  await view.runtime.close()
})

test("row 2099: keys caught for a field of the copy that went away are not typed elsewhere, and the person is told", async () => {
  const view = videoView(() => false, [{ action: { kind: "focus", node_id: "n5" }, page: "video-1" }, { action: { kind: "text", text: "secret" }, page: "video-1" }])
  await view.start()
  await view.until(() => view.errors.some(message => message.startsWith("Your input was not delivered")), 1500)
  assert.equal(view.sent.length, 0)
  assert.ok(view.errors.some(message => message.startsWith("Your input was not delivered")), JSON.stringify(view.errors))
  await view.runtime.close()
})

test("row 2099: a video whose presses the kernel refuses is replaced at once, and the presses go out on the new one", async () => {
  const view = videoView(area => area === 0)
  await view.start()
  assert.equal(view.areas.length, 1)
  const pressed = Date.now()
  view.runtime.input({ kind: "click", x: 10, y: 20 } as any)
  view.runtime.input({ kind: "text", text: "b" })
  await view.until(() => view.sent.length >= 2)
  assert.deepEqual(view.sent, [{ area: 1, value: { kind: "click", x: 10, y: 20 } }, { area: 1, value: { kind: "text", text: "b" } }])
  assert.ok(Date.now() - pressed < 2000, `delivered after ${Date.now() - pressed} ms`)
  assert.deepEqual(view.closes, [0]); assert.equal(view.areas.length, 2); assert.deepEqual(view.errors, [])
  await view.runtime.close()
})

test("row 2099: keys typed while the video's stream breaks off arrive once and in order, however long the next video takes", async () => {
  for (const reopenMs of [1, 7000]) {
    let broken = false
    const view = videoView(area => broken && area === 0, [], [], reopenMs)
    await view.start()
    view.runtime.input({ kind: "key", key: "a" })
    await tick()
    broken = true
    // The kernel's stream is gone before the view hears of it: these are refused.
    view.runtime.input({ kind: "key", key: "b" }); await tick()
    view.areas[0]!.fail(); await tick()
    view.runtime.input({ kind: "key", key: "c" })
    await new Promise(resolve => setTimeout(resolve, 400))
    view.runtime.input({ kind: "key", key: "d" })
    await view.until(() => view.sent.length >= 4, 12_000)
    assert.deepEqual(view.sent.map(entry => entry.value.key), ["a", "b", "c", "d"], `the next video after ${reopenMs} ms: ${JSON.stringify(view.errors)}`)
    await view.runtime.close()
  }
})

test("row 2099: keys and a click made while a broken-off video is still being closed wait for the next one", async () => {
  const view = videoView(() => false, [], [], 1, 150)
  await view.start()
  // The first key meets a stream that is gone before the view knows, the others a video that is being closed.
  view.areas[0]!.fail()
  for (const key of ["a", "b"]) { view.runtime.input({ kind: "key", key }); await new Promise(resolve => setTimeout(resolve, 40)) }
  view.runtime.input({ kind: "click", x: 10, y: 20 } as any); view.runtime.input({ kind: "key", key: "c" })
  await view.until(() => view.sent.length >= 4)
  assert.deepEqual(view.sent, [{ area: 1, value: { kind: "key", key: "a" } }, { area: 1, value: { kind: "key", key: "b" } }, { area: 1, value: { kind: "click", x: 10, y: 20 } }, { area: 1, value: { kind: "key", key: "c" } }], JSON.stringify(view.errors))
  assert.deepEqual(view.errors.filter(message => !message.startsWith("Reconnecting")), [])
  await view.runtime.close()
})

test("row 2099: refused keys wait for a next video that is open but has not named its page yet", async () => {
  const documents: (string | undefined)[] = ["video-1", undefined]
  const view = videoView(area => area === 0, [], documents)
  await view.start()
  // After a resize the next video opens at once.
  view.runtime.input({ kind: "key", key: "h" }); await tick()
  view.runtime.resizeApplied()
  for (const key of ["e", "l", "l", "o"]) view.runtime.input({ kind: "key", key })
  await view.until(() => view.areas.length > 1, 200)
  assert.equal(view.areas.length, 2)
  view.areas[1]!.show()
  await new Promise(resolve => setTimeout(resolve, 400))
  assert.equal(view.sent.length, 0)
  documents[1] = "video-1"
  await view.until(() => view.sent.length >= 5)
  assert.equal(view.sent.map(entry => entry.value.key).join(""), "hello", JSON.stringify(view.errors))
  assert.ok(view.sent.every(entry => entry.area === 1))
  await view.runtime.close()
})

test("row 2099: a stream that breaks off soon after a video was replaced keeps its refused keys", async () => {
  const view = videoView(area => area === 0, [], [], 400)
  await view.start()
  view.runtime.input({ kind: "key", key: "a" })
  await view.until(() => view.sent.length >= 1)
  view.areas[1]!.fail()
  view.runtime.input({ kind: "key", key: "b" })
  await view.until(() => view.sent.length >= 2)
  assert.deepEqual(view.sent.map(entry => [entry.area, entry.value.key]), [[1, "a"], [2, "b"]], JSON.stringify(view.errors))
  await view.runtime.close()
})

test("row 2099: after a resize a click that waited keeps its place from the top, and one below the new edge is not made", async () => {
  for (const height of [700, 50]) {
    const view = videoView(() => false, [], [], 1, 150, [{ width: 910, height: 460 }, { width: 910, height }])
    await view.start()
    // The first meets the stream that is gone, the others the video that is being closed.
    view.areas[0]!.fail()
    view.runtime.input({ kind: "click", x: 100, y: 20 } as any)
    await new Promise(resolve => setTimeout(resolve, 40))
    view.runtime.input({ kind: "click", x: 500, y: 30, button: "right" } as any); view.runtime.input({ kind: "click", x: 300, y: 300 } as any)
    await view.until(() => view.sent.length >= 3 || view.errors.some(message => message.startsWith("Another page")))
    const kept = [{ area: 1, value: { kind: "click", x: 100, y: 20 } }, { area: 1, value: { kind: "click", x: 500, y: 30, button: "right" } }]
    assert.deepEqual(view.sent, height === 700 ? [...kept, { area: 1, value: { kind: "click", x: 300, y: 300 } }] : kept, JSON.stringify(view.errors))
    assert.equal(view.errors.some(message => message.startsWith("Another page")), height === 50, "the person is told")
    await view.runtime.close()
  }
})

test("row 2099: keys that go down and up: a refused way down goes out whole on the next video, one that waits too, and Shift alone does not", async () => {
  let broken = false
  const view = videoView(area => broken && area === 0), key = (phase: "down" | "up", press: number, name = "a", more = {}) =>
    view.runtime.input((phase === "down" ? { kind: "keystroke", phase, press, key: name, code: "KeyA", key_code: 65, modifiers: 0, ...more } : { kind: "keystroke", phase, press, modifiers: 0 }) as any)
  await view.start()
  key("down", 1); key("down", 1, "a", { repeat: true }); key("up", 1); await tick()
  assert.deepEqual(view.sent.map(entry => `${entry.value.phase}${entry.value.repeat ? " again" : ""}`), ["down", "down again", "up"])
  view.sent.length = 0; broken = true
  key("down", 2, "Shift"); key("down", 3, "B", { modifiers: 8 }); await tick(); await tick()
  key("down", 4, "c"); key("down", 4, "c", { repeat: true }); key("up", 4); key("up", 3); key("up", 2)
  await view.until(() => view.sent.length >= 2)
  key("down", 5, "d"); await tick()
  assert.deepEqual(view.sent, [{ area: 1, value: { kind: "key", key: "B" } }, { area: 1, value: { kind: "key", key: "c" } }, { area: 1, value: { kind: "keystroke", phase: "down", press: 5, key: "d", code: "KeyA", key_code: 65, modifiers: 0 } }])
  await view.runtime.close()
  assert.deepEqual(view.sent.at(-1), { area: 1, value: { kind: "keystroke", phase: "cancel", press: 5 } }, "the view closes: the key goes up")
  assert.deepEqual(view.errors, [])
})

test("rows 1448/2099: a button that goes down while no video takes it goes out whole after its release, in its place among the keys, and never on another page", async () => {
  for (const moved of [false, true]) {
    const documents = ["video-1", "video-1"], view = videoView(() => false, [], documents, 1, 150), press = (phase: string, x = 10) => view.runtime.input({ kind: "press", phase, press: 1, x, y: 20 } as any)
    await view.start()
    view.areas[0]!.fail(); await new Promise(resolve => setTimeout(resolve, 40))
    view.runtime.input({ kind: "key", key: "a" }); press("down")
    if (moved) documents[1] = "video-2"
    press("up"); view.runtime.input({ kind: "key", key: "b" })
    await view.until(() => view.sent.length >= 3 || view.errors.some(message => message.startsWith("Another page")), 3000)
    assert.deepEqual(view.sent.map(entry => entry.value), moved ? [] : [{ kind: "key", key: "a" }, { kind: "click", x: 10, y: 20 }, { kind: "key", key: "b" }], JSON.stringify(view.errors))
    await view.runtime.close()
  }
})

test("row 2099: a press for the page before is not repeated on the next page, and a video that keeps refusing is not replaced over and over", async () => {
  const documents = ["video-1"]
  const moved = videoView(() => true, [], documents)
  await moved.start()
  moved.runtime.input({ kind: "click", x: 10, y: 20 } as any); await tick()
  documents[0] = "video-2"
  await moved.until(() => moved.errors.length > 0, 1500)
  assert.deepEqual(moved.closes, []); assert.equal(moved.errors.length, 1); assert.deepEqual(moved.sent, [])
  await moved.runtime.close()

  const stuck = videoView(() => true)
  await stuck.start()
  for (let press = 0; press < 3; press++) { stuck.runtime.input({ kind: "click", x: press, y: 20 } as any); await stuck.until(() => stuck.errors.length > press, 1500) }
  assert.equal(stuck.errors.length, 3, "every lost press is named"); assert.equal(stuck.areas.length, 2, "one replacement within the bound")
  await stuck.runtime.close()
})

test("row 2099: a click caught while the copy went away goes to the video in its place among the keys", async () => {
  const view = videoView(() => false, [
    { action: { kind: "key", key: "a" }, page: "video-1" }, { action: { kind: "click", node_id: "n5", x: 3, y: 4 }, page: "video-1", at: { x: 0.5, y: 0.25 } }, { action: { kind: "key", key: "b" }, page: "video-1" },
  ])
  await view.start()
  view.runtime.input({ kind: "key", key: "c" })
  await view.until(() => view.sent.length >= 4, 1500)
  assert.deepEqual(view.sent.map(entry => entry.value), [{ kind: "key", key: "a" }, { kind: "click", x: 455, y: 115 }, { kind: "key", key: "b" }, { kind: "key", key: "c" }])
  assert.deepEqual(view.errors.filter(message => !message.startsWith("Reconnecting")), [])
  await view.runtime.close()
})

test("row 2099: a click for the page before is not made on the next page, and the keys typed for it are not typed there", async () => {
  const documents: string[] = ["video-2"]
  const view = videoView(() => false, [
    { action: { kind: "click", node_id: "n5", x: 3, y: 4 }, page: "video-1", at: { x: 0.5, y: 0.25 } }, { action: { kind: "key", key: "b" }, page: "video-1" },
  ], documents)
  await view.start()
  await view.until(() => view.errors.some(message => !message.startsWith("Reconnecting")), 1500)
  assert.equal(view.sent.length, 0)
  assert.deepEqual([...new Set(view.errors.filter(message => !message.startsWith("Reconnecting")))], ["Another page opened, so what you typed was dropped. Type it again."])
  await view.runtime.close()
})

test("row 2099: on the next page of the same site too, the keys typed for a click that was not made are not typed", async () => {
  notePageSite("video-1b", "https://shop.example/next")
  const view = videoView(() => false, [
    { action: { kind: "click", node_id: "n5", x: 3, y: 4 }, page: "video-1", at: { x: 0.5, y: 0.25 } }, { action: { kind: "key", key: "b" }, page: "video-1" },
  ], ["video-1b"])
  await view.start()
  await view.until(() => view.errors.some(message => !message.startsWith("Reconnecting")), 1500)
  await new Promise(resolve => setTimeout(resolve, 30))
  assert.equal(view.sent.length, 0)
  view.runtime.input({ kind: "key", key: "c" })
  await view.until(() => view.sent.length > 0, 1000)
  assert.deepEqual(view.sent.map(entry => entry.value), [{ kind: "key", key: "c" }], "what is typed on the video afterwards arrives")
  await view.runtime.close()
})

test("row 2099: a click on a video that takes no input yet waits behind the keys before it", async () => {
  const documents: (string | undefined)[] = ["video-1"]
  const view = videoView(() => false, [], documents)
  await view.start()
  documents[0] = undefined
  view.runtime.input({ kind: "key", key: "a" }); view.runtime.input({ kind: "click", x: 10, y: 20 } as any); view.runtime.input({ kind: "key", key: "b" })
  await tick(); assert.equal(view.sent.length, 0)
  documents[0] = "video-1"
  await view.until(() => view.sent.length >= 3, 1500)
  assert.deepEqual(view.sent.map(entry => entry.value), [{ kind: "key", key: "a" }, { kind: "click", x: 10, y: 20 }, { kind: "key", key: "b" }])
  assert.deepEqual(view.errors, [])
  await view.runtime.close()
})

for (const failure of ["never comes", "dies before it takes input"] as const) test(`row 2099: the video ${failure} and the copy comes back: what was held arrives there once, in order`, async () => {
  const { container, canvas } = fakeSurface()
  Object.assign(canvas, { hidden: true, focus() {} })
  notePageSite("video-1", "https://shop.example/")
  const errors: string[] = [], typed: any[] = [], click = failure === "never comes" ? [{ kind: "click", node_id: "n5", x: 3, y: 4 }] : [] // a click handed on by a video is tested in Chrome
  const pending: any[] = [{ kind: "key", key: "a" }, ...click, { kind: "key", key: "b" }]
  let handlers: any, copies = 0, shows = 0
  const runtime = startBrowserPage({
    client: { localDaemonProtocolVersion: 1040, send: async (request: any) => { const command = request?.KernelBrowser?.command; if (command?.op === "mirror_input") typed.push(command.action); return {} as any } },
    binding: { tab_id: "t", generation: 1, device_scale_factor: 1 }, container, canvas, onMode() {}, onError: message => { if (message) errors.push(message) }, onMirror() {}, transientFallbackRetryMs: 300, mirrorRetryMs: 20,
  }, {
    mirror: async () => assert.fail("v2 required"),
    mirror2: (async (_t: any, _c: any, _b: any, h: any) => {
      handlers = h; copies++
      const first = copies === 1
      return { renderer: { frame: { focus() {} }, painted: true, documentId: "video-1", resolve: () => "n7", holdPendingTyping(hold: any) { if (first) for (const action of pending.splice(0)) hold(action, "video-1", action.kind === "click" ? () => ({ ...action, node_id: "n7" }) : undefined, action.kind === "click" ? { x: 0.5, y: 0.25 } : undefined) } }, close: async () => {}, input: async () => {}, synchronize: async () => {}, wake() {} }
    }) as any,
    display: (async () => {
      if (failure === "never comes") throw Object.assign(new Error("no video"), { code: "local_transport_error" })
      let closed = false
      return { tabDisplay: true, viewport: { width: 910, height: 460 }, documentId: undefined, park: async () => {}, next: async () => { if (closed) throw Error("closed"); if (shows++) await new Promise(resolve => setTimeout(resolve, 20)); return true }, input: async () => assert.fail("this video takes no input"), close: async () => { closed = true } }
    }) as any,
  })
  await tick()
  const packet = () => handlers.packet({ wire: 2, sequence: 1, tab_id: "t", generation: 1, document_id: "video-1", subscription_id: `copy-${copies}`, reset: true, snapshot_complete: true, css_width: 910, css_height: 460, scroll: [0, 0] })
  packet(); handlers.packet({ wire: 2, sequence: 2, fallback: "byte_budget" })
  if (failure !== "never comes") { for (const end = Date.now() + 2000; canvas.hidden && Date.now() < end;) await new Promise(resolve => setTimeout(resolve, 5)); await new Promise(resolve => setTimeout(resolve, 60)); runtime.input({ kind: "key", key: "c" }) }
  for (const end = Date.now() + 5000; copies < 2 && Date.now() < end;) await new Promise(resolve => setTimeout(resolve, 10))
  await tick(); packet()
  const want = 3
  for (const end = Date.now() + 3000; typed.length < want && Date.now() < end;) await new Promise(resolve => setTimeout(resolve, 10))
  await new Promise(resolve => setTimeout(resolve, 100))
  assert.deepEqual(typed, [{ kind: "key", key: "a" }, ...click.map(action => ({ ...action, node_id: "n7" })), { kind: "key", key: "b" }, ...(click.length ? [] : [{ kind: "key", key: "c" }])])
  assert.deepEqual(errors.filter(message => /not delivered|dropped/.test(message)), [])
  await runtime.close()
})

/** The copy, then a video that names no page, then the copy again. `answers`: the first copy's kernel answers a key. */
async function copyVideoCopy(answers: boolean, between: (runtime: ReturnType<typeof startBrowserPage>, first: any) => void) {
  const { container, canvas } = fakeSurface(), typed: any[] = [], notices: string[] = []
  Object.assign(canvas, { hidden: true })
  notePageSite("video-1", "https://shop.example/")
  let handlers: any, first: any, copies = 0, shows = 0, tried = 0
  const runtime = startBrowserPage({
    client: { localDaemonProtocolVersion: 1040, send: async (request: any, options: any) => {
      const command = request?.KernelBrowser?.command
      if (command?.op === "mirror_input") { options?.onWritten?.(); tried++; if (!answers && copies < 2) throw new Error("kernel request timed out"); typed.push(command.action) }
      return {} as any
    } },
    binding: { tab_id: "t", generation: 1, device_scale_factor: 1 }, container, canvas, onMode() {}, onError: message => { notices.push(message) }, onMirror() {}, transientFallbackRetryMs: 300, mirrorRetryMs: 20,
  }, {
    mirror: async () => assert.fail("v2 required"),
    mirror2: (async (_t: any, _c: any, _b: any, h: any) => { handlers = h; first ??= h; copies++; return { renderer: { frame: { focus() {} }, painted: true, documentId: "video-1" }, close: async () => {}, input: async () => {}, synchronize: async () => {}, wake() {} } }) as any,
    display: (async () => { let closed = false; return { tabDisplay: true, viewport: { width: 910, height: 460 }, documentId: undefined, park: async () => {}, next: async () => { if (closed) throw Error("closed"); if (shows++) await new Promise(resolve => setTimeout(resolve, 20)); return true }, input: async () => assert.fail("this video takes no input"), close: async () => { closed = true } } }) as any,
  })
  const packet = () => handlers.packet({ wire: 2, sequence: 1, tab_id: "t", generation: 1, document_id: "video-1", subscription_id: `copy-${copies}`, reset: true, snapshot_complete: true, css_width: 910, css_height: 460, scroll: [0, 0] })
  const until = async (done: () => boolean, ms: number) => { for (const end = Date.now() + ms; !done() && Date.now() < end;) await new Promise(resolve => setTimeout(resolve, 5)) }
  await tick(); packet()
  if (!answers) { first.heldTyping({ kind: "key", key: "a" }, "video-1"); await until(() => tried > 0, 2000); await tick() }
  handlers.packet({ wire: 2, sequence: 2, fallback: "byte_budget" })
  await until(() => !canvas.hidden, 2000); await new Promise(resolve => setTimeout(resolve, 60))
  between(runtime, first)
  await until(() => copies > 1, 5000); await tick(); packet()
  return { runtime, typed, notices, until }
}

test("row 2099: capitals and Shift with an arrow typed on the video behind a key without an answer reach the copy as it names them", async () => {
  const view = await copyVideoCopy(false, runtime => { runtime.input({ kind: "key", key: "B", modifiers: 8 }); runtime.input({ kind: "key", key: "ArrowLeft", modifiers: 8 }) })
  await view.until(() => view.typed.length >= 3, 3000)
  assert.deepEqual(view.typed, [{ kind: "key", key: "a" }, { kind: "key", key: "B" }, { kind: "key", key: "Shift+ArrowLeft" }])
  await view.runtime.close()
})

test("row 2099: the notice about input that was lost stays when the rest has gone out", async () => {
  const view = await copyVideoCopy(true, runtime => { runtime.input({ kind: "key", key: "k", modifiers: 4 }); runtime.input({ kind: "key", key: "c" }) })
  await view.until(() => view.typed.length >= 1, 3000); await new Promise(resolve => setTimeout(resolve, 50))
  assert.deepEqual(view.typed, [{ kind: "key", key: "c" }])
  assert.match(view.notices.at(-1) ?? "", /not delivered/)
  await view.runtime.close()
})
