// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Whether the kernel on this machine serves this page. In a file of its own, so that every page can ask this at its start without
// the session client (local-ui-session.ts), which only such a page needs.
export interface LocalUiLocationLike {
  readonly protocol: string
  readonly hostname: string
  readonly port: string
  readonly pathname: string
  readonly search: string
  readonly hash: string
  readonly origin: string
}

/** True only when served from literal `http://127.0.0.1:<port>` in local-UI mode. */
export function isLocalUiBootCandidate(
  location: Pick<LocalUiLocationLike, "protocol" | "hostname" | "port" | "search" | "hash">,
  documentElement?: { readonly dataset?: { readonly charioxLocalUi?: string } } | null,
): boolean {
  if (location.protocol !== "http:" || location.hostname !== "127.0.0.1" || !location.port) {
    return false
  }
  if (documentElement?.dataset?.charioxLocalUi === "1") {
    return true
  }
  const hash = location.hash.startsWith("#") ? location.hash.slice(1) : location.hash
  if (new URLSearchParams(hash).has("local_ui_ticket")) {
    return true
  }
  const query = new URLSearchParams(location.search)
  return query.get("local_ui") === "1" || query.has("local_ui_ticket")
}
