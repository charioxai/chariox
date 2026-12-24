// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelRequestError } from "@chariox/kernel-transport/browser-kernel-errors"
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
      mirror: async () => assert.fail("v2 required"),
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
