// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { ClientStorage, ClientStorageKey } from "@chariox/terminal-domain"

import { tileLeaves } from "./desktop-tiling.js"
import { makeArrangementDraft, selectArrangement } from "./desk-arrangement.js"
import { arrangeWindowTabs } from "./tab-arrangement.js"
import { floatWindow } from "./window-arrangement.js"
import { activeDesk, addDesk, addWindowTab, applyLocalUiDesks, initialShellState, openWindow, switchDesk, type ShellState } from "./shell-state.js"
import { decodeShellState, encodeShellState, loadShellState, saveShellState, shellStateStorageName, shellStateStorageKey } from "./shell-state-storage.js"

function memoryStorage(initial: Record<string, string> = {}): ClientStorage & { values: Record<string, string> } {
  const values = { ...initial }
  return {
    values,
    read: <T>(key: ClientStorageKey<T>) => (key.name in values ? key.parse(values[key.name]!) : undefined),
    write: (key, value) => {
      values[key.name] = key.serialize(value)
      return { saved: true }
    },
  }
}

function arrangedState(): ShellState {
  let state = initialShellState()
  for (const title of ["a", "b", "c"]) state = openWindow(state, { id: "", title })
  state = addWindowTab(state, activeDesk(state).windows[0]!.id, { id: "", title: "second tab", kernelId: "kernel-b" })
  state = addDesk(state)
  return openWindow(state, { id: "", title: "d" })
}

test("two Desks with windows, tabs and a tiling split round-trip through client storage", () => {
  const storage = memoryStorage()
  const state = arrangedState()
  assert.deepEqual(saveShellState(storage, "person-1", state), { saved: true })
  const restored = loadShellState(storage, "person-1")
  assert.equal(restored.kind, "restored")
  assert.deepEqual(restored.state, state)
  assert.equal(tileLeaves(restored.state.desks[0]!.tiling).length, 3)
})

test("nothing saved opens an empty Desk", () => {
  const restored = loadShellState(memoryStorage(), "person-1")
  assert.equal(restored.kind, "empty")
  assert.deepEqual(restored.state, initialShellState())
})

test("two people on one browser each keep their own Desks", () => {
  const storage = memoryStorage()
  const first = arrangedState()
  let second = initialShellState()
  second = openWindow(second, { id: "", title: "only mine" })
  saveShellState(storage, "person-1", first)
  const before = storage.values[shellStateStorageName + ":person-1"]
  assert.equal(loadShellState(storage, "person-2").kind, "empty", "the second person starts with an empty Desk")
  assert.deepEqual(saveShellState(storage, "person-2", second), { saved: true })
  assert.equal(storage.values[shellStateStorageName + ":person-1"], before, "the second person's change leaves the first person's Desks untouched")
  assert.deepEqual(loadShellState(storage, "person-1").state, first)
  assert.deepEqual(loadShellState(storage, "person-2").state, second)
})

test("a principal that is not plain text still gets its own storage entry", () => {
  assert.notEqual(shellStateStorageKey("a/b").name, shellStateStorageKey("a:b").name)
  assert.notEqual(shellStateStorageKey("a/b").name, shellStateStorageKey("a/b ").name)
})

test("a state whose principal does not match its key is never restored and stays in storage", () => {
  const storage = memoryStorage()
  saveShellState(storage, "person-1", arrangedState())
  storage.values[shellStateStorageKey("person-2").name] = storage.values[shellStateStorageKey("person-1").name]!
  const before = storage.values[shellStateStorageKey("person-2").name]
  const restored = loadShellState(storage, "person-2")
  assert.equal(restored.kind, "foreign")
  assert.deepEqual(restored.state, initialShellState())
  assert.equal(storage.values[shellStateStorageKey("person-2").name], before, "loading never rewrites a state")
})

test("damaged storage opens an empty Desk and says why", () => {
  const corrupt = [
    "{not json",
    "[]",
    JSON.stringify({ version: 2, principal: "p", state: {} }),
    JSON.stringify({ version: 1, state: {} }),
    JSON.stringify({ version: 1, principal: "p", state: { version: 1, desks: [] } }),
    JSON.stringify({ version: 1, principal: "p", state: { version: 1, desks: [{ id: "desk-1", windows: "no" }] } }),
    JSON.stringify({ version: 1, principal: "p", state: { version: 1, desks: [{ id: "desk-1", windows: [{ title: "no id" }] }] } }),
    JSON.stringify({ version: 1, principal: "p", state: { version: 1, desks: [{ id: "desk-1", windows: [], tiling: { axis: "z" } }] } }),
    JSON.stringify({ version: 1, principal: "p", state: { version: 1, desks: [{ id: "desk-1", windows: [] }, { id: "desk-1", windows: [] }] } }),
  ]
  for (const stored of corrupt) {
    const restored = decodeShellState(stored, "p")
    assert.equal(restored.kind, "unreadable", stored)
    assert.ok(restored.kind === "unreadable" && restored.reason.length > 0)
    assert.deepEqual(restored.state, initialShellState())
  }
})

test("a saved active Desk or focused window that no longer exists falls back to one that does", () => {
  const state = arrangedState()
  const damaged = JSON.parse(encodeShellState(state, "p")) as { state: { activeDeskId: string; desks: { focusedWindowId: string | null }[] } }
  damaged.state.activeDeskId = "desk-gone"
  damaged.state.desks[0]!.focusedWindowId = "window-gone"
  const restored = decodeShellState(JSON.stringify(damaged), "p")
  assert.equal(restored.kind, "restored")
  assert.equal(restored.state.activeDeskId, state.desks[0]!.id)
  assert.equal(restored.state.desks[0]!.focusedWindowId, null)
})

test("windows saved with a duplicated container id are repaired on restore", () => {
  const frame = { id: "same", tabs: [{ id: "tab-1" }], activeTabId: "tab-1" }
  const stored = JSON.stringify({ version: 1, principal: "p", state: { version: 1, activeDeskId: "desk-1", desks: [{ id: "desk-1", windows: [frame, { ...frame, tabs: [{ id: "tab-2" }], activeTabId: "tab-2" }], tiling: null }] } })
  const restored = decodeShellState(stored, "p")
  assert.equal(restored.kind, "restored")
  assert.equal(new Set(restored.state.desks[0]!.windows.map(item => item.id)).size, 2)
})

function restoredDesk(desk: Record<string, unknown>): ReturnType<typeof decodeShellState> {
  return decodeShellState(JSON.stringify({ version: 1, principal: "p", state: { version: 1, activeDeskId: "desk-1", desks: [{ id: "desk-1", focusedWindowId: null, ...desk }] } }), "p")
}

function assertDeskIsRenderable(restored: ReturnType<typeof decodeShellState>): void {
  assert.equal(restored.kind, "restored")
  const desk = restored.state.desks[0]!
  const leaves = tileLeaves(desk.tiling).map(leaf => leaf.id).sort()
  const visible = desk.windows.filter(frame => !frame.minimized).map(frame => frame.id).sort()
  assert.deepEqual(leaves, visible, "the Desktop draws exactly the windows the Desk holds")
}

test("windows saved without a tiling get one, so the Desktop does not draw an empty Desk", () => {
  const restored = restoredDesk({ windows: [{ id: "w1" }, { id: "w2" }], tiling: null })
  assertDeskIsRenderable(restored)
  assert.equal(tileLeaves(restored.state.desks[0]!.tiling).length, 2)
})

test("a tiling that names a window the Desk no longer has loses that tile", () => {
  const restored = restoredDesk({ windows: [{ id: "w1" }], tiling: { axis: "x", first: { id: "w1" }, second: { id: "w-gone" } } })
  assertDeskIsRenderable(restored)
  assert.deepEqual(restored.state.desks[0]!.tiling, { id: "w1" })
})

test("a window the saved tiling forgot is added to it", () => {
  const restored = restoredDesk({ windows: [{ id: "w1" }, { id: "w2" }], tiling: { id: "w1" } })
  assertDeskIsRenderable(restored)
})

test("a repaired duplicate container id gets its own tile", () => {
  const frame = { id: "same", tabs: [{ id: "tab-1" }], activeTabId: "tab-1" }
  const restored = restoredDesk({ windows: [frame, { ...frame, tabs: [{ id: "tab-2" }], activeTabId: "tab-2" }], tiling: { id: "same" } })
  assertDeskIsRenderable(restored)
})

test("a minimized window has no tile", () => {
  assertDeskIsRenderable(restoredDesk({ windows: [{ id: "w1" }, { id: "w2", minimized: true }], tiling: null }))
})

test("a tiling that names one window twice is unreadable", () => {
  const restored = restoredDesk({ windows: [{ id: "w1" }], tiling: { axis: "x", first: { id: "w1" }, second: { id: "w1" } } })
  assert.equal(restored.kind, "unreadable")
})

function threeWindows(): ShellState {
  let state = initialShellState()
  for (const title of ["a", "b", "c"]) state = openWindow(state, { id: "", title })
  return state
}

test("a floating window stays floating across a save and load, and a damaged float tiles the window again", () => {
  const state = floatWindow(threeWindows(), "window-2")
  const restored = loadShellState((() => { const s = memoryStorage(); saveShellState(s, "p", state); return s })(), "p")
  assert.equal(restored.kind, "restored")
  assert.deepEqual(restored.state, state)
  assert.ok(restored.state.desks[0]!.windows.find(frame => frame.id === "window-2")?.float)
  assert.ok(!tileLeaves(restored.state.desks[0]!.tiling).some(leaf => leaf.id === "window-2"))
  const damaged = JSON.parse(encodeShellState(state, "p")) as { state: { desks: { windows: { id: string; float?: unknown }[] }[] } }
  damaged.state.desks[0]!.windows.find(frame => frame.id === "window-2")!.float = { x: "left", y: 0, w: 1, h: 1 }
  const tiled = decodeShellState(JSON.stringify(damaged), "p")
  assert.equal(tiled.kind, "restored")
  assertDeskIsRenderable(tiled)
  assert.equal(tiled.state.desks[0]!.windows.find(frame => frame.id === "window-2")?.float, undefined)
})

test("a saved float that leaves the Desktop is pulled back inside it", () => {
  const state = floatWindow(threeWindows(), "window-1")
  const text = JSON.parse(encodeShellState(state, "p")) as { state: { desks: { windows: { id: string; float?: unknown }[] }[] } }
  text.state.desks[0]!.windows.find(frame => frame.id === "window-1")!.float = { x: 4, y: -2, w: 9, h: 0 }
  const restored = decodeShellState(JSON.stringify(text), "p")
  const rect = restored.state.desks[0]!.windows.find(frame => frame.id === "window-1")!.float!
  assert.ok(rect.x >= 0 && rect.x + rect.w <= 1 && rect.y >= 0 && rect.y + rect.h <= 1)
})

for (const ratio of [-1, 0, 1, 2, 0.00001]) {
  test(`saved split ratio ${ratio} cannot hide a window`, () => {
    const restored = restoredDesk({ windows: [{ id: "w1" }, { id: "w2" }], tiling: { axis: "x", ratio, first: { id: "w1" }, second: { id: "w2" } } })
    assert.equal(restored.kind, "unreadable")
  })
}

test("saved descendant tiles must retain the minimum renderable area", () => {
  const restored = restoredDesk({ windows: [{ id: "w1" }, { id: "w2" }, { id: "w3" }], tiling: { axis: "x", ratio: 0.2, first: { axis: "y", ratio: 0.5, first: { id: "w1" }, second: { id: "w2" } }, second: { id: "w3" } } })
  assert.equal(restored.kind, "unreadable")
})

test("a tab arrangement stays across a save and load, and one that does not fit its rows shows the tabs one at a time again", () => {
  const tabbed = arrangedState().desks[0]!.windows[0]!
  const tabs = tabbed.tabs!.map(tab => tab.id)
  const state = arrangeWindowTabs(switchDesk(arrangedState(), arrangedState().desks[0]!.id), tabbed.id, selectArrangement(makeArrangementDraft(null, tabs), "1-1", tabs))
  const saved = JSON.parse(encodeShellState(state, "p")) as { state: { desks: { windows: { id: string; tabArrangement?: unknown }[] }[] } }
  const restored = decodeShellState(JSON.stringify(saved), "p")
  assert.equal(restored.kind, "restored")
  assert.deepEqual(restored.state.desks[0]!.windows[0]!.tabArrangement, { preset: "1-1", left: 1, right: 1, slots: tabs })
  saved.state.desks[0]!.windows[0]!.tabArrangement = { preset: "1-1", left: 1, right: 1, slots: [tabs[0]] }
  const damaged = decodeShellState(JSON.stringify(saved), "p")
  assert.equal(damaged.kind, "restored")
  assert.equal(damaged.state.desks[0]!.windows[0]!.tabArrangement, undefined)
})

test("a search hit waiting to be revealed is stored without its line of conversation", () => {
  const storage = memoryStorage()
  const state = openWindow(initialShellState(), { id: "", title: "Release", kind: "room", kernel: "k1", roomId: "r1", revealHit: { sequence: 4, line: "the secret plan", query: "plan" } })
  assert.deepEqual(saveShellState(storage, "person-1", state), { saved: true })
  assert.ok(!Object.values(storage.values).some(value => value.includes("the secret plan")), "the line is not in storage")
  const restored = loadShellState(storage, "person-1")
  assert.ok(restored.kind === "restored" && restored.state.desks[0]!.windows.length === 1, "the window itself is")
  assert.deepEqual(restored.state.desks[0]!.windows[0]!.revealHit, { sequence: 4, query: "plan" }, "with the hit's place and query, so it still lands on its line")
  assert.ok(JSON.stringify(state).includes("the secret plan"), "the state in memory still carries it to its window")
  // Also when it waits in a popped-out window's queue.
  const queued = structuredClone(openWindow(initialShellState(), { id: "", title: "Release", kind: "room", kernel: "k1", roomId: "r1" }))
  queued.desks[0]!.windows[0]!.popout = { requests: [{ id: "q1", action: { kind: "room", tab: { id: "", kind: "room", kernel: "k1", roomId: "r1", revealHit: { sequence: 4, line: "the secret plan", query: "plan" } } } }] }
  saveShellState(storage, "person-2", queued)
  assert.ok(!Object.values(storage.values).some(value => value.includes("the secret plan")), "nor from a pop-out's queue")
  assert.ok(Object.values(storage.values).some(value => value.includes("\"q1\"")), "while the request itself is kept")
})

test("Row 1439: applyLocalUiDesks restores Desk order and selection while preserving existing windows", () => {
  const initial = openWindow(initialShellState(), { id: "", title: "Mail", kind: "app-view", kernelId: "phone-a", installationId: "inst-mail", appId: "chariox.mail" })
  const restored = applyLocalUiDesks(initial, [{ id: "desk-1" }, { id: "desk-2" }], "desk-2")
  assert.equal(restored.activeDeskId, "desk-2")
  assert.deepEqual(restored.desks.map(d => d.id), ["desk-1", "desk-2"])
  assert.equal(restored.desks[0]!.windows.length, 1, "existing Desk 1 windows are preserved")
  assert.equal(applyLocalUiDesks(restored, [{ id: "desk-1" }, { id: "desk-2" }], "desk-2"), restored)
  assert.equal(applyLocalUiDesks(restored, [{ id: "desk-1" }], "desk-9"), restored)
})

test("row 1447: one-time App navigation saves only its durable view route so reloads and second pages never replay creation or sign-in", () => {
  const storage = memoryStorage()
  const opened = openWindow(initialShellState(), {
    id: "",
    title: "Calendar",
    kind: "app-view",
    kernel: "k1",
    installationId: "inst-cal",
    appRoute: "/calendar/new",
    appParams: { startMs: "2026-12-15T00:00:00", create: "1" },
    appNavNonce: "nonce-1",
    appNavOneTime: true,
    appPersistRoute: "/calendar/day",
    appPersistParams: { startMs: "2026-12-15T00:00:00" },
  })
  saveShellState(storage, "person-cal", opened)
  const raw = Object.values(storage.values)[0]!
  assert.ok(!raw.includes("/calendar/new"), "saved shell state must never store one-time /calendar/new route")
  assert.ok(!raw.includes("\"create\""), "saved shell state must never store one-time create=1 param")
  assert.ok(!raw.includes("appNavOneTime"), "saved shell state must strip transient one-time flag")

  // Both a reload and a second open page reading storage see Calendar open on that day, without New entry.
  for (const label of ["reload", "second page"]) {
    const restored = loadShellState(storage, "person-cal")
    assert.equal(restored.kind, "restored", label)
    const tab = restored.state.desks[0]!.windows[0]!
    assert.equal(tab.appRoute, "/calendar/day", `${label} remembers the chosen day`)
    assert.deepEqual(tab.appParams, { startMs: "2026-12-15T00:00:00" }, `${label} keeps startMs without create`)
    assert.equal(tab.appNavOneTime, undefined, `${label} has no one-time flag`)
  }

  // A one-time action without a durable fallback route (such as sign-in) clears navigation completely on save.
  const signIn = openWindow(initialShellState(), {
    id: "",
    title: "Mail",
    kind: "app-view",
    kernel: "k1",
    installationId: "inst-mail",
    appRoute: "/item",
    appParams: { action: "sign_in", accountId: "acc-1" },
    appNavNonce: 42,
    appNavOneTime: true,
  })
  saveShellState(storage, "person-mail", signIn)
  const mailRestored = loadShellState(storage, "person-mail")
  assert.equal(mailRestored.kind, "restored")
  const mailTab = mailRestored.state.desks[0]!.windows[0]!
  assert.equal(mailTab.appRoute, undefined)
  assert.equal(mailTab.appParams, undefined)
  assert.equal(mailTab.appNavNonce, undefined)
})
