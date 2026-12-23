// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// the views the OS first-paint cache keeps whole, apart from the Room panes: the windows that are not a Room, and the shell's own chrome.
export const cachedWindowKinds = ["environment", "files", "vault", "machines", "project", "settings", "notifications", "skills", "extensions"] as const
export type CachedWindowKind = typeof cachedWindowKinds[number]
export const cachedChromeKinds = ["sidebar", "system-bar", "dock", "agents-panel", "prompt-bar"] as const
export const cachedViewKinds = [...cachedWindowKinds, ...cachedChromeKinds] as const
export type CachedViewKind = typeof cachedViewKinds[number]
export const isCachedViewKind = (kind: unknown): kind is CachedViewKind => cachedViewKinds.some(known => known === kind)
export const isCachedChromeKind = (kind: CachedViewKind): kind is typeof cachedChromeKinds[number] => cachedChromeKinds.some(known => known === kind)

/** On the live root of a view: which view it is, and whether it holds its content (what a reload shows from the cache until then). */
export const cachedViewMarks = (kind: CachedViewKind, ready: boolean) => ({ "data-cached-window": kind, "data-cached-window-ready": ready })
