// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The person's own shortcut bindings, kept in client storage under their
// principal beside their Desks.

import type { ClientStorage, ClientStorageKey, ClientStorageWrite } from "@chariox/terminal-domain"

import type { ShellPrincipal } from "./shell-state-storage.js"
import { defaultShortcutBindings, restoredShortcutBindings, shortcutTable, type KeyPlatform, type ShortcutAction, type ShortcutBindings } from "./shortcuts.js"

export const shortcutStorageName = "chariox.os.v1.shortcuts"

function key(principal: ShellPrincipal): ClientStorageKey<string> {
  return { name: `${shortcutStorageName}:${encodeURIComponent(principal)}`, parse: stored => stored, serialize: value => value }
}

// Saved bindings are `{ version: 3, bindings }` holding only what the person changed, so a default that moves with the
// OS or a release reaches everyone who never changed it.
const storageVersion = 3

/** This OS's defaults with the person's saved changes. Unreadable or unknown entries are ignored: the defaults always work. */
export function loadShortcutBindings(storage: ClientStorage, principal: ShellPrincipal, platform: KeyPlatform): ShortcutBindings {
  const stored = storage.read(key(principal))
  if (stored === undefined) return restoredShortcutBindings(platform)
  try {
    const parsed: unknown = JSON.parse(stored)
    if (typeof parsed !== "object" || parsed === null || !("version" in parsed) || parsed.version !== storageVersion || !("bindings" in parsed)) return restoredShortcutBindings(platform)
    const saved = (parsed as { bindings: unknown }).bindings
    if (typeof saved !== "object" || saved === null || Array.isArray(saved)) return restoredShortcutBindings(platform)
    const known: Partial<Record<ShortcutAction, string>> = {}
    const savedRecord = saved as Record<string, unknown>
    for (const action in savedRecord) {
      if (!Object.hasOwn(savedRecord, action) || !(action in shortcutTable)) continue
      const binding = savedRecord[action]
      if (typeof binding === "string" && binding !== "") known[action as ShortcutAction] = binding
    }
    return restoredShortcutBindings(platform, known)
  } catch {
    return restoredShortcutBindings(platform)
  }
}

export function saveShortcutBindings(storage: ClientStorage, principal: ShellPrincipal, bindings: ShortcutBindings, platform: KeyPlatform): ClientStorageWrite {
  const defaults = defaultShortcutBindings(platform)
  const changed: Partial<Record<ShortcutAction, string>> = {}
  for (const action in bindings) {
    if (!Object.hasOwn(bindings, action)) continue
    const keyName = action as ShortcutAction
    const binding = bindings[keyName]
    if (defaults[keyName] !== binding) changed[keyName] = binding
  }
  return storage.write(key(principal), JSON.stringify({ version: storageVersion, bindings: changed }))
}
