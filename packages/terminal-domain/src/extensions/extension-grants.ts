// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type {
  AgentExtensionGrant,
  ExtensionKind,
} from "@chariox/kernel-transport/extension-requests"

export function readAgentExtensionGrants(agent: unknown): AgentExtensionGrant[] {
  if (!agent || typeof agent !== "object") {
    return []
  }
  const raw = (agent as { readonly extension_grants?: unknown }).extension_grants
  if (!Array.isArray(raw)) {
    return []
  }
  const grants: AgentExtensionGrant[] = []
  for (let i = 0; i < raw.length; i++) {
    const entry = raw[i]
    if (!entry || typeof entry !== "object") continue
    const record = entry as Record<string, unknown>
    const kind = record.kind
    const name = record.name
    if (!isExtensionKind(kind) || typeof name !== "string" || !name.trim()) continue
    grants.push({
      kind,
      name,
      environment: readOptionalString(record.environment),
      credential: readOptionalString(record.credential),
      max_safety: readOptionalString(record.max_safety),
    })
  }
  return grants
}

export function grantsForKind(grants: readonly AgentExtensionGrant[], kind: ExtensionKind): string[] {
  const names: string[] = []
  for (let i = 0; i < grants.length; i++) {
    const grant = grants[i]!
    if (grant.kind === kind) names.push(grant.name)
  }
  return names
}

export function extensionGrantKey(grant: Pick<AgentExtensionGrant, "kind" | "name">): string {
  return `${grant.kind}:${grant.name}`
}

export function hasExtensionGrant(
  grants: readonly AgentExtensionGrant[],
  kind: ExtensionKind,
  name: string,
): boolean {
  for (let i = 0; i < grants.length; i++) {
    const grant = grants[i]!
    if (grant.kind === kind && grant.name === name) return true
  }
  return false
}

function isExtensionKind(value: unknown): value is ExtensionKind {
  return value === "mcp" || value === "script" || value === "connector" || value === "app"
}

function readOptionalString(value: unknown): string | null {
  return typeof value === "string" && value.trim() ? value : null
}
