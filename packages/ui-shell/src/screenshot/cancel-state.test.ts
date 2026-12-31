// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../terminal-os/test-dom.js"
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"
import { cancelScreenshotCapture, registerScreenshotCancel, screenshotCancelGeneration } from "./cancel-state.js"
import { loadScreenshotCapture, promptCaptureHost } from "../platform/prompt-capture.js"

const stubDeps = {
  client: () => null,
  attachmentId: () => null,
  binding: () => "test",
  attach: async () => true,
  report: () => {},
}

function installDomGlobals(t: test.TestContext): void {
  const names = ["MutationObserver", "HTMLElement", "Element", "Node", "Event", "KeyboardEvent", "MouseEvent", "CSSStyleSheet"] as const
  const saved: Array<[string, boolean, unknown]> = []
  const g = globalThis as Record<string, unknown>
  const w = window as unknown as Record<string, unknown>
  for (const name of names) {
    if (g[name] === undefined && w[name] !== undefined) {
      saved.push([name, Object.prototype.hasOwnProperty.call(g, name), g[name]])
      g[name] = w[name]
    }
  }
  t.after(() => {
    for (const [name, hadOwn, prev] of saved) {
      if (hadOwn) g[name] = prev
      else delete g[name]
    }
  })
}

test("index.tsx cancels screenshot capture through cancel-state without statically importing screenshot/overlay", () => {
  const indexSource = readFileSync(new URL("../../src/terminal-os/index.tsx", import.meta.url), "utf8")
  assert.doesNotMatch(indexSource, /from\s+["']\.\.\/screenshot\/overlay\.js["']/, "initial shell chunk must not pull screenshot/overlay eagerly")
  assert.match(indexSource, /import\s*\{\s*cancelScreenshotCapture\s*\}\s*from\s*["']\.\.\/screenshot\/cancel-state\.js["']/)
})

test("cancelScreenshotCapture invokes a mounted overlay handler and bumps generation", () => {
  let cancelled = 0
  const before = screenshotCancelGeneration()
  registerScreenshotCancel(() => { cancelled += 1 })
  try {
    cancelScreenshotCapture()
    assert.equal(cancelled, 1)
    assert.equal(screenshotCancelGeneration(), before + 1)
  } finally {
    registerScreenshotCancel(null)
  }
})

test("cancelScreenshotCapture cancels a pending capture started while screenshot/overlay is still loading", async t => {
  installDomGlobals(t)
  const unmount = promptCaptureHost.mount(stubDeps)
  try {
    // Queue a start before the lazy overlay chunk has resolved, then immediately lock/cancel.
    const started = promptCaptureHost.start({ isTrusted: true } as Event)
    assert.equal(started, true)
    cancelScreenshotCapture()

    // Wait for both the overlay chunk and any deferred region-overlay promise to settle.
    await loadScreenshotCapture()
    await new Promise(resolve => setTimeout(resolve, 30))

    assert.equal(
      document.querySelector(".screenshot-capture-overlay"),
      null,
      "capture cancelled while screenshot/overlay was loading must never open an overlay",
    )
  } finally {
    unmount?.()
  }
})

test("cancelScreenshotCapture cancels a capture while region-overlay is loading and dismisses an open overlay", async t => {
  installDomGlobals(t)
  const overlay = await loadScreenshotCapture()
  const unmount = overlay.mountScreenshotCapture(stubDeps)
  try {
    // Arming triggers async load of region-overlay.js; cancelling before it settles prevents opening.
    assert.equal(overlay.startScreenshotCapture({ isTrusted: true } as Event), true)
    cancelScreenshotCapture()
    await new Promise(resolve => setTimeout(resolve, 30))
    assert.equal(document.querySelector(".screenshot-capture-overlay"), null, "cancel while arming prevents overlay from opening")

    // Positive control: starting without cancel opens the real overlay, and cancelScreenshotCapture dismisses it.
    assert.equal(overlay.startScreenshotCapture({ isTrusted: true } as Event), true)
    await new Promise(resolve => setTimeout(resolve, 30))
    assert.ok(document.querySelector(".screenshot-capture-overlay"), "uncancelled capture opens the overlay")
    cancelScreenshotCapture()
    assert.equal(document.querySelector(".screenshot-capture-overlay"), null, "cancelScreenshotCapture dismisses an open overlay")
  } finally {
    unmount?.()
  }
})
