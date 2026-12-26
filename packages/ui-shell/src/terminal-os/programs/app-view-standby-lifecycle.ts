// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Tiny zero-dependency lifecycle hook so the shell root can evict any dormant App host shell
// on screen lock/blank, theme change, or shell teardown without pulling app-view-host into first load.
const cleaners = new WeakMap<Document, () => void>()

export function registerAppViewStandbyCleaner(doc: Document, clear: () => void): void {
  cleaners.set(doc, clear)
}

export function evictAppViewStandby(doc?: Document | null): void {
  const target = doc ?? (typeof document !== "undefined" ? document : null)
  if (!target) return
  cleaners.get(target)?.()
}
