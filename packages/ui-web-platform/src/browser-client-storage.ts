// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { settingsSectionStorageName, shellStateStorageName } from "@chariox/terminal-os-model"
import { pageDrafts } from "./page-drafts.js"
import type { ClientStorage, ClientStorageKey, ClientStorageWrite } from "@chariox/terminal-domain"

// Each tab owns its Desks and its Settings section; shared preferences use local storage.
// Private and hardened browser modes deny web storage: nothing is remembered,
// and a write reports why so the caller can say so.
export function browserClientStorage(storage: () => Storage = () => window.localStorage, tabStorage: () => Storage = () => window.sessionStorage): ClientStorage {
  const drafts = pageDrafts(storage, tabStorage)
  return {
    read<T>(key: ClientStorageKey<T>): T | undefined {
      let stored: string | null = null
      try {
        if (key.pages) return drafts.read(key, key.pages)
        if (key.name.startsWith(`${shellStateStorageName}:`)) {
          let tab: Storage | null = null
          try {
            tab = tabStorage()
            stored = tab.getItem(key.name)
          } catch {
            tab = null
          }
          if (stored === null) {
            stored = storage().getItem(key.name)
            if (stored !== null && tab) {
              try { tab.setItem(key.name, stored) } catch { /* Tab hydration is best-effort; retain the value read from shared storage. */ }
            }
          }
        } else {
          stored = (key.name === settingsSectionStorageName ? tabStorage() : storage()).getItem(key.name)
        }
      } catch { return undefined }
      return stored === null ? undefined : key.parse(stored)
    },
    write<T>(key: ClientStorageKey<T>, value: T): ClientStorageWrite {
      try {
        if (key.pages) { drafts.write(key, key.pages, value); return { saved: true } }
        const serialized = key.serialize(value)
        if (key.name.startsWith(`${shellStateStorageName}:`)) tabStorage().setItem(key.name, serialized)
        const preferences = key.name === settingsSectionStorageName ? tabStorage() : storage()
        preferences.setItem(key.name, serialized)
        return { saved: true }
      } catch (error) {
        const name = typeof error === "object" && error !== null && "name" in error ? (error as { name?: unknown }).name : undefined
        const message = typeof error === "object" && error !== null && "message" in error && typeof (error as { message?: unknown }).message === "string"
          ? (error as { message: string }).message
          : null
        const reason = error instanceof Error ? error.message : (message ?? String(error))
        // A browser that denies storage outright (private or hardened modes, blocked contexts) throws a SecurityError on reaching or
        // writing it: no write can succeed there (row 302). A full storage (QuotaExceededError) is not unavailable.
        return name === "SecurityError" ? { saved: false, reason, unavailable: true } : { saved: false, reason }
      }
    },
  }
}
