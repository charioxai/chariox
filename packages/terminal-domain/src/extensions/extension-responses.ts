// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type {
  CharioxConnectorDefinition,
  CharioxCredentialConfig,
  CharioxEnvironmentConfig,
  CharioxMcpServerConfig,
  CharioxScriptMetadata,
} from "@chariox/kernel-transport/kernel-requests"
import { credentialsFromResponse } from "./credential-response.js"

function recordField(record: unknown, key: string): Record<string, unknown> {
  if (!record || typeof record !== "object" || Array.isArray(record)) {
    return {}
  }
  const value = (record as Record<string, unknown>)[key]
  return value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : {}
}

function objectArrayField(record: Record<string, unknown>, key: string, label: string): Record<string, unknown>[] {
  const value = record[key]
  if (!Array.isArray(value) || value.some((item) => !item || typeof item !== "object" || Array.isArray(item))) {
    throw new Error(`machine returned malformed ${label} response`)
  }
  return value as Record<string, unknown>[]
}

export function extensionMcpListFromResponse(response: Record<string, unknown>): CharioxMcpServerConfig[] {
  return objectArrayField(recordField(response, "McpServersListed"), "mcps", "mcp list") as CharioxMcpServerConfig[]
}

export function extensionScriptListFromResponse(response: Record<string, unknown>): CharioxScriptMetadata[] {
  return objectArrayField(recordField(response, "ScriptsListed"), "scripts", "script list") as CharioxScriptMetadata[]
}

export function extensionConnectorListFromResponse(response: Record<string, unknown>): CharioxConnectorDefinition[] {
  return objectArrayField(recordField(response, "ConnectorsListed"), "connectors", "connector list") as CharioxConnectorDefinition[]
}

export function extensionEnvironmentListFromResponse(response: Record<string, unknown>): CharioxEnvironmentConfig[] {
  return objectArrayField(recordField(response, "EnvironmentsListed"), "environments", "environment list") as CharioxEnvironmentConfig[]
}

export function extensionCredentialListFromResponse(response: Record<string, unknown>): CharioxCredentialConfig[] {
  return [...credentialsFromResponse(response)]
}

export function extensionAgentFromGrantResponse(
  response: Record<string, unknown>,
  action: "grant" | "revoke",
): Record<string, unknown> {
  const agent = recordField(
    response,
    action === "grant" ? "AgentExtensionGranted" : "AgentExtensionRevoked",
  ).agent
  if (!agent || typeof agent !== "object" || Array.isArray(agent)) {
    throw new Error(`machine returned malformed extension ${action} response`)
  }
  return agent as Record<string, unknown>
}

export function defaultEnvironmentForScript(
  script: CharioxScriptMetadata | null,
  environments: readonly CharioxEnvironmentConfig[],
): string | null {
  const runtime = script?.runtime
  const matching = runtime
    ? environments.find((environment) => String(environment.runtime?.type ?? environment.runtime?.runtime ?? "").toLowerCase().includes(runtime.toLowerCase()))
    : null
  return matching?.name ?? environments[0]?.name ?? null
}
