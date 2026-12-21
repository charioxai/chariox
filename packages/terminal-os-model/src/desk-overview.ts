// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Desk list operations and the normalised window rectangles the overview draws.

import type { WindowFrame } from "./window-tabs.js"

export interface DeskRef {
  id: string
}

export interface DeskDeletion<D extends DeskRef> {
  desks: readonly D[]
  activeDeskId: string
  deleted: D | null
}

export interface FocusedClose {
  windows: WindowFrame[]
  focusedWindowId: string | null
}

export interface PercentRect {
  left: number
  top: number
  width: number
  height: number
}

export function deskLabel(desks: readonly DeskRef[], deskOrId: string | DeskRef | undefined): string {
  const id = typeof deskOrId === "string" ? deskOrId : deskOrId?.id
  let index = -1
  for (let i = 0; i < desks.length; i += 1) {
    if (desks[i]!.id === id) { index = i; break }
  }
  return `Desk ${Math.max(0, index) + 1}`
}

export function deleteDesk<D extends DeskRef>(desks: readonly D[], deskId: string, activeDeskId: string): DeskDeletion<D> {
  if (desks.length <= 1) return { desks, activeDeskId, deleted: null }
  let index = -1
  for (let i = 0; i < desks.length; i += 1) {
    if (desks[i]!.id === deskId) { index = i; break }
  }
  if (index < 0) return { desks, activeDeskId, deleted: null }
  const nextDesks: D[] = []
  for (let i = 0; i < desks.length; i += 1) {
    if (i !== index) nextDesks.push(desks[i]!)
  }
  const nextActiveDeskId = activeDeskId === deskId ? nextDesks[Math.min(index, nextDesks.length - 1)]!.id : activeDeskId
  return { desks: nextDesks, activeDeskId: nextActiveDeskId, deleted: desks[index]! }
}

export function closeDeskWindow(
  windows: readonly WindowFrame[],
  focusedWindowId: string | null,
  closingId: string,
  isVisible: (window: WindowFrame) => boolean = () => true,
): FocusedClose {
  const remaining: WindowFrame[] = []
  let keepFocus = false
  let nextFocus: WindowFrame | null = null
  let nextFocusZ = -Infinity
  for (let i = 0; i < windows.length; i += 1) {
    const window = windows[i]!
    if (window.id === closingId) continue
    remaining.push(window)
    if (window.minimized || !isVisible(window)) continue
    if (window.id === focusedWindowId) keepFocus = true
    const z = window.z ?? 0
    if (nextFocus === null || z > nextFocusZ) {
      nextFocus = window
      nextFocusZ = z
    }
  }
  return { windows: remaining, focusedWindowId: keepFocus ? focusedWindowId : nextFocus?.id ?? null }
}

export function normalizedFrameRect(frame: WindowFrame, viewport: { width: number; height: number } | undefined): PercentRect {
  if (frame.maximized) return { left: 0, top: 0, width: 100, height: 100 }
  const width = Math.max(1, viewport?.width || 1)
  const height = Math.max(1, viewport?.height || 1)
  return {
    left: ((frame.x ?? 0) / width) * 100,
    top: ((frame.y ?? 0) / height) * 100,
    width: ((frame.w ?? 0) / width) * 100,
    height: ((frame.h ?? 0) / height) * 100,
  }
}
