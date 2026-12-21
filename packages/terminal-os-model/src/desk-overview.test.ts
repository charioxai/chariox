// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"
import type { WindowFrame } from "./window-tabs.js"
import { closeDeskWindow, deleteDesk, deskLabel, normalizedFrameRect } from "./desk-overview.js"

test("closing a window returns focus to the previously selected visible window", () => {
  const windows = [
    { id: "first", z: 40 },
    { id: "second", z: 41 },
    { id: "older", z: 30 },
    { id: "last-opened", z: 39, minimized: true },
  ]
  const result = closeDeskWindow(windows, "second", "second")
  assert.deepEqual(result.windows.map((window: WindowFrame) => window.id), ["first", "older", "last-opened"])
  assert.equal(result.focusedWindowId, "first")
})

test("closing another window keeps the current selection", () => {
  const windows = [{ id: "first", z: 40 }, { id: "second", z: 41 }, { id: "last-opened", z: 39 }]
  assert.equal(closeDeskWindow(windows, "second", "first").focusedWindowId, "second")
})

test("closing a window does not focus a popped-out or minimized window", () => {
  const windows = [
    { id: "visible", z: 1 },
    { id: "popped-out", z: 3 },
    { id: "minimized", z: 4, minimized: true },
    { id: "closing", z: 5 },
  ]
  const isVisible = (window: WindowFrame) => window.id !== "popped-out"
  assert.equal(closeDeskWindow(windows, "closing", "closing", isVisible).focusedWindowId, "visible")
})

test("desk labels always follow their current position", () => {
  const desks = [{ id: "a" }, { id: "b" }, { id: "c" }]
  assert.equal(deskLabel(desks, "a"), "Desk 1")
  assert.equal(deskLabel(desks, "c"), "Desk 3")
  const result = deleteDesk(desks, "a", "b")
  assert.equal(deskLabel(result.desks, "b"), "Desk 1")
})

test("deleting the active desk focuses the desk that shifts into its position", () => {
  const desks = [{ id: "a" }, { id: "b" }, { id: "c" }]
  assert.equal(deleteDesk(desks, "b", "b").activeDeskId, "c")
  assert.equal(deleteDesk(desks, "c", "c").activeDeskId, "b")
})

test("the final desk cannot be deleted", () => {
  const desks = [{ id: "a" }]
  const result = deleteDesk(desks, "a", "a")
  assert.equal(result.deleted, null)
  assert.equal(result.desks, desks)
})

test("miniature frames use the same proportions as the full desk", () => {
  assert.deepEqual(
    normalizedFrameRect({ id: "a", x: 100, y: 50, w: 600, h: 300 }, { width: 1000, height: 500 }),
    { left: 10, top: 10, width: 60, height: 60 },
  )
  assert.deepEqual(normalizedFrameRect({ id: "a", maximized: true }, { width: 1000, height: 500 }), {
    left: 0, top: 0, width: 100, height: 100,
  })
})
