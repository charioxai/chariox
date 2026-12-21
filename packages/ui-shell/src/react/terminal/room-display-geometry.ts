// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export type RoomDisplaySize = { readonly width: number; readonly height: number }

// The canvas paints with object-fit: contain. Input and actor pointers must use
// that painted rectangle, and only a frame compatible with the Room viewport.
export function roomDisplayGeometry(
  panel: RoomDisplaySize,
  frame: RoomDisplaySize,
  viewport: RoomDisplaySize,
  anchor: "center" | "top" = "center",
): { readonly left: number; readonly top: number; readonly width: number; readonly height: number } | null {
  if (!Number.isFinite(panel.width) || !Number.isFinite(panel.height) || panel.width <= 0 || panel.height <= 0) return null
  for (const size of [frame, viewport]) {
    if (!Number.isSafeInteger(size.width) || !Number.isSafeInteger(size.height) || size.width <= 0 || size.height <= 0) return null
  }
  const horizontal = frame.width * viewport.height
  const vertical = frame.height * viewport.width
  if (!Number.isSafeInteger(horizontal) || !Number.isSafeInteger(vertical) || horizontal !== vertical) return null
  const scale = Math.min(panel.width / frame.width, panel.height / frame.height)
  const width = frame.width * scale
  const height = frame.height * scale
  return { left: (panel.width - width) / 2, top: anchor === "top" ? 0 : (panel.height - height) / 2, width, height }
}
