// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Window arrangement presets for a Desk and the custom slot grid.

export interface ArrangementPreset {
  readonly id: string
  readonly label: string
  readonly left: number
  readonly right: number
}

export interface Arrangement {
  preset: string | null
  left: number
  right: number
  slots: (string | null)[]
  freeform?: null
}

export const arrangementPresets: readonly ArrangementPreset[] = [
  { id: "freeform", label: "Freeform", left: 0, right: 0 },
  { id: "1-1", label: "One and one", left: 1, right: 1 },
  { id: "1-2", label: "One left, two right", left: 1, right: 2 },
  { id: "2-1", label: "Two left, one right", left: 2, right: 1 },
  { id: "2-2", label: "Two and two", left: 2, right: 2 },
  { id: "custom", label: "Custom grid", left: 2, right: 2 },
]

export function makeArrangementDraft(arrangement: Arrangement | null, windowIds: readonly string[]): Arrangement {
  if (!arrangement) return { preset: null, left: 1, right: 1, slots: [], freeform: null }
  const validIds = new Set(windowIds)
  const slots = Array.from({ length: arrangement.left + arrangement.right }, (_, index) => {
    const id = arrangement.slots[index]
    return id !== undefined && id !== null && validIds.has(id) ? id : null
  })
  return { ...arrangement, slots }
}

export function selectArrangement(draft: Arrangement, presetId: string, windowIds: readonly string[]): Arrangement {
  if (presetId === "freeform") return { ...draft, preset: "freeform", left: 0, right: 0, slots: [] }
  const preset = arrangementPresets.find(item => item.id === presetId)
  if (!preset) throw new Error(`Unknown arrangement preset ${presetId}`)
  const left = presetId === "custom" ? Math.max(1, draft.left || 2) : preset.left
  const right = presetId === "custom" ? Math.max(1, draft.right || 2) : preset.right
  const count = left + right
  const validIds = new Set(windowIds)
  const retained: string[] = []
  const retainedSet = new Set<string>()
  for (const id of draft.slots) {
    if (id !== null && validIds.has(id)) {
      retained.push(id)
      retainedSet.add(id)
      if (retained.length === count) break
    }
  }
  const available: string[] = []
  if (retained.length < count) {
    const needed = count - retained.length
    for (const id of windowIds) {
      if (!retainedSet.has(id)) {
        available.push(id)
        if (available.length === needed) break
      }
    }
  }
  let availableIndex = 0
  return {
    ...draft,
    preset: presetId,
    left,
    right,
    slots: Array.from({ length: count }, (_, index) => retained[index] ?? available[availableIndex++] ?? null),
  }
}

export function resizeCustomArrangement(draft: Arrangement, side: "left" | "right", count: number, windowIds: readonly string[]): Arrangement {
  const next: Arrangement = { ...draft, preset: "custom", [side]: Math.min(4, Math.max(1, count)) }
  return selectArrangement(next, "custom", windowIds)
}

export function assignWindowToSlot(draft: Arrangement, windowId: string, targetIndex: number): Arrangement {
  if (targetIndex < 0 || targetIndex >= draft.slots.length) return draft
  const slots = [...draft.slots]
  const sourceIndex = slots.indexOf(windowId)
  const displaced = slots[targetIndex] ?? null
  slots[targetIndex] = windowId
  if (sourceIndex >= 0 && sourceIndex !== targetIndex) slots[sourceIndex] = displaced
  return { ...draft, slots }
}

export function removeWindowFromSlots(draft: Arrangement, windowId: string): Arrangement {
  return { ...draft, slots: draft.slots.map(id => (id === windowId ? null : id)) }
}
