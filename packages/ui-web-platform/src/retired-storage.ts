// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The caches the data layer replaced (and the tab-scoped list of joined Rooms, which Cloud's directory now answers), and the browser's own
// theme, dock and agents panel choices the person document replaced (chariox.os.v1.theme, the classic chariox-theme, chariox.os.v1.dock:,
// chariox.os.v1.agents-panel: and chariox.os.v1.agents-panel-choices:). They are deleted once at startup: data at rest of possibly other
// people, never a read path.
const retiredPrefixes = ["chariox.os.v1.inventory:", "chariox.os.room-views.v1.", "chariox.os.v1.new-room.", "chariox-os-shared-rooms-", "chariox.os.v1.theme", "chariox-theme", "chariox.os.v1.dock:", "chariox.os.v1.agents-panel"]

function collectStorageKeys(storage: Storage): string[] {
  const keys = new Set<string>()
  const length = typeof storage.length === "number" && Number.isFinite(storage.length) ? Math.max(0, Math.floor(storage.length)) : 0
  if (typeof storage.key === "function") {
    for (let i = 0; i < length; i++) {
      try {
        const key = storage.key(i)
        if (typeof key === "string") keys.add(key)
      } catch { /* ignore unreadable index */ }
    }
  }
  try {
    for (const key of Object.keys(storage)) keys.add(key)
  } catch { /* ignore non-enumerable storage */ }
  return [...keys]
}

export function deleteRetiredStorage(storages: readonly (() => Storage)[]): number {
  let deleted = 0
  for (const open of storages) {
    try {
      const storage = open()
      for (const key of collectStorageKeys(storage)) {
        if (!retiredPrefixes.some(prefix => key.startsWith(prefix))) continue
        try {
          storage.removeItem(key)
          deleted++
        } catch { /* isolate per-key removal failure so remaining retired keys still clear */ }
      }
    } catch { /* A browser that refuses storage has nothing to delete. */ }
  }
  return deleted
}
