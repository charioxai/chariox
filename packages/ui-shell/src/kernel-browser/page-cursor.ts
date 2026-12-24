// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { browserInputPoint, type BrowserViewport } from "./input.js"

/** (protocol 920): the cursor the page shows at a point is read from the kernel for what the viewer shows as
 * video. One read is in flight; a newer point replaces a waiting one, and a cursor arriving after the pointer moved on
 * or left is not shown. */
export function newestCursor(read: (x: number, y: number) => Promise<string>, show: (cursor: string) => void): { ask(x: number, y: number): void; clear(): void; close(): void } {
  let waiting: { x: number; y: number } | null = null, reading = false, closed = false, epoch = 0
  const pump = async () => {
    if (reading) return
    reading = true
    try {
      while (waiting && !closed) {
        const at = waiting, gen = epoch; waiting = null
        let cursor: string | null = null
        try {
          cursor = await read(at.x, at.y)
        } catch {
          cursor = null
        }
        if (cursor && !waiting && !closed && gen === epoch) show(cursor)
      }
    } finally { reading = false }
  }
  return {
    ask(x, y) { if (closed) return; waiting = { x, y }; void pump() },
    clear() { epoch++; waiting = null; if (!closed) show("") },
    close() { closed = true; epoch++; waiting = null },
  }
}

const CURSOR_COALESCE_MS = 12

/** Over the page's video (whole page, navigation preview) the viewer shows that cursor. */
export function bindPageCursor(canvas: HTMLCanvasElement, read: (x: number, y: number) => Promise<string>, viewport: () => BrowserViewport | null): () => void {
  const newest = newestCursor(read, cursor => { canvas.style.cursor = cursor })
  let timer: ReturnType<typeof setTimeout> | undefined
  let pending: { x: number; y: number } | null = null
  const cancelPending = () => { if (timer !== undefined) { clearTimeout(timer); timer = undefined }; pending = null }
  const move = (event: PointerEvent) => {
    if (event.pointerType === "touch" || event.buttons || !event.isTrusted) return
    const page = viewport(), at = page ? browserInputPoint(canvas.getBoundingClientRect(), event.clientX, event.clientY, page) : null
    if (!at) { cancelPending(); newest.clear(); return }
    pending = at
    if (timer === undefined) timer = setTimeout(() => { timer = undefined; const next = pending; pending = null; if (next) newest.ask(next.x, next.y) }, CURSOR_COALESCE_MS)
  }
  const leave = (event: PointerEvent) => {
    if (event.pointerType === "touch") return
    cancelPending()
    newest.clear()
  }
  canvas.addEventListener("pointermove", move, { passive: true })
  canvas.addEventListener("pointerdown", cancelPending, { passive: true })
  canvas.addEventListener("pointerleave", leave, { passive: true })
  canvas.addEventListener("pointercancel", leave)
  return () => {
    cancelPending()
    newest.close()
    canvas.removeEventListener("pointermove", move)
    canvas.removeEventListener("pointerdown", cancelPending)
    canvas.removeEventListener("pointerleave", leave)
    canvas.removeEventListener("pointercancel", leave)
    canvas.style.cursor = ""
  }
}
