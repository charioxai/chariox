import type { CliRenderer, ScrollBoxRenderable } from "@opentui/core"

/** The room list view marks its highlighted row, so the scroll box can keep it on screen. */
const focusedRowId = "waiting-room-focused-row"
export const waitingRoomFocusedRowId = focusedRowId

/** Which room list row a marked renderable shows, so a rebuild of the same selection can be told from a new one. */
const rowKeys = new WeakMap<object, string>()
export const waitingRoomRowKeys = rowKeys

/** Scrolls the least that brings the highlighted room list row into the viewport; call it once the layout is current. */
function scrollFocusIntoView(scrollbox: ScrollBoxRenderable): void {
  const row = scrollbox.content.findDescendantById(focusedRowId)
  if (!row) return
  const top = row.y - scrollbox.content.y
  const bottom = top + row.height
  const visible = scrollbox.viewport.height
  // Rows of the first screenful show the view from its top, with the header art.
  if (bottom <= visible) scrollbox.scrollTo(0)
  else if (top < scrollbox.scrollTop) scrollbox.scrollTo(top)
  else if (bottom > scrollbox.scrollTop + visible) scrollbox.scrollTo(bottom - visible)
}

export function scrollWaitingRoomFocusIntoView(scrollbox: ScrollBoxRenderable): void {
  scrollFocusIntoView(scrollbox)
}

const pending = new WeakMap<CliRenderer, () => void>()
// What each scroll box last followed: a rebuild that changes neither the selection nor the viewport leaves the person's own scrolling alone.
const followed = new WeakMap<ScrollBoxRenderable, { readonly row: string | undefined; readonly height: number }>()

/** Follows the highlight after the next frame, when the rebuilt view has its layout. It acts on a new selection, a first draw or a changed viewport, not on a refresh of the same view. */
export function followWaitingRoomFocus(renderer: CliRenderer, scrollbox: () => ScrollBoxRenderable | undefined): void {
  pending.get(renderer)?.()
  const stop = () => {
    renderer.removePostProcessFn(afterLayout)
    pending.delete(renderer)
  }
  const afterLayout = () => {
    stop()
    const box = scrollbox()
    if (!box) return
    const row = box.content.findDescendantById(focusedRowId)
    const now = { row: row ? rowKeys.get(row) : undefined, height: box.viewport.height }
    const last = followed.get(box)
    followed.set(box, now)
    if (last && last.row === now.row && last.height === now.height) return
    const before = box.scrollTop
    scrollFocusIntoView(box)
    if (box.scrollTop !== before) renderer.requestRender()
  }
  pending.set(renderer, stop)
  renderer.addPostProcessFn(afterLayout)
}
