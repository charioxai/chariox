// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { startTransition, useEffect, useRef, useState } from "react"
import type { OutlineKernel } from "@chariox/terminal-domain"
import { activeDesk, activeTabForFrame, type ShellState, type WindowFrame, type WindowTab } from "@chariox/terminal-os-model"
import type { RoomLaunch } from "./prepared-rooms.js"

/** The Room a person comes from and the one before it: going back and forth between two is the common case. */
const roomsAhead = 2
/** Lets the Rooms list finish appearing first, and leaves a pause between the two. */
const stepMs = 300
/** How long they stay once the list is closed. */
const keptMs = 15_000
const none: readonly WindowTab[] = []

const roomWindowId = (kernelId: unknown, roomId: unknown) => `room:${String(kernelId)}:${String(roomId)}`

/** The window a Room opens in. Its id comes from the Room, so the window built ahead is the one a tap then opens. */
export const roomTab = (room: RoomLaunch): WindowTab => ({ id: roomWindowId(room.kernelId, room.sessionId), title: room.title, kind: "room", kernel: room.kernelId, roomId: room.sessionId })

/** The Rooms a tap in the Rooms list will most likely open: the open ones used last, then the first ones without a window. */
export function likelyRooms(state: ShellState, outline: readonly OutlineKernel[]): readonly WindowTab[] {
  const open = activeDesk(state).windows.filter(frame => activeTabForFrame(frame).kind === "room").sort((a, b) => (b.z ?? 0) - (a.z ?? 0))
  const shown = new Set(open.map(activeTabForFrame).map(tab => `${String(tab.kernel)}\n${String(tab.roomId)}`))
  const closed = outline.flatMap(kernel => kernel.projects.flatMap(project => project.rooms
    .filter(entry => !shown.has(`${kernel.id}\n${entry.room.id}`))
    .map(entry => roomTab({ kernelId: kernel.id, sessionId: entry.room.id, title: entry.room.title }))))
  return [...open, ...closed].slice(0, roomsAhead)
}

/** The windows to draw for Rooms built ahead that have none. A numbered id is left out: once its window closes, another Room can get the number. */
export const windowsAhead = (windows: readonly WindowFrame[], ahead: readonly WindowTab[]): readonly WindowFrame[] =>
  ahead.filter(tab => tab.id === roomWindowId(tab.kernel, tab.roomId) && !windows.some(frame => frame.id === tab.id))

/**
 * On the phone, the Rooms a tap in the Rooms list will most likely open are built out of sight, in small steps, while the list is on
 * screen. Building a Room is the largest single drawing there is; inside the tap it freezes the page.
 */
export function useRoomsAhead(enabled: boolean, listOpen: boolean, rooms: () => readonly WindowTab[]): readonly WindowTab[] {
  const [ahead, setAhead] = useState(none)
  const roomsRef = useRef(rooms)
  roomsRef.current = rooms
  useEffect(() => {
    if (!enabled) return
    if (!listOpen) {
      const timer = setTimeout(() => setAhead(none), keptMs)
      return () => clearTimeout(timer)
    }
    const likely = roomsRef.current()
    let timer: ReturnType<typeof setTimeout> | undefined
    const build = (count: number) => {
      if (count > likely.length) return
      timer = setTimeout(() => { startTransition(() => setAhead(likely.slice(0, count))); build(count + 1) }, stepMs)
    }
    build(1)
    return () => clearTimeout(timer)
  }, [enabled, listOpen])
  return enabled ? ahead : none
}
