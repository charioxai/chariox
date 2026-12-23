// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { ClientStorage } from "@chariox/terminal-domain"

function storageKeys(storage: Storage): string[] {
  const keys = new Set<string>(Object.keys(storage))
  if (typeof storage.length === "number" && typeof storage.key === "function") {
    for (let index = 0; index < storage.length; index++) {
      const key = storage.key(index)
      if (typeof key === "string") keys.add(key)
    }
  }
  return [...keys]
}

/** Catalogs are private to a sign-in, including the last settings of its agents. */
export function clearBrowserCatalogCache(): void {
  if (typeof window === "undefined") return
  for (const name of ["localStorage", "sessionStorage"] as const) {
    try {
      const storage = window[name]
      if (!storage) continue
      for (const key of storageKeys(storage)) if (key.startsWith("chariox.os.v1.new-room.")) storage.removeItem(key)
    } catch { /* A browser that refuses storage has no readable cache to retain. */ }
  }
}

/** A catalog read completing after logout cannot recreate the previous person's cache. */
export function fenceBrowserCatalogStorage(storage: ClientStorage, principal: () => string | null, valid: () => boolean): ClientStorage {
  const prefix = "chariox.os.v1.new-room."
  const allowed = (name: string) => !name.startsWith(prefix) || valid() && principal() !== null && name.slice(prefix.length) === principal()
  return {
    read: key => allowed(key.name) ? storage.read(key) : undefined,
    write: (key, value) => allowed(key.name) ? storage.write(key, value) : { saved: false, reason: "This sign-in has ended." },
  }
}
