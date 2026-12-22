// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// the address bar reads like a browser's omnibox. A new Tab opens
// the home page (Google by default, owner 2026-10-14).
export const browserHomeUrl = "https://www.google.com/"
const searchUrl = "https://www.google.com/search?q="
const HOST_PATTERN = /^(localhost|[^\s/.:?#@]+(\.[^\s/.:?#@]+)+|\[[0-9a-f:]+\])(:\d+)?([/?#]|$)/i
const EXPLICIT_SCHEME = /^(?:(?:https?|ftp|file|chrome|chrome-extension):\/\/\S+|about:\S+|view-source:\S+|data:\S+|blob:\S+|mailto:\S+)$/i

/** What a browser would load for typed text: a URL with a recognized browser scheme as typed, a
 * host (with an optional port/path/query/hash, or protocol-relative //host) over
 * https, anything else as a search. */
export function omniboxUrl(typed: string): string {
  const text = typed.trim()
  if (!text) return browserHomeUrl
  if (!/\s/.test(text) && EXPLICIT_SCHEME.test(text)) return text
  const candidate = text.startsWith("//") ? text.slice(2) : text
  if (!/\s/.test(candidate) && HOST_PATTERN.test(candidate)) return "https://" + candidate
  return searchUrl + encodeURIComponent(text)
}
