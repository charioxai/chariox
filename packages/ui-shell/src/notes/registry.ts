// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import type { NoteAnchor, NoteBox, NoteWindow } from "@chariox/kernel-client/notes"
import type { NoteSource } from "@chariox/terminal-domain"
export type NativeSelection = {anchor: NoteAnchor; box_css: NoteBox | null}
export type NoteSurface = {
  /** Source kernel; the destination prompt can retain a different Room client. */
  client?: UserAppKernelClient
  /** Where the selected text lives, for the agent. */
  source?: NoteSource
  window: NoteWindow; page: {width: number; height: number}; rendered: NoteBox | null
  selection?: () => Promise<NativeSelection | null>
  /** An applied kernel mirror can rule out a native text selection. */
  hasSelection?: boolean
  /** Order a fresh kernel capture after this surface's released user input. */
  settleSelection?: () => Promise<void>
}
const targets = new Map<Element, () => NoteSurface | null>()
const selectionListeners = new Set<(hasSelection?: boolean) => void>()
const surfaceListeners = new Set<() => void>()
export function hasNoteSurfaces(): boolean { return targets.size > 0 }
export function subscribeNoteSurfaces(listener: () => void): () => void {
  surfaceListeners.add(listener)
  return () => { surfaceListeners.delete(listener) }
}
export function subscribeNoteSelection(listener: (hasSelection?: boolean) => void): () => void {
  selectionListeners.add(listener)
  return () => { selectionListeners.delete(listener) }
}
/** An applied kernel observation can retire or wake a selection without waiting for the 1 s poll. */
export function notifyNoteSelectionChanged(hasSelection?: boolean): void { for (const listener of selectionListeners) listener(hasSelection) }
export function registerNoteSurface(element: Element, read: () => NoteSurface | null): () => void {
  targets.set(element, read)
  for (const listener of surfaceListeners) listener()
  return () => {
    if (targets.get(element) === read) {
      targets.delete(element)
      for (const listener of surfaceListeners) listener()
    }
  }
}
export function visibleNoteSurfaces(): {element: Element; surface: NoteSurface}[] {
  const result: {element: Element; surface: NoteSurface}[] = []
  for (const [element,read] of targets) {
    if (!element.isConnected) continue
    const style = getComputedStyle(element)
    if (style.display === "none" || style.visibility === "hidden" || style.visibility === "collapse") continue
    const surface=read(), rect=element.getBoundingClientRect()
    if (!surface || rect.width<=0 || rect.height<=0) continue
    const x = rect.left ?? rect.x, y = rect.top ?? rect.y
    const left = Math.max(0, x), right = Math.min(innerWidth, x + rect.width)
    const topEdge = Math.max(0, y), bottom = Math.min(innerHeight, y + rect.height)
    if (right <= left || bottom <= topEdge) continue
    const top=document.elementFromPoint(Math.min(innerWidth-1,(left+right)/2),Math.min(innerHeight-1,(topEdge+bottom)/2))
    if(top && !top.closest("[data-notes-overlay]") && !element.contains(top) && !top.contains(element))continue
    result.push({element,surface})
  }
  return result
}
