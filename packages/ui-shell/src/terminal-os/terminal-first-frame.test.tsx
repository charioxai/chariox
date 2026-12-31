// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import type { Navigator, OutlineKernel } from "@chariox/terminal-domain"
import { roomViewStyles } from "./room-view-styles.js"
import { RememberedTerminalShell } from "./programs/terminal-window.js"

test("shared Cause #2: Terminal paints its final opaque surface and header from frame 0 (cold and warm)", async t => {
  // 1. .room-terminal-screens must declare the final opaque terminal surface colour so neither cold nor warm opens flash see-through glass.
  const screensRule = roomViewStyles.match(/\.terminal-os \.room-terminal-screens\s*\{([^}]+)\}/)?.[1] ?? ""
  assert.match(
    screensRule,
    /background:\s*var\(--pane-terminal-surface\)/,
    ".room-terminal-screens paints var(--pane-terminal-surface) from frame 0",
  )

  // 2. RememberedTerminalShell on cold open (no remembered terminals yet) keeps the .workspace-terminal header + .room-terminal-screens frame.
  const dom = new JSDOM('<!doctype html><main class="terminal-os"><div id="app"></div></main>')
  Object.assign(globalThis, { window: dom.window, document: dom.window.document, IS_REACT_ACT_ENVIRONMENT: true })
  Object.assign(dom.window, { innerWidth: 1440, matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }) })
  const root = createRoot(dom.window.document.getElementById("app")!)
  t.after(async () => { await act(async () => root.unmount()); dom.window.close() })

  const navigator = { data: { subscribe: () => () => {}, view: () => ({ state: "idle" }) } } as unknown as Navigator
  const kernel = { id: "k1", name: "box" } as unknown as OutlineKernel
  await act(async () => { root.render(<RememberedTerminalShell navigator={navigator} kernel={kernel} />) })

  const doc = dom.window.document
  assert.ok(doc.querySelector(".workspace-terminal"), "cold RememberedTerminalShell renders .workspace-terminal frame")
  assert.ok(doc.querySelector(".workspace-terminal > .room-view-header"), "cold RememberedTerminalShell reserves .room-view-header height")
  assert.ok(doc.querySelector(".workspace-terminal > .room-terminal-screens"), "cold RememberedTerminalShell paints .room-terminal-screens surface")
  assert.ok(doc.querySelector(".room-terminal-screens [data-loading-mark]"), "deferred LoadingMark sits inside .room-terminal-screens")
})
