// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { activeDesk, initialShellState, isFramePutAway, isTabPutAway, loadShellState, saveShellState, switchShellMachine } from "@chariox/terminal-os-model"
import type { ClientStorage, KernelId } from "@chariox/terminal-domain"

import { appNavigationOf, openAppViewWindow } from "./app-view-window-state.js"
import { calendarDateNavigation } from "./calendar-clock.js"

test("Row 1463: opening an App installed on another machine switches activeMachineId so the window is visible on desktop and active on phone", () => {
  const apps1 = "apps1" as KernelId
  const apps2 = "apps2" as KernelId
  const initial = switchShellMachine(initialShellState(), apps1)
  assert.equal(activeDesk(initial).activeMachineId, apps1)

  const opened = openAppViewWindow(initial, apps2, "inst-excalidraw", "Excalidraw")
  const desk = activeDesk(opened)
  assert.equal(desk.activeMachineId, apps2, "activeMachineId switches to the opened App's machine")
  const frame = desk.windows.find(w => w.kind === "app-view" && w.kernel === apps2 && w.installationId === "inst-excalidraw")
  assert.ok(frame, "app-view window is created for apps2")
  assert.equal(isFramePutAway(frame, desk.activeMachineId), false, "newly opened app-view window is visible on desktop (not put away)")
  assert.equal(isTabPutAway(frame, desk.activeMachineId), false, "newly opened app-view tab is active on phone (not blank title-only)")
  assert.equal(desk.focusedWindowId, frame.id, "newly opened app-view window is focused")

  // Re-opening the same App after switching back to apps1 brings it forward AND switches back to apps2.
  const backOnApps1 = switchShellMachine(opened, apps1)
  assert.equal(activeDesk(backOnApps1).activeMachineId, apps1)
  const reopened = openAppViewWindow(backOnApps1, apps2, "inst-excalidraw", "Excalidraw")
  const desk2 = activeDesk(reopened)
  assert.equal(desk2.activeMachineId, apps2, "re-opening an existing App on another machine switches activeMachineId back to it")
  const frame2 = desk2.windows.find(w => w.id === frame.id)!
  assert.equal(isFramePutAway(frame2, desk2.activeMachineId), false)
  assert.equal(desk2.focusedWindowId, frame2.id)
})

test("row 1447: New entry navigation stays one-time across save, reload, second page, and repeated clicks for the same day", () => {
  const kernel = "studio" as KernelId
  const day = new Date(2026, 11, 15)
  const values = new Map<string, string>()
  const storage: ClientStorage = {
    read: key => { const v = values.get(key.name); return v === undefined ? undefined : key.parse(v) },
    write: (key, value) => { values.set(key.name, key.serialize(value)); return { saved: true } },
  }

  // First click on New entry sets a one-time navigation in memory with /calendar/day as its persisted fallback.
  const nav1 = calendarDateNavigation(day, { create: true })
  const opened = openAppViewWindow(initialShellState(), kernel, "inst-cal", "Calendar", "single", nav1)
  const liveTab = activeDesk(opened).windows[0]!
  assert.equal(appNavigationOf(liveTab)?.route, "/calendar/new")
  assert.equal(appNavigationOf(liveTab)?.oneTime, true)

  // Persisting and reloading (or opening a second page) remembers Calendar + day, never /calendar/new.
  saveShellState(storage, "owner-1", opened)
  const reloaded = loadShellState(storage, "owner-1")
  assert.equal(reloaded.kind, "restored")
  const restoredTab = activeDesk(reloaded.state).windows[0]!
  assert.deepEqual(appNavigationOf(restoredTab), {
    route: "/calendar/day",
    params: { startMs: "2026-12-15T00:00:00" },
    nonce: nav1.nonce,
  })

  // Pressing New entry again for the exact same day produces a distinct nonce and opens creation again.
  const nav2 = calendarDateNavigation(day, { create: true })
  assert.notEqual(nav2.nonce, nav1.nonce)
  const reopened = openAppViewWindow(reloaded.state, kernel, "inst-cal", "Calendar", "single", nav2)
  const reopenedTab = activeDesk(reopened).windows[0]!
  assert.equal(appNavigationOf(reopenedTab)?.route, "/calendar/new")
  assert.equal(appNavigationOf(reopenedTab)?.nonce, nav2.nonce)
  assert.equal(appNavigationOf(reopenedTab)?.oneTime, true)

  // Navigating to a plain day view clears the one-time fields from the existing tab.
  const dayOnly = openAppViewWindow(reopened, kernel, "inst-cal", "Calendar", "single", calendarDateNavigation(day))
  const dayTab = activeDesk(dayOnly).windows[0]!
  assert.equal(appNavigationOf(dayTab)?.route, "/calendar/day")
  assert.equal(appNavigationOf(dayTab)?.oneTime, undefined)
  assert.equal(dayTab.appNavOneTime, undefined)
  assert.equal(dayTab.appPersistRoute, undefined)
})
