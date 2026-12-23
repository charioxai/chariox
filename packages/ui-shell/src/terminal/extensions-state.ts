// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type {
  CharioxMcpServerConfig,
  CharioxConnectorDefinition,
  CharioxEnvironmentConfig,
  CharioxCredentialConfig,
  CharioxScriptMetadata,
  ExtensionKind,
} from "@chariox/kernel-transport/kernel-requests"
import type { ExtensionGrantConfirmation } from "./extension-grant-confirmation.js"

export type ExtensionsPanelFilter = "all" | ExtensionKind | "granted"
type ExtensionsPanelStatus = "idle" | "loading" | "ready" | "stale" | "error"
type ExtensionsPanelDetailStatus = "idle" | "loading" | "ready" | "error"
export type ExtensionsPanelComposerKind = "mcp" | "connector"

/** An active installed App the owner can bind to an agent, or one an agent is
 * bound to that is `inactive` (deactivated or uninstalled) or whose status is
 * `unknown` (the App list is loading or could not be read). */
export type ExtensionsPanelApp = {
  readonly installation_id: string
  readonly app_id: string
  readonly version: string | null
  readonly status?: "inactive" | "unknown"
}

export type ExtensionsPanelState = {
  sourceKey: string
  workspaceId: string
  selectedAgentId: string | null
  selectedKind: ExtensionKind | null
  selectedName: string | null
  filter: ExtensionsPanelFilter
  search: string
  listStatus: ExtensionsPanelStatus
  listMessage: string
  detailStatus: ExtensionsPanelDetailStatus
  detailMessage: string
  mcps: readonly CharioxMcpServerConfig[]
  scripts: readonly CharioxScriptMetadata[]
  connectors: readonly CharioxConnectorDefinition[]
  /** Null until the App list is read, or when it could not be. */
  apps: readonly ExtensionsPanelApp[] | null
  credentials: readonly CharioxCredentialConfig[]
  connectorAdapters: readonly Record<string, unknown>[]
  environments: readonly CharioxEnvironmentConfig[]
  grantCredentialId: string
  composerKind: ExtensionsPanelComposerKind | null
  composerMessage: string
  selectedMcp: CharioxMcpServerConfig | null
  selectedScript: CharioxScriptMetadata | null
  selectedConnector: CharioxConnectorDefinition | null
  actionInFlight: string | null
  grantConfirmation: ExtensionGrantConfirmation | null
  auditAgentRef: string | null
  auditStatus: "idle" | "loading" | "ready" | "error"
  auditMessage: string
  auditEvents: readonly Record<string, unknown>[]
}

export function createExtensionsPanelState(): ExtensionsPanelState {
  return {
    sourceKey: "",
    workspaceId: "",
    selectedAgentId: null,
    selectedKind: null,
    selectedName: null,
    filter: "all",
    search: "",
    listStatus: "idle",
    listMessage: "",
    detailStatus: "idle",
    detailMessage: "",
    mcps: [],
    scripts: [],
    connectors: [],
    apps: null,
    credentials: [],
    connectorAdapters: [],
    environments: [],
    grantCredentialId: "",
    composerKind: null,
    composerMessage: "",
    selectedMcp: null,
    selectedScript: null,
    selectedConnector: null,
    actionInFlight: null,
    grantConfirmation: null,
    auditAgentRef: null,
    auditStatus: "idle",
    auditMessage: "",
    auditEvents: [],
  }
}
