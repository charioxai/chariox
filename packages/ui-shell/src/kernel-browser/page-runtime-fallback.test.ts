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
          renderer: { frame: { id: `m${index}`, focus() { events.push(`keyboard:m${index}`) } }, painted: true },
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

    ;(canvas.ownerDocument as { activeElement: unknown }).activeElement = canvas // the person clicked into the video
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
    assert.deepEqual(events.filter(e => e.startsWith("keyboard:")), ["keyboard:m3"], "the page copy takes the keyboard over from the video")
    assert.ok(events.indexOf("keyboard:m3") > secondMirrorIdx)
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

for (const [name, keyboard, pinned] of [["goes to the video, behind the letters of the switch", "page", false], ["goes to the video and typing that names a place in the copy is reported", "page", true], ["is left alone when it is not in the page", "elsewhere", false]] as const) test(`Row 1448: when the kernel switches a page to video the keyboard ${name}`, async () => {
  const { doc, container, canvas } = fakeSurface()
  const frame = { focus() {} }, order: string[] = [], lost: string[] = []
  Object.assign(canvas, { hidden: true, focus() { order.push("keyboard") } })
  let handlers: any, shown: (changed: boolean) => void = () => {}
  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 1 }, container, canvas, onMode() {}, onError() {}, onMirror() {}, onTypingLost: message => lost.push(message),
    },
    {
      mirror: async () => assert.fail("v2 required"),
      mirror2: (async (_t: any, _c: any, _b: any, h: any) => {
        handlers ??= h
        return { renderer: { frame, painted: true, documentId: "d1" }, close: async () => {}, input: async () => {}, synchronize: async () => {}, wake() {} }
      }) as any,
      display: (async () => ({
        tabDisplay: true, viewport: { width: 910, height: 460 }, documentId: "d1", park: async () => {},
        next: () => new Promise<boolean>(resolve => { shown = resolve }),
        input: async (value: { text?: string }) => { order.push(String(value.text)) }, close: async () => {},
      })) as any,
    },
  )
  await tick()
  handlers.packet({ wire: 2, sequence: 1, document_id: "d1", reset: true, snapshot_complete: true, css_width: 910, css_height: 460, scroll: [0, 0] })
  await new Promise(resolve => setTimeout(resolve, 260))
  ;(doc as { activeElement: unknown }).activeElement = keyboard === "page" ? frame : { dataset: {} }
  handlers.packet({ wire: 2, sequence: 2, fallback: "byte_budget" })
  if (keyboard === "page") for (const text of ["a", "b"]) handlers.heldTyping({ kind: "text", text }, "d1", pinned ? () => null : undefined)
  await tick()
  assert.deepEqual(order, [], "no video on the screen yet")
  shown(true); await tick(); await tick()
  assert.equal(canvas.hidden, false)
  assert.deepEqual(order, keyboard !== "page" ? [] : pinned ? ["keyboard"] : ["keyboard", "a", "b"])
  assert.equal(lost.length, pinned ? 1 : 0)
  const closing = runtime.close(); shown(false); await closing
})

for (const answered of [true, false]) test(`Row 1666: a letter whose answer is still open at the switch ${answered ? "stays in front of the next ones" : "is reported, and nothing comes back later"}`, async () => {
  const { doc, container, canvas } = fakeSurface()
  const frame = { focus() {} }, order: string[] = [], lost: string[] = []
  Object.assign(canvas, { hidden: true, focus() { order.push("keyboard") } })
  let handlers: any, transport: any, shown: (changed: boolean) => void = () => {}, answer!: () => void, fail!: (error: Error) => void
  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>(request: any, sending?: any) => {
        if (request?.KernelBrowser?.command?.op === "mirror_input") sending?.onWritten?.(), await new Promise<void>((resolve, reject) => { answer = resolve; fail = reject })
        return {} as T
      } },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 1 }, container, canvas, onMode() {}, onError() {}, onMirror() {}, onTypingLost: message => lost.push(message),
    },
    {
      mirror: async () => assert.fail("v2 required"),
      mirror2: (async (t: any, _c: any, _b: any, h: any) => {
        transport ??= t; handlers ??= h
        return { renderer: { frame, painted: true, documentId: "d1" }, close: async () => {}, input: async () => {}, synchronize: async () => {}, wake() {} }
      }) as any,
      display: (async () => ({
        tabDisplay: true, viewport: { width: 910, height: 460 }, documentId: "d1", park: async () => {},
        next: () => new Promise<boolean>(resolve => { shown = resolve }),
        input: async (value: { text?: string }) => { order.push(String(value.text)) }, close: async () => {},
      })) as any,
    },
  )
  await tick()
  handlers.packet({ wire: 2, sequence: 1, document_id: "d1", reset: true, snapshot_complete: true, css_width: 910, css_height: 460, scroll: [0, 0] })
  await new Promise(resolve => setTimeout(resolve, 260))
  ;(doc as { activeElement: unknown }).activeElement = frame
  const sent = transport.request({ KernelBrowser: { command: { op: "mirror_input", document_id: "d1", action: { kind: "text", text: "a" } } } })
  await tick()
  assert.ok(answer, "the letter went out through the copy")
  handlers.packet({ wire: 2, sequence: 2, fallback: "byte_budget" })
  handlers.heldTyping({ kind: "text", text: "b" }, "d1")
  await tick()
  shown(true); await tick(); await tick()
  assert.deepEqual(order, [], "b waits for the answer to a")
  if (answered) answer(); else fail(Error("kernel request timed out"))
  await sent; await new Promise(resolve => setTimeout(resolve, 60))
  assert.deepEqual(order, answered ? ["keyboard", "b"] : ["keyboard"])
  assert.equal(lost.length, answered ? 0 : 1)
  const closing = runtime.close(); shown(false); await closing
})

for (const answered of [true, false]) test(`Row 1666: video click and typing arriving while the switch handover waits stay behind held letters (${answered ? "a answers" : "a fails"})`, async () => {
  const { doc, container, canvas } = fakeSurface()
  const frame = { focus() {} }, order: string[] = [], lost: string[] = []
  Object.assign(canvas, { hidden: true, focus() { order.push("keyboard") } })
  let handlers: any, transport: any, shown: (changed: boolean) => void = () => {}, answer!: () => void, fail!: (error: Error) => void
  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>(request: any, sending?: any) => {
        if (request?.KernelBrowser?.command?.op === "mirror_input") sending?.onWritten?.(), await new Promise<void>((resolve, reject) => { answer = resolve; fail = reject })
        return {} as T
      } },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 1 }, container, canvas, onMode() {}, onError() {}, onMirror() {}, onTypingLost: message => lost.push(message),
    },
    {
      mirror: async () => assert.fail("v2 required"),
      mirror2: (async (t: any, _c: any, _b: any, h: any) => {
        transport ??= t; handlers ??= h
        return { renderer: { frame, painted: true, documentId: "d1" }, close: async () => {}, input: async () => {}, synchronize: async () => {}, wake() {} }
      }) as any,
      display: (async () => ({
        tabDisplay: true, viewport: { width: 910, height: 460 }, documentId: "d1", park: async () => {},
        next: () => new Promise<boolean>(resolve => { shown = resolve }),
        input: async (value: { kind?: string; text?: string }) => { order.push(value.kind === "click" ? "click" : String(value.text)) }, close: async () => {},
      })) as any,
    },
  )
  await tick()
  handlers.packet({ wire: 2, sequence: 1, document_id: "d1", reset: true, snapshot_complete: true, css_width: 910, css_height: 460, scroll: [0, 0] })
  await new Promise(resolve => setTimeout(resolve, 260))
  ;(doc as { activeElement: unknown }).activeElement = frame
  const sent = transport.request({ KernelBrowser: { command: { op: "mirror_input", document_id: "d1", action: { kind: "text", text: "a" } } } })
  await tick()
  assert.ok(answer, "the letter went out through the copy")
  handlers.packet({ wire: 2, sequence: 2, fallback: "byte_budget" })
  handlers.heldTyping({ kind: "text", text: "b" }, "d1")
  await tick()
  shown(true); await tick(); await tick()
  assert.deepEqual(order, [], "b waits for the answer to a")
  // User clicks another field on the newly visible video and types c while a is still unanswered.
  runtime.input({ kind: "click", x: 40, y: 80 } as any)
  runtime.input({ kind: "text", text: "c" })
  await tick()
  assert.deepEqual(order, [], "click and c wait behind the pending keyboard handover instead of overtaking b")
  if (answered) answer(); else fail(Error("kernel request timed out"))
  await sent; await new Promise(resolve => setTimeout(resolve, 60))
  assert.deepEqual(order, answered ? ["keyboard", "b", "click", "c"] : ["keyboard", "click", "c"])
  assert.equal(lost.length, answered ? 0 : 1)
  const closing = runtime.close(); shown(false); await closing
})

for (const site of ["same", "other"] as const) test(`row 1666: typing that waited for the video ${site === "same" ? "goes out through the page copy when that comes first" : "is reported when the page copy that comes first is another site"}`, async () => {
  const { container, canvas } = fakeSurface()
  Object.assign(canvas, { hidden: true, focus() {} })
  notePageSite("wait-1", "https://shop.example/"); notePageSite("wait-2", "https://bank.example/")
  const sent: string[] = [], lost: string[] = [], handlers: any[] = []
  let document: string | undefined = "wait-1", done = false
  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>(request: any) => {
        const command = request?.KernelBrowser?.command
        if (command?.op === "mirror_input") sent.push(`${command.document_id}:${command.action.text}`)
        return {} as T
      } },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 1 }, container, canvas, transientFallbackRetryMs: 25,
      onMode() {}, onError() {}, onMirror() {}, onTypingLost: message => lost.push(message),
    },
    {
      mirror: async () => assert.fail("v2 required"),
      mirror2: (async (_t: any, _c: any, _b: any, h: any) => {
        const id = `m${handlers.push(h)}`
        return { renderer: { frame: { id, focus() {} }, painted: true }, close: async () => {}, input: async () => {}, synchronize: async () => {}, wake() {} }
      }) as any,
      display: (async () => ({
        viewport: { width: 910, height: 460 }, get documentId() { return document },
        next: async () => { await new Promise(resolve => setTimeout(resolve, 10)); return !done },
        input: async () => assert.fail("the video has no page"), close: async () => { done = true },
      })) as any,
    },
  )
  const until = async (what: () => boolean) => { for (let i = 0; i < 150 && !what(); i++) await new Promise(resolve => setTimeout(resolve, 10)) }
  const packet = (document_id: string) => ({ wire: 2, tab_id: "t", generation: 1, subscription_id: "s", sequence: 1, document_id, reset: true, snapshot_complete: true, css_width: 910, css_height: 460, device_scale_factor: 1 })
  try {
    await tick(); handlers[0].packet(packet("wait-1")); handlers[0].packet({ wire: 2, sequence: 2, fallback: "byte_budget" })
    await until(() => canvas.hidden === false && handlers.length === 2)
    document = undefined
    runtime.input({ kind: "text", text: "a" }); runtime.input({ kind: "text", text: "b" })
    const copy = site === "same" ? "wait-1" : "wait-2"
    handlers[1].packet(packet(copy))
    await until(() => sent.length === 2 || lost.length > 1)
    assert.deepEqual(sent, site === "same" ? ["wait-1:a", "wait-1:b"] : [])
    assert.equal(lost.length > 0, site === "other")
  } finally { await runtime.close() }
})

test("row 1666: a letter the kernel refuses in the video is shown to the person, a refused click only reaches the log", async () => {
  const { container, canvas } = fakeSurface()
  const lost: string[] = [], errors: string[] = []
  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 1 }, container, canvas,
      onMode() {}, onError: message => { if (message) errors.push(message) }, onMirror() {}, onTypingLost: message => lost.push(message),
    },
    {
      mirror: async () => assert.fail("v2 required"),
      mirror2: (async (_t: any, _c: any, _b: any, h: any) => {
        setTimeout(() => h.packet({ wire: 2, sequence: 1, fallback: "byte_budget" }), 0)
        return { renderer: { frame: {}, painted: false }, close: async () => {} }
      }) as any,
      display: (async () => ({
        viewport: { width: 910, height: 460 }, documentId: "d1",
        next: async () => { await new Promise(resolve => setTimeout(resolve, 10)); return true },
        input: async () => { throw Error("refused") }, close: async () => {},
      })) as any,
    },
  )
  try {
    for (let i = 0; i < 80 && canvas.hidden !== false; i++) await new Promise(resolve => setTimeout(resolve, 10))
    runtime.input({ kind: "click", x: 1, y: 1 } as any); await tick()
    assert.equal(errors.length, 1); assert.deepEqual(lost, [])
    runtime.input({ kind: "text", text: "a" }); await tick()
    assert.equal(lost.length, 1); assert.equal(errors.length, 2)
  } finally { await runtime.close() }
})
