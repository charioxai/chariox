// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Commands for a Room's Terminal view, sent from the shell's UI actions to the focused Room's terminal tabs.
import { useEffect, type RefObject } from "react"

export type RoomTerminalCommand =
  | { readonly kind: "new" }
  | { readonly kind: "select"; readonly terminal: string }
  | { readonly kind: "close"; readonly terminal?: string; readonly force?: boolean }
  | { readonly kind: "retry" }

/** What the Terminal view did with a command: done, or why it could not, in words the agent can act on. */
export type RoomTerminalResult = { readonly done: true } | { readonly done: false; readonly code: string; readonly message: string }

interface RoomTerminalEnvelope { readonly command: RoomTerminalCommand; result: RoomTerminalResult | null }

const eventName = "room-terminal-command"

/** Runs a terminal command on the Room Terminal view under `scope`; null when no Terminal view is open there. */
export function sendRoomTerminalCommand(scope: ParentNode | null, command: RoomTerminalCommand): RoomTerminalResult | null {
  const host = scope?.querySelector<HTMLElement>("[data-room-terminal]")
  if (!host) return null
  const detail: RoomTerminalEnvelope = { command, result: null }
  host.dispatchEvent(new (host.ownerDocument.defaultView!.CustomEvent)<RoomTerminalEnvelope>(eventName, { detail }))
  return detail.result ?? { done: false, code: "not_applicable", message: "The Room's Terminal view did not take the command" }
}

export function useRoomTerminalCommands(root: RefObject<HTMLElement | null>, run: (command: RoomTerminalCommand) => RoomTerminalResult): void {
  useEffect(() => {
    const element = root.current
    if (!element) return
    const listener = (event: Event) => { const detail = (event as CustomEvent<RoomTerminalEnvelope>).detail; detail.result = run(detail.command) }
    element.addEventListener(eventName, listener)
    return () => element.removeEventListener(eventName, listener)
  })
}
