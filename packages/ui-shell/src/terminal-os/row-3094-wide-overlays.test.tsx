// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import { registerHooks } from "node:module"
import test from "node:test"
import { act } from "react"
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
    Object.defineProperty(globalThis, "matchMedia", { value: (q: string) => ({ matches: q.includes("701px") ? width > 700 : false }), configurable: true, writable: true })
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
