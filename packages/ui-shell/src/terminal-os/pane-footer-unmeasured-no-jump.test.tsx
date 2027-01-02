// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { stripGeometry, type StripLayout } from "@chariox/terminal-os-model/dist/pane-strip.js"
import { PaneMinimap } from "./pane-footer.js"
import type { RoomStrip } from "./use-room-strip.js"

function makeStrip(width: number): RoomStrip {
  const layout: StripLayout = {
    columns: [
      { panes: ["a1"], weight: 1, full: false, heights: [1] },
      { panes: ["a2"], weight: 1, full: false, heights: [1] },
      { panes: ["a3"], weight: 1, full: false, heights: [1] },
    ],
    first: 0,
    fullScreen: false,
    visible: null,
  }
  const size = { width, height: width > 0 ? 700 : 0 }
  return {
    view: { current: null },
    layout,
    size,
    geometry: stripGeometry(layout, size, "view"),
    overview: false,
    settled: true,
    selected: "a1",
    paneKey: id => id,
    update: () => {},
    hold: () => {},
    scroll: () => {},
    focusPane: () => {},
    focusBeside: () => {},
    focusInStack: () => {},
    cycleWidth: () => {},
    moveColumn: () => {},
    stack: () => {},
    toggleFullScreen: () => {},
    toggleOverview: () => {},
    leaveOverview: () => {},
    reorder: () => {},
    viewFrom: () => {},
    resizeView: () => {},
  }
}

test("Place 1 PaneMinimap omits mm-view until strip width is measured so it does not jump on first open", async t => {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  await act(async () => { root.render(<PaneMinimap strip={makeStrip(0)} platform="linux" />) })
  assert.equal(host.querySelector(".mm-view"), null, "mm-view must not render at unmeasured width=0 before ResizeObserver measures the Room strip")

  await act(async () => { root.render(<PaneMinimap strip={makeStrip(1200)} platform="linux" />) })
  const view = host.querySelector<HTMLElement>(".mm-view")
  assert.ok(view, "mm-view renders once strip width is measured")
  assert.ok(host.querySelector(".mm-edge.left"), "left drag edge renders with mm-view")
})
