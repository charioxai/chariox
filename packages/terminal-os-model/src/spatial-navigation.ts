// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Keyboard moves between ordered items.

export function adjacentOrderedId(items: readonly { id: string }[], currentId: string | null | undefined, direction: number): string | null {
  if (!direction) return null
  if (currentId == null) return (direction > 0 ? items[0] : items.at(-1))?.id ?? null
  const index = items.findIndex(item => item.id === currentId)
  return index < 0 ? null : items[index + direction]?.id ?? null
}
