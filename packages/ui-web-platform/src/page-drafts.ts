// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { ClientStorageKey } from "@chariox/terminal-domain"

type Pages<T> = NonNullable<ClientStorageKey<T>["pages"]>

// localStorage has no compare-and-swap. Give each edit a new name, then retire only
// the exact versions this page saw. Two tabs saving together cannot erase each other.
export function pageDrafts(storage: () => Storage, tabStorage: () => Storage) {
  const owned = new Map<string, string>()
  const displayed = new Map<string, string[]>()
  function resume(name: string) {
    if (owned.has(name)) return owned.get(name)
    try {
      const slot = tabStorage().getItem(name)
      if (slot?.startsWith(name + ":")) return slot
    } catch { /* Without tab storage, start from the durable copies. */ }
    return undefined
  }
  function versions(local: Storage, name: string) {
    const names: string[] = []
    const prefix = name + ":"
    for (let i = 0, count = local.length; i < count; i++) {
      const slot = local.key(i)
      if (slot === name || slot?.startsWith(prefix)) names.push(slot)
    }
    return names.sort()
  }
  return {
    read<T>(key: ClientStorageKey<T>, pages: Pages<T>): T | undefined {
      const local = storage(), name = key.name
      if (pages.read !== "all") {
        const slot = resume(name)
        if (slot === "" && pages.read === "current") return undefined
        if (slot) {
          const saved = local.getItem(slot)
          if (saved !== null) {
            owned.set(name, slot)
            return key.parse(saved)
          }
          if (owned.has(name)) return undefined
          owned.set(name, "")
        }
      }
      const observed = pages.read === "current" ? displayed.get(name) : undefined
      const values: T[] = [], sources: string[] = []
      for (const slot of observed ?? versions(local, name)) {
        const saved = local.getItem(slot)
        if (saved === null) continue
        const value = key.parse(saved)
        if (value !== undefined) { values.push(value); sources.push(slot) }
      }
      if (pages.read !== "all") displayed.set(name, sources)
      return values.length > 1 ? pages.combine(values) : values[0]
    },
    write<T>(key: ClientStorageKey<T>, pages: Pages<T>, value: T) {
      const local = storage(), name = key.name, own = resume(name)
      const previous = own ? [own] : displayed.get(name) ?? []
      const slot = pages.empty(value) ? "" : name + ":" + Date.now() + "-" + crypto.getRandomValues(new Uint32Array(4)).join("-")
      if (slot) local.setItem(slot, key.serialize(value))
      owned.set(name, slot)
      displayed.delete(name)
      try {
        if (slot) tabStorage().setItem(name, slot)
        else tabStorage().removeItem(name)
      } catch { /* The durable versions survive a missing tab hint. */ }
      for (const old of previous) local.removeItem(old)
    },
  }
}
