// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Pixel geometry from the prototype's carried pane; floating windows use a separate normalized layout.
export interface CarryRect { readonly x: number; readonly y: number; readonly width: number; readonly height: number }
export interface CarryViewport { readonly width: number; readonly height: number }
export function clampCarryRect(rect: CarryRect, viewport: CarryViewport): CarryRect {
  const width = Math.min(Math.max(Math.min(310, viewport.width - 20), rect.width), viewport.width - 20)
  const height = Math.min(Math.max(Math.min(180, viewport.height - 20), rect.height), viewport.height - 20)
  return { width, height, x: Math.max(10, Math.min(viewport.width - width - 10, rect.x)), y: Math.max(10, Math.min(viewport.height - height - 10, rect.y)) }
}
export function placeCarryRect(pointer: { readonly x: number; readonly y: number }, viewport: CarryViewport, size: Pick<CarryRect, "width" | "height"> = { width: 390, height: 180 }): CarryRect {
  const width = Math.min(size.width, viewport.width - 20), height = Math.min(size.height, viewport.height - 20)
  return clampCarryRect({ x: pointer.x + 22 + width <= viewport.width - 10 ? pointer.x + 22 : pointer.x - width - 22, y: pointer.y - 24, width, height }, viewport)
}
export function resizeCarryRect(rect: CarryRect, edge: string, delta: { readonly x: number; readonly y: number }, viewport: CarryViewport): CarryRect {
  let { x, y, width, height } = rect
  const minWidth = Math.min(310, viewport.width - 20), minHeight = Math.min(180, viewport.height - 20)
  if (edge.includes("e")) width = Math.max(minWidth, Math.min(rect.width + delta.x, viewport.width - rect.x - 10))
  if (edge.includes("s")) height = Math.max(minHeight, Math.min(rect.height + delta.y, viewport.height - rect.y - 10))
  if (edge.includes("w")) { x = Math.max(10, Math.min(rect.x + delta.x, rect.x + rect.width - minWidth)); width = rect.width + rect.x - x }
  if (edge.includes("n")) { y = Math.max(10, Math.min(rect.y + delta.y, rect.y + rect.height - minHeight)); height = rect.height + rect.y - y }
  return { x, y, width, height }
}
