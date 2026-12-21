// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
export type CharioxMcpServerConfig = {
  readonly name: string
  readonly description?: string | null
  readonly transport: Record<string, unknown>
  readonly enabled?: boolean
  readonly required?: boolean
  readonly startup_timeout_sec?: number | null
  readonly tool_timeout_sec?: number | null
  readonly enabled_tools?: readonly string[] | null
  readonly disabled_tools?: readonly string[] | null
  readonly tools?: Record<string, unknown>
}

export type CharioxEnvironmentConfig = {
  readonly name: string
  readonly runtime: Record<string, unknown>
}

export type CharioxScriptMetadata = {
  readonly name: string
  readonly runtime: "python" | "typescript" | string
  readonly path: string
  readonly description: string
  readonly input_schema: Record<string, unknown>
  readonly definition_hash: string
}

export type CharioxConnectorDefinition = {
  readonly kind: "connector" | string
  readonly name: string
  readonly description: string
  readonly adapter: string
  readonly credential?: { readonly required?: boolean } | null
  readonly timeout_ms?: number | null
  readonly max_response_bytes?: number | null
  readonly operations: readonly Record<string, unknown>[]
}

export type CharioxCredentialConfig = {
  readonly id: string
  readonly description?: string | null
  readonly source: CharioxCredentialSource
  readonly allowed_hosts?: readonly string[]
  readonly allowed_uses?: readonly string[]
  readonly injection: CharioxCredentialInjection
  readonly metadata?: CharioxCredentialMetadata | null
}

export type CharioxCredentialMetadata = {
  readonly created_by_kind?: string | null
  readonly created_by_id?: string | null
  readonly session_id?: string | null
  readonly provider?: string | null
  readonly provider_run_id?: string | null
  readonly vault_key?: string | null
  readonly created_at_ms?: number | null
  readonly updated_at_ms?: number | null
}

export type CharioxCredentialSource =
  | { readonly type: "vault"; readonly key: string }
  | { readonly type: "env"; readonly name: string }
  | { readonly type: "file"; readonly path: string }

export type CharioxCredentialInjection =
  | { readonly kind: "header"; readonly name: string; readonly value: string }
  | { readonly kind: "query"; readonly name: string }
  | { readonly kind: "basic"; readonly username?: string }
  | { readonly kind: "hmac"; readonly timestamp_header: string; readonly signature_header: string }
  | { readonly kind: "pty" }
  | { readonly kind: "browser" }
  | { readonly kind: "computer" }
  | { readonly kind: "provider" }

/** `app` grants bind an installed App (by installation id) to the agent. */
export type ExtensionKind = "mcp" | "script" | "connector" | "app"

export type AgentExtensionGrant = {
  readonly kind: ExtensionKind
  readonly name: string
  readonly environment?: string | null
  readonly credential?: string | null
  readonly max_safety?: string | null
}

export type RemoteExtensionManifestSyncStatus = {
  readonly state: "synced" | "syncing" | "pending" | "failed" | "stale"
  readonly manifest_hash?: string | null
  readonly last_attempted_at_ms?: number | null
  readonly last_synced_at_ms?: number | null
  readonly last_error?: string | null
  readonly pending_revoke?: boolean | null
}

export function listMcpServersRequest(workspaceId?: string | null) {
  return {
    ListMcpServers: {
      workspace_id: workspaceId ?? null,
    },
  }
}

export function getMcpServerRequest(workspaceId: string | null, name: string) {
  return {
    GetMcpServer: {
      workspace_id: workspaceId ?? null,
      name,
    },
  }
}

export function installMcpServerRequest(workspaceId: string | null, config: Record<string, unknown>) {
  return {
    InstallMcpServer: {
      workspace_id: workspaceId ?? null,
      config,
    },
  }
}

export function uninstallMcpServerRequest(workspaceId: string | null, name: string) {
  return {
    UninstallMcpServer: {
      workspace_id: workspaceId ?? null,
      name,
    },
  }
}

export function importMcpServersRequest(workspaceId: string | null, provider: string, name: string | null) {
  return {
    ImportMcpServers: {
      workspace_id: workspaceId ?? null,
      provider,
      name: name ?? null,
    },
  }
}

export function updateMcpServerRequest(workspaceId: string | null, config: Record<string, unknown>) {
  return {
    UpdateMcpServer: {
      workspace_id: workspaceId ?? null,
      config,
    },
  }
}

export function listEnvironmentsRequest(workspaceId?: string | null) {
  return {
    ListEnvironments: {
      workspace_id: workspaceId ?? null,
    },
  }
}

export function listScriptsRequest(workspaceId?: string | null) {
  return {
    ListScripts: {
      workspace_id: workspaceId ?? null,
    },
  }
}

export function getScriptRequest(workspaceId: string | null, name: string) {
  return {
    GetScript: {
      workspace_id: workspaceId ?? null,
      name,
    },
  }
}

export function listConnectorsRequest() {
  return {
    ListConnectors: null,
  }
}

export function getConnectorRequest(name: string) {
  return {
    GetConnector: {
      name,
    },
  }
}

export function listConnectorAdaptersRequest() {
  return {
    ListConnectorAdapters: null,
  }
}

export function upsertConnectorRequest(connector: Record<string, unknown>) {
  return {
    UpsertConnector: {
      connector,
    },
  }
}

export function listCredentialsRequest() {
  return {
    ListCredentials: null,
  }
}

export function upsertCredentialRequest(credential: CharioxCredentialConfig) {
  return {
    UpsertCredential: {
      credential,
    },
  }
}

export function removeCredentialRequest(id: string) {
  return {
    RemoveCredential: {
      id,
    },
  }
}

export type CredentialVaultRequestContext = {
  readonly sessionId?: string | null
  readonly agentId?: string | null
}

export function setCredentialSecretRequest(key: string, value: string, context: CredentialVaultRequestContext = {}) {
  return {
    SetCredentialSecret: {
      ...(context.sessionId ? { session_id: context.sessionId } : {}),
      ...(context.agentId ? { agent_id: context.agentId } : {}),
      key,
      value,
    },
  }
}

export function deleteCredentialSecretRequest(key: string, context: CredentialVaultRequestContext = {}) {
  return {
    DeleteCredentialSecret: {
      ...(context.sessionId ? { session_id: context.sessionId } : {}),
      ...(context.agentId ? { agent_id: context.agentId } : {}),
      key,
    },
  }
}

export function getCredentialVaultStatusRequest() {
  return {
    GetCredentialVaultStatus: null,
  }
}

export function lockCredentialVaultRequest() {
  return {
    LockCredentialVault: null,
  }
}

export function manageCredentialVaultRequest(sessionId: string, agentId?: string | null) {
  return {
    ManageCredentialVault: {
      session_id: sessionId,
      ...(agentId ? { agent_id: agentId } : {}),
    },
  }
}

export function grantAgentExtensionRequest(
  workspaceId: string | null,
  agentRef: string,
  grant: AgentExtensionGrant,
) {
  return {
    GrantAgentExtension: {
      workspace_id: workspaceId ?? null,
      agent_ref: agentRef,
      kind: grant.kind,
      name: grant.name,
      ...(grant.environment ? { environment: grant.environment } : {}),
      ...(grant.credential ? { credential: grant.credential } : {}),
      ...(grant.max_safety ? { max_safety: grant.max_safety } : {}),
    },
  }
}

export function revokeAgentExtensionRequest(agentRef: string, kind: ExtensionKind, name: string) {
  return {
    RevokeAgentExtension: {
      agent_ref: agentRef,
      kind,
      name,
    },
  }
}

export function syncRemoteExtensionManifestRequest(agentRef: string) {
  return {
    SyncRemoteExtensionManifest: {
      agent_ref: agentRef,
    },
  }
}

export function listHomeExtensionAuditRequest(agentRef: string, limit?: number | null) {
  return {
    ListHomeExtensionAudit: {
      agent_ref: agentRef,
      ...(limit == null ? {} : { limit }),
    },
  }
}
