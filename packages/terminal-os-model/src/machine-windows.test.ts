// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import {
  activeDesk,
  addDesk,
  addWindowTab,
  arrangeWindowTabs,
  bindSettingsMachine,
  decodeShellState,
  desktopLayout,
  displayedTabArrangement,
  encodeShellState,
  floatWindow,
  focusWindow,
  frameMachineOwner,
  initialShellState,
  isFramePutAway,
  minimizeWindow,
  openWindow,
  resizeSplit,
  selectWindowTab,
  setFloatRect,
  switchDesk,
  switchShellMachine,
  tabsForFrame,
  toggleWindowMaximized,
  visibleDeskWindows,
  type ShellState,
} from "./index.js"

const featureTab = (id: string, kernel?: string) => ({
  id: "",
  title: id[0]!.toUpperCase() + id.slice(1),
  kind: "feature" as const,
  feature: { id },
  ...(kernel ? { kernel } : {}),
})
const roomTab = (kernel: string, roomId: string, title = "Room") => ({
  id: "",
  title,
  kind: "room" as const,
  kernel,
  roomId,
})

test("machine windows belong to their machine and shared windows stay on screen across switches", () => {
  let state = switchShellMachine(initialShellState(), "mac")
  state = openWindow(state, roomTab("mac", "r1", "Mac Room"))
  const roomId = activeDesk(state).windows[0]!.id
  state = openWindow(state, featureTab("files", "mac"))
  const filesId = activeDesk(state).windows[1]!.id
  // Focus larger tiles before splitting so all 7 windows open as distinct tiles (room, files, terminal, browser, vault, settings, notifications)
  state = focusWindow(state, roomId)
  state = openWindow(state, featureTab("terminal", "mac"))
  const termId = activeDesk(state).windows[2]!.id
  state = focusWindow(state, filesId)
  state = openWindow(state, featureTab("browser", "mac"))
  state = focusWindow(state, roomId)
  state = openWindow(state, featureTab("vault", "mac"))
  const vaultId = activeDesk(state).windows[4]!.id
  state = focusWindow(state, filesId)
  state = openWindow(state, featureTab("settings"))
  state = focusWindow(state, termId)
  state = openWindow(state, featureTab("notifications"))

  const beforeDesk = activeDesk(state)
  assert.equal(visibleDeskWindows(beforeDesk).length, 7)

  // Customize layout on Mac: resize root split, float Vault at exact coords, focus Terminal
  state = resizeSplit(state, "", 0.35)
  state = floatWindow(state, vaultId)
  state = setFloatRect(state, vaultId, { x: 0.22, y: 0.14, w: 0.44, h: 0.52 })
  state = focusWindow(state, termId)
  const macLayoutBefore = desktopLayout(activeDesk(state), { compact: false })
  const macTilingBefore = structuredClone(activeDesk(state).tiling)

  // Switch to Phone: Mac's Files/Terminal/Browser/Vault are put away (not closed); Room/Settings/Notifications stay
  state = switchShellMachine(state, "phone")
  const onPhone = activeDesk(state)
  assert.equal(onPhone.activeMachineId, "phone")
  assert.equal(onPhone.windows.length, 7, "put-away windows stay in desk.windows so they stay mounted and are never closed")
  const visibleOnPhone = visibleDeskWindows(onPhone)
  assert.deepEqual(
    visibleOnPhone.map(w => w.kind === "room" ? "room" : (w.feature as { id: string }).id).sort(),
    ["notifications", "room", "settings"],
  )
  for (const frame of onPhone.windows) {
    const owner = frameMachineOwner(frame)
    assert.equal(isFramePutAway(frame, "phone"), owner === "mac")
  }
  const phoneLayout = desktopLayout(onPhone, { compact: false })
  assert.equal(phoneLayout.floats.length, 0, "Mac's floating Vault is hidden while Phone is selected")
  assert.equal(phoneLayout.tiles.length, 3, "only shared windows tile on Phone")
  assert.ok(visibleOnPhone.some(w => w.id === onPhone.focusedWindowId), "focus lands on a remaining visible window")

  // Open Phone's own Terminal & Files (focus a roomy tile first so both open as separate tiles)
  const settingsId = visibleOnPhone.find(w => (w.feature as { id?: string } | undefined)?.id === "settings")!.id
  state = focusWindow(state, settingsId)
  state = openWindow(state, featureTab("terminal", "phone"))
  state = focusWindow(state, settingsId)
  state = openWindow(state, featureTab("files", "phone"))
  assert.equal(visibleDeskWindows(activeDesk(state)).length, 5)
  const phoneTermId = activeDesk(state).windows.find(w => (w.feature as { id?: string } | undefined)?.id === "terminal" && w.kernel === "phone")!.id
  state = focusWindow(state, phoneTermId)

  // Switch back to Mac: exact layout, float rect, tiling ratios, and focused window restored; Phone windows put away
  state = switchShellMachine(state, "mac")
  const backOnMac = activeDesk(state)
  assert.equal(backOnMac.activeMachineId, "mac")
  assert.equal(backOnMac.focusedWindowId, termId)
  assert.deepEqual(backOnMac.tiling, macTilingBefore)
  const macLayoutAfter = desktopLayout(backOnMac, { compact: false })
  assert.deepEqual(macLayoutAfter.tiles, macLayoutBefore.tiles)
  assert.deepEqual(macLayoutAfter.floats, macLayoutBefore.floats)
  assert.ok(backOnMac.windows.some(w => w.id === phoneTermId && isFramePutAway(w, "mac")))
  assert.equal(backOnMac.windows.some(w => w.id === roomId && !isFramePutAway(w, "mac")), true)
})

test("mixed-tab frame (Room + Mac Terminal) hides Mac tab on Phone and restores active Mac tab on return", () => {
  let state = switchShellMachine(initialShellState(), "mac")
  state = openWindow(state, roomTab("mac", "r1", "Room"))
  const frameId = activeDesk(state).windows[0]!.id
  state = addWindowTab(state, frameId, featureTab("terminal", "mac"))
  const macTermTabId = activeDesk(state).windows[0]!.activeTabId!
  const roomTabId = activeDesk(state).windows[0]!.tabs![0]!.id
  assert.notEqual(macTermTabId, roomTabId)

  state = switchShellMachine(state, "phone")
  assert.equal(visibleDeskWindows(activeDesk(state)).length, 1)
  assert.equal(activeDesk(state).windows[0]!.activeTabId, roomTabId, "active tab falls back to visible Room tab")

  state = switchShellMachine(state, "mac")
  assert.equal(activeDesk(state).windows[0]!.activeTabId, macTermTabId, "returning to Mac restores active Mac Terminal tab")
})

test("arranged Room + Mac Terminal stays arranged across chip switch even when an unarranged Phone tab precedes them", () => {
  let state = switchShellMachine(initialShellState(), "mac")
  state = openWindow(state, featureTab("vault", "phone"))
  const frameId = activeDesk(state).windows[0]!.id
  state = addWindowTab(state, frameId, roomTab("mac", "r1", "Room"))
  state = addWindowTab(state, frameId, featureTab("terminal", "mac"))
  const [, roomTabObj, macTermObj] = activeDesk(state).windows[0]!.tabs!
  state = arrangeWindowTabs(state, frameId, { preset: "columns", left: 1, right: 1, slots: [roomTabObj!.id, macTermObj!.id] })
  // Activate Mac Terminal inside the arrangement, then switch to Phone: activeTabId must move to Room (inside the arrangement), not Phone Vault.
  state = selectWindowTab(state, frameId, macTermObj!.id)
  state = switchShellMachine(state, "phone")
  const onPhone = activeDesk(state).windows[0]!
  assert.equal(onPhone.activeTabId, roomTabObj!.id)
  assert.ok(displayedTabArrangement(onPhone), "arrangement stays active on Phone so Mac Terminal stays mounted-hidden in its column")
  state = switchShellMachine(state, "mac")
  assert.equal(activeDesk(state).windows[0]!.activeTabId, macTermObj!.id)
})

test("multi-desk per-machine sets, minimized/maximized/activeTab, reload persistence, and rapid switching stay intact", () => {
  let state = switchShellMachine(initialShellState(), "mac")
  state = openWindow(state, featureTab("terminal", "mac"))
  const desk1MacTerm = activeDesk(state).windows[0]!.id
  state = addWindowTab(state, desk1MacTerm, featureTab("browser", "mac"))
  const macBrowserTabId = activeDesk(state).windows[0]!.activeTabId!
  state = openWindow(state, featureTab("files", "mac"))
  const desk1MacFiles = activeDesk(state).windows[1]!.id
  state = minimizeWindow(state, desk1MacFiles)
  state = toggleWindowMaximized(state, desk1MacTerm)

  // Desk 2: Room + Vault on Mac, then switch to Phone and open Files on Phone on Desk 2
  const desk1Id = state.activeDeskId
  state = addDesk(state)
  const desk2Id = state.activeDeskId
  state = openWindow(state, roomTab("mac", "r2", "Desk 2 Room"))
  state = openWindow(state, featureTab("vault", "mac"))

  // Rapid 5 switches: mac -> phone -> b3 -> mac -> phone -> mac
  state = switchShellMachine(state, "phone")
  state = openWindow(state, featureTab("files", "phone"))
  state = switchShellMachine(state, "b3")
  state = switchShellMachine(state, "mac")
  state = switchShellMachine(state, "phone")
  state = switchShellMachine(state, "mac")

  // Reload persistence (encode -> decode) preserves activeMachineId, put-away windows, and machineLayouts
  const restored = decodeShellState(encodeShellState(state, "user-1"), "user-1")
  assert.equal(restored.kind, "restored")
  let loaded = restored.state
  assert.equal(loaded.activeDeskId, desk2Id)
  assert.equal(visibleDeskWindows(activeDesk(loaded)).length, 2, "Desk 2 on Mac shows Room + Mac Vault (not Phone Files)")

  // Switch Desk 1 back and verify exact maximized/minimized/activeTab restore
  loaded = switchDesk(loaded, desk1Id)
  const d1Mac = activeDesk(loaded)
  assert.equal(d1Mac.focusedWindowId, desk1MacTerm)
  assert.equal(d1Mac.windows.find(w => w.id === desk1MacTerm)!.activeTabId, macBrowserTabId)
  assert.equal(d1Mac.windows.find(w => w.id === desk1MacTerm)!.maximized, true)
  assert.equal(d1Mac.windows.find(w => w.id === desk1MacFiles)!.minimized, true)

  // Switch to Phone after reload: Desk 2 restores Phone Files, Desk 1 has 0 visible windows
  loaded = switchShellMachine(loaded, "phone")
  assert.equal(visibleDeskWindows(activeDesk(loaded)).length, 0)
  loaded = switchDesk(loaded, desk2Id)
  assert.deepEqual(
    visibleDeskWindows(activeDesk(loaded)).map(w => w.kind === "room" ? "room" : `${(w.feature as { id: string }).id}:${w.kernel}`).sort(),
    ["files:phone", "room"],
  )
})

test("legacy unowned machine tabs are adopted onto the active machine on first switch", () => {
  let state = openWindow(initialShellState(), featureTab("terminal"))
  state = switchShellMachine(state, "mac")
  assert.equal(activeDesk(state).windows[0]!.kernel, "mac")
  state = switchShellMachine(state, "phone")
  assert.equal(visibleDeskWindows(activeDesk(state)).length, 0)
  state = switchShellMachine(state, "mac")
  assert.equal(visibleDeskWindows(activeDesk(state)).length, 1)
})

test("1394 Wave 125: switchShellMachine preserves structural sharing (0 structuredClone) without mutating previous state", () => {
  let state = switchShellMachine(initialShellState(), "phone")
  state = openWindow(state, featureTab("settings"))
  state = openWindow(state, featureTab("files", "phone"))
  state = openWindow(state, featureTab("terminal", "mac"))
  const before = state
  const settingsFrameBefore = activeDesk(before).windows[0]!
  const filesFrameBefore = activeDesk(before).windows[1]!
  const terminalFrameBefore = activeDesk(before).windows[2]!

  const realClone = globalThis.structuredClone
  let clones = 0
  globalThis.structuredClone = ((value: unknown, options?: Parameters<typeof structuredClone>[1]) => {
    clones += 1
    return realClone(value, options)
  }) as typeof structuredClone
  try {
    const onMac = switchShellMachine(before, "mac")
    assert.equal(clones, 0, `expected 0 structuredClone calls in switchShellMachine, got ${clones}`)
    assert.equal(activeDesk(before).activeMachineId, "phone", "input state must not be mutated")
    assert.equal(activeDesk(onMac).activeMachineId, "mac")
    assert.equal(activeDesk(onMac).windows[0], settingsFrameBefore, "shared settings frame keeps identity")
    assert.equal(activeDesk(onMac).windows[1], filesFrameBefore, "put-away phone files frame keeps identity")
    assert.equal(activeDesk(onMac).windows[2], terminalFrameBefore, "mac terminal frame keeps identity")
    assert.deepEqual(visibleDeskWindows(activeDesk(onMac)).map(f => f.id), [settingsFrameBefore.id, terminalFrameBefore.id])

    const backOnPhone = switchShellMachine(onMac, "phone")
    assert.equal(clones, 0, `expected 0 structuredClone calls returning to phone, got ${clones}`)
    assert.equal(activeDesk(backOnPhone).windows[0], settingsFrameBefore)
    assert.equal(activeDesk(backOnPhone).windows[1], filesFrameBefore)
    assert.deepEqual(visibleDeskWindows(activeDesk(backOnPhone)).map(f => f.id), [settingsFrameBefore.id, filesFrameBefore.id])
  } finally {
    globalThis.structuredClone = realClone
  }
})

test("3107: Settings opened before a machine is known takes the first one and keeps it over a switch", () => {
  const settings = (state: ShellState) => state.desks.flatMap(desk => desk.windows).flatMap(tabsForFrame).find(tab => (tab.feature as { id?: string } | undefined)?.id === "settings")
  const opened = openWindow(initialShellState(), { id: "settings-1", kind: "feature", title: "Settings", feature: { id: "settings" }, kernel: null })
  const settled = bindSettingsMachine(opened, "box-a")
  assert.equal(settings(settled)?.kernel, "box-a")
  assert.equal(settings(bindSettingsMachine(switchShellMachine(settled, "box-b"), "box-b"))?.kernel, "box-a")
  assert.equal(bindSettingsMachine(settled, "box-b"), settled, "nothing left to write")
})
