// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What the person sees of the agents using their screen. The shell keeps it in its first paint, so the pill and the pointer have it to
// read before the UI surface that fills it has loaded.
import type { UiAgent } from "@chariox/terminal-domain"

export type UiRect = { readonly left: number; readonly top: number; readonly width: number; readonly height: number }

export interface UiPresence {
  /** The agent's pointer: its tip, in viewport pixels. */
  readonly pointer: { readonly agent: UiAgent; readonly x: number; readonly y: number } | null
  readonly ring: { readonly agent: UiAgent; readonly rect: UiRect } | null
  /** The agents using the screen now, in the order they started. */
  readonly using: readonly UiAgent[]
}

export const noPresence: UiPresence = { pointer: null, ring: null, using: [] }
