// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { act } from "react"

import { activeDesk, initialShellState, loadShellState, moveWindowTab, openWindow, tabsForFrame } from "@chariox/terminal-os-model"
import { phoneStatusResource } from "@chariox/terminal-domain"
import { resolvedPersonDoc } from "@chariox/terminal-domain/dist/person-doc/person-doc-copy.js"
import { memoryStorage, mount } from "./shell-test-support.js"
import { revealDelayMs } from "./use-dock-reveal.js"
import { touchHoldMs } from "./use-dock-drag.js"

const connected = { state: "ready", protocol: 572 } as const

async function start(t: Parameters<typeof mount>[0], options: Parameters<typeof mount>[1] = {}) {
  const shell = await mount(t, options)
  await act(async () => { shell.kernel.setStatus(connected) })
  return shell
}

type Shell = Awaited<ReturnType<typeof start>>
const kept = (shell: Shell) => [...shell.doc.querySelectorAll<HTMLElement>("[data-dock-kept] [data-dock-item][data-kept='true']")].map(tile => tile.dataset.dockItem)
const transient = (shell: Shell) => [...shell.doc.querySelectorAll<HTMLElement>("[data-dock-kept] [data-dock-item][data-kept='false']")].map(tile => tile.dataset.dockItem)
const roomOpen = openWindow(initialShellState(), { id: "", kind: "room", title: "Release", kernel: "k1", roomId: "room-1" })
/** The desktop section of person-1's document as this browser's copy holds it. */
const desktopLayout = async (storage: ReturnType<typeof memoryStorage>) => resolvedPersonDoc((await storage.personDoc.read("person-1"))!).layout.desktop
const contextMenu = async (shell: Shell, selector: string) => {
  const target = shell.doc.querySelector(selector)
  assert.ok(target, `nothing matches ${selector}`)
  await act(async () => { target.dispatchEvent(new shell.doc.defaultView!.MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 30, clientY: 200 })) })
}

test("A1 a new person's dock keeps the everyday apps in order, with Settings and Start at its foot, and no Sidebar", async t => {
  const shell = await start(t)
  assert.deepEqual(kept(shell), ["desktop", "apps", "room", "workflows", "files", "vault", "terminal", "browser", "notifications"])
  assert.deepEqual(shell.text("[data-dock-kept] [data-dock-item]").length, 9)
  assert.deepEqual([...shell.doc.querySelectorAll<HTMLElement>(".dock-bottom [data-dock-item], .dock-bottom [data-dock-start]")].map(tile => tile.dataset.dockItem ?? "start"), ["settings", "start"])
  assert.ok(shell.doc.querySelector(".sidebar, #primary-sidebar, [data-feature]") === null, "the Sidebar is gone")
  assert.ok(shell.doc.querySelector(".system-bar > .system-dock-slot [data-action='toggle-dock']"), "the dock toggle is the top bar's first item")
})

test("A1 the built-in apps are Desktop tiles, Settings opens directly from the dock, and the Cloud account menu opens from the top bar", async t => {
  const shell = await start(t)
  assert.deepEqual([...shell.doc.querySelectorAll<HTMLElement>("[data-desktop-builtin]")].map(tile => tile.dataset.desktopBuiltin),
    ["room", "contacts", "workflows", "files", "vault", "terminal", "notifications", "machines", "browser", "settings"])
  assert.ok(shell.doc.querySelector("[data-action='open-new-room'], .desktop-new-room-tile") === null, "no Create new Room tile: the Rooms tile starts Rooms")
  assert.ok(!shell.doc.querySelector("[data-action='account-menu']"), "no hosted menu on local desktop")
  await shell.click("[data-dock-item='settings']")
  assert.ok(shell.doc.querySelector(".account-menu") === null, "dock Settings opens Settings directly without opening Account menu")
  assert.equal(shell.text("[data-focused='true'] .window-title")[0], "Settings")
  assert.ok(shell.doc.querySelector("[data-dock-item='settings'] .dock-open-mark"), "Settings shows its open mark")
})

test("A2 Keep in dock and Remove from dock from a tile's menu change the dock, and the dock is remembered for the person", async t => {
  const storage = memoryStorage()
  const first = await start(t, { storage })
  await contextMenu(first, "[data-desktop-builtin='machines']")
  assert.deepEqual(first.text(".dock-tile-menu [role='menuitem']"), ["Open", "Keep in dock"])
  await first.click("[data-action='tile-keep']")
  assert.ok(first.doc.querySelector(".dock-tile-menu") === null)
  assert.equal(kept(first).at(-1), "machines")
  await first.dispose()
  const second = await start(t, { storage })
  assert.equal(kept(second).at(-1), "machines", "kept after a reload")
  await contextMenu(second, "[data-dock-item='machines']")
  await second.click("[data-action='tile-remove']")
  assert.ok(!kept(second).includes("machines"))
  await second.dispose()
  const third = await start(t, { storage })
  assert.ok(!kept(third).includes("machines"), "still gone after a reload")
  assert.equal((await desktopLayout(storage)).dock.apps.machines, undefined, "the person document's desktop dock no longer keeps it")
  assert.ok([...storage.values.keys()].every(key => !key.startsWith("chariox.os.v1.dock")), "and no browser key holds the dock")
})

test("A3 a Desktop tile dragged onto the dock opens a gap and lands there; dragged along the dock it moves; dragged off it is removed", async t => {
  const storage = memoryStorage()
  const shell = await start(t, { storage })
  const view = shell.doc.defaultView!
  const rect = (left: number, top: number, width: number, height: number) => ({ x: left, y: top, left, top, right: left + width, bottom: top + height, width, height, toJSON: () => ({}) })
  // The dock is 64 px wide; its tiles are 54 px apart from y = 40.
  const layout = () => {
    shell.doc.querySelector<HTMLElement>("[data-dock]")!.getBoundingClientRect = () => rect(0, 34, 64, 800)
    shell.doc.querySelectorAll<HTMLElement>("[data-dock-kept] [data-dock-item]").forEach((tile, index) => { tile.getBoundingClientRect = () => rect(8, 40 + index * 54, 48, 48) })
  }
  const pointer = async (type: string, target: EventTarget, x: number, y: number) => {
    layout()
    await act(async () => { target.dispatchEvent(new view.MouseEvent(type, { bubbles: true, cancelable: true, clientX: x, clientY: y, button: 0 }) as PointerEvent) })
  }
  const drag = async (selector: string, path: readonly (readonly [number, number])[]) => {
    const tile = shell.doc.querySelector(selector)!
    await pointer("pointerdown", tile, 300, 300)
    for (const [x, y] of path) await pointer("pointermove", view, x, y)
    await pointer("pointerup", view, ...path.at(-1)!)
  }
  // Between Rooms (centre 172) and Phone (centre 226).
  const tile = shell.doc.querySelector("[data-desktop-builtin='machines']")!
  await pointer("pointerdown", tile, 300, 300)
  await pointer("pointermove", view, 200, 200)
  await pointer("pointermove", view, 30, 204)
  assert.ok(shell.doc.querySelector("[data-dock-drag-ghost]"), "the tile follows the pointer")
  assert.ok(shell.doc.querySelector(".terminal-os.dock-drag .shell"), "dock-drag selector matches .shell while dragging")
  assert.equal(shell.doc.querySelectorAll(".dock-drop-gap.open").length, 1, "a gap opens where it would land")
  await pointer("pointerup", view, 30, 204)
  assert.deepEqual(kept(shell).slice(0, 4), ["desktop", "apps", "room", "machines"])
  assert.ok(shell.doc.querySelector("[data-dock-drag-ghost]") === null)
  assert.ok(shell.doc.querySelector(".terminal-os.dock-drag") === null, "dock-drag clears on drop")
  // Between Terminal (resting centre 442) and Browser (496): where the tiles rest when the drag begins decides, whatever the gaps do meanwhile.
  await drag("[data-dock-item='machines']", [[30, 300], [30, 469]])
  assert.equal(kept(shell).indexOf("machines"), 7, "moved along the dock")
  assert.deepEqual(kept(shell).slice(6, 9), ["terminal", "machines", "browser"], "hidden machine-service tiles do not shift the drop")
  assert.ok((await desktopLayout(storage)).dock.apps.phone, "a drag keeps Phone for machines with a voice modem")
  assert.ok((await desktopLayout(storage)).dock.apps.messages, "a drag keeps Messages for machines with SMS")
  await drag("[data-dock-item='machines']", [[300, 480], [400, 480]])
  assert.ok(!kept(shell).includes("machines"), "dragged off the dock it is removed")
  assert.ok(shell.doc.querySelector("[data-desktop-builtin='machines']"), "it stays on the Desktop")
  await drag("[data-dock-item='settings']", [[300, 480]])
  assert.ok(shell.doc.querySelector("[data-dock-drag-ghost]") === null, "Settings cannot be dragged")
})

const dockLayout = (shell: Shell) => {
  const rect = (left: number, top: number, width: number, height: number) => ({ x: left, y: top, left, top, right: left + width, bottom: top + height, width, height, toJSON: () => ({}) })
  shell.doc.querySelector<HTMLElement>("[data-dock]")!.getBoundingClientRect = () => rect(0, 34, 64, 800)
  shell.doc.querySelectorAll<HTMLElement>("[data-dock-kept] [data-dock-item]").forEach((tile, index) => { tile.getBoundingClientRect = () => rect(8, 40 + index * 54, 48, 48) })
}
const pointerAt = async (shell: Shell, type: string, target: EventTarget, x: number, y: number, pointerId = 1, pointerType = "mouse") => {
  dockLayout(shell)
  const event = new shell.doc.defaultView!.MouseEvent(type, { bubbles: true, cancelable: true, clientX: x, clientY: y, button: 0 })
  Object.defineProperty(event, "pointerId", { value: pointerId })
  Object.defineProperty(event, "pointerType", { value: pointerType })
  await act(async () => { target.dispatchEvent(event) })
}

test("A3 a cancelled drag puts the tile back, and a second pointer neither moves nor drops it", async t => {
  const shell = await start(t)
  const view = shell.doc.defaultView!
  const before = kept(shell)
  await pointerAt(shell, "pointerdown", shell.doc.querySelector("[data-dock-item='files']")!, 30, 280)
  await pointerAt(shell, "pointermove", view, 300, 480)
  assert.ok(shell.doc.querySelector("[data-dock-drag-ghost].removing"), "off the dock the tile says it would be removed")
  await pointerAt(shell, "pointermove", view, 30, 90, 2)
  assert.ok(shell.doc.querySelector("[data-dock-drag-ghost].removing"), "another pointer does not move the dragged tile")
  await pointerAt(shell, "pointerup", view, 30, 90, 2)
  assert.ok(shell.doc.querySelector("[data-dock-drag-ghost]"), "another pointer's release does not drop it")
  await pointerAt(shell, "pointerdown", shell.doc.querySelector("[data-dock-item='vault']")!, 30, 334, 2)
  await pointerAt(shell, "pointerup", view, 30, 334, 2)
  assert.ok(shell.doc.querySelector("[data-dock-drag-ghost].removing"), "a second press and release on another tile leaves the drag with its pointer")
  await pointerAt(shell, "pointermove", view, 30, 90)
  assert.ok(shell.doc.querySelector("[data-dock-drag-ghost]:not(.removing)"), "the first pointer still moves it")
  await pointerAt(shell, "pointermove", view, 300, 480)
  await pointerAt(shell, "pointercancel", view, 300, 480)
  assert.ok(shell.doc.querySelector("[data-dock-drag-ghost]") === null, "the cancelled drag ends")
  assert.deepEqual(kept(shell), before, "a cancelled drag off the dock removes nothing")
  await pointerAt(shell, "pointerdown", shell.doc.querySelector("[data-desktop-builtin='machines']")!, 300, 300)
  await pointerAt(shell, "pointermove", view, 30, 204)
  await pointerAt(shell, "pointercancel", view, 30, 204)
  assert.deepEqual(kept(shell), before, "a cancelled drag onto the dock keeps nothing")
})

test("N6 a finger swiping from a dock tile scrolls the dock instead of dragging the tile; holding the tile picks it up", async t => {
  const shell = await start(t)
  const view = shell.doc.defaultView!
  const before = kept(shell)
  await pointerAt(shell, "pointerdown", shell.doc.querySelector("[data-dock-item='files']")!, 30, 280, 7, "touch")
  await pointerAt(shell, "pointermove", view, 30, 240, 7, "touch")
  await pointerAt(shell, "pointermove", view, 30, 180, 7, "touch")
  assert.ok(shell.doc.querySelector("[data-dock-drag-ghost]") === null, "a swipe is not a drag")
  await pointerAt(shell, "pointerup", view, 30, 180, 7, "touch")
  assert.deepEqual(kept(shell), before, "and moves nothing")
  await pointerAt(shell, "pointerdown", shell.doc.querySelector("[data-dock-item='files']")!, 30, 280, 8, "touch")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, touchHoldMs + 50)) })
  await pointerAt(shell, "pointermove", view, 30, 300, 8, "touch")
  await pointerAt(shell, "pointermove", view, 30, 580, 8, "touch")
  assert.ok(shell.doc.querySelector("[data-dock-drag-ghost]"), "a held tile follows the finger")
  const scroll = new view.Event("touchmove", { bubbles: true, cancelable: true })
  shell.doc.querySelector("[data-dock]")!.dispatchEvent(scroll)
  assert.equal(scroll.defaultPrevented, true, "the dock does not scroll under a dragged tile")
  await pointerAt(shell, "pointerup", view, 30, 580, 8, "touch")
  assert.equal(kept(shell).at(-1), "files", "and it lands where it is dropped")
})

test("N8 Desktop and Apps stay in the dock: no Remove, dragged off they come back, and a dock saved without them gets them back", async t => {
  const storage = memoryStorage()
  // Kept at their default keys: the default dock's are "c", "f", "h", "k", "m", "p", "r", "u", "w".
  storage.remember([["room", "h"], ["files", "m"], ["terminal", "r"]].flatMap(([app, position]) => [{ op: "add" as const, path: `layout.desktop.dock.apps.${app}` }, { path: `layout.desktop.dock.apps.${app}.position`, value: position! }]))
  const shell = await start(t, { storage })
  assert.deepEqual(kept(shell), ["desktop", "apps", "room", "files", "terminal"], "a dock kept without them gets Desktop and Apps at their default keys")
  for (const id of ["desktop", "apps"]) {
    await contextMenu(shell, `[data-dock-item='${id}']`)
    assert.ok(shell.doc.querySelector(".dock-tile-menu [data-action='tile-open']"), `${id} has its menu`)
    assert.ok(shell.doc.querySelector("[data-action='tile-remove']") === null, `${id} has no Remove`)
    await act(async () => { shell.doc.dispatchEvent(new shell.doc.defaultView!.KeyboardEvent("keydown", { key: "Escape", bubbles: true })) })
  }
  const view = shell.doc.defaultView!
  await pointerAt(shell, "pointerdown", shell.doc.querySelector("[data-dock-item='apps']")!, 30, 118)
  await pointerAt(shell, "pointermove", view, 300, 480)
  assert.ok(shell.doc.querySelector("[data-dock-drag-ghost]:not(.removing)"), "off the dock Apps does not say Remove")
  await pointerAt(shell, "pointerup", view, 300, 480)
  assert.deepEqual(kept(shell).slice(0, 2), ["desktop", "apps"], "dragged off, Apps stays")
  await pointerAt(shell, "pointerdown", shell.doc.querySelector("[data-dock-item='apps']")!, 30, 118)
  await pointerAt(shell, "pointermove", view, 30, 250)
  await pointerAt(shell, "pointerup", view, 30, 250)
  assert.deepEqual(kept(shell), ["desktop", "room", "files", "apps", "terminal"], "Apps still moves along the dock")
  await shell.dispose()
  assert.deepEqual(kept(await start(t, { storage })), ["desktop", "room", "files", "apps", "terminal"], "the moved dock is the person document's")
})

test("A4 an open app that is not kept shows after the divider with its open mark, until its window closes", async t => {
  const shell = await start(t)
  assert.deepEqual(transient(shell), [])
  await shell.click("[data-desktop-builtin='machines']")
  assert.deepEqual(transient(shell), ["machines"])
  assert.ok(shell.doc.querySelector(".dock-divider"))
  assert.ok(shell.doc.querySelector("[data-dock-item='machines'] .dock-open-mark"))
  await shell.click("[data-focused='true'] [data-action='close-window']")
  assert.deepEqual(transient(shell), [])
  assert.ok(shell.doc.querySelector(".dock-divider") === null)
})

test("A5 the top-bar toggle hides the dock for good, the left edge reveals it after a rest, and pressing again shows it", async t => {
  const storage = memoryStorage()
  const shell = await start(t, { storage })
  const shellElement = () => shell.doc.querySelector(".shell")!
  await shell.click("[data-action='toggle-dock']")
  assert.ok(shellElement().classList.contains("dock-hidden"))
  assert.equal(shell.doc.querySelector("[data-action='toggle-dock']")?.getAttribute("aria-label"), "Show dock")
  const edge = shell.doc.querySelector("[data-dock-edge]")!
  await act(async () => { edge.dispatchEvent(new shell.doc.defaultView!.MouseEvent("pointerover", { bubbles: true })) })
  await act(async () => { edge.dispatchEvent(new shell.doc.defaultView!.MouseEvent("pointerenter")) })
  assert.equal(shell.doc.querySelector("[data-dock]")?.getAttribute("data-dock-revealed"), "false", "a pass along the edge does not reveal it")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, revealDelayMs + 50)) })
  assert.equal(shell.doc.querySelector("[data-dock]")?.getAttribute("data-dock-revealed"), "true", "a rest at the edge reveals it")
  assert.ok(shellElement().classList.contains("dock-hidden"), "revealed over the content: the Desktop does not move")
  await shell.click("[data-action='toggle-dock']")
  assert.ok(!shellElement().classList.contains("dock-hidden"))
  assert.equal(shell.doc.querySelector("[data-dock]")?.getAttribute("data-dock-hidden"), "false")
  assert.equal((await desktopLayout(storage)).dockHidden, false, "the person document's desktop section says shown")
})

test("row 1071: the agent totals alone open Start and name each state", async t => {
  const shell = await start(t, { beforeStart: ({ kernel }) => { kernel.working = true } })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  const start_ = shell.doc.querySelector("[data-dock-start]")!
  assert.ok(!start_.querySelector(".desktop-icon-bubble, .icon-grid"), "the counters replace the grid icon")
  assert.ok(start_.firstElementChild === start_.querySelector(".dock-totals"))
  assert.equal(start_.getAttribute("aria-label"), "Agents: 1 working, 0 waiting, 0 blocked, 0 done, 0 idle")
  assert.ok(start_.querySelector("[data-total='working'] .room-card-state.working"))
  assert.equal(start_.querySelectorAll("[data-total]").length, 1)
  assert.deepEqual(shell.text(".dock-totals strong"), ["1"])
  await shell.click("[data-dock-start] [data-total=working] strong")
  assert.ok(shell.doc.querySelector("[data-agents-panel]"))
  assert.equal(start_.getAttribute("aria-expanded"), "true")
})

for (const compact of [true, false]) {
  test(`row 2448: working Assistant counts as 1 and activates the Start spinner on ${compact ? "phone" : "desktop"}, then stops when idle`, async t => {
    const shell = await start(t, {
      compact,
      beforeStart: ({ kernel }) => {
        kernel.unread = false
        kernel.removedIds.add("agent-1")
        kernel.assistants = [{
          assistant_id: "asst-1",
          name: "Assistant",
          provider: "claude",
          is_default: true,
          thread: { session_id: "hidden-asst-1", agent_id: "ag-asst-1" },
          created_at_ms: 1,
          activity: "working",
        }]
      },
    })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
    const start_ = shell.doc.querySelector("[data-dock-start]")!
    assert.equal(start_.getAttribute("aria-label"), "Agents: 1 working, 0 waiting, 0 blocked, 0 done, 0 idle")
    const workingItem = start_.querySelector<HTMLElement>("[data-total='working']")
    assert.ok(workingItem, "working total item renders when only an Assistant is working")
    assert.ok(!workingItem.classList.contains("zero"), "working total item is active (not .zero) so spinner turns")
    assert.ok(workingItem.querySelector(".room-card-state.working"), "working spinner element renders")
    assert.equal(workingItem.querySelector("strong")?.textContent, "1")

    // Transition the Assistant to idle: working drops to 0 and spinner stops (.zero on phone, removed on desktop).
    shell.kernel.assistants = [{ ...shell.kernel.assistants[0]!, activity: "idle" }]
    await act(async () => {
      shell.kernel.emit({
        event: "room_list_rows_changed",
        inventory_version: "v-asst-idle",
        assistants: shell.kernel.assistants,
      })
      await new Promise(resolve => setTimeout(resolve, 40))
    })
    assert.equal(start_.getAttribute("aria-label"), "Agents: 0 working, 0 waiting, 0 blocked, 0 done, 1 idle")
    if (compact) {
      const idleWorking = start_.querySelector<HTMLElement>("[data-total='working']")!
      assert.ok(idleWorking.classList.contains("zero"), "phone working item returns to .zero when nobody works")
      assert.equal(idleWorking.querySelector("strong")?.textContent, "0")
    } else {
      assert.equal(start_.querySelector("[data-total='working']"), null, "desktop hides working spinner when nobody works")
    }
  })
}

test("the keyboard goes to Start when the agents panel closes with the focused control in it", async t => {
  const shell = await start(t), start_ = shell.doc.querySelector<HTMLElement>("[data-dock-start]")!, hint = shell.doc.querySelector(".app-tooltip")!
  // The test page does not know which focus came by keyboard; here every one did.
  start_.matches = selector => selector === ":focus-visible" || shell.doc.defaultView!.HTMLElement.prototype.matches.call(start_, selector)
  for (const close of ["Escape", "New assistant"] as const) {
    await shell.click("[data-dock-start]")
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
    const button = shell.doc.querySelector<HTMLElement>("[data-agents-panel] [data-action='new-assistant']")!
    await act(async () => { button.focus() })
    assert.ok(shell.doc.activeElement === button)
    if (close === "Escape") await shell.press({ key: "Escape" }); else await shell.click("[data-agents-panel] [data-action='new-assistant']")
    assert.ok(shell.doc.querySelector("[data-agents-panel]") === null, `${close} closes the panel`)
    assert.ok(shell.doc.activeElement === start_, `after ${close} the keyboard is on Start, not on nothing`)
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 1100)) })
    assert.ok(!hint.classList.contains("visible"), `after ${close} Start's hint does not cover the prompt`)
  }
  // Moved there by the person, from a control that stays, Start still says what it is.
  await act(async () => { shell.doc.querySelector<HTMLElement>("[data-dock-item='settings']")!.focus(); start_.focus() })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 1100)) })
  assert.ok(hint.classList.contains("visible"), "Start shows its hint when the person moves to it")
})

test("Start opens the agents panel; unpinned it closes on Esc and outside clicks, pinned it stays, and its pin is remembered", async t => {
  const storage = memoryStorage()
  const shell = await start(t, { storage })
  await shell.click("[data-dock-start]")
  assert.ok(shell.doc.querySelector("[data-agents-panel][data-width='compact'][data-pinned='false']"))
  await shell.press({ key: "Escape" })
  assert.ok(shell.doc.querySelector("[data-agents-panel]") === null, "Esc closes it")
  await shell.click("[data-dock-start]")
  await act(async () => { shell.doc.querySelector(".desktop")!.dispatchEvent(new shell.doc.defaultView!.MouseEvent("pointerdown", { bubbles: true })) })
  assert.ok(shell.doc.querySelector("[data-agents-panel]") === null, "a click outside closes it")
  await shell.click("[data-dock-start]")
  await shell.click("[data-dock-start]")
  assert.ok(shell.doc.querySelector("[data-agents-panel]") === null, "Start closes it again")
  storage.remember([{ path: "layout.desktop.panelPinned", value: true }])
  await shell.dispose()
  const pinned = await start(t, { storage })
  assert.ok(pinned.doc.querySelector(".shell.agents-panel-beside"), "after a reload the pinned compact panel is open beside the Desktop at once")
  await pinned.press({ key: "Escape" })
  await act(async () => { pinned.doc.querySelector(".desktop")!.dispatchEvent(new pinned.doc.defaultView!.MouseEvent("pointerdown", { bubbles: true })) })
  assert.ok(pinned.doc.querySelector("[data-agents-panel][data-pinned='true']"), "pinned, Esc and outside clicks leave it open")
})

test("a pinned compact panel (the default l18panel sets) is beside the Desktop on the first frame; Start hides it and brings it back pinned", async t => {
  const storage = memoryStorage({ freshPanel: true })
  storage.remember([{ path: "layout.desktop.panelPinned", value: true }, { path: "layout.desktop.panelWidth", value: "compact" }])
  const shell = await start(t, { storage })
  assert.ok(shell.doc.querySelector(".shell.agents-panel-beside [data-agents-panel][data-pinned='true'][data-width='compact']"), "shown beside the Desktop at once")
  assert.equal(shell.doc.querySelector("[data-dock-start]")?.getAttribute("aria-expanded"), "true")
  await shell.click("[data-dock-start]")
  assert.ok(shell.doc.querySelector("[data-agents-panel]") === null && !shell.doc.querySelector(".shell.agents-panel-beside"), "Start hides it and the Desktop takes the room back")
  await shell.click("[data-dock-start]")
  assert.ok(shell.doc.querySelector(".shell.agents-panel-beside [data-agents-panel][data-pinned='true']"), "Start brings it back, still pinned")
  assert.equal((await desktopLayout(storage)).panelPinned, true, "hiding it does not unpin it")
})

test("the Desktop tile minimizes every window", async t => {
  const shell = await start(t, { shell: roomOpen })
  assert.equal(shell.doc.querySelectorAll("[data-window-id]:not([data-minimized='true'])").length, 1)
  await shell.click("[data-dock-item='desktop']")
  assert.equal(shell.doc.querySelectorAll(".window-layer [data-window-id]").length, 0, "the Desk shows no window")
})

test("Row 1094 with no Room window open, the dock Rooms button and the Rooms desktop icon open the Rooms list instead of Create Room", async t => {
  const shell = await start(t)
  await shell.click("[data-dock-item='room']")
  assert.ok(shell.doc.querySelector(".service-window-overview [role='dialog'][aria-label='Rooms']"), "dock Rooms button opens the Rooms list")
  assert.ok(shell.doc.querySelector("[data-new-room]") === null, "does not jump straight to Create Room")
  assert.ok(shell.doc.querySelector("[data-overview-room='room-1']"), "existing Room appears in the list even when no Room window is open")
  await shell.press({ key: "Escape" }, ".service-window-overview [role='dialog'][aria-label='Rooms']")
  assert.ok(shell.doc.querySelector(".service-window-overview") === null, "Escape closes the Rooms list")

  await shell.click("[data-desktop-builtin='room']")
  assert.ok(shell.doc.querySelector(".service-window-overview [role='dialog'][aria-label='Rooms']"), "Rooms desktop icon opens the Rooms list")
  assert.ok(shell.doc.querySelector("[data-new-room]") === null, "desktop icon does not jump straight to Create Room")
  await shell.click("[data-overview-room='room-1']")
  assert.ok(shell.doc.querySelector(".service-window-overview") === null, "choosing an existing Room closes the list")
  assert.equal(shell.doc.querySelectorAll(".window-layer [data-window-id]").length, 1, "choosing an existing Room opens its window")
})

test("N2 with a Room window open, the Rooms tile shows the open Rooms; a card brings its window back and New Room starts one", async t => {
  const shell = await start(t, { shell: roomOpen })
  await shell.click("[data-dock-item='desktop']")
  await shell.click("[data-dock-item='room']")
  assert.ok(shell.doc.querySelector(".service-window-overview [role='dialog'][aria-label='Rooms']"))
  assert.ok(shell.doc.querySelector("[data-new-room]") === null, "no New Room popup while Rooms are open")
  assert.equal(shell.doc.querySelectorAll("[data-overview-window]").length, 1)
  assert.equal(shell.doc.querySelectorAll("[data-overview-room='room-1']").length, 0, "an open Room window is not duplicated as a closed Room card")
  assert.match(shell.doc.querySelector("[data-overview-window] .window-card-title strong")?.textContent ?? "", /Release/)
  assert.ok(shell.doc.querySelector("[data-overview-window] [data-overview-icon]"), "a minimized Room's card shows its icon, not an empty picture")
  assert.ok(shell.doc.querySelector("[data-overview-window] [data-preview-window]") === null)
  await shell.click("[data-overview-window]")
  assert.equal(shell.doc.querySelectorAll(".service-window-overview").length, 0)
  assert.equal(shell.doc.querySelectorAll(".window-layer [data-window-id]").length, 1, "the Room window is back")
  await shell.click("[data-dock-item='room']")
  await shell.click(".service-window-overview [data-action='open-new-room']")
  assert.ok(shell.doc.querySelector("[data-new-room]"), "the overview's New Room card starts a Room")
})

test("N2 a Rooms overview card for a window in its own browser tab brings that tab forward there, showing the chosen tab", async t => {
  const two = openWindow(roomOpen, { id: "", kind: "room", title: "Docs", kernel: "k1", roomId: "room-2" })
  const merged = (() => {
    const frames = activeDesk(two).windows
    return moveWindowTab(two, frames[1]!.id, tabsForFrame(frames[1]!)[0]!.id, frames[0]!.id)
  })()
  const shell = await start(t, { shell: merged, beforeStart: ({ doc }) => Object.assign(doc.defaultView!, { BroadcastChannel: globalThis.BroadcastChannel }) })
  let focused = 0
  const frame = activeDesk(merged).windows[0]!
  const [first, second] = tabsForFrame(frame)
  assert.ok(first && second && frame.activeTabId === second.id, "the window shows its second tab")
  let url = ""
  shell.doc.defaultView!.open = target => { url = String(target); return { closed: false, focus() { focused++ }, close() {} } as unknown as Window }
  await shell.click(`[data-window-id='${frame.id}'] [aria-label="Open window in another browser tab"]`)
  const link = new BroadcastChannel(`chariox-window-popout:person-1:${new URL(url).searchParams.get("source")}`)
  t.after(async () => link.close())
  const heard: { kind: string; frameId?: string; requests?: { show?: { tabId: string } }[] }[] = []
  link.onmessage = event => { heard.push(event.data) }
  await shell.click("[data-dock-item='room']")
  await shell.click(`[data-overview-tab='${first.id}']`)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  assert.equal(focused, 1, "the browser tab is brought forward")
  assert.deepEqual(heard.filter(message => message.kind === "deliver").map(message => [message.frameId, message.requests?.map(request => request.show?.tabId)]), [[frame.id, [first.id]]], "the pop-out is asked to show the chosen tab")
  const saved = loadShellState(shell.storage, "person-1")
  assert.ok(saved.kind === "restored")
  assert.equal(saved.state.desks[0]!.windows.find(candidate => candidate.id === frame.id)!.minimized, true, "the window stays in its browser tab")
})

test("N2 a modifier-click opens nothing extra: Rooms with a Room open shows the overview", async t => {
  const shell = await start(t, { shell: roomOpen })
  await act(async () => { shell.doc.querySelector("[data-dock-item='room']")!.dispatchEvent(new shell.doc.defaultView!.MouseEvent("click", { bubbles: true, cancelable: true, shiftKey: true })) })
  assert.ok(shell.doc.querySelector(".service-window-overview [aria-label='Rooms']"))
  assert.equal(shell.doc.querySelectorAll("[data-window-id]").length, 1, "no extra window opens")
})

test("N3 Deployments is gone from the dock, the Desktop and the workflow window", async t => {
  const shell = await start(t)
  assert.ok(shell.doc.querySelector("[data-desktop-builtin='deployments'], [data-dock-item='deployments'], [data-room-panel='deployments']") === null)
  assert.doesNotMatch(shell.doc.body.textContent ?? "", /Deployments/)
})

test("NC-13 the Notifications item opens the Notification center, and its Sources tab lists the sources", async t => {
  const shell = await start(t)
  await shell.click("[data-dock-item='notifications']")
  assert.ok(shell.doc.querySelector("[data-focused='true'] [data-notification-center]"))
  assert.deepEqual(shell.text("[data-focused='true'] [data-center-tab]"), ["Inbox", "Subscriptions", "Sources"])
  await shell.click("[data-focused='true'] [data-center-tab='sources']")
  assert.ok(shell.doc.querySelector("[data-focused='true'] [data-notification-center] [data-notification-sources]"))
  assert.equal(shell.doc.querySelectorAll("[data-focused='true'] .placeholder-view h2").length, 0, "no placeholder")
})

test("WT-10 the workflow list restores an open graph through a visible card", async t => {
  const state = openWindow(initialShellState(), { id: "", kind: "workflow", title: "Review", kernel: "k1", roomId: "room-1", workflowId: "w1" })
  const shell = await mount(t, { shell: state })
  await act(async () => { shell.kernel.setStatus(connected) })
  await shell.click("[data-dock-item='workflows']")
  assert.equal(shell.doc.querySelectorAll("[data-overview-window]").length, 1)
  assert.match(shell.doc.querySelector("[data-overview-window] > small")?.textContent ?? "", /studio$/, "the available machine name appears in its workflow card")
  await shell.click("[data-overview-window]")
  assert.equal(shell.doc.querySelectorAll(".service-window-overview").length, 0)
  assert.equal(shell.doc.querySelectorAll("[data-window-id]").length, 1)
})

const withoutResizeObserver = (t: Parameters<typeof mount>[0], shell: Shell) => {
  const previousObserver = globalThis.ResizeObserver
  const observer = class { observe() {} unobserve() {} disconnect() {} }
  Object.assign(globalThis, { ResizeObserver: observer })
  Object.assign(shell.doc.defaultView!, { ResizeObserver: observer })
  t.after(async () => { Object.assign(globalThis, { ResizeObserver: previousObserver }) })
}

test("N7 with no Room in focus, the Workflows tile opens an empty canvas at once; the workflow is created only in the Room picked on it, in that same window", async t => {
  const shell = await start(t)
  withoutResizeObserver(t, shell)
  await shell.click("[data-dock-item='workflows']")
  assert.ok(shell.doc.querySelector(".service-window-overview") === null, "no overview while no workflow is open")
  assert.deepEqual(shell.text("[data-window-id] .window-title"), ["New workflow"], "the window opens at once")
  assert.ok(shell.doc.querySelector("[data-window-id] [data-new-workflow-canvas]"), "on an empty canvas")
  assert.ok(!shell.kernel.requests.some(request => "ApplyWorkflowDesignOp" in request), "no Room is guessed")
  const windowId = shell.doc.querySelector<HTMLElement>("[data-window-id]")!.dataset.windowId
  await shell.click("[data-new-workflow-room]")
  assert.deepEqual(shell.text("[role='menu'][aria-label='Choose Room'] [role='menuitemradio']"), ["Release · studio", "New Room…"])
  let release = () => {}
  shell.kernel.stateGate = new Promise<void>(resolve => { release = resolve })
  await shell.click("[role='menu'][aria-label='Choose Room'] [data-value='k1/room-1']")
  await act(async () => { release(); await new Promise(resolve => setTimeout(resolve, 50)) })
  assert.ok(shell.kernel.requests.some(request => "ApplyWorkflowDesignOp" in request), "the creation reached the machine")
  assert.deepEqual(shell.text("[data-window-id] .window-title"), ["workflow-1"], `the same window shows the new workflow; notices: ${shell.doc.querySelector(".toast")?.textContent}`)
  assert.equal(shell.doc.querySelector<HTMLElement>("[data-window-id]")!.dataset.windowId, windowId, "in place")
  assert.ok(shell.doc.querySelector("[data-new-workflow-canvas]") === null)
  assert.doesNotMatch(shell.doc.body.textContent ?? "", /Reopen the Room|malformed/)
})

test("N7 with a Room in focus, the Workflows tile creates the workflow in that Room", async t => {
  const shell = await start(t)
  withoutResizeObserver(t, shell)
  await shell.openRoom()
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  await shell.click("[data-dock-item='workflows']")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 50)) })
  assert.ok(shell.kernel.requests.some(request => "ApplyWorkflowDesignOp" in request), "created in the focused Room")
  assert.ok(shell.text("[data-window-id] .window-title").includes("workflow-1"))
  assert.ok(shell.doc.querySelector("[data-new-workflow-canvas]") === null, "no Room to pick")
})

test("N7 on a fresh Desk with no Room, the Workflows tile still opens its window, and the canvas offers New Room", async t => {
  const shell = await mount(t)
  withoutResizeObserver(t, shell)
  await shell.click("[data-dock-item='workflows']")
  assert.deepEqual(shell.text("[data-window-id] .window-title"), ["New workflow"], "the window opens with no Room anywhere")
  await shell.click("[data-new-workflow-room]")
  const rows = [...shell.doc.querySelectorAll<HTMLButtonElement>("[role='menu'][aria-label='Choose Room'] [role='menuitemradio']")]
  assert.deepEqual(rows.map(row => [row.textContent, row.disabled]), [["New Room…", false]], "with no Room, the canvas offers New Room")
  await shell.click("[role='menu'][aria-label='Choose Room'] [data-value='new-room']")
  assert.ok(shell.doc.querySelector(".new-room-popup"), "New Room opens")
  assert.ok(shell.doc.querySelector("[data-new-workflow-canvas]"), "the workflow window stays for the Room it makes")
})

test("Machines opens its process view from its Desktop tile", async t => {
  const shell = await start(t)
  await shell.click("[data-desktop-builtin='machines']")
  assert.equal(shell.text("[data-focused='true'] .window-title")[0], "Machines")
  assert.ok(shell.doc.querySelector("[data-focused='true'] [data-machines-view]"))
})

test("WT-04 a starred Room's Desktop tile brings its window back; a modifier-click opens no second window", async t => {
  const shell = await start(t)
  await shell.openRoom()
  await shell.openRoom()
  assert.equal(shell.doc.querySelectorAll(".window-layer [data-window-id]").length, 1, "a plain click brings the open window forward")
  await act(async () => { shell.doc.querySelector("[data-desktop-tile-key='room:k1:room-1'] .desktop-tile-open")!.dispatchEvent(new shell.doc.defaultView!.MouseEvent("click", { bubbles: true, cancelable: true, shiftKey: true })) })
  assert.equal(shell.doc.querySelectorAll(".window-layer [data-window-id]").length, 1, "a modifier-click opens no other window")
  assert.equal(shell.doc.querySelectorAll(".desktop-favorite-tile [role='button'], .desktop-favorite-tile button button").length, 0, "no button inside another")
})

const agentNotice = (id: string, read = false) => ({
  card_id: id, session_id: "room-1", snoozed_until_ms: null,
  body: { notice: { card_type: "notify_person_notice_origin_agent", agent_id: "agent-1", agent_name: "Reviewer", title: `Notice ${id}`, body: null, link: null, priority: "normal", origin: "agent", created_at_ms: 1_000 + Number(id.slice(1)), read, folded: 0 } },
})
const badge = (shell: Shell, selector: string) => {
  const element = shell.doc.querySelector<HTMLElement>(`${selector} .app-tile-badge`)
  return element ? { text: element.textContent, pill: element.classList.contains("pill") } : null
}
async function withNotices(t: Parameters<typeof mount>[0], count: number) {
  const shell = await mount(t)
  shell.kernel.notices = Array.from({ length: count }, (_, index) => agentNotice(`n${index}`))
  await act(async () => { shell.kernel.setStatus(connected) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  return shell
}

test("N1 the Notification center tile shows no badge with nothing unread", async t => {
  const shell = await withNotices(t, 0)
  assert.equal(badge(shell, "[data-dock-item='notifications']"), null)
  assert.equal(badge(shell, "[data-desktop-builtin='notifications']"), null)
  assert.equal(shell.doc.querySelector("[data-dock-item='notifications']")?.getAttribute("aria-label"), "Notification center")
})

test("N1 three unread notices show 3 in a circle on the dock and Desktop tiles; reading them clears it", async t => {
  const shell = await withNotices(t, 3)
  assert.deepEqual(badge(shell, "[data-dock-item='notifications']"), { text: "3", pill: false })
  assert.deepEqual(badge(shell, "[data-desktop-builtin='notifications']"), { text: "3", pill: false })
  assert.equal(shell.doc.querySelector("[data-dock-item='notifications']")?.getAttribute("aria-label"), "Notification center, 3 unread")
  await shell.click("[data-dock-item='notifications']")
  await shell.click("[data-notification-center] [data-action='read-all']")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  assert.equal(badge(shell, "[data-dock-item='notifications']"), null, "reading them clears the badge")
})

test("N1 120 unread notices show 99+ in a pill", async t => {
  const shell = await withNotices(t, 120)
  assert.deepEqual(badge(shell, "[data-dock-item='notifications']"), { text: "99+", pill: true })
})

test("N3 Settings has Extensions, Skills and Slices sections, each showing its view", async t => {
  const shell = await start(t)
  await shell.openRoom()
  await shell.click("[data-dock-item='settings']")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 50)) })
  assert.deepEqual([...shell.doc.querySelectorAll<HTMLElement>("[data-focused='true'] [data-settings-section]")].map(row => row.dataset.settingsSection), ["about", "appearance", "notification-settings", "machines", "updates", "apps", "accounts", "dictation", "archived", "addresses", "extensions", "skills", "slices"])
  await shell.click("[data-focused='true'] [data-settings-section='extensions']")
  assert.ok(shell.doc.querySelector("[data-focused='true'] [data-settings-program='extensions'] [data-extensions-window]"))
  assert.ok(shell.doc.querySelector("[data-focused='true'] [data-settings-program='extensions'] select[aria-label='Machine']") === null, "Settings has no machine picker: Extensions shows the machine selected in the top bar")
  await shell.click("[data-focused='true'] [data-settings-section='skills']")
  assert.ok(shell.doc.querySelector("[data-focused='true'] [data-settings-program='skills'] [data-skills-window]"))
  await shell.click("[data-focused='true'] [data-settings-section='slices']")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 50)) })
  assert.ok(shell.doc.querySelector("[data-focused='true'] [data-settings-program='slices'] [data-slices-window]"))
  assert.doesNotMatch(shell.doc.querySelector("[data-settings-program='slices']")!.textContent!, /Placeholder/)
  assert.ok(shell.doc.querySelector("[data-dock-item='extensions'], [data-dock-item='skills'], [data-dock-item='slices'], [data-desktop-builtin='extensions'], [data-desktop-builtin='skills'], [data-desktop-builtin='slices']") === null, "none of them is a tile any more")
})

test("N3 Settings reopens at Extensions, Skills or Slices, after closing it and after a reload", async t => {
  const storage = memoryStorage()
  const openSettings = async (shell: Shell) => {
    await shell.click("[data-dock-item='settings']")
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 50)) })
  }
  const current = (shell: Shell) => shell.doc.querySelector<HTMLElement>("[data-focused='true'] [data-settings-section][aria-current='true']")?.dataset.settingsSection
  for (const section of ["extensions", "skills", "slices"]) {
    const shell = await start(t, { storage })
    await openSettings(shell)
    await shell.click(`[data-focused='true'] [data-settings-section='${section}']`)
    await shell.click("[data-focused='true'] [data-action='close-window']")
    await openSettings(shell)
    assert.equal(current(shell), section, `Settings reopens at ${section}`)
    await shell.dispose()
    const reloaded = await start(t, { storage })
    await openSettings(reloaded)
    assert.equal(current(reloaded), section, `${section} survives a reload`)
    await reloaded.dispose()
  }
})

test("N4 the Room window's gear removes the Room from favorites and adds it back, and the Desktop's favourite tile follows", async t => {
  const shell = await start(t)
  await shell.openRoom()
  const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  const pinned = () => shell.kernel.requests.filter(request => "SetRoomPinned" in request).map(request => (request.SetRoomPinned as { pinned: boolean }).pinned)
  await shell.click("[data-focused='true'] [data-action='room-settings']")
  assert.deepEqual(shell.text(".room-window-settings-menu [role='menuitem']"), ["Remove from favorites", "Edit name", "Archive", "Delete"])
  await shell.click(".room-window-settings-menu [data-room-settings-action='favorite']")
  await settle()
  assert.deepEqual(pinned(), [false], "the machine keeps the star")
  assert.ok(shell.doc.querySelector(".room-window-settings-menu") === null, "choosing it closes the menu")
  assert.ok(shell.doc.querySelector("[data-desktop-tile-key='room:k1:room-1']") === null, "no favourite tile any more")
  await shell.click("[data-focused='true'] [data-action='room-settings']")
  assert.equal(shell.text(".room-window-settings-menu [data-room-settings-action='favorite']")[0], "Add to favorites")
  await shell.click(".room-window-settings-menu [data-room-settings-action='favorite']")
  await settle()
  assert.deepEqual(pinned(), [false, true])
  assert.ok(shell.doc.querySelector("[data-desktop-tile-key='room:k1:room-1']"), "the Desktop shows the favourite again")
})

test("the phone's Dock choices survive rotation without changing the desktop Dock", async t => {
  const storage = memoryStorage()
  const screenSize = (width: number, height: number, touch = false) => ({ doc }: { doc: Document }) => {
    const win = doc.defaultView!
    Object.defineProperties(win.screen, { width: { value: width }, height: { value: height } })
    const media = win.matchMedia.bind(win)
    win.matchMedia = query => query === "(pointer: coarse)" ? { ...media(query), matches: touch } : media(query)
  }
  const phone = await start(t, { storage, compact: true, beforeStart: screenSize(390, 844, true) })
  await contextMenu(phone, "[data-desktop-builtin='machines']")
  await phone.click("[data-action='tile-keep']")
  assert.ok(kept(phone).includes("machines"))
  await contextMenu(phone, "[data-dock-item='machines']")
  const earlier = [...phone.doc.querySelectorAll<HTMLButtonElement>(".dock-tile-menu [role=menuitem]")].find(button => button.textContent === "Move earlier")
  assert.ok(earlier)
  const originalIndex = kept(phone).indexOf("machines")
  await act(async () => earlier.click())
  const order = kept(phone)
  assert.equal(order.indexOf("machines"), originalIndex - 1)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  await phone.dispose()
  const rotated = await start(t, { storage, beforeStart: screenSize(844, 390, true) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  assert.deepEqual(kept(rotated), order)
  await rotated.dispose()
  const desktopStorage = memoryStorage()
  // Even if saved phone orders are present in the person document, a desktop browser keeps its desktop order.
  const phoneCopy = await storage.personDoc.read("person-1")
  if (phoneCopy) await desktopStorage.personDoc.update("person-1", () => ({ ...phoneCopy, replica: "00000000000000d9" }))
  const desktop = await start(t, { storage: desktopStorage, beforeStart: screenSize(1440, 900) })
  assert.ok(!kept(desktop).includes("machines"), "the desktop retains its original Dock")
  const desktopOrder = kept(desktop)
  await desktop.dispose()
  const shortDisplay = await start(t, { storage: desktopStorage, beforeStart: screenSize(1280, 600, true) })
  assert.deepEqual(kept(shortDisplay), desktopOrder)
  await shortDisplay.dispose()
  const rotatedWithMouse = await start(t, { storage, beforeStart: screenSize(844, 390, false) })
  assert.deepEqual(kept(rotatedWithMouse), order)
})

for (const idle of [0, 1]) {
  test(`row 1071 / row 1113: idle Start shows the agent mark instead of an empty square and opens the agents menu with ${idle} idle agents`, async t => {
    const shell = await start(t, { beforeStart: ({ kernel }) => {
      kernel.unread = false
      if (!idle) kernel.removedIds.add("agent-1")
    } })
    const button = shell.doc.querySelector("[data-dock-start]")!
    assert.equal(button.querySelectorAll(".dock-totals [data-total]").length, 0)
    assert.ok(button.querySelector(".dock-totals > .icon-agent"), "shows the agent mark when no non-idle counts are shown")
    assert.equal(button.getAttribute("aria-label"), `Agents: 0 working, 0 waiting, 0 blocked, 0 done, ${idle} idle`)
    await shell.click("[data-dock-start]")
    assert.ok(shell.doc.querySelector("[data-agents-panel]"))
  })
}

test("Phone opens directly from the dock and shows its open mark", async t => {
  const shell = await start(t)
  await act(async () => {
    shell.data.put(phoneStatusResource, shell.kernel.kernelId, undefined, { voice_capable: true, open_calls: [], missed_count: 0 })
  })
  assert.ok(shell.doc.querySelector("[data-dock-item='phone']"), "Phone is in the dock")
  await shell.click("[data-dock-item='phone']")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  assert.equal(shell.text("[data-focused='true'] .window-title")[0], "Phone")
  assert.ok(shell.doc.querySelector("[data-dock-item='phone'] .dock-open-mark"), "Phone shows its open mark when open")
})

test("row 1401: Desktop Settings tile and phone dock Settings icon open Settings directly without the account dropdown", async t => {
  // 1. Desktop tile opens Settings directly on desktop too (never the account dropdown), and cannot be duplicated into kept.
  const desktop = await start(t)
  const desktopTile = desktop.doc.querySelector<HTMLElement>("[data-desktop-builtin='settings']")
  assert.ok(desktopTile, "Settings icon is on the Desktop")
  assert.equal(desktopTile.dataset.kept, "true", "Settings tile reports already kept in dock")
  await contextMenu(desktop, "[data-desktop-builtin='settings']")
  assert.deepEqual(desktop.text(".dock-tile-menu [role='menuitem']"), ["Open"], "Settings tile menu never offers Keep or Remove")
  await desktop.click("[data-desktop-builtin='settings']")
  assert.ok(desktop.doc.querySelector(".account-menu") === null, "Desktop Settings tile opens Settings directly without dropdown")
  assert.ok(desktop.doc.querySelector("[data-settings-window]"), "Settings window opens from Desktop tile")
  await desktop.dispose()

  // 2. Phone dock pins Settings beside Start in .dock-bottom and both Desktop & dock tiles open Settings directly.
  const phone = await start(t, { compact: true })
  assert.deepEqual(
    [...phone.doc.querySelectorAll<HTMLElement>(".dock-bottom [data-dock-item], .dock-bottom [data-dock-start]")].map(tile => tile.dataset.dockItem ?? "start"),
    ["settings", "start"],
    "Settings is pinned beside Start in phone dock-bottom instead of buried at the end of dock-kept",
  )
  assert.ok(phone.doc.querySelector("[data-dock-kept] [data-dock-item='settings']") === null, "Settings is not duplicated in dock-kept")
  const dockBtn = phone.doc.querySelector<HTMLButtonElement>("[data-dock-item='settings']")!
  assert.equal(dockBtn.getAttribute("aria-haspopup"), null, "phone dock Settings button is direct open, not a menu trigger")
  await phone.click("[data-dock-item='settings']")
  assert.ok(phone.doc.querySelector(".account-menu") === null, "phone dock Settings never opens AccountMenu dropdown")
  assert.ok(phone.doc.querySelector("[data-settings-window]"), "Settings window opens directly in one tap from phone dock")
  // Row 1402: Cloud Account & Log out live on the phone Desk top bar, never inside Settings.
  assert.ok(phone.doc.querySelector("[data-settings-group='account']") === null, "phone Settings has no Cloud Account section")
  assert.ok(phone.doc.querySelector("[data-settings-account-profile]") === null, "phone Settings has no Cloud Account profile row")

  await phone.click(".phone-window-title")
  await phone.click(".phone-switcher-surface")
  assert.ok(!phone.doc.querySelector(".phone-bar [data-action='account-menu']"))
  await phone.click("[data-desktop-builtin='settings']")
  assert.ok(phone.doc.querySelector(".account-menu") === null, "phone Desktop Settings tile never opens AccountMenu dropdown")
  assert.ok(phone.doc.querySelector("[data-settings-window]"), "phone Desktop Settings tile opens Settings directly")
  await phone.dispose()

  // 3. Compact self-hosted / local Desktop (no Cloud account extension) shows no Account icon in the top bar or Settings.
  const localCompact = await start(t, { compact: true })
  assert.ok(localCompact.doc.querySelector("[data-action='account-menu']") === null, "no top-bar Account icon without Cloud extension")
  await localCompact.click("[data-dock-item='settings']")
  assert.ok(localCompact.doc.querySelector("[data-settings-window]"))
  assert.ok(localCompact.doc.querySelector("[data-settings-group='account']") === null, "no Account section in Settings")
})
