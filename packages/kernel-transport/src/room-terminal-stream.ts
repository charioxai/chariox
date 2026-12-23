// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import type { RoomTerminalSummary } from "@chariox/kernel-client/room-terminal-types"

/** A page of output the kernel pushed on a Room terminal's stream: the bytes after the view's offset, and the terminal's summary when it changed. */
export type RoomTerminalPush = {
  readonly data: Uint8Array
  readonly nextOffset: number
  /** The kernel no longer holds the view's offset: the view rebuilds from a snapshot. */
  readonly gap: boolean
  readonly terminal?: RoomTerminalSummary
}

/** What a followed terminal's view takes: each page of output, drawn in order, and the Room's terminals when they change. */
export type RoomTerminalStreamHandlers = {
  readonly output: (push: RoomTerminalPush) => Promise<void>
  /** The Room's terminals, and the machines the kernel could not ask for them (their terminals may exist and are not listed). */
  readonly terminals: (terminals: readonly RoomTerminalSummary[], unavailable: readonly { readonly host_agent: string; readonly message: string }[]) => void
}

/** `ended` settles when the stream stops: it resolves after the kernel's last page (the terminal ended, or a gap) or `stop()`, and rejects when the link or the kernel lost it. */
export type RoomTerminalFollow = { readonly ended: Promise<void>; stop(): void }
