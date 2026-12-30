// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import { registerHooks } from "node:module"
import test from "node:test"
import { prefetchLazySurfaces } from "./lazy-surfaces.js"

test("the code of a Room and of its text is loaded while the page is idle, before the first tap on a Room", async t => {
  const asked: string[] = []
  const hooks = registerHooks({ resolve: (specifier, context, next) => { asked.push(specifier); return next(specifier, context) } })
  t.after(() => hooks.deregister())
  let loaded: Promise<unknown> | undefined
  prefetchLazySurfaces(run => { loaded = run() })
  await loaded
  for (const code of ["./room-window.js", "../markdown/markdown-library.js"]) assert.ok(asked.includes(code), code)
})

test("shell overlays load in wave 1, call/lock/voice chunks load in wave 2, and both precede secondary surfaces", async t => {
  const asked: string[] = []
  const hooks = registerHooks({ resolve: (specifier, context, next) => { asked.push(specifier); return next(specifier, context) } })
  t.after(() => hooks.deregister())
  const fresh = await import(new URL("./lazy-surfaces.js?priority-wave", import.meta.url).href) as typeof import("./lazy-surfaces.js")
  let loaded: Promise<unknown> | undefined
  fresh.prefetchLazySurfaces(run => { loaded = run() })
  await loaded
  const shellOverlays = [
    "./desk-overview.js",
    "./room-windows.js",
    "./apps-launcher.js",
    "./new-room-dialog.js",
  ]
  const priority = [
    "./programs/phone/incoming-call-surface.js",
    "./lock-screen.js",
    "./prompt-voice-conversation.js",
    "./prompt-sound.js",
    "./device-talk-notice.js",
  ]
  const firstSecondary = asked.indexOf("./kernel-choices.js")
  assert.ok(firstSecondary > 0, "secondary lazy surface was prefetched")
  let firstPriority = Infinity
  for (const code of priority) {
    const idx = asked.indexOf(code)
    assert.ok(idx >= 0, `${code} must be prefetched`)
    assert.ok(idx < firstSecondary, `${code} (index ${idx}) must load before secondary surface ./kernel-choices.js (index ${firstSecondary})`)
    if (idx < firstPriority) firstPriority = idx
  }
  for (const code of shellOverlays) {
    const idx = asked.indexOf(code)
    assert.ok(idx >= 0, `${code} must be prefetched`)
    assert.ok(idx < firstPriority, `${code} (index ${idx}) must load in wave 1 before urgent wave (index ${firstPriority})`)
  }
})
