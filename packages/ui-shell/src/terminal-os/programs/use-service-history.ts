// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useState } from "react"

/** Keep per-window visits to service-owned destinations. Restoring one runs the same selection as a tap. */
export function useServiceHistory<T>(current: T | null, same: (a: T, b: T) => boolean, restore: (item: T) => void, available: (item: T) => boolean = () => true) {
  const [trail, setTrail] = useState<{ items: T[]; at: number }>({ items: [], at: -1 })
  if (current !== null && (trail.at < 0 || !same(trail.items[trail.at]!, current))) {
    setTrail({ items: [...trail.items.slice(0, trail.at + 1), current], at: trail.at + 1 })
  }
  const adjacent = (step: number) => {
    for (let at = trail.at + step; at >= 0 && at < trail.items.length; at += step) {
      const item = trail.items[at]!
      if (available(item)) return () => { setTrail({ items: trail.items, at }); restore(item) }
    }
  }
  return { back: adjacent(-1), forward: adjacent(1) }
}
