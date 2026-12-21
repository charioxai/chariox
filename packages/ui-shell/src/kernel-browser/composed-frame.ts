// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 652: what a Browser display presents, drawn by its compositor (the video frame plus an active repair overlay), keyed by
// the display's canvas. The canvas alone is only the repair overlay, cleared while video plays.
type Draw = (context: CanvasRenderingContext2D) => void
const drawers = new WeakMap<HTMLCanvasElement, Draw>()

export function registerComposedFrame(canvas: HTMLCanvasElement, draw: Draw): () => void {
  drawers.set(canvas, draw)
  return () => { if (drawers.get(canvas) === draw) drawers.delete(canvas) }
}

export const composedFrame = (canvas: HTMLCanvasElement): Draw | null => drawers.get(canvas) ?? null
