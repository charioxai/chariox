// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// the address bar reads like a browser's omnibox. A new Tab opens
// the home page (Google by default, owner 2026-10-14).
export const browserHomeUrl = "https://www.google.com/"
const searchUrl = "https://www.google.com/search?q="
const HOST_PATTERN = /^(localhost|[^\s/.]+(\.[^\s/.]+)+|\[[0-9a-f:]+\])(:\d+)?([/?#]|$)/i

/** What a browser would load for typed text: a URL with a scheme as typed, a
 * host (with an optional port/path/query/hash, or protocol-relative //host) over
 * https, anything else as a search. */
export function omniboxUrl(typed: string): string {
  const text = typed.trim()
  if (!text) return browserHomeUrl
  if (/^[a-z][a-z0-9+.-]*:/i.test(text) && !/^[^\s/:]+:\d+([/?#]|$)/.test(text)) return text
  const candidate = text.startsWith("//") ? text.slice(2) : text
  if (!/\s/.test(candidate) && HOST_PATTERN.test(candidate)) return "https://" + candidate
  return searchUrl + encodeURIComponent(text)
}
