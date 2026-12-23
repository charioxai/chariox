// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { ClientStorage, ClientStorageKey } from "@chariox/terminal-domain"

import { deskShortcutActions, runDeskShortcut, shellShortcutActions } from "./desk-shortcuts.js"
import { activeDesk, initialShellState, openWindow, type ShellState } from "./shell-state.js"
import { loadShortcutBindings, saveShortcutBindings } from "./shortcut-storage.js"
import { actionForKey, defaultShortcutBindings, type ShortcutAction, rebindShortcut, restoredShortcutBindings, shortcutFromKey, shortcutLabels } from "./shortcuts.js"

const state = (count: number): ShellState => Array.from({ length: count }).reduce<ShellState>((current, _, index) => openWindow(current, { id: "", title: `w${index + 1}` }), initialShellState())

test("every shortcut has a label and no two defaults share keys", () => {
  assert.deepEqual(Object.keys(shortcutLabels).sort(), Object.keys(defaultShortcutBindings("mac")).sort())
  const keys = Object.values(defaultShortcutBindings("mac"))
  assert.equal(new Set(keys).size, keys.length)
})

test("every shortcut is run by the shell or by the Desk, so the list shows no key that does nothing", () => {
  const run = [...shellShortcutActions, ...deskShortcutActions]
  assert.equal(new Set(run).size, run.length, "no action is run twice")
  assert.deepEqual([...run].sort(), Object.keys(defaultShortcutBindings("mac")).sort())
})

test("a key press matches its binding, with Option on a Mac still meaning the physical letter", () => {
  const bindings = restoredShortcutBindings("mac")
  assert.equal(actionForKey({ key: "ArrowDown", metaKey: true }, bindings), "nextDeskWindow")
  assert.equal(actionForKey({ key: "ArrowDown", metaKey: true, shiftKey: true }, bindings), "nextWindowTab")
  assert.equal(actionForKey({ key: "]", code: "BracketRight", metaKey: true, ctrlKey: true }, bindings), "moveWindowLater")
  assert.equal(actionForKey({ key: "g", code: "KeyG", metaKey: true, ctrlKey: true }, bindings), "deskOverview")
  assert.equal(actionForKey({ key: "∂", code: "KeyD", metaKey: true, shiftKey: true, altKey: true }, bindings), "detachWindowTab")
  assert.equal(actionForKey({ key: "ArrowDown" }, bindings), null, "an unmodified key is never a shortcut")
  assert.equal(shortcutFromKey({ key: "Meta", metaKey: true }), null)
})

test("rebinding needs a modifier and refuses keys another action holds", () => {
  const bindings = restoredShortcutBindings("mac")
  assert.equal(rebindShortcut(bindings, "addDesk", "N").kind, "refused")
  assert.equal(rebindShortcut(bindings, "addDesk", "Shift+N").kind, "refused")
  assert.equal(rebindShortcut(bindings, "addDesk", "Meta").kind, "refused")
  const taken = rebindShortcut(bindings, "addDesk", defaultShortcutBindings("mac").deskOverview)
  assert.equal(taken.kind, "refused")
  assert.match(taken.kind === "refused" ? taken.reason : "", /"Desks"/)
  const ok = rebindShortcut(bindings, "addDesk", "Alt+Meta+D")
  assert.equal(ok.kind === "rebound" && ok.bindings.addDesk, "Alt+Meta+D")
  assert.equal(rebindShortcut(bindings, "addDesk", defaultShortcutBindings("mac").addDesk).kind, "rebound", "keeping its own keys is fine")
})

function memory(): ClientStorage & { values: Record<string, string> } {
  const values: Record<string, string> = {}
  return {
    values,
    read: <T>(key: ClientStorageKey<T>) => (key.name in values ? key.parse(values[key.name]!) : undefined),
    write: (key, value) => { values[key.name] = key.serialize(value); return { saved: true } },
  }
}

test("each person keeps their own bindings; damage and unknown actions fall back to the defaults", () => {
  const storage = memory()
  const custom = restoredShortcutBindings("mac", { addDesk: "Alt+Meta+D" })
  saveShortcutBindings(storage, "person-1", custom, "mac")
  assert.equal(loadShortcutBindings(storage, "person-1", "mac").addDesk, "Alt+Meta+D")
  assert.equal(loadShortcutBindings(storage, "person-2", "mac").addDesk, defaultShortcutBindings("mac").addDesk)
  storage.values["chariox.os.v1.shortcuts:person-3"] = "{not json"
  assert.deepEqual(loadShortcutBindings(storage, "person-3", "mac"), restoredShortcutBindings("mac"))
  storage.values["chariox.os.v1.shortcuts:person-4"] = JSON.stringify({ version: 3, bindings: { addDesk: 5, nonsense: "Meta+Q", nextDesk: "Alt+Meta+J" } })
  const loaded = loadShortcutBindings(storage, "person-4", "mac")
  assert.equal(loaded.addDesk, defaultShortcutBindings("mac").addDesk)
  assert.equal(loaded.nextDesk, "Alt+Meta+J")
  assert.equal("nonsense" in loaded, false)
})

test("Desk shortcuts change the Desks and windows; overlays are the shell's", () => {
  let current = state(3)
  current = runDeskShortcut(current, "previousDeskWindow")!
  assert.equal(activeDesk(current).focusedWindowId !== "window-3", true)
  assert.ok(runDeskShortcut(current, "addDesk")!.desks.length === 2)
  const second = runDeskShortcut(current, "addDesk")!
  assert.equal(runDeskShortcut(second, "previousDesk")!.activeDeskId, second.desks[0].id)
  assert.equal(runDeskShortcut(second, "nextDesk"), second, "no Desk after the last")
  for (const overlay of shellShortcutActions) assert.equal(runDeskShortcut(current, overlay), null)
})

test("float and close shortcuts act on the focused window, and nothing happens on an empty Desk", () => {
  let current = state(2)
  current = runDeskShortcut(current, "toggleFloatWindow")!
  const focused = activeDesk(current).windows.find(frame => frame.id === activeDesk(current).focusedWindowId)!
  assert.ok(focused.float)
  const before = focused.float!.x
  current = runDeskShortcut(current, "floatRight")!
  assert.ok(activeDesk(current).windows.find(frame => frame.id === focused.id)!.float!.x > before)
  current = runDeskShortcut(current, "minimizeWindow")!
  assert.equal(activeDesk(current).windows.find(frame => frame.id === focused.id)!.minimized, true)
  current = runDeskShortcut(current, "closeWindow")!
  assert.equal(activeDesk(current).windows.length, 1)
  const empty = initialShellState()
  for (const action of ["closeWindow", "minimizeWindow", "toggleFloatWindow", "floatLeft", "detachWindowTab", "closeWindowTab"] as const) assert.equal(runDeskShortcut(empty, action), empty)
})

test("the listed Desk actions are exactly the ones the model runs; the shell's own actions it leaves alone", () => {
  const withWindows = state(2)
  for (const action of deskShortcutActions) assert.notEqual(runDeskShortcut(withWindows, action), null, action)
  for (const action of shellShortcutActions) assert.equal(runDeskShortcut(withWindows, action), null, action)
  const handled = new Set<string>([...deskShortcutActions, ...shellShortcutActions])
  for (const action of Object.keys(defaultShortcutBindings("mac"))) {
    if (!handled.has(action)) assert.equal(runDeskShortcut(withWindows, action as ShortcutAction), null, `${action} belongs to a later phase`)
  }
})

test("only the bindings a person changed are saved, so an OS's defaults reach everyone else", () => {
  const storage = memory()
  const rebound = restoredShortcutBindings("mac", { floatLeft: "Alt+Meta+Y" })
  saveShortcutBindings(storage, "person-5", rebound, "mac")
  assert.deepEqual(JSON.parse(storage.values["chariox.os.v1.shortcuts:person-5"]!), { version: 3, bindings: { floatLeft: "Alt+Meta+Y" } })
  assert.equal(loadShortcutBindings(storage, "person-5", "windows").floatLeft, "Alt+Meta+Y")
  assert.equal(loadShortcutBindings(storage, "person-5", "windows").carryAgent, defaultShortcutBindings("windows").carryAgent)
  storage.values["chariox.os.v1.shortcuts:person-6"] = JSON.stringify({ previousDeskWindow: "Control+Meta+ArrowLeft" })
  assert.equal(loadShortcutBindings(storage, "person-6", "mac").previousDeskWindow, "Meta+ArrowUp", "an older build's saved bindings are dropped")
})
