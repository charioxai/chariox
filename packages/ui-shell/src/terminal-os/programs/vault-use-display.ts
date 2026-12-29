// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { VaultEntry } from "@chariox/terminal-domain"

function shortenHttpsOrigin(value: string): string {
  try {
    const parsed = new URL(value)
    if (parsed.protocol === "https:") return parsed.host || value
  } catch {
    // Non-URL usage labels (e.g. plain host lists or App names) display verbatim.
  }
  return value
}

/**
 * Display-only shortening for the Vault window's Use text.
 * Keeps `VaultEntry.usage` untouched as the full canonical origin for callers, hides only `https://`
 * (keeping `http://` visible so `http://localhost:8080` and `https://localhost:8080` stay distinct),
 * and exposes the full origin in `title` on hover.
 */
export function vaultUseDisplay(entry: Pick<VaultEntry, "usage" | "hosts">): {
  readonly text: string
  readonly title: string | undefined
} {
  const full = entry.usage ?? (entry.hosts.join(", ") || null)
  if (!full) return { text: "—", title: undefined }
  const marker = " for "
  const splitAt = full.indexOf(marker)
  const text = splitAt > 0
    ? `${full.slice(0, splitAt)}${marker}${shortenHttpsOrigin(full.slice(splitAt + marker.length))}`
    : shortenHttpsOrigin(full)
  return { text, title: full }
}
