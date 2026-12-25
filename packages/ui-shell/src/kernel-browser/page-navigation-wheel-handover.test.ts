// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import type { Mirror2Packet } from "../kernel/browser-mirror2.js"
import { BrowserNavigationTransition } from "./page-navigation.js"

const wait = (ms: number) => new Promise<void>(resolve => setTimeout(resolve, ms))

function setupTransition(wheelSettleMs?: number) {
  const dom = new JSDOM("<!doctype html><div></div><canvas></canvas>", { pretendToBeVisual: true })
  const container = dom.window.document.querySelector("div")!
  const canvas = dom.window.document.querySelector("canvas")!
  const diagnostics: Array<[string, unknown]> = []
  const frames: Array<(changed: boolean) => void> = []
  let handedOverAt: number | null = null
  let scrollY = 0
  let syncedScrollY: number | null = null
  let seq = 1
  const mirrorPacket = (complete = true): Mirror2Packet => ({
    wire: 2,
    subscription_id: "sub-1",
    tab_id: "tab-1",
    generation: 1,
    document_id: "doc-1",
    sequence: ++seq,
    base_sequence: null,
    reset: true,
    snapshot_complete: complete,
    css_width: 768,
    css_height: 842,
    device_scale_factor: 2,
    scroll: [0, scrollY],
    focused: null,
    selection: null,
    resources: [],
    tiles: [],
  })
  const timers: Array<ReturnType<typeof setTimeout>> = []
  const transition = new BrowserNavigationTransition({
    container,
    canvas,
    ...(wheelSettleMs !== undefined ? { wheelSettleMs } : {}),
    attach: async () => ({
      tabDisplay: true,
      documentId: "doc-1",
      viewport: { width: 768, height: 842 },
      park: async () => {},
      next: () => new Promise<boolean>(resolve => { frames.push(resolve) }),
      input: async input => {
        if (input.kind === "scroll") {
          // Simulate Chromium's smooth mouseWheel notch animation settling after the input RPC resolves.
          const dy = input.delta_y
          timers.push(setTimeout(() => { scrollY += dy }, 60))
        }
        return {}
      },
      close: async () => {},
    }),
    mirror: () => ({
      renderer: {
        documentId: "doc-1",
        frame: dom.window.document.createElement("iframe"),
        readyForHandover: async () => true,
        handover: () => {},
      },
      synchronize: async () => {
        const pkt = mirrorPacket(true)
        syncedScrollY = pkt.scroll[1]
        return pkt
      },
    }),
    video: () => {},
    mirrorPaint: () => { handedOverAt = performance.now() },
    diagnostic: (stage, error) => { diagnostics.push([stage, error]) },
  })
  return {
    dom,
    transition,
    diagnostics,
    showVideo: async () => {
      transition.begin(mirrorPacket(false))
      await wait(10)
      for (const resolve of frames.splice(0)) resolve(true)
      await wait(10)
      assert.equal(transition.showing, true, "video preview is showing")
    },
    deliverReadyMirror: () => transition.packet(mirrorPacket(true)),
    get handedOverAt() { return handedOverAt },
    get syncedScrollY() { return syncedScrollY },
    get scrollY() { return scrollY },
    close: async () => {
      for (const t of timers) clearTimeout(t)
      const closing = transition.close()
      for (const resolve of frames.splice(0)) resolve(false)
      await closing
      dom.window.close()
    },
  }
}

test("Row 1944 / stripe: video-to-mirror handover waits for in-flight wheel scroll to settle before synchronizing scrollY", async () => {
  const ctx = setupTransition(120)
  try {
    await ctx.showVideo()
    const wheelSentAt = performance.now()
    await ctx.transition.input({ kind: "scroll", x: 384, y: 421, delta_x: 0, delta_y: 120 })
    // Mirror finishes right after the wheel RPC returns, while Chromium's 60 ms smooth-wheel animation is still at scrollY=0.
    ctx.deliverReadyMirror()
    await wait(25)
    assert.equal(ctx.handedOverAt, null, "handover must stay on video while the wheel notch animation is still settling")
    assert.equal(ctx.transition.showing, true, "video stays visible during wheel settle window")

    // Send a second consecutive notch 30 ms later: settle window extends cleanly across the burst.
    await ctx.transition.input({ kind: "scroll", x: 384, y: 421, delta_x: 0, delta_y: 120 })
    await wait(50)
    assert.equal(ctx.handedOverAt, null, "consecutive wheel notch extends the settle hold")

    // After the settle window elapses, handover completes with BOTH notches (240 px) synced into Mirror2.
    await wait(160)
    assert.notEqual(ctx.handedOverAt, null, "handover completes once wheel settles")
    assert(ctx.handedOverAt! - wheelSentAt >= 120, "handover waited past wheel settle window")
    assert.equal(ctx.syncedScrollY, 240, "Mirror2 synchronized the full 240 px settled scroll position (no dropped notch)")
  } finally {
    await ctx.close()
  }
})

test("Row 1944: non-scroll video input (click) does not trigger a wheel settle hold", async () => {
  const ctx = setupTransition(300)
  try {
    await ctx.showVideo()
    await ctx.transition.input({ kind: "click", x: 100, y: 100 })
    ctx.deliverReadyMirror()
    await wait(40)
    assert.notEqual(ctx.handedOverAt, null, "click hands over without waiting 300 ms")
  } finally {
    await ctx.close()
  }
})
