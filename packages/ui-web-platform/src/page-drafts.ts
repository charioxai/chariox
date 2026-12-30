// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { ClientStorageKey } from "@chariox/terminal-domain"

type Pages<T> = NonNullable<ClientStorageKey<T>["pages"]>

// localStorage has no compare-and-swap. Give each edit a new name, then retire only
// the exact versions this page saw. Two tabs saving together cannot erase each other.
export function pageDrafts(storage: () => Storage, tabStorage: () => Storage) {
  const owned = new Map<string, string>()
  const displayed = new Map<string, string[]>()
  // A tab which loaded a copy may edit it without taking it away from its writer.
  // A shared Web Lock lives only as long as that page. Never wait for another tab.
  const locks = typeof window !== "undefined" ? window.navigator.locks : undefined
  const editing = new Set<string>()
  const writer = crypto.getRandomValues(new Uint32Array(4)).join("-")
  let revision = 0
  function retain(owner: string) {
    if (!locks || editing.has(owner)) return
    editing.add(owner)
    void locks.request("prompt:" + owner, { mode: "shared" }, () => new Promise<void>(release => {
      window.addEventListener("pagehide", () => { editing.delete(owner); release() }, { once: true })
    })).catch(() => editing.delete(owner))
  }
  function retire(local: Storage, slot: string, own: boolean) {
    const owner = slot.split(".").at(-2)
    if (own || !owner || !locks) { local.removeItem(slot); return }
    void locks.request("prompt:" + owner, { ifAvailable: true }, lock => {
      if (lock) local.removeItem(slot)
    }).catch(() => { /* An uncertain copy stays recoverable. */ })
  }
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
            const owner = slot.split(".").at(-2)
            if (owner) retain(owner)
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
      const slot = pages.empty(value) ? "" : name + ":" + Date.now() + "." + writer + "." + ++revision
      if (slot) { retain(writer); local.setItem(slot, key.serialize(value)) }
      owned.set(name, slot)
      displayed.delete(name)
      try {
        if (slot) tabStorage().setItem(name, slot)
        else tabStorage().removeItem(name)
      } catch { /* The durable versions survive a missing tab hint. */ }
      for (const old of previous) retire(local, old, own === old)
    },
  }
}
