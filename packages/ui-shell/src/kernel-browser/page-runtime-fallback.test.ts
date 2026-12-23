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
    const prefix = { wire: 2, sequence: 1, reset: true, snapshot_complete: false, document_id: "d2", css_width: 910, css_height: 460, device_scale_factor: 1 }
    // Row 1448: the real attach asks this before every reset. The live video already shows the page and hides the copy: a held
    // copy never counts as painted and could not take over, a transition would open a second video.
    assert.equal(handlers[2].prepareReset(prefix), false, "a background copy is not held back")
    handlers[2].packet(prefix)
    await tick()
    assert.equal(displays, 1, "a background probe must not open a second video of the same tab")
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
    assert.equal(displays, 1, "taking over needs no second video either")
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
        tabDisplay: true, viewport: { width: 910, height: 460 }, get documentId() { return document }, park: async () => {},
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

test("Row 1448: a display that answers at once without a frame never keeps the page's turn and is asked less and less often", async () => {
  const { container, canvas } = fakeSurface()
  let reads = 0
  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 1 },
      container,
      canvas,
      onMode() {},
      onError: assert.fail,
      onMirror() {},
    },
    {
      mirror: async () => assert.fail("v2 required"),
      mirror2: (async (_t: any, _c: any, _b: any, h: any) => {
        setTimeout(() => h.packet({ wire: 2, sequence: 1, fallback: "byte_budget" }), 0)
        return { renderer: { frame: {}, painted: false }, close: async () => {} }
      }) as any,
      display: async () => ({
        viewport: null,
        documentId: undefined,
        // Without a pause this would hold the event loop for good; the limit lets the test fail instead of hang.
        next: async () => { if (++reads > 5000) throw Error("read without a pause"); return false },
        close: async () => {},
        input: async () => ({}),
      }) as any,
    } as any,
  )
  try {
    await new Promise(resolve => setTimeout(resolve, 400))
    assert.ok(reads > 1, `asks again before the first frame, got ${reads}`)
    assert.ok(reads <= 12, `asks with growing pauses, got ${reads}`)
  } finally { await runtime.close() }
})

test("Row 1448: a navigation during a background probe asks for the new document's mirror without a second video", async () => {
  const { container, canvas } = fakeSurface()
  let displays = 0
  const handlers: any[] = [], closed: number[] = [], modes: string[] = []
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
        const index = handlers.push(h)
        return { renderer: { frame: { id: `m${index}` }, painted: true }, close: async () => { closed.push(index) } }
      }) as any,
      display: async () => {
        displays++
        let done = false
        return {
          viewport: { width: 910, height: 460 },
          documentId: "d1",
          next: async () => { await new Promise(resolve => setTimeout(resolve, 10)); return !done },
          input: async () => {},
          close: async () => { done = true },
        }
      },
    },
  )
  const until = async (what: () => boolean) => { for (let i = 0; i < 80 && !what(); i++) await new Promise(resolve => setTimeout(resolve, 10)) }
  const packet = { wire: 2, sequence: 1, reset: true, snapshot_complete: true, css_width: 910, css_height: 460, device_scale_factor: 1 }
  try {
    await tick()
    handlers[0].packet(packet)
    handlers[0].packet({ wire: 2, sequence: 2, fallback: "byte_budget" })
    await until(() => handlers.length === 2)
    handlers[1].preparing({ wire: 2, sequence: 1, fallback: "navigation_preview", document_id: "d2" })
    await until(() => handlers.length === 3)
    assert.equal(handlers.length, 3, "the probe starts again for the new document")
    assert.ok(closed.includes(2), "the overtaken probe is closed")
    assert.equal(displays, 1, "the live video stays the only one")
    assert.equal(handlers[2].prepareReset({ ...packet, document_id: "d2" }), false)
    handlers[2].packet({ ...packet, document_id: "d2" })
    await until(() => modes.filter(mode => mode === "mirror").length === 2)
    assert.deepEqual(modes, ["mirror", "video", "mirror"])
    assert.equal(displays, 1)
  } finally {
    await runtime.close()
  }
})

test("Row 1448: the first video frame shows before the page copy it replaces is taken apart", async () => {
  const { doc, container, canvas } = fakeSurface()
  const events: string[] = []
  const frames: Array<() => void> = []
  ;(doc as any).defaultView = { addEventListener() {}, removeEventListener() {}, requestAnimationFrame: (run: () => void) => frames.push(run), cancelAnimationFrame() {} }
  let handler: any, frame!: (changed: boolean) => void, reads = 0
  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 1 },
      container,
      canvas,
      watched: { value: true, subscribe: () => () => {} },
      onMode: mode => events.push(`mode:${mode}`),
      onError: assert.fail,
      onMirror() {},
    },
    {
      mirror: async () => assert.fail("v2 required"),
      mirror2: (async (_t: any, _c: any, _b: any, h: any) => {
        handler = h
        return { renderer: { frame: { id: "m1" }, painted: true }, close: async (options?: { preserveFrame?: boolean }) => { events.push(options?.preserveFrame ? "copy_closed" : "copy_removed") } }
      }) as any,
      display: async () => ({
        viewport: { width: 910, height: 460 },
        documentId: "d1",
        tabDisplay: true,
        park: async (parked: boolean) => { events.push(`park:${parked}`) },
        next: () => reads++ ? new Promise<boolean>(() => {}) : new Promise<boolean>(resolve => { frame = resolve }),
        input: async () => {},
        close: async () => {},
      }) as any,
    },
  )
  try {
    await tick()
    handler.packet({ wire: 2, sequence: 1, reset: true, snapshot_complete: true, document_id: "d1", css_width: 910, css_height: 460, device_scale_factor: 1 })
    for (let i = 0; i < 60 && !frame; i++) await new Promise(resolve => setTimeout(resolve, 10))
    handler.packet({ wire: 2, sequence: 2, fallback: "byte_budget" })
    await tick()
    events.length = 0
    frame(true)
    await tick()
    assert.deepEqual(events, ["mode:video"], "nothing is taken apart in the task that shows the video")
    assert.equal(canvas.hidden, false)
    for (const run of frames.splice(0)) run()
    for (let i = 0; i < 40 && !events.includes("copy_removed"); i++) await new Promise(resolve => setTimeout(resolve, 5))
    assert.deepEqual(events, ["mode:video", "copy_closed", "copy_removed"])
  } finally {
    await runtime.close()
  }
})

test("Row 1448: closing the page before that frame still takes the page copy apart once", async () => {
  const { doc, container, canvas } = fakeSurface()
  const events: string[] = []
  ;(doc as any).defaultView = { addEventListener() {}, removeEventListener() {}, requestAnimationFrame: () => 1, cancelAnimationFrame() {} }
  let handler: any, frame!: (changed: boolean) => void, reads = 0
  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 1 },
      container,
      canvas,
      watched: { value: true, subscribe: () => () => {} },
      onMode() {},
      onError: assert.fail,
      onMirror() {},
    },
    {
      mirror: async () => assert.fail("v2 required"),
      mirror2: (async (_t: any, _c: any, _b: any, h: any) => {
        handler = h
        return { renderer: { frame: { id: "m1" }, painted: true }, close: async (options?: { preserveFrame?: boolean }) => { events.push(options?.preserveFrame ? "copy_closed" : "copy_removed") } }
      }) as any,
      display: async () => ({
        viewport: { width: 910, height: 460 },
        documentId: "d1",
        tabDisplay: true,
        park: async () => {},
        next: () => reads++ ? new Promise<boolean>(resolve => setTimeout(resolve, 5, false)) : new Promise<boolean>(resolve => { frame = resolve }),
        input: async () => {},
        close: async () => {},
      }) as any,
    },
  )
  await tick()
  handler.packet({ wire: 2, sequence: 1, reset: true, snapshot_complete: true, document_id: "d1", css_width: 910, css_height: 460, device_scale_factor: 1 })
  for (let i = 0; i < 60 && !frame; i++) await new Promise(resolve => setTimeout(resolve, 10))
  handler.packet({ wire: 2, sequence: 2, fallback: "byte_budget" })
  await tick()
  frame(true)
  await tick()
  await runtime.close()
  assert.deepEqual(events, ["copy_closed", "copy_removed"])
})

for (const switched of [false, true]) test(`Row 1448: at the switch a picture ${switched ? "made after the click is shown at once" : "that only kept the parked video current is not shown as the new one"}`, async () => {
  const { container, canvas } = fakeSurface()
  let handler: any, shown = false
  const frames: ((changed: boolean) => void)[] = []
  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 1 }, container, canvas, onMode() {}, onError: assert.fail, onMirror() {},
    },
    {
      mirror: async () => assert.fail("v2 required"),
      mirror2: (async (_t: any, _c: any, _b: any, h: any) => {
        handler = h
        return { renderer: { frame: { id: "m1" }, painted: true, documentId: "d1" }, close: async () => {} }
      }) as any,
      display: async () => ({
        viewport: { width: 910, height: 460 }, documentId: "d1", tabDisplay: true, switched: () => shown, park: async () => {},
        next: () => new Promise<boolean>(resolve => { frames.push(resolve) }), input: async () => {}, close: async () => {},
      }) as any,
    },
  )
  await tick()
  handler.packet({ wire: 2, sequence: 1, reset: true, snapshot_complete: true, document_id: "d1", css_width: 910, css_height: 460, device_scale_factor: 1 })
  for (let i = 0; i < 60 && !frames.length; i++) await new Promise(resolve => setTimeout(resolve, 10))
  await new Promise(resolve => setTimeout(resolve, 150))
  shown = switched
  frames.at(-1)!(true)
  for (let i = 0; i < 60 && frames.length < 2; i++) await new Promise(resolve => setTimeout(resolve, 5))
  assert.equal(frames.length, 2, "the parked display is watched on")
  assert.equal(canvas.hidden, true)
  handler.packet({ wire: 2, sequence: 2, fallback: "byte_budget" })
  await tick(); await new Promise(resolve => setTimeout(resolve, 20))
  assert.equal(canvas.hidden, !switched)
  frames.at(-1)!(true)
  await tick(); await new Promise(resolve => setTimeout(resolve, 20))
  assert.equal(canvas.hidden, false)
  await runtime.close()
})

test("Row 1448: letters typed while a page switches to its parked video are kept, not lost with the copy", async () => {
  const { doc, container, canvas } = fakeSurface()
  const keys: ((event: any) => void)[] = [], notices: string[] = []
  let sinks = 0, focused = 0, handler: any, frame!: (changed: boolean) => void, reads = 0
  const sink = {
    dataset: {} as Record<string, string>, style: {}, value: "", setAttribute() {}, removeAttribute() {}, remove() {}, blur() {}, removeEventListener() {},
    addEventListener(name: string, run: (event: any) => void) { if (name === "keydown") keys.push(run) },
    focus() { focused++; Object.assign(doc, { activeElement: sink }) },
  }
  const copy = { ownerDocument: doc, contentDocument: null, focus() {} }
  Object.assign(doc, { createElement: () => { sinks++; return sink } })
  Object.assign(container, { append() {}, contains: () => true, getBoundingClientRect: () => ({ left: 0, top: 0, width: 910, height: 460 }) })
  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 1 }, container, canvas, onMode() {}, onError: message => { if (message) notices.push(message) }, onMirror() {},
    },
    {
      mirror: async () => assert.fail("v2 required"),
      mirror2: (async (_t: any, _c: any, _b: any, h: any) => {
        handler ??= h
        return { renderer: { frame: copy, painted: true, documentId: "d1" }, close: async () => {}, input: async () => {}, synchronize: async () => {}, wake() {} }
      }) as any,
      display: (async () => ({
        tabDisplay: true, viewport: { width: 910, height: 460 }, documentId: "d1", park: async () => {},
        next: () => reads++ ? new Promise<boolean>(resolve => setTimeout(resolve, 5, false)) : new Promise<boolean>(resolve => { frame = resolve }),
        input: async () => {}, close: async () => {},
      })) as any,
    },
  )
  try {
    await tick()
    handler.packet({ wire: 2, sequence: 1, reset: true, snapshot_complete: true, document_id: "d1", css_width: 910, css_height: 460, device_scale_factor: 1 })
    for (let i = 0; i < 60 && !frame; i++) await new Promise(resolve => setTimeout(resolve, 10))
    Object.assign(doc, { activeElement: copy })
    handler.packet({ wire: 2, sequence: 2, fallback: "byte_budget" })
    await tick()
    assert.equal(sinks, 1, "the switch keeps the keyboard")
    assert.ok(focused > 0)
    let kept = false
    for (const run of keys) run({ key: "a", target: sink, preventDefault() { kept = true }, stopPropagation() {}, stopImmediatePropagation() {} })
    assert.ok(kept, "a letter typed during the switch is taken, not left to the inert copy")
    assert.match(notices.join(), /what you typed is kept/)
  } finally {
    const closing = runtime.close()
    frame(false)
    await closing
  }
})
