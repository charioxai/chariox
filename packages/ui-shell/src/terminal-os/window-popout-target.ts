// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Tiny eager pop-out checks so cold Room first paint skips BroadcastChannel and popout-queue machinery.
import type { ShellState, WindowFrame } from "@chariox/terminal-os-model"

export type WindowPopoutTarget = { readonly source: string; readonly deskId: string; readonly frameId: string }

export function windowPopoutTarget(href: string): WindowPopoutTarget | null {
  const query = new URL(href).searchParams
  const source = query.get("source"), deskId = query.get("desk"), frameId = query.get("popout")
  return source && deskId && frameId ? { source, deskId, frameId } : null
}

/** Whether the window is open in its own browser tab, as the opener's state has it (also after the opener reloaded). */
export const isPoppedOutFrame = (frame: WindowFrame | undefined): boolean =>
  Array.isArray((frame?.popout as { requests?: unknown } | undefined)?.requests)

export function hasPoppedOutWindows(state: ShellState | null): boolean {
  if (!state) return false
  return state.desks.some(desk => desk.windows.some(isPoppedOutFrame))
}

export function popoutSourceId(view: Window, principal: string): { readonly source: string; readonly storageUnavailable: boolean } {
  const key = `chariox-window-popout:${encodeURIComponent(principal)}`
  try {
    const saved = view.sessionStorage.getItem(key)
    if (saved) return { source: saved, storageUnavailable: false }
    const next = crypto.randomUUID()
    view.sessionStorage.setItem(key, next)
    return { source: next, storageUnavailable: false }
  } catch {
    return { source: crypto.randomUUID(), storageUnavailable: true }
  }
}
