// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Commands for a Room's pane strip, sent from outside the Room window (keyboard shortcuts) to the Room that has the focus.
// The shell hands a command to the Room's root element; the Room runs it on its own strip.
import { useEffect, type RefObject } from "react"

export const roomPaneCommands = [
  "focusLeft", "focusRight", "focusAbove", "focusBelow", "cycleWidth", "moveLeft", "moveRight", "stackLeft", "stackRight", "hide", "newPane", "overview", "fullScreen",
  "togglePanel", "collapsePanel", "expandPanel", "carrySelected", "retrySetup", "dismissSetup",
] as const

export type RoomPaneCommand = (typeof roomPaneCommands)[number]

const eventName = "room-pane-command"

/** Runs a command on the Room under `scope`, if there is one. */
export function sendRoomPaneCommand(scope: ParentNode | null, command: RoomPaneCommand): void {
  const room = scope?.querySelector<HTMLElement>("[data-room-window]")
  if (room) room.dispatchEvent(new (room.ownerDocument.defaultView!.CustomEvent)<RoomPaneCommand>(eventName, { detail: command }))
}

export function useRoomPaneCommands(root: RefObject<HTMLElement | null>, run: (command: RoomPaneCommand) => void): void {
  useEffect(() => {
    const element = root.current
    if (!element) return
    const listener = (event: Event) => run((event as CustomEvent<RoomPaneCommand>).detail)
    element.addEventListener(eventName, listener)
    return () => element.removeEventListener(eventName, listener)
  })
}
