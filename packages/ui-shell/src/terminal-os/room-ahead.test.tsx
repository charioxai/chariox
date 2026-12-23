// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act, useEffect } from "react"
import { createRoot } from "react-dom/client"
import type { OutlineKernel } from "@chariox/terminal-domain"
import { activeDesk, closeWindow, initialShellState, openOrRevealRoomWindow, type ShellState, type WindowTab } from "@chariox/terminal-os-model"
import { Desktop } from "./desktop.js"
import { likelyRooms, roomTab, useRoomsAhead } from "./room-ahead.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
const room = (id: string) => roomTab({ kernelId: "k" as never, sessionId: id, title: id })
const outline = [{ id: "k", projects: [{ rooms: ["a", "b", "c", "d"].map(id => ({ room: { id, title: id } })) }] }] as unknown as readonly OutlineKernel[]
const roomsOf = (tabs: readonly WindowTab[]) => tabs.map(tab => tab.roomId)

test("the likely Rooms are the open ones used last, then the first without a window", () => {
  let state = initialShellState()
  assert.deepEqual(roomsOf(likelyRooms(state, outline)), ["a", "b"])
  state = openOrRevealRoomWindow(state, room("c"))
  assert.deepEqual(roomsOf(likelyRooms(state, outline)), ["c", "a"])
  for (const id of ["a", "b"]) state = openOrRevealRoomWindow(state, room(id))
  assert.deepEqual(roomsOf(likelyRooms(state, outline)), ["b", "a"])
})

function mount(t: TestContext) {
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  return { host, draw: (part: React.ReactNode) => act(async () => root.render(part)) }
}

test("opening a Room built ahead shows that same window", async t => {
  const { host, draw } = mount(t)
  const built: string[] = []
  const Room = ({ id }: { readonly id: string }) => { useEffect(() => { built.push(id) }, [id]); return <p>{id}</p> }
  const desktop = (state: ShellState, ahead: readonly WindowTab[], compact = true) => <Desktop ahead={ahead} desk={activeDesk(state)} active compact={compact}
    favorites={{ projects: [], rooms: [], ordered: [] }} favoriteActions={{} as never} apps={[]} openApp={() => {}} builtins={{ kept: [], badges: {}, open: () => {}, menu: () => {}, beginDrag: () => {} }}
    actions={{} as never} renderTab={tab => <Room key={tab.id} id={String(tab.roomId)} />} tabStatus={() => null} tabLabel={() => ""} />
  const windows = () => [...host.querySelectorAll<HTMLElement>(".window-frame")]
  const before = initialShellState()
  await draw(desktop(before, [room("a")]))
  const [ahead] = windows()
  assert.deepEqual([windows().length, ahead?.hidden, built], [1, true, ["a"]], "built, and out of sight")
  const opened = openOrRevealRoomWindow(before, room("a"))
  await draw(desktop(opened, [room("a")]))
  assert.equal(windows()[0], ahead)
  assert.deepEqual([windows().length, ahead!.hidden, built], [1, false, ["a"]], "shown, not built again")
  await draw(desktop(before, []))
  assert.equal(windows().length, 0, "a Room nobody opened goes again")
  const numbered = { ...room("b"), id: "window-1" }
  await draw(desktop(closeWindow(openOrRevealRoomWindow(before, numbered), "window-1"), [numbered]))
  assert.equal(windows().length, 0, "a closed window with a number is not kept: the number can go to another Room")
})

test("Rooms are built one after another while the list is open, and none on a wide screen", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const { draw } = mount(t)
  let ahead: readonly WindowTab[] = []
  const Shell = ({ enabled, listOpen }: { readonly enabled: boolean; readonly listOpen: boolean }) => { ahead = useRoomsAhead(enabled, listOpen, () => [room("a"), room("b")]); return null }
  const pass = (ms: number) => act(async () => t.mock.timers.tick(ms))
  await draw(<Shell enabled listOpen={false} />)
  await draw(<Shell enabled listOpen />)
  assert.deepEqual(roomsOf(ahead), [])
  await pass(300)
  assert.deepEqual(roomsOf(ahead), ["a"])
  await pass(300)
  assert.deepEqual(roomsOf(ahead), ["a", "b"])
  await draw(<Shell enabled listOpen={false} />)
  await pass(14_999)
  assert.deepEqual(roomsOf(ahead), ["a", "b"])
  await pass(1)
  assert.deepEqual(roomsOf(ahead), [])
  await draw(<Shell enabled={false} listOpen />)
  await pass(1_000)
  assert.deepEqual(roomsOf(ahead), [])
})
