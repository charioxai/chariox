// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { notePageSite } from "../kernel/mirror-input-page.js"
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
