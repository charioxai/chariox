// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { deferredChunk } from "./deferred-chunk.js"
import { loadRoomTerminalEmulator } from "./room-terminal-emulator.js"

/** The Terminal view is its own chunk; `useDeferredChunk` renders it immediately once loaded without React's 300 ms Suspense holdback. */
export const roomTerminalChunk = deferredChunk("room-terminal", () => {
  void loadRoomTerminalEmulator().catch(() => {})
  return import("./room-terminal.js")
})

/** The Terminal view is its own chunk, and so is the emulator it draws with; the Open menu fetches both so choosing the view needs no wait. */
export const loadRoomTerminal = roomTerminalChunk.load

export const loadMachineTerminal = () => loadRoomTerminal().then(module => ({ default: module.MachineTerminal }))

/** Returns the loaded Room Terminal component once its chunk is ready, or undefined while loading/failed. */
export const readyRoomTerminal = () => {
  const state = roomTerminalChunk.state()
  return state === "loading" || state === "failed" ? undefined : state.default
}

export const readyMachineTerminal = () => {
  const state = roomTerminalChunk.state()
  return state === "loading" || state === "failed" ? undefined : state.MachineTerminal
}
