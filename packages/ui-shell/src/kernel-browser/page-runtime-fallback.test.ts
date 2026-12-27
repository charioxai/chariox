// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelRequestError } from "@chariox/kernel-transport/browser-kernel-errors"
import { BrowserNetworkError } from "@chariox/kernel-transport/errors"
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
    assert.equal(displays, 1, "taking over needs no second video either")
    assert.equal(mirrors, 3, "promoted background probe must become active mirror without a 4th subscribe")
    assert.equal(canvas.hidden, true)
    assert.equal((container.style as any).opacity, "")
    const inputDoneIdx = events.indexOf("video_input_done")
    const secondMirrorIdx = events.lastIndexOf("mode:mirror")
    const displayCloseIdx = events.indexOf("display_close")
    assert.ok(inputDoneIdx >= 0 && secondMirrorIdx > inputDoneIdx, `mirror promoted before input drained: ${events}`)
    assert.deepEqual(events.filter(e => e.startsWith("keyboard:")), ["keyboard:m3"], "the page copy takes the keyboard over from the video")
    assert.ok(events.indexOf("keyboard:m3") > inputDoneIdx, "once the last input on the video is through")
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
  const sent: string[] = [], lost: string[] = [], told: string[] = [], shown: ((changed: boolean) => void)[] = []
  let handlers: any, document: string | undefined = "kept-1"
  notePageSite("kept-1", "https://shop.example/"); notePageSite("kept-2", "https://bank.example/")
  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 1 }, container, canvas, onMode() {}, onError: message => { if (message) lost.push(message) }, onTypingLost: message => told.push(message), onMirror() {},
    },
    {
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
  assert.deepEqual(told, site === "same" ? [] : ["Another page opened, so what you typed was dropped. Type it again."], "the person is told on the page")
  const closing = runtime.close(); for (const resolve of shown) resolve(false); await closing
})

test("row 1721: of what the mirror could not bring to the page typing is told on the page, presses and choices by the host, the rest by nobody", async () => {
  const { container, canvas } = fakeSurface()
  const errors: string[] = [], told: string[] = [], typed: string[] = []
  let handlers: any
  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 1 }, container, canvas, onMode() {}, onError: message => { if (message) errors.push(message) }, onInputLost: message => told.push(message), onTypingLost: message => typed.push(message), onMirror() {},
    },
    {
      mirror2: (async (_t: any, _c: any, _b: any, h: any) => {
        handlers ??= h
        return { renderer: { frame: { focus() {} }, painted: true, documentId: "kept-1" }, close: async () => {}, input: async () => {}, synchronize: async () => {}, wake() {} }
      }) as any,
      display: (async () => assert.fail("no video here")) as any,
    },
  )
  await tick()
  const silent = ["scroll", "scroll_to", "leave", "blur", "focus", "selection"]
  for (const kind of silent) handlers.inputFailure(new Error("gone"), kind)
  assert.equal(errors.length, silent.length, "still logged"); assert.deepEqual([...told, ...typed], [])
  for (const kind of ["text", "key"]) handlers.inputFailure(new Error("gone"), kind)
  assert.equal(typed.length, 2); assert.deepEqual(told, [], "a letter is not told twice")
  for (const kind of ["set", "click", "drag"]) handlers.inputFailure(new Error("gone"), kind)
  assert.equal(typed.length, 2)
  assert.equal(told.length, 1, "the same sentence once")
  await runtime.close()
})

test("row 1721: a burst of lost presses is told once, a lost scroll and an interruption are not told", async () => {
  const { container, canvas } = fakeSurface()
  Object.assign(canvas, { hidden: true, focus() {} })
  const errors: string[] = [], told: string[] = [], typed: string[] = [], shown: ((changed: boolean) => void)[] = []
  let handlers: any
  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 1 }, container, canvas, onMode() {}, onError: message => { if (message) errors.push(message) }, onInputLost: message => told.push(message), onTypingLost: message => typed.push(message), onMirror() {},
    },
    {
      mirror2: (async (_t: any, _c: any, _b: any, h: any) => {
        handlers ??= h
        return { renderer: { frame: { focus() {} }, painted: true, documentId: "kept-1" }, close: async () => {}, input: async () => {}, synchronize: async () => {}, wake() {} }
      }) as any,
      display: (async () => ({
        tabDisplay: true, viewport: { width: 910, height: 460 }, documentId: "kept-1", park: async () => {},
        next: () => new Promise<boolean>(resolve => { shown.push(resolve) }),
        input: async () => { throw new Error("the page is gone") }, close: async () => {},
      })) as any,
    },
  )
  await tick()
  handlers.packet({ wire: 2, sequence: 1, document_id: "kept-1", reset: true, snapshot_complete: true, css_width: 910, css_height: 460, scroll: [0, 0] })
  await new Promise(resolve => setTimeout(resolve, 260))
  handlers.packet({ wire: 2, sequence: 2, fallback: "byte_budget" })
  await tick(); shown.at(-1)!(true); await tick(); await tick()
  errors.length = 0
  runtime.input({ kind: "scroll", x: 1, y: 1, delta_x: 0, delta_y: 40 }); await tick()
  assert.equal(errors.length, 1); assert.deepEqual([...told, ...typed], [])
  for (const x of [1, 2, 3]) runtime.input({ kind: "click", x, y: 1 })
  await tick(); await tick()
  assert.equal(errors.length, 4, "each one is logged")
  assert.deepEqual(typed, []); assert.equal(told.length, 1); assert.match(told[0]!, /^Your input was not delivered because .+ Try again\.$/)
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

for (const [name, next, arrives, overlap] of [["its own page", "restart-2", true, false], ["another site", "restart-3", false, false], ["its own page, which starts before the old view ends", "restart-2", true, true], ["another site, which starts before the old view ends", "restart-3", false, true]] as const) test(`row 1692: what waits for the kernel when the view ends goes on in the tab's next view, on ${name}: ${arrives}`, async () => {
  notePageSite("restart-1", "https://shop.example/"); notePageSite("restart-2", "https://shop.example/"); notePageSite("restart-3", "https://bank.example/")
  const tab = `restart-${name}`, typed: string[] = []
  let away = false
  const view = async (document_id: string, generation: number) => {
    const { container, canvas } = fakeSurface()
    let handlers: any, request: any
    const runtime = startBrowserPage(
      {
        client: { localDaemonProtocolVersion: 1040, send: async (message: any) => {
          const command = message.KernelBrowser?.command
          if (away) throw new BrowserNetworkError("kernel", "closed")
          if (command?.op === "mirror_input") typed.push(`${command.document_id} ${command.action.text}`)
          return { KernelBrowser: { result: {} } }
        } } as any,
        binding: { tab_id: tab, generation, device_scale_factor: 1 }, container, canvas, shownPage: shownPageOfTab(tab), onMode() {}, onError() {}, onMirror() {},
      },
      {
        display: async () => assert.fail("no video"),
        mirror2: (async (transport: any, _c: any, _b: any, h: any) => { handlers = h; request = transport.request; return { renderer: { frame: { focus() {} }, painted: true, documentId: document_id, shownDocument: document_id }, close: async () => {}, synchronize: async () => {}, wake() {} } }) as any,
      },
    )
    await tick()
    const epoch = { tab_id: tab, generation, subscription_id: `s${generation}`, sequence: 1, document_id }
    handlers.packet({ wire: 2, ...epoch, reset: true, snapshot_complete: true, css_width: 910, css_height: 460, scroll: [0, 0] })
    return { runtime, type: (text: string) => request({ KernelBrowser: { command: { op: "mirror_input", ...epoch, action: { kind: "text", text } } } }) }
  }
  const first = await view("restart-1", 1)
  await first.type("a"); away = true
  for (const text of "bc") await first.type(text)
  const leave = async () => { await first.runtime.close(); away = false }
  if (!overlap) await leave()
  const second = await view(next, 2)
  if (overlap) await leave()
  for (let i = 0; i < 60 && typed.length < 3; i++) await new Promise(resolve => setTimeout(resolve, 25))
  assert.deepEqual(typed, ["restart-1 a", ...arrives ? [`${next} b`, `${next} c`] : []])
  await second.runtime.close()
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

for (const answered of [true, false]) test(`Row 1666: a letter whose answer is still open at the switch ${answered ? "stays in front of the next ones" : "and is lost with the line is asked about again, and arrives once"}`, async () => {
  const { doc, container, canvas } = fakeSurface()
  const frame = { focus() {} }, order: string[] = [], lost: string[] = []
  Object.assign(canvas, { hidden: true, focus() { order.push("keyboard") } })
  let handlers: any, transport: any, shown: (changed: boolean) => void = () => {}, answer!: () => void, fail!: (error: Error) => void, asked = 0
  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>(request: any, sending?: any) => {
        if (request?.KernelBrowser?.command?.op === "mirror_input") asked++, sending?.onWritten?.(), await new Promise<void>((resolve, reject) => { answer = resolve; fail = reject })
        return {} as T
      } },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 1 }, container, canvas, onMode() {}, onError() {}, onMirror() {}, onTypingLost: message => lost.push(message),
    },
    {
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
  assert.deepEqual(order, ["keyboard"], "b waits for the answer to a")
  if (answered) answer(); else {
    // The kernel may have taken a: the same command asks for its receipt, and b waits for that.
    fail(Error("kernel request timed out")); await sent
    for (let i = 0; i < 150 && asked < 2; i++) await new Promise(resolve => setTimeout(resolve, 10))
    assert.equal(asked, 2); assert.deepEqual(order, ["keyboard"], "nothing overtakes a"); answer()
  }
  await sent; await new Promise(resolve => setTimeout(resolve, 60))
  assert.deepEqual(order, ["keyboard", "b"]); assert.deepEqual(lost, [])
  const closing = runtime.close(); shown(false); await closing
})

for (const answered of [true, false]) test(`Row 1666: video click and typing arriving while the switch handover waits stay behind held letters (${answered ? "a answers" : "the answer to a is lost and asked for again"})`, async () => {
  const { doc, container, canvas } = fakeSurface()
  const frame = { focus() {} }, order: string[] = [], lost: string[] = []
  Object.assign(canvas, { hidden: true, focus() { order.push("keyboard") } })
  let handlers: any, transport: any, shown: (changed: boolean) => void = () => {}, answer!: () => void, fail!: (error: Error) => void, asked = 0
  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>(request: any, sending?: any) => {
        if (request?.KernelBrowser?.command?.op === "mirror_input") asked++, sending?.onWritten?.(), await new Promise<void>((resolve, reject) => { answer = resolve; fail = reject })
        return {} as T
      } },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 1 }, container, canvas, onMode() {}, onError() {}, onMirror() {}, onTypingLost: message => lost.push(message),
    },
    {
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
  assert.deepEqual(order, ["keyboard"], "b waits for the answer to a")
  // User clicks another field on the newly visible video and types c while a is still unanswered.
  runtime.input({ kind: "click", x: 40, y: 80 } as any)
  runtime.input({ kind: "text", text: "c" })
  await tick()
  assert.deepEqual(order, ["keyboard"], "click and c wait behind a instead of overtaking b")
  if (answered) answer(); else {
    // The kernel may have taken a: the same command asks for its receipt, and b waits for that.
    fail(Error("kernel request timed out")); await sent
    for (let i = 0; i < 150 && asked < 2; i++) await new Promise(resolve => setTimeout(resolve, 10))
    assert.equal(asked, 2); assert.deepEqual(order, ["keyboard"], "nothing overtakes a"); answer()
  }
  await sent; await new Promise(resolve => setTimeout(resolve, 60))
  assert.deepEqual(order, ["keyboard", "b", "click", "c"]); assert.deepEqual(lost, [])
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

test("row 1666: a letter the kernel refuses in the video is shown on the page, a refused click is not taken for typing", async () => {
  const { container, canvas } = fakeSurface()
  canvas.hidden = true
  const lost: string[] = [], errors: string[] = []
  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 1 }, container, canvas,
      onMode() {}, onError: message => { if (message) errors.push(message) }, onMirror() {}, onTypingLost: message => lost.push(message),
    },
    {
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
    for (let i = 0; i < 80 && (canvas.hidden as boolean); i++) await new Promise(resolve => setTimeout(resolve, 10))
    runtime.input({ kind: "click", x: 1, y: 1 } as any); await tick()
    assert.equal(errors.length, 1); assert.deepEqual(lost, [])
    runtime.input({ kind: "text", text: "a" }); await tick()
    assert.equal(lost.length, 1); assert.equal(errors.length, 2)
  } finally { await runtime.close() }
})

// Row 2018: pages and tabs changed quickly, the kernel refused a request of a tab that had just changed, and the whole view
// went to video with the notice "Video fallback" until the copy was asked for again.
const hostRefusal = () => new BrowserKernelRequestError({ message: "local transport `kernel_browser` failed: browser controller `host.browser` failed with kernel_browser_failed: MD-2: host browser operation failed; refresh state or check host browser readiness (Error browser_target_not_found browser-controller-cdp.mjs:1756:13)", code: "local_transport_error" })
const staleReference = () => new BrowserKernelRequestError({ message: "stale reference", code: "user_domain_stale_reference" })
const busyRenderer = () => new BrowserKernelRequestError({ message: "browser controller `host.browser` failed with kernel_browser_failed: MD-2: host browser operation failed; refresh state or check host browser readiness (Error browser_cdp_timeout browser-controller-cdp.mjs:500:10)", code: "local_transport_error" })
const noObserver = () => new Error("mirror renderer unavailable")

// `each`: what every try does before it is refused: ask in vain for long, or show the copy and let it stand for so many seconds.
async function refusedView(refuse: () => Error, times: number, paintsFirst: boolean, each: { askedForS?: number; streak?: boolean; standsS?: number } = {}) {
  const now = performance.now.bind(performance); let ahead = 0
  performance.now = () => now() + ahead
  const { container, canvas } = fakeSurface()
  const modes: string[] = [], errors: string[] = []
  // Behind the video the copy is asked for again, so what counts is how often it was asked for when video took the view.
  let attached = 0, displays = 0, askedBeforeVideo: number | undefined
  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 1 },
      container, canvas, mirrorRetryMs: 5,
      onMode: mode => { modes.push(mode); if (mode === "video") askedBeforeVideo ??= attached }, onError: message => { if (message) errors.push(message) }, onMirror() {},
    },
    {
      mirror2: (async (_t: any, _c: any, _b: any, h: any) => {
        const index = attached++
        const paint = () => h.packet({ wire: 2, sequence: 1, reset: true, snapshot_complete: true, css_width: 910, css_height: 460, device_scale_factor: 1 })
        if (index < times && each.standsS !== undefined) setTimeout(() => { paint(); ahead += each.standsS! * 1000; paint(); h.failure(refuse()) }, 1)
        else if (index < times && each.askedForS) setTimeout(() => { ahead += each.askedForS! * 1000; if (each.streak) h.diagnostic("mirror_failing_streak", refuse(), 0); h.failure(refuse()) }, 1)
        else if (paintsFirst && index === 0) setTimeout(() => { paint(); setTimeout(() => h.failure(refuse()), 2) }, 1)
        else if (index < times) throw refuse()
        else setTimeout(paint, 1)
        return { renderer: { frame: {}, painted: true }, close: async () => {} }
      }) as any,
      display: async () => {
        displays++
        let closed = false
        return { viewport: { width: 910, height: 460 }, documentId: "d1", next: async () => { await new Promise(resolve => setTimeout(resolve, 5)); return !closed }, input: async () => {}, close: async () => { closed = true } }
      },
    },
  )
  try {
    const until = Date.now() + 1500
    while (Date.now() < until && !(attached > times && modes.at(-1) === "mirror") && !modes.includes("video")) await new Promise(resolve => setTimeout(resolve, 2))
    return { modes: [...modes], errors, attached, displays, askedBeforeVideo }
  } finally { await runtime.close(); performance.now = now }
}

for (const [name, refuse] of [["a tab that had just changed", hostRefusal], ["a stale reference", staleReference]] as const) {
  test(`row 2018: a page refused for ${name} is asked for again, without video and without a word`, async () => {
    const opened = await refusedView(refuse, 2, false)
    assert.deepEqual(opened, { modes: ["mirror"], errors: [], attached: 3, displays: 0, askedBeforeVideo: undefined })
    const shown = await refusedView(refuse, 1, true)
    assert.ok(!shown.modes.includes("video") && shown.modes.at(-1) === "mirror", shown.modes.join())
    assert.deepEqual([shown.errors, shown.attached, shown.displays], [[], 2, 0])
  })
  test(`row 2018: a page that stays refused for ${name} is shown as video after two more tries`, async () => {
    const seen = await refusedView(refuse, 99, false)
    assert.deepEqual([seen.modes[0], seen.askedBeforeVideo], ["video", 3])
  })
}

test("row 2018: a page whose subscription was refused for fifteen seconds goes to video at once", async () => {
  const seen = await refusedView(hostRefusal, 99, false, { askedForS: 16, streak: true })
  assert.deepEqual([seen.modes[0], seen.askedBeforeVideo], ["video", 1])
})

test("row 2018: time alone gives no new tries: a page refused slowly every time is shown as video", async () => {
  const seen = await refusedView(hostRefusal, 99, false, { askedForS: 12 })
  assert.deepEqual([seen.modes[0], seen.askedBeforeVideo], ["video", 3])
})

test("row 2018: a copy that is refused again soon after each paint gives way to video, one that stood for ten seconds is asked for again", async () => {
  const short = await refusedView(hostRefusal, 99, false, { standsS: 1 })
  assert.ok(short.modes.includes("video"), short.modes.join()); assert.equal(short.askedBeforeVideo, 3)
  const long = await refusedView(hostRefusal, 6, false, { standsS: 11 })
  assert.deepEqual([long.modes.includes("video"), long.modes.at(-1), long.errors, long.attached], [false, "mirror", [], 7])
})

for (const [name, refuse] of [["whose copy cannot be made", noObserver], ["whose renderer is busy", busyRenderer]] as const) {
  test(`row 2018: a page ${name} goes to video at once`, async () => {
    const seen = await refusedView(refuse, 99, false)
    assert.deepEqual([seen.modes[0], seen.askedBeforeVideo], ["video", 1])
  })
}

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
  assert.deepEqual([...new Set(view.errors.filter(message => !message.startsWith("Reconnecting")))], ["Another page opened, so your click was dropped.", "Another page opened, so what you typed was dropped. Type it again."])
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

for (const reason of ["observer_exception", "css_incomplete"] as const) test(`row 2686: one passing ${reason} slip recovers to mirror at once without 30 s video fallback`, async () => {
  for (const paintedFirst of [false, true]) {
    const { container, canvas } = fakeSurface()
    const modes: string[] = []
    let mirrors = 0, displays = 0
    const started = Date.now()
    const runtime = startBrowserPage(
      {
        client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
        binding: { tab_id: "t", generation: 1, device_scale_factor: 1 },
        container, canvas, mirrorRetryMs: 5, transientFallbackRetryMs: 25,
        onMode: mode => modes.push(mode), onError: assert.fail, onMirror() {},
      },
      {
        mirror2: (async (_t: any, _c: any, _b: any, h: any) => {
          const index = ++mirrors
          const paint = () => h.packet({ wire: 2, sequence: 1, reset: true, snapshot_complete: true, css_width: 910, css_height: 460, device_scale_factor: 1 })
          setTimeout(() => {
            if (index === 1) {
              if (paintedFirst) paint()
              setTimeout(() => h.packet({ wire: 2, sequence: 2, fallback: reason }), 2)
            } else {
              paint()
            }
          }, 1)
          return { renderer: { frame: {}, painted: true }, close: async () => {} }
        }) as any,
        display: async () => {
          displays++
          return { viewport: { width: 910, height: 460 }, documentId: "d1", next: async () => { await new Promise(r => setTimeout(r, 20)); return true }, input: async () => {}, close: async () => {} }
        },
      },
    )
    try {
      const wantMirrors = paintedFirst ? 2 : 1
      for (let i = 0; i < 80 && modes.filter(m => m === "mirror").length < wantMirrors && !modes.includes("video"); i++) {
        await new Promise(resolve => setTimeout(resolve, 10))
      }
      assert.equal(displays, 0, `${reason} (paintedFirst=${paintedFirst}) must not open video on one passing slip`)
      assert.ok(!modes.includes("video"), `${reason} (paintedFirst=${paintedFirst}) must not enter video mode: ${modes}`)
      assert.equal(mirrors, 2, `${reason} (paintedFirst=${paintedFirst}) should recover on the single immediate retry`)
      assert.equal(modes.at(-1), "mirror")
      assert.ok(Date.now() - started < 1000, "recovery must happen at once, not after 30 s")
    } finally { await runtime.close() }
  }
})

test("row 2686: repeating observer_exception enters video once and probes silently with growing backoff (no flicker, no loop)", async () => {
  const { container, canvas } = fakeSurface()
  const modes: string[] = []
  const probeTimes: number[] = []
  let mirrors = 0, displays = 0, displayCloses = 0
  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 1 },
      container, canvas, mirrorRetryMs: 5, transientFallbackRetryMs: 25,
      onMode: mode => modes.push(mode), onError: assert.fail, onMirror() {},
    },
    {
      mirror2: (async (_t: any, _c: any, _b: any, h: any) => {
        const index = ++mirrors
        if (index >= 3) probeTimes.push(Date.now())
        setTimeout(() => h.packet({ wire: 2, sequence: 1, fallback: "observer_exception" }), 2)
        return { renderer: { frame: {}, painted: false }, close: async () => {} }
      }) as any,
      display: async () => {
        displays++
        let closed = false
        return {
          viewport: { width: 910, height: 460 }, documentId: "d1",
          next: async () => { await new Promise(r => setTimeout(r, 10)); return !closed },
          input: async () => {},
          close: async () => { if (!closed) { closed = true; displayCloses++ } },
        }
      },
    },
  )
  try {
    for (let i = 0; i < 80 && probeTimes.length < 3; i++) await new Promise(resolve => setTimeout(resolve, 15))
    assert.ok(probeTimes.length >= 3, `expected >=3 transient background probes (not stuck for 30 s), got ${probeTimes.length}`)
    assert.equal(displays, 1, "video opens once and stays live across failed probes")
    assert.equal(displayCloses, 0, "video must not close during failed background probes")
    assert.deepEqual(modes, ["video"], `repeating slip must not flicker back to mirror: ${modes}`)
    const gap1 = probeTimes[1]! - probeTimes[0]!
    const gap2 = probeTimes[2]! - probeTimes[1]!
    assert.ok(gap2 > gap1, `backoff must grow across repeated probes (gap1=${gap1}ms, gap2=${gap2}ms)`)
  } finally { await runtime.close() }
})

test("row 2686: 10-second stability gate stops post-paint slip flicker while allowing later isolated slips to recover at once", async () => {
  const now = performance.now.bind(performance); let ahead = 0
  performance.now = () => now() + ahead
  try {
    // Part A: mirror paints, stands only 1 s, and slips again -> must back off and not reset retry ladder.
    const a = fakeSurface()
    const modesA: string[] = []
    const videoFallbacks: number[] = []
    let mirrorsA = 0, displaysA = 0
    const runA = startBrowserPage(
      {
        client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
        binding: { tab_id: "t", generation: 1, device_scale_factor: 1 },
        container: a.container, canvas: a.canvas, mirrorRetryMs: 5, transientFallbackRetryMs: 30,
        onMode: mode => { modesA.push(mode); if (mode === "video") videoFallbacks.push(Date.now()) },
        onError: assert.fail, onMirror() {},
      },
      {
        mirror2: (async (_t: any, _c: any, _b: any, h: any) => {
          mirrorsA++
          setTimeout(() => {
            h.packet({ wire: 2, sequence: 1, reset: true, snapshot_complete: true, css_width: 910, css_height: 460, device_scale_factor: 1 })
            ahead += 1000 // stood only 1 s (< 10 s stability gate)
            setTimeout(() => h.packet({ wire: 2, sequence: 2, fallback: "observer_exception" }), 2)
          }, 1)
          return { renderer: { frame: {}, painted: true }, close: async () => {} }
        }) as any,
        display: async () => {
          displaysA++
          let closed = false
          return {
            viewport: { width: 910, height: 460 }, documentId: "d1",
            next: async () => { await new Promise(r => setTimeout(r, 8)); return !closed },
            input: async () => {}, close: async () => { closed = true },
          }
        },
      },
    )
    try {
      for (let i = 0; i < 120 && videoFallbacks.length < 3; i++) await new Promise(resolve => setTimeout(resolve, 10))
      assert.ok(videoFallbacks.length >= 3, `expected >=3 fallback cycles, got ${videoFallbacks.length} (mirrors=${mirrorsA})`)
      const firstGap = videoFallbacks[1]! - videoFallbacks[0]!
      const secondGap = videoFallbacks[2]! - videoFallbacks[1]!
      assert.ok(secondGap > firstGap, `post-paint slip under 10 s must keep doubling backoff (firstGap=${firstGap}ms, secondGap=${secondGap}ms)`)
      assert.equal(displaysA, videoFallbacks.length)
    } finally { await runA.close() }

    // Part B: mirror stands 11 s between isolated slips -> each isolated slip recovers in place without video.
    const b = fakeSurface()
    const modesB: string[] = []
    let mirrorsB = 0, displaysB = 0
    const runB = startBrowserPage(
      {
        client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
        binding: { tab_id: "t", generation: 1, device_scale_factor: 1 },
        container: b.container, canvas: b.canvas, mirrorRetryMs: 5, transientFallbackRetryMs: 25,
        onMode: mode => modesB.push(mode), onError: assert.fail, onMirror() {},
      },
      {
        mirror2: (async (_t: any, _c: any, _b: any, h: any) => {
          const index = ++mirrorsB
          setTimeout(() => {
            h.packet({ wire: 2, sequence: 1, reset: true, snapshot_complete: true, css_width: 910, css_height: 460, device_scale_factor: 1 })
            if (index <= 3) {
              ahead += 11_000 // stood >= 10 s cleanly before next isolated slip
              setTimeout(() => h.packet({ wire: 2, sequence: 2, fallback: "observer_exception" }), 2)
            }
          }, 1)
          return { renderer: { frame: {}, painted: true }, close: async () => {} }
        }) as any,
        display: async () => {
          displaysB++
          return { viewport: { width: 910, height: 460 }, documentId: "d1", next: async () => { await new Promise(r => setTimeout(r, 10)); return true }, input: async () => {}, close: async () => {} }
        },
      },
    )
    try {
      for (let i = 0; i < 80 && mirrorsB < 4; i++) await new Promise(resolve => setTimeout(resolve, 10))
      assert.equal(mirrorsB, 4)
      assert.equal(displaysB, 0, "isolated slips >10 s apart must each recover in place without video")
      assert.ok(!modesB.includes("video"), `modes=${modesB}`)
    } finally { await runB.close() }
  } finally { performance.now = now }
})

test("row 2686: structural sprite_budget fallback still enters video at once without immediate in-place retry", async () => {
  const { container, canvas } = fakeSurface()
  const modes: string[] = []
  let mirrors = 0, displays = 0
  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 1 },
      container, canvas, mirrorRetryMs: 5, transientFallbackRetryMs: 25,
      onMode: mode => modes.push(mode), onError: assert.fail, onMirror() {},
    },
    {
      mirror2: (async (_t: any, _c: any, _b: any, h: any) => {
        mirrors++
        setTimeout(() => h.packet({ wire: 2, sequence: 1, fallback: "sprite_budget" }), 1)
        return { renderer: { frame: {}, painted: false }, close: async () => {} }
      }) as any,
      display: async () => {
        displays++
        return { viewport: { width: 910, height: 460 }, documentId: "d1", next: async () => { await new Promise(r => setTimeout(r, 10)); return true }, input: async () => {}, close: async () => {} }
      },
    },
  )
  try {
    for (let i = 0; i < 60 && !modes.includes("video"); i++) await new Promise(resolve => setTimeout(resolve, 10))
    await new Promise(resolve => setTimeout(resolve, 60))
    assert.equal(mirrors, 1, "structural fallback must not spend an in-place retry or fast 25 ms probe")
    assert.equal(displays, 1)
    assert.deepEqual(modes, ["video"])
  } finally { await runtime.close() }
})
