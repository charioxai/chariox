// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import { registerHooks } from "node:module"
import test from "node:test"
import { act } from "react"
import { flushSync } from "react-dom"
import { createRoot } from "react-dom/client"
import { deferredChunk, useDeferredChunk, waitForForegroundChunks } from "./deferred-chunk.js"
import { overviewStyles } from "./overview-styles.js"
import { prototypeStyles } from "./prototype-styles.js"
import { workflowStyles } from "./workflows/workflow-styles.js"

test("row 3094: wide overlay prewarm runs after urgent call/lock/voice wave only on wide screens (> 700 px)", async () => {
  const runAtWidth = async (width: number) => {
    const asked: string[] = []
    const hooks = registerHooks({ resolve: (specifier, context, next) => { asked.push(specifier); return next(specifier, context) } })
    const prevInnerWidth = (globalThis as { innerWidth?: number }).innerWidth
    const prevMatchMedia = (globalThis as { matchMedia?: unknown }).matchMedia
    Object.defineProperty(globalThis, "innerWidth", { value: width, configurable: true, writable: true })
    Object.defineProperty(globalThis, "matchMedia", { value: (q: string) => ({ matches: q.includes("700px") ? width <= 700 : q.includes("701px") ? width > 700 : false }), configurable: true, writable: true })
    try {
      const fresh = await import(`./lazy-surfaces.js?row3094-w=${width}-${Date.now()}`) as typeof import("./lazy-surfaces.js")
      asked.length = 0
      let loaded: Promise<unknown> | undefined
      fresh.prefetchLazySurfaces(run => { loaded = run() })
      await loaded
      return asked
    } finally {
      hooks.deregister()
      Object.defineProperty(globalThis, "innerWidth", { value: prevInnerWidth, configurable: true, writable: true })
      Object.defineProperty(globalThis, "matchMedia", { value: prevMatchMedia, configurable: true, writable: true })
    }
  }
  const urgent = [
    "./programs/phone/incoming-call-surface.js",
    "./lock-screen.js",
    "./prompt-voice-conversation.js",
    "./prompt-sound.js",
    "./device-talk-notice.js",
  ]
  const overlays = ["./desk-overview.js", "./room-windows.js", "./apps-launcher.js", "./new-room.js"]

  const wideAsked = await runAtWidth(1440)
  const wideFirstOverlay = Math.min(...overlays.map(code => wideAsked.indexOf(code)))
  const wideFirstSecondary = wideAsked.indexOf("./interaction-cards.js")
  assert.ok(wideFirstOverlay > 0 && wideFirstSecondary > 0)
  for (const code of urgent) {
    assert.ok(wideAsked.indexOf(code) < wideFirstOverlay, `wide: urgent ${code} must load before wide overlays`)
  }
  for (const code of overlays) {
    assert.ok(wideAsked.indexOf(code) < wideFirstSecondary, `wide: overlay ${code} must load before secondary interaction-cards`)
  }

  const phoneAsked = await runAtWidth(390)
  const phoneFirstSecondary = phoneAsked.indexOf("./interaction-cards.js")
  assert.ok(phoneFirstSecondary > 0)
  for (const code of urgent) {
    assert.ok(phoneAsked.indexOf(code) < phoneFirstSecondary, `phone: urgent ${code} must load first`)
  }
  assert.ok(phoneAsked.indexOf("./desk-overview.js") > phoneFirstSecondary, "phone: wide overlays must NOT be prewarmed ahead of secondary wave")
})

test("row 3094: wide overlays paint immediately without fade/blur while phone keeps main rules, and background prefetch yields to user-opened chunks", async t => {
  assert.match(prototypeStyles, /\.shell-overlay \{[^}]*animation:\s*overlay-in/, "phone base .shell-overlay keeps main overlay-in animation")
  assert.match(prototypeStyles, /\.terminal-os \.app-popup-layer \{[^}]*52%, transparent\); backdrop-filter: blur\(/, "phone base .app-popup-layer keeps main 52% blur")
  assert.match(prototypeStyles, /@media \(min-width: 701px\) \{ \.shell-overlay \{ contain: strict; will-change: transform; backdrop-filter: none; animation: none; \} \.terminal-os \.app-popup-layer \{ background: color-mix\(in srgb, var\(--chrome\) 72%, transparent\); backdrop-filter: none; \} \}/, "wide (>= 701px) isolates .shell-overlay without fade/blur and raises .app-popup-layer to 72%")
  assert.match(overviewStyles, /@media \(min-width: 701px\) \{ \.terminal-os \.window-list-overlay \{ backdrop-filter: none; \} \}/, "overviewStyles removes blur only on wide screens")
  assert.match(workflowStyles, /@media \(min-width: 701px\) \{ \.terminal-os \.window-list-overlay \{ backdrop-filter: none; \} \}/, "workflowStyles removes blur only on wide screens")

  let releaseChunk!: (value: { readonly ok: true }) => void
  const chunk = deferredChunk("row-3094-test", () => new Promise<{ readonly ok: true }>(resolve => { releaseChunk = resolve }))
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => { root.unmount() }); host.remove() })

  function Probe() {
    const state = useDeferredChunk(chunk)
    return <span>{state === "loading" || state === "failed" ? state : "ready"}</span>
  }
  await act(async () => { root.render(<Probe />) })

  let resumed = false
  const waiter = waitForForegroundChunks().then(() => { resumed = true })
  await new Promise(resolve => setTimeout(resolve, 15))
  assert.equal(resumed, false, "background prefetch must wait while a user-opened chunk is still loading")

  await act(async () => {
    releaseChunk({ ok: true })
    await waiter
  })
  assert.equal(resumed, true, "background prefetch resumes once the user-opened chunk settles")
})

test("row 3094: background prefetch loads secondary chunks in waves of 8 on both phone (390 px) and wide (1440 px) while still yielding to foreground chunks between waves", async () => {
  for (const width of [390, 1440]) {
    let releaseForeground: ((value: { readonly ok: true }) => void) | null = null
    const fgChunk = deferredChunk(`row-3094-wave8-${width}`, () => new Promise<{ readonly ok: true }>(resolve => { releaseForeground = resolve }))
    const host = document.createElement("div")
    document.body.appendChild(host)
    const root = createRoot(host)
    let mountedFg = false
    function FgProbe() {
      const state = useDeferredChunk(fgChunk)
      return <span>{state === "loading" || state === "failed" ? state : "ready"}</span>
    }

    const asked: string[] = []
    let blockedWave2 = false
    const prevInnerWidth = (globalThis as { innerWidth?: number }).innerWidth
    const prevMatchMedia = (globalThis as { matchMedia?: unknown }).matchMedia
    Object.defineProperty(globalThis, "innerWidth", { value: width, configurable: true, writable: true })
    Object.defineProperty(globalThis, "matchMedia", { value: (q: string) => ({ matches: q.includes("700px") ? width <= 700 : q.includes("701px") ? width > 700 : false }), configurable: true, writable: true })
    try {
      const fresh = await import(`./lazy-surfaces.js?row3094-wave8-${width}-${Date.now()}`) as typeof import("./lazy-surfaces.js")
      let markWave1Started!: () => void
      const wave1Started = new Promise<void>(resolve => { markWave1Started = resolve })
      const hooks = registerHooks({
        resolve: (specifier, context, next) => {
          asked.push(specifier)
          if (specifier === "./interaction-cards.js" && !blockedWave2) {
            blockedWave2 = true
            // Synchronously start a foreground chunk during wave 1 so waitForForegroundChunks() pauses right before wave 2.
            flushSync(() => { root.render(<FgProbe />) })
            mountedFg = true
            markWave1Started()
          }
          return next(specifier, context)
        },
      })
      try {
        let loaded: Promise<unknown> | undefined
        fresh.prefetchLazySurfaces(run => { loaded = run() })
        await wave1Started
        await new Promise(resolve => setTimeout(resolve, 40))
        // Wave 1 (indices 0..7) MUST include index 6 (agent-trigger-menu) and index 7 (room-contents-flyout) in one batch of 8,
        // while wave 2 (index 8: model-chooser) waits for the foreground chunk to settle.
        assert.ok(asked.includes("./agent-trigger-menu.js"), `width=${width}: wave 1 of 8 must include index 6 (./agent-trigger-menu.js)`)
        assert.ok(asked.includes("./room-contents-flyout.js"), `width=${width}: wave 1 of 8 must include index 7 (./room-contents-flyout.js)`)
        assert.equal(asked.includes("./model-chooser.js"), false, `width=${width}: wave 2 (index 8 ./model-chooser.js) must wait while a foreground chunk is loading`)
        await act(async () => {
          releaseForeground?.({ ok: true })
          await loaded
        })
        assert.ok(asked.includes("./model-chooser.js"), `width=${width}: wave 2 resumes after foreground chunk settles`)
      } finally {
        hooks.deregister()
      }
    } finally {
      if (mountedFg) await act(async () => { root.unmount() })
      host.remove()
      Object.defineProperty(globalThis, "innerWidth", { value: prevInnerWidth, configurable: true, writable: true })
      Object.defineProperty(globalThis, "matchMedia", { value: prevMatchMedia, configurable: true, writable: true })
    }
  }
})

test("row 3094: first priority group starts immediately even when a foreground chunk never finishes, while later groups still wait", async () => {
  let releaseForeground: ((value: { readonly ok: true }) => void) | null = null
  const stuckChunk = deferredChunk(`row-3094-stuck-fg-${Date.now()}`, () => new Promise<{ readonly ok: true }>(resolve => { releaseForeground = resolve }))
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  function StuckProbe() {
    const state = useDeferredChunk(stuckChunk)
    return <span>{state === "loading" || state === "failed" ? state : "ready"}</span>
  }
  await act(async () => { root.render(<StuckProbe />) })

  const asked: string[] = []
  const prevInnerWidth = (globalThis as { innerWidth?: number }).innerWidth
  const prevMatchMedia = (globalThis as { matchMedia?: unknown }).matchMedia
  Object.defineProperty(globalThis, "innerWidth", { value: 390, configurable: true, writable: true })
  Object.defineProperty(globalThis, "matchMedia", { value: () => ({ matches: false }), configurable: true, writable: true })
  let loaded: Promise<unknown> | undefined
  const hooks = registerHooks({ resolve: (specifier, context, next) => { asked.push(specifier); return next(specifier, context) } })
  try {
    const fresh = await import(`./lazy-surfaces.js?row3094-first-group-${Date.now()}`) as typeof import("./lazy-surfaces.js")
    asked.length = 0
    fresh.prefetchLazySurfaces(run => { loaded = run() })
    await new Promise(resolve => setTimeout(resolve, 40))

    for (const code of [
      "./programs/phone/incoming-call-surface.js",
      "./lock-screen.js",
      "./prompt-voice-conversation.js",
      "./prompt-sound.js",
      "./device-talk-notice.js",
    ]) {
      assert.ok(asked.includes(code), `first priority group must start ${code} even while a foreground chunk hangs`)
    }
    assert.equal(asked.includes("./interaction-cards.js"), false, "secondary wave must still wait for the pending foreground chunk")
  } finally {
    hooks.deregister()
    await act(async () => {
      releaseForeground?.({ ok: true })
      await loaded
      root.unmount()
    })
    host.remove()
    Object.defineProperty(globalThis, "innerWidth", { value: prevInnerWidth, configurable: true, writable: true })
    Object.defineProperty(globalThis, "matchMedia", { value: prevMatchMedia, configurable: true, writable: true })
  }
})
