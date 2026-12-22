// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Where the scrollers of an open window stand. Every window records it from the first paint; the previews, which load on their first use, read it.
export const rememberedScrollOffsets = new WeakMap<Element, { readonly top: number; readonly left: number }>()
export const trackedScrollRoots = new WeakSet<Element>()

/** Mark a window frame whose capture scroll listener feeds `rememberWindowScrollOffset` so previews avoid probing off-screen `content-visibility: auto` descendants. */
export function markWindowScrollTracked(root: Element): void {
  trackedScrollRoots.add(root)
}

export function storeScrollOffset(element: Element, top: number, left: number): boolean {
  if (top !== 0 || left !== 0) {
    rememberedScrollOffsets.set(element, { top, left })
    return true
  }
  rememberedScrollOffsets.delete(element)
  return false
}

/** Record a visible element's scroll offsets so hidden window previews restore them without forcing layout. */
export function rememberWindowScrollOffset(element: Element): void {
  storeScrollOffset(element, element.scrollTop, element.scrollLeft)
}
