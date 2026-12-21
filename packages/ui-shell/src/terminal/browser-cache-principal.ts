// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// cache ownership follows the authenticated principal,
// independently of per-tab, renewable browser tokens. No credential is stored.
const key = "chariox.browser-cache-principal-v1"
const signedOut = "signed-out"
export function browserCachePrincipal(): string | null {
  try { return window.localStorage.getItem(key) } catch { return null }
}
/** The principal this origin last bound, or null when nobody is signed in. */
export function lastBrowserCachePrincipal(): string | null {
  const principal = browserCachePrincipal()
  return principal === signedOut ? null : principal
}
/** The principal a verified profile names, or null when the profile is incomplete. */
export function browserCachePrincipalOf(profile: unknown): string | null {
  if (!profile || typeof profile !== "object" || typeof window === "undefined") return null
  const p = profile as Record<string, unknown>, user = p.userId ?? p.user_id
  if (![user, p.accountId, p.realmId].every(value => typeof value === "string" && value.length > 0 && value.length <= 1024)) return null
  return JSON.stringify([window.location.origin, p.accountId, user, p.realmId])
}
export function bindBrowserCachePrincipal(profile: unknown): boolean | null {
  const next = browserCachePrincipalOf(profile)
  if (next === null) return null
  const previous = browserCachePrincipal()
  try { window.localStorage.setItem(key, next) } catch { /* Exact owner keys still protect private reads. */ }
  return previous !== null && previous !== next
}
export function forgetBrowserCachePrincipal(): void {
  try { window.localStorage.setItem(key, signedOut) } catch { /* Sign-out also invalidates every live owner. */ }
}
