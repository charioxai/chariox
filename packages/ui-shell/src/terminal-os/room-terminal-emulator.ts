// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { RoomTerminalScreen } from "./data/room-terminal-session.js"

declare const __CHARIOX_TERMINAL_EMULATOR_URL__: string | undefined

export type RoomTerminalScrollState = {
  readonly cols: number
  readonly rows: number
  readonly viewportY: number
  readonly atBottom: boolean
}

export type RoomTerminalEmulator = {
  readonly screen: RoomTerminalScreen
  /** Fit the screen to its host; null while the host has no size (a hidden Desk or tab). */
  fit(): { readonly cols: number; readonly rows: number } | null
  focus(): void
  /** Read the colours again from the skin's variables. */
  applyTheme(): void
  /** Current grid dimensions and viewport scroll position for warm reopen restoration. */
  scrollState?(): RoomTerminalScrollState
  restoreScroll?(state: { readonly viewportY: number; readonly atBottom: boolean }): void
  dispose(): void
}

export type RoomTerminalEmulatorHandlers = {
  readonly onInput: (data: Uint8Array) => void
  readonly onResize: (cols: number, rows: number) => void
  readonly initialSize?: { readonly cols: number; readonly rows: number }
}

export type CreateRoomTerminalEmulator = (host: HTMLElement, handlers: RoomTerminalEmulatorHandlers) => RoomTerminalEmulator

let loaded: Promise<CreateRoomTerminalEmulator> | null = null
let resolved: CreateRoomTerminalEmulator | null = null
let injected: CreateRoomTerminalEmulator | null = null

/** Synchronously returns the emulator factory once its chunk has finished loading (or been injected in tests). */
export function cachedRoomTerminalEmulator(): CreateRoomTerminalEmulator | null {
  return injected ?? resolved
}

/** The emulator is its own asset: the page fetches it when the Open menu opens or a Terminal view first renders. */
export function loadRoomTerminalEmulator(): Promise<CreateRoomTerminalEmulator> {
  if (injected) return Promise.resolve(injected)
  if (resolved) return Promise.resolve(resolved)
  const url = typeof __CHARIOX_TERMINAL_EMULATOR_URL__ === "string" ? __CHARIOX_TERMINAL_EMULATOR_URL__ : ""
  if (!url) return Promise.reject(new Error("The terminal emulator asset is missing from this build."))
  loaded ??= (import(/* @vite-ignore */ url) as Promise<{ createRoomTerminalEmulator: CreateRoomTerminalEmulator }>)
    .then(module => { resolved = module.createRoomTerminalEmulator; return module.createRoomTerminalEmulator })
    .catch(error => { loaded = null; throw error })
  return loaded
}

export function setRoomTerminalEmulatorForTests(create: CreateRoomTerminalEmulator | null): void { injected = create }
