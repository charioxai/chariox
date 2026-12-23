// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { registeredProviders } from "@chariox/terminal-domain"

/** Strip Chariox backend routing prefixes; preserve native names and OpenCode provider ids. */
export function modelDisplayName(value: string): string {
  const normalized = value.trim()
  const lower = normalized.toLowerCase()
  for (const provider of registeredProviders()) {
    // The provider that hosts other vendors' models keeps its own provider ids in the name (opencode-go/, anthropic/, ...).
    if (provider.hosts_third_party_models) continue
    for (const id of [provider.id, ...provider.backends.map((backend) => backend.id)]) {
      const prefix = id.trim().toLowerCase()
      if (!prefix || !lower.startsWith(`${prefix}/`)) continue
      const remainder = normalized.slice(prefix.length + 1).trim()
      if (remainder) return remainder
    }
  }
  return normalized
}
