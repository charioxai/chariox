// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// In-place merge: what a window shows keeps its identity and order when the authority sends the same thing again, and only what changed is replaced.

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)
const hasOwn = Object.prototype.hasOwnProperty

function ownKeyCount(record: Record<string, unknown>): number {
  let count = 0
  for (const key in record) if (hasOwn.call(record, key)) count += 1
  return count
}

/** `next`, except that every part equal to the same part of `previous` is `previous` itself. */
export function keepIdentity<T>(previous: unknown, next: T): T {
  if (Object.is(previous, next)) return next
  if (Array.isArray(next) && Array.isArray(previous)) {
    const length = next.length
    let items: unknown[] | null = length === previous.length ? null : new Array(length)
    for (let index = 0; index < length; index += 1) {
      const kept = keepIdentity(previous[index], next[index])
      if (items !== null) {
        items[index] = kept
      } else if (kept !== previous[index]) {
        items = previous.slice()
        items[index] = kept
      }
    }
    return (items ?? previous) as T
  }
  if (isRecord(next) && isRecord(previous)) {
    const keys = Object.keys(next)
    let merged: Record<string, unknown> | null = keys.length === ownKeyCount(previous) ? null : {}
    for (let index = 0; index < keys.length; index += 1) {
      const key = keys[index]!
      const hasPrev = hasOwn.call(previous, key)
      const kept = hasPrev ? keepIdentity(previous[key], next[key]) : next[key]
      if (merged !== null) {
        merged[key] = kept
      } else if (!hasPrev || kept !== previous[key]) {
        merged = {}
        for (let copy = 0; copy < index; copy += 1) {
          const priorKey = keys[copy]!
          merged[priorKey] = previous[priorKey]
        }
        merged[key] = kept
      }
    }
    return (merged ?? previous) as T
  }
  return next
}

/** A list whose items have an id: items already shown stay where they are, new ones follow, ones the authority left out are dropped. */
export function mergeById<Item>(identity: (item: Item) => string) {
  return (previous: readonly Item[] | undefined, next: readonly Item[]): readonly Item[] => {
    if (!previous) return next
    const incoming = new Map<string, Item>()
    const nextIds = new Array<string>(next.length)
    for (let index = 0; index < next.length; index += 1) {
      const item = next[index]!
      const id = identity(item)
      nextIds[index] = id
      incoming.set(id, item)
    }
    const known = new Set<string>()
    const merged: Item[] = []
    let unchanged = true
    for (let index = 0; index < previous.length; index += 1) {
      const item = previous[index]!
      const id = identity(item)
      const replacement = incoming.get(id)
      if (replacement === undefined) {
        unchanged = false
        continue
      }
      known.add(id)
      const kept = keepIdentity(item, replacement)
      if (unchanged && (merged.length !== index || kept !== item)) unchanged = false
      merged.push(kept)
    }
    for (let index = 0; index < next.length; index += 1) {
      if (!known.has(nextIds[index]!)) {
        unchanged = false
        merged.push(next[index]!)
      }
    }
    return unchanged && merged.length === previous.length ? previous : merged
  }
}

/** A value that is replaced whole by the authority but keeps the parts that did not change. */
export const mergeValue = <T>(previous: T | undefined, next: T): T => previous === undefined ? next : keepIdentity(previous, next)
