// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
const key = "chariox.owner-view.tab"

type TabWindow = {
  readonly sessionStorage: Pick<Storage, "getItem" | "setItem">
  readonly crypto: { randomUUID(): string }
  readonly opener?: { readonly sessionStorage?: Pick<Storage, "getItem"> } | null
}

/**
 * This top-level window's identity for the owner view: it survives a reload (session storage) and is never another window's.
 * A window opened by script (a Room or Settings pop-out) starts with a copy of its opener's session storage, so a stored id that equals the opener's
 * is the opener's, and the pop-out takes a fresh one: it must not publish its own view as the tab the agent is bound to.
 */
export function ownerViewTabIdentity(view: TabWindow): string {
  const stored = view.sessionStorage.getItem(key)
  let openers: string | null = null
  try { openers = view.opener?.sessionStorage?.getItem(key) ?? null } catch { openers = null }
  const id = stored !== null && stored !== openers ? stored : view.crypto.randomUUID()
  if (id !== stored) view.sessionStorage.setItem(key, id)
  return id
}
