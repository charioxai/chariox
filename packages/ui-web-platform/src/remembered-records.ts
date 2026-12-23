// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What the last page remembered, read before the first render. Never an error on screen: a browser that cannot open IndexedDB starts empty.
import type { ResourcePersistence, StoredRecord } from "@chariox/terminal-domain"
import { indexedDbResourcePersistence } from "./indexeddb-resource-persistence.js"

export async function readRememberedRecords(
  principal: string | null,
  persistence?: ResourcePersistence,
  createPersistence: () => ResourcePersistence = indexedDbResourcePersistence,
): Promise<readonly StoredRecord[]> {
  if (principal === null) return []
  try {
    const store = persistence ?? createPersistence()
    return await store.readAll(principal)
  } catch (error) {
    console.debug("[chariox:data] nothing remembered: the browser's database cannot be read", error)
    return []
  }
}
