// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { settingsSectionStorageName, shellStateStorageName } from "@chariox/terminal-os-model"
import type { ClientStorage, ClientStorageKey, ClientStorageWrite } from "@chariox/terminal-domain"

const tabOnly = "chariox.tab-only:", tabOpen = "chariox.tab-open"
type Page = Pick<Window, "addEventListener" | "document">
const openTabs = new WeakSet<Storage>()
/**
 * A browser that duplicates a tab copies its tab storage, also what is the first tab's alone. A page that closes or reloads
 * takes its mark away, so a mark found while opening was copied from a tab that is still open: what came with it is dropped.
 * A page that crashed leaves its mark too, and opens like a duplicate. A tab the browser discarded to save memory is the same tab.
 */
function openTab(tab: Storage, page: Page | null): void {
  if (openTabs.has(tab)) return
  openTabs.add(tab)
  const drop = () => {
    for (const name of Array.from({ length: tab.length }, (_, index) => tab.key(index))) if (name?.startsWith(tabOnly)) tab.removeItem(name)
  }
  const mark = () => { try { tab.setItem(tabOpen, "1") } catch { drop() } }
  if (tab.getItem(tabOpen) !== null && (page?.document as { readonly wasDiscarded?: boolean } | undefined)?.wasDiscarded !== true) drop()
  mark()
  page?.addEventListener("pagehide", () => tab.removeItem(tabOpen))
  page?.addEventListener("pageshow", mark)
}

// Each tab owns its Desks, its Settings section and every key marked `perTab`; shared preferences use local storage.
// Private and hardened browser modes deny web storage: nothing is remembered,
// and a write reports why so the caller can say so.
export function browserClientStorage(storage: () => Storage = () => window.localStorage, tabStorage: () => Storage = () => window.sessionStorage, page: Page | null = typeof window === "undefined" ? null : window): ClientStorage {
  try { openTab(tabStorage(), page) } catch { /* A browser without tab storage has nothing to keep for a tab. */ }
  const startsFromLast = (key: { readonly name: string; readonly perTab?: true | "only" }) => key.perTab === true || key.name.startsWith(`${shellStateStorageName}:`)
  return {
    read<T>(key: ClientStorageKey<T>): T | undefined {
      let stored: string | null = null
      try {
        if (key.perTab === "only") stored = tabStorage().getItem(tabOnly + key.name)
        else if (startsFromLast(key)) {
          let tab: Storage | null = null
          try {
            tab = tabStorage()
            stored = tab.getItem(key.name)
          } catch {
            tab = null
          }
          if (stored === null) {
            stored = storage().getItem(key.name)
            // An empty entry says that this tab opened with nothing: a value another tab writes later is not its own.
            if (tab && (stored !== null || key.perTab)) {
              try { tab.setItem(key.name, stored ?? "") } catch { /* Tab hydration is best-effort; retain the value read from shared storage. */ }
            }
          }
        } else {
          stored = (key.name === settingsSectionStorageName ? tabStorage() : storage()).getItem(key.name)
        }
      } catch { return undefined }
      return stored === null || (key.perTab && stored === "") ? undefined : key.parse(stored)
    },
    write<T>(key: ClientStorageKey<T>, value: T): ClientStorageWrite {
      try {
        const serialized = key.serialize(value)
        if (key.perTab === "only") {
          tabStorage().setItem(tabOnly + key.name, serialized)
          return { saved: true }
        }
        if (key.perTab) {
          // First the copy for new tabs: when that one fails nothing has changed, and the caller says so.
          storage().setItem(key.name, serialized)
          try { tabStorage().setItem(key.name, serialized) } catch {
            // A tab without room, or without storage, goes on with the copy just written, never with an older value of its own.
            try { tabStorage().removeItem(key.name) } catch { /* no tab storage at all */ }
          }
          return { saved: true }
        }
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
