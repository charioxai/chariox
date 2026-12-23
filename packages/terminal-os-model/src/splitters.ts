// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Pointer drags that resize the Sidebar and the Room's split views.

const clamp = (value: number, minimum: number, maximum: number) => Math.max(minimum, Math.min(maximum, value))

export function splitPercentFromDrag({ startPercent, startPointer, currentPointer, trackSize }: { startPercent: number; startPointer: number; currentPointer: number; trackSize: number }): number {
  if (trackSize <= 0) return startPercent
  return clamp(startPercent + ((currentPointer - startPointer) / trackSize) * 100, 24, 76)
}

export function widthFromDrag({ startWidth, startPointer, currentPointer, minimum, maximum }: { startWidth: number; startPointer: number; currentPointer: number; minimum: number; maximum: number }): number {
  return clamp(startWidth + currentPointer - startPointer, minimum, Math.max(minimum, maximum))
}

export function workspaceSplitFromDrag({
  startPercent,
  startPointer,
  currentPointer,
  trackSize,
  minimumSize,
  relatedSide,
  collapseOvershoot = 32,
}: {
  startPercent: number
  startPointer: number
  currentPointer: number
  trackSize: number
  minimumSize: number
  relatedSide: "first" | "second"
  collapseOvershoot?: number
}): { percent: number; collapse: boolean } {
  if (trackSize <= 0) return { percent: startPercent, collapse: false }
  const minimum = Math.min(minimumSize, Math.max(72, (trackSize - 7) / 2))
  const maximum = Math.max(minimum, trackSize - minimum - 7)
  const rawSize = (startPercent / 100) * trackSize + currentPointer - startPointer
  return {
    percent: (clamp(rawSize, minimum, maximum) / trackSize) * 100,
    collapse: relatedSide === "first" ? rawSize < minimum - collapseOvershoot : rawSize > maximum + collapseOvershoot,
  }
}
