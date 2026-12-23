// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {
  getMcpServerRequest,
  installMcpServerRequest,
  grantAgentExtensionRequest,
  getConnectorRequest,
  getScriptRequest,
  listConnectorAdaptersRequest,
  listConnectorsRequest,
  listCredentialsRequest,
  listEnvironmentsRequest,
  listMcpServersRequest,
  listScriptsRequest,
  listHomeExtensionAuditRequest,
  revokeAgentExtensionRequest,
  syncRemoteExtensionManifestRequest,
  upsertConnectorRequest,
  type AgentExtensionGrant,
  type CharioxConnectorDefinition,
  type CharioxCredentialConfig,
  type CharioxEnvironmentConfig,
  type CharioxMcpServerConfig,
  type CharioxScriptMetadata,
  type ExtensionKind,
} from "@chariox/kernel-transport/kernel-requests"
import {
  extensionGrantKey,
} from "./extension-grants.js"
import {
  extensionComposeLockReason,
  extensionGrantActionLockReason,
} from "./extension-action-authority.js"
import {
  credentialsFromResponse,
} from "./credential-response.js"
import {
  activeHomeProxyGrantConfirmationMessage,
  activeHomeProxyGrantNeedsConfirmation,
  extensionGrantConfirmation,
  extensionGrantConfirmationMatches,
} from "./extension-grant-confirmation.js"
import {
  hasActiveHomeProxyExtensionGrants,
} from "../ui/extension-grant-placement.js"
import type { WorkspacePanelContext } from "./workspace-context-state.js"
import type { WorkspaceFileContent } from "./workspace-state.js"
import type {
  ExtensionsPanelComposerKind,
  ExtensionsPanelFilter,
  ExtensionsPanelState,
  ExtensionsPanelApp,
} from "./extensions-state.js"
import type {
  ExtensionsPanelAgent,
  ExtensionsPanelControllerDeps,
} from "./extensions-controller-types.js"
export type {
  ExtensionsKernelClient,
  ExtensionsPanelAgent,
  ExtensionsPanelControllerDeps,
} from "./extensions-controller-types.js"

export class ExtensionsPanelController {
  private readonly detailCache = new Map<string, CharioxMcpServerConfig | CharioxScriptMetadata | CharioxConnectorDefinition>()

  constructor(private readonly deps: ExtensionsPanelControllerDeps) {}

  syncFromContext(): ExtensionsPanelState {
    const workspace = this.deps.currentContext()
    const agents = this.deps.agents()
    const focusedAgentId = this.deps.focusedAgentId()
    const selectedAgentId = focusedAgentId && agents.some((agent) => agent.id === focusedAgentId)
      ? focusedAgentId
      : null
    const sourceKey = extensionsPanelSourceKey(workspace, this.deps.sessionId() ?? "", agents)
    const currentState = this.deps.getState()
    if (currentState.sourceKey === sourceKey && currentState.selectedAgentId === selectedAgentId) {
      return currentState
    }
    const nextState = {
      ...currentState,
      sourceKey,
      workspaceId: workspace.directory,
      selectedAgentId,
      grantConfirmation: currentState.selectedAgentId === selectedAgentId ? currentState.grantConfirmation : null,
      listStatus: currentState.workspaceId === workspace.directory && currentState.mcps.length + currentState.scripts.length + currentState.connectors.length > 0
        ? "ready"
        : "idle",
    } satisfies ExtensionsPanelState
    this.deps.setState(nextState)
    return nextState
  }

  setFilter(filter: ExtensionsPanelFilter): void {
    this.deps.setState({
      ...this.deps.getState(),
      filter,
    })
    this.deps.render()
  }

  setSearch(search: string): void {
    this.deps.setState({
      ...this.deps.getState(),
      search,
    })
    this.deps.render()
  }

  setGrantCredential(credentialId: string): void {
    this.deps.setState({
      ...this.deps.getState(),
      grantCredentialId: credentialId,
    })
    this.deps.render()
  }

  async refreshList(): Promise<void> {
    this.syncFromContext()
    const state = this.deps.getState()
    const workspaceId = state.workspaceId.trim()
    if (!workspaceId || state.listStatus === "loading") {
      return
    }
    const hasExisting = state.mcps.length + state.scripts.length + state.connectors.length > 0
    this.deps.setState({
      ...state,
      listStatus: hasExisting ? "stale" : "loading",
      listMessage: hasExisting ? "" : "loading extensions",
    })
    this.deps.render()
    try {
      const client = await this.deps.ensureClient()
      const [mcpResponse, scriptResponse, connectorResponse, environmentResponse, credentialResponse, adapterResponse, apps] = await Promise.all([
        client.send<Record<string, unknown>>(listMcpServersRequest(workspaceId)),
        client.send<Record<string, unknown>>(listScriptsRequest(workspaceId)),
        client.send<Record<string, unknown>>(listConnectorsRequest()),
        client.send<Record<string, unknown>>(listEnvironmentsRequest(workspaceId)),
        client.send<Record<string, unknown>>(listCredentialsRequest()),
        client.send<Record<string, unknown>>(listConnectorAdaptersRequest()),
        // An App list that cannot be read (an older kernel, an error) leaves
        // bound Apps' status unknown rather than inactive.
        client.send<Record<string, unknown>>(listAppInstallationsRequest())
          .then(extensionAppListFromResponse, () => null),
      ])
      const currentState = this.deps.getState()
      if (currentState.workspaceId.trim() !== workspaceId) {
        return
      }
      this.deps.setState({
        ...currentState,
        mcps: extensionMcpListFromResponse(mcpResponse),
        scripts: extensionScriptListFromResponse(scriptResponse),
        connectors: extensionConnectorListFromResponse(connectorResponse),
        environments: extensionEnvironmentListFromResponse(environmentResponse),
        credentials: extensionCredentialListFromResponse(credentialResponse),
        connectorAdapters: extensionConnectorAdapterListFromResponse(adapterResponse),
        apps,
        selectedMcp: currentState.selectedKind === "mcp" ? currentState.selectedMcp : null,
        selectedScript: currentState.selectedKind === "script" ? currentState.selectedScript : null,
        selectedConnector: currentState.selectedKind === "connector" ? currentState.selectedConnector : null,
        listStatus: "ready",
        listMessage: "",
      })
    } catch (error) {
      this.deps.setState({
        ...this.deps.getState(),
        listStatus: hasExisting ? "stale" : "error",
        listMessage: error instanceof Error ? error.message : "extensions unavailable",
      })
    }
    this.deps.render()
  }

  async selectItem(kind: ExtensionKind, name: string): Promise<void> {
    const current = this.deps.getState()
    if (selectedExtensionDetailMatches(current, kind, name)) {
      return
    }
    const cached = this.detailCache.get(`${kind}:${name}`)
    if (cached) {
      this.deps.setState(selectedExtensionDetailState(current, kind, name, cached))
      this.deps.render()
      return
    }
    this.deps.setState({
      ...current,
      selectedKind: kind,
      selectedName: name,
      selectedMcp: null,
      selectedScript: null,
      selectedConnector: null,
      detailStatus: "loading",
      detailMessage: "",
      grantConfirmation: null,
    })
    this.deps.render()
    if (kind === "app") {
      // An App's detail is its list entry; there is nothing further to fetch.
      this.deps.setState({ ...this.deps.getState(), detailStatus: "ready" })
      this.deps.render()
      return
    }
    try {
      const client = await this.deps.ensureClient()
      const state = this.deps.getState()
      const response = await client.send<Record<string, unknown>>(
        kind === "mcp"
          ? getMcpServerRequest(state.workspaceId, name)
          : kind === "script"
            ? getScriptRequest(state.workspaceId, name)
            : getConnectorRequest(name),
      )
      const currentState = this.deps.getState()
      if (currentState.selectedKind !== kind || currentState.selectedName !== name) {
        return
      }
      const selected = kind === "mcp" ? extensionMcpFromResponse(response)
        : kind === "script" ? extensionScriptFromResponse(response)
          : extensionConnectorFromResponse(response)
      if (selected) {
        this.detailCache.set(`${kind}:${name}`, selected)
      }
      this.deps.setState({
        ...currentState,
        ...selectedExtensionFields(kind, selected),
        detailStatus: "ready",
        detailMessage: "",
      })
    } catch (error) {
      const currentState = this.deps.getState()
      if (currentState.selectedKind !== kind || currentState.selectedName !== name) {
        return
      }
      this.deps.setState({
        ...currentState,
        detailStatus: "error",
        detailMessage: error instanceof Error ? error.message : "detail unavailable",
      })
    }
    this.deps.render()
  }

  async runGrantAction(kind: ExtensionKind, name: string, action: "grant" | "revoke"): Promise<void> {
    const agent = this.selectedAgent()
    if (!agent) {
      this.deps.setState({
        ...this.deps.getState(),
        detailStatus: "error",
        detailMessage: "select an agent before changing grants",
      })
      this.deps.render()
      return
    }
    const lockReason = extensionGrantActionLockReason({
      agent,
      currentUserId: this.deps.currentUserId?.() ?? null,
      sessionOwnerUserId: this.deps.sessionOwnerUserId?.() ?? null,
    })
    if (lockReason) {
      this.deps.setState({
        ...this.deps.getState(),
        detailStatus: "error",
        detailMessage: lockReason,
      })
      this.deps.render()
      return
    }
    const agentRef = agent.agentRef || agent.id
    const actionState = this.deps.getState()
    const actionWorkspaceId = actionState.workspaceId
    const actionSelectedAgentId = actionState.selectedAgentId
    let grant: AgentExtensionGrant
    try {
      grant = grantForExtension(kind, name, actionState)
    } catch (error) {
      this.deps.setState({
        ...this.deps.getState(),
        detailStatus: "error",
        detailMessage: error instanceof Error ? error.message : `${action} failed`,
      })
      this.deps.render()
      return
    }
    if (
      activeHomeProxyGrantNeedsConfirmation(kind, action, agent.remoteExecution)
      && !extensionGrantConfirmationMatches(actionState.grantConfirmation, kind, name, agentRef)
    ) {
      this.deps.setState({
        ...this.deps.getState(),
        grantConfirmation: extensionGrantConfirmation(kind, name, agentRef),
        detailStatus: "ready",
        detailMessage: activeHomeProxyGrantConfirmationMessage(kind, name, agentRef),
      })
      this.deps.render()
      return
    }
    const actionKey = `${kind}:${name}`
    this.deps.setState({
      ...this.deps.getState(),
      actionInFlight: actionKey,
      detailMessage: "",
      grantConfirmation: null,
    })
    this.deps.render()
    try {
      const client = await this.deps.ensureClient()
      const currentState = this.deps.getState()
      if (currentState.workspaceId !== actionWorkspaceId || currentState.selectedAgentId !== actionSelectedAgentId) {
        throw new Error("extension grant target changed; retry from the current Extensions panel")
      }
      const response = await client.send<Record<string, unknown>>(
        action === "grant"
          ? grantAgentExtensionRequest(actionWorkspaceId, agentRef, grant)
          : revokeAgentExtensionRequest(agentRef, kind, name),
      )
      const reconciledAgent = extensionAgentFromGrantResponse(response, action)
      validateExtensionGrantAgent(reconciledAgent, agentRef, agent, action)
      const agentSnapshot = {
        focused_agent_id: this.deps.focusedAgentId(),
        agents: [reconciledAgent],
      }
      this.deps.reconcileAgentSnapshot(agentSnapshot)
      const sessionId = this.deps.sessionId()
      if (sessionId) {
        this.deps.reconcileWorkflowAgentSnapshot?.(sessionId, agentSnapshot)
      }
      this.deps.setState({
        ...this.deps.getState(),
        actionInFlight: null,
        grantConfirmation: null,
        detailStatus: "ready",
        detailMessage: "",
      })
    } catch (error) {
      this.deps.setState({
        ...this.deps.getState(),
        actionInFlight: null,
        grantConfirmation: null,
        detailStatus: "error",
        detailMessage: error instanceof Error ? error.message : `${action} failed`,
      })
    }
    this.deps.render()
  }

  async retryRemoteExtensionSync(agentRef: string): Promise<void> {
    const actionKey = `sync:${agentRef}`
    const expectedAgent = this.deps.agents().find((agent) => agent.id === agentRef || agent.agentRef === agentRef) ?? null
    if (!expectedAgent) {
      this.deps.setState({
        ...this.deps.getState(),
        actionInFlight: null,
        detailStatus: "error",
        detailMessage: `remote extension sync target ${agentRef} is no longer available; refresh agents before retrying`,
      })
      this.deps.render()
      return
    }
    if (!agentHasHomeProxyControlSurface(expectedAgent)) {
      this.deps.setState({
        ...this.deps.getState(),
        actionInFlight: null,
        detailStatus: "error",
        detailMessage: `remote extension sync target ${agentRef} has no active home-proxy tools; grant a home-owned MCP, script, connector or App first`,
      })
      this.deps.render()
      return
    }
    this.deps.setState({
      ...this.deps.getState(),
      actionInFlight: actionKey,
      detailMessage: "",
    })
    this.deps.render()
    try {
      const client = await this.deps.ensureClient()
      const currentExpectedAgent = this.deps.agents().find((agent) => agent.id === agentRef || agent.agentRef === agentRef) ?? null
      if (!extensionPanelAgentTargetMatches(expectedAgent, currentExpectedAgent)) {
        throw new Error(`remote extension sync target ${agentRef} is no longer available; refresh agents before retrying`)
      }
      if (!agentHasHomeProxyControlSurface(currentExpectedAgent)) {
        throw new Error(`remote extension sync target ${agentRef} has no active home-proxy tools; grant a home-owned MCP, script, connector or App first`)
      }
      const response = await client.send<Record<string, unknown>>(syncRemoteExtensionManifestRequest(agentRef))
      const agent = recordField(response, "RemoteExtensionManifestSynced").agent
      if (!agent || typeof agent !== "object" || Array.isArray(agent)) {
        throw new Error("machine returned malformed remote extension sync response")
      }
      const syncedAgent = agent as Record<string, unknown>
      validateRemoteExtensionSyncAgent(syncedAgent, agentRef, expectedAgent)
      const detailMessage = formatRemoteExtensionRetryMessage(syncedAgent)
      this.deps.reconcileAgentSnapshot({
        focused_agent_id: this.deps.focusedAgentId(),
        agents: [syncedAgent],
      })
      this.deps.setState({
        ...this.deps.getState(),
        actionInFlight: null,
        detailStatus: "ready",
        detailMessage,
      })
    } catch (error) {
      this.deps.setState({
        ...this.deps.getState(),
        actionInFlight: null,
        detailStatus: "error",
        detailMessage: error instanceof Error ? error.message : "sync retry failed",
      })
    }
    this.deps.render()
  }

  async loadHomeExtensionAudit(agentRef: string): Promise<void> {
    const actionKey = `audit:${agentRef}`
    const expectedAgent = this.deps.agents().find((agent) => agent.id === agentRef || agent.agentRef === agentRef) ?? null
    if (!expectedAgent) {
      this.deps.setState({
        ...this.deps.getState(),
        actionInFlight: null,
        auditAgentRef: agentRef,
        auditStatus: "error",
        auditMessage: `home extension audit target ${agentRef} is no longer available; refresh agents before retrying`,
      })
      this.deps.render()
      return
    }
    if (!agentHasHomeProxyControlSurface(expectedAgent)) {
      this.deps.setState({
        ...this.deps.getState(),
        actionInFlight: null,
        auditAgentRef: agentRef,
        auditStatus: "error",
        auditMessage: `home extension audit target ${agentRef} has no active home-proxy tools; grant a home-owned MCP, script, connector or App first`,
      })
      this.deps.render()
      return
    }
    this.deps.setState({
      ...this.deps.getState(),
      actionInFlight: actionKey,
      auditAgentRef: agentRef,
      auditStatus: "loading",
      auditMessage: "loading audit events...",
    })
    this.deps.render()
    try {
      const client = await this.deps.ensureClient()
      const currentExpectedAgent = this.deps.agents().find((agent) => agent.id === agentRef || agent.agentRef === agentRef) ?? null
      if (!extensionPanelAgentTargetMatches(expectedAgent, currentExpectedAgent)) {
        throw new Error(`home extension audit target ${agentRef} is no longer available; refresh agents before retrying`)
      }
      if (!agentHasHomeProxyControlSurface(currentExpectedAgent)) {
        throw new Error(`home extension audit target ${agentRef} has no active home-proxy tools; grant a home-owned MCP, script, connector or App first`)
      }
      const response = await client.send<Record<string, unknown>>(listHomeExtensionAuditRequest(agentRef, 20))
      const payload = recordField(response, "HomeExtensionAuditListed")
      const events = validateHomeExtensionAuditResponse(payload, agentRef, expectedAgent)
      this.deps.setState({
        ...this.deps.getState(),
        actionInFlight: null,
        auditAgentRef: agentRef,
        auditStatus: "ready",
        auditMessage: "",
        auditEvents: events,
      })
    } catch (error) {
      this.deps.setState({
        ...this.deps.getState(),
        actionInFlight: null,
        auditAgentRef: agentRef,
        auditStatus: "error",
        auditMessage: error instanceof Error ? error.message : "audit unavailable",
      })
    }
    this.deps.render()
  }

  openContentViewer(kind: ExtensionKind, name: string): void {
    const state = this.deps.getState()
    const extension = selectedExtensionForContent(state, kind, name)
    if (!extension) {
      return
    }
    const context = this.deps.currentContext()
    if (kind === "mcp" || kind === "connector") {
      const path = `.chariox/extensions/${kind}/${name}.json`
      const definition = extension as CharioxMcpServerConfig | CharioxConnectorDefinition
      this.deps.openFileViewer({
        sourceKey: context.key,
        directoryPath: context.directory,
        worktreeId: context.worktreeId || context.directory,
        path,
        canRefresh: false,
        loadingMessage: "",
        unavailableMessage: "",
        virtualContent: extensionDefinitionFileContent(path, definition),
      })
      return
    }
    const path = (extension as CharioxScriptMetadata).path
    const relativePath = relativeExtensionPathForWorkspace(path, context.directory, context.worktreeId)
    this.deps.openFileViewer({
      sourceKey: context.key,
      directoryPath: context.directory,
      worktreeId: context.worktreeId || context.directory,
      path: relativePath ?? path,
      canRefresh: Boolean(relativePath),
      loadingMessage: "loading script",
      unavailableMessage: `Script preview is available for workspace files. Global extension preview needs a machine content endpoint.`,
    })
  }

  openComposer(kind: ExtensionsPanelComposerKind): void {
    const lockReason = this.composeLockReason()
    if (lockReason) {
      this.deps.setState({
        ...this.deps.getState(),
        composerKind: null,
        composerMessage: lockReason,
        detailStatus: "error",
        detailMessage: lockReason,
      })
      this.deps.render()
      return
    }
    this.deps.setState({
      ...this.deps.getState(),
      composerKind: kind,
      composerMessage: "",
      selectedKind: null,
      selectedName: null,
    })
    this.deps.render()
  }

  closeComposer(): void {
    this.deps.setState({
      ...this.deps.getState(),
      composerKind: null,
      composerMessage: "",
    })
    this.deps.render()
  }

  async submitComposer(form: HTMLFormElement): Promise<void> {
    const state = this.deps.getState()
    const kind = state.composerKind
    if (!kind) {
      return
    }
    const lockReason = this.composeLockReason()
    if (lockReason) {
      this.deps.setState({
        ...state,
        actionInFlight: null,
        composerKind: null,
        composerMessage: lockReason,
        detailStatus: "error",
        detailMessage: lockReason,
      })
      this.deps.render()
      return
    }
    this.deps.setState({ ...state, actionInFlight: `compose:${kind}`, composerMessage: "" })
    this.deps.render()
    try {
      const client = await this.deps.ensureClient()
      const data = new FormData(form)
      if (kind === "mcp") {
        const response = await client.send<Record<string, unknown>>(installMcpServerRequest(state.workspaceId, mcpConfigFromForm(data)))
        const mcp = extensionMcpFromInstallResponse(response)
        this.deps.setState({ ...this.deps.getState(), actionInFlight: null, composerKind: null, selectedKind: mcp ? "mcp" : null, selectedName: mcp?.name ?? null })
      } else {
        const response = await client.send<Record<string, unknown>>(upsertConnectorRequest(connectorFromForm(data)))
        const connector = extensionConnectorFromUpsertResponse(response)
        this.deps.setState({ ...this.deps.getState(), actionInFlight: null, composerKind: null, selectedKind: connector ? "connector" : null, selectedName: connector?.name ?? null })
      }
      await this.refreshList()
    } catch (error) {
      this.deps.setState({
        ...this.deps.getState(),
        actionInFlight: null,
        composerMessage: error instanceof Error ? error.message : "save failed",
      })
      this.deps.render()
    }
  }

  selectedAgent(): ExtensionsPanelAgent | null {
    const state = this.deps.getState()
    return state.selectedAgentId
      ? this.deps.agents().find((agent) => agent.id === state.selectedAgentId) ?? null
      : null
  }

  private composeLockReason(): string | null {
    return extensionComposeLockReason({
      sessionSelected: Boolean(this.deps.sessionId()),
      currentUserId: this.deps.currentUserId?.() ?? null,
      sessionOwnerUserId: this.deps.sessionOwnerUserId?.() ?? null,
    })
  }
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

export function extensionConnectorAdapterListFromResponse(response: Record<string, unknown>): Record<string, unknown>[] {
  return objectArrayField(recordField(response, "ConnectorAdaptersListed"), "adapters", "connector adapter list")
}

export function extensionMcpFromResponse(response: Record<string, unknown>): CharioxMcpServerConfig | null {
  const mcp = recordField(response, "McpServer").mcp
  return mcp && typeof mcp === "object" && !Array.isArray(mcp)
    ? mcp as CharioxMcpServerConfig
    : null
}

function extensionMcpFromInstallResponse(response: Record<string, unknown>): CharioxMcpServerConfig | null {
  const mcp = recordField(response, "McpServerInstalled").mcp
  return mcp && typeof mcp === "object" && !Array.isArray(mcp)
    ? mcp as CharioxMcpServerConfig
    : null
}

function extensionScriptFromResponse(response: Record<string, unknown>): CharioxScriptMetadata | null {
  const script = recordField(response, "Script").script
  return script && typeof script === "object" && !Array.isArray(script)
    ? script as CharioxScriptMetadata
    : null
}

function extensionConnectorFromResponse(response: Record<string, unknown>): CharioxConnectorDefinition | null {
  const connector = recordField(response, "Connector").connector
  return connector && typeof connector === "object" && !Array.isArray(connector)
    ? connector as CharioxConnectorDefinition
    : null
}

function extensionConnectorFromUpsertResponse(response: Record<string, unknown>): CharioxConnectorDefinition | null {
  const connector = recordField(response, "ConnectorUpserted").connector
  return connector && typeof connector === "object" && !Array.isArray(connector)
    ? connector as CharioxConnectorDefinition
    : null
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

function selectedExtensionDetailMatches(state: ExtensionsPanelState, kind: ExtensionKind, name: string): boolean {
  if (state.selectedKind !== kind || state.selectedName !== name || state.detailStatus !== "ready") {
    return false
  }
  return Boolean(selectedExtensionForContent(state, kind, name))
}

function selectedExtensionDetailState(
  state: ExtensionsPanelState,
  kind: ExtensionKind,
  name: string,
  extension: CharioxMcpServerConfig | CharioxScriptMetadata | CharioxConnectorDefinition,
): ExtensionsPanelState {
  return {
    ...state,
    selectedKind: kind,
    selectedName: name,
    ...selectedExtensionFields(kind, extension),
    detailStatus: "ready",
    detailMessage: "",
    grantConfirmation: null,
  }
}

function selectedExtensionFields(
  kind: ExtensionKind,
  extension: CharioxMcpServerConfig | CharioxScriptMetadata | CharioxConnectorDefinition | null,
): Pick<ExtensionsPanelState, "selectedMcp" | "selectedScript" | "selectedConnector"> {
  return {
    selectedMcp: kind === "mcp" ? extension as CharioxMcpServerConfig | null : null,
    selectedScript: kind === "script" ? extension as CharioxScriptMetadata | null : null,
    selectedConnector: kind === "connector" ? extension as CharioxConnectorDefinition | null : null,
  }
}

function selectedExtensionForContent(
  state: ExtensionsPanelState,
  kind: ExtensionKind,
  name: string,
): CharioxMcpServerConfig | CharioxScriptMetadata | CharioxConnectorDefinition | null {
  if (kind === "mcp") return state.selectedMcp?.name === name ? state.selectedMcp : state.mcps.find((item) => item.name === name) ?? null
  if (kind === "script") return state.selectedScript?.name === name ? state.selectedScript : state.scripts.find((item) => item.name === name) ?? null
  return state.selectedConnector?.name === name ? state.selectedConnector : state.connectors.find((item) => item.name === name) ?? null
}

function extensionDefinitionFileContent(
  path: string,
  extension: CharioxMcpServerConfig | CharioxConnectorDefinition,
): WorkspaceFileContent {
  const content = `${JSON.stringify(extension, null, 2)}\n`
  return {
    workspace_id: "extension-definition",
    worktree_id: "extension-definition",
    path,
    name: path.split("/").at(-1) ?? "extension.json",
    language: "json",
    mime: "application/json",
    encoding: "utf-8",
    content_text: content,
    size_bytes: new TextEncoder().encode(content).length,
    mtime_ms: 0,
    fingerprint: `extension:${extension.name}`,
    truncated: false,
    additions: 0,
    deletions: 0,
    compare_ref: "extension definition",
    generated_at_ms: 0,
  }
}

export function relativeExtensionPathForWorkspace(path: string, workspaceId: string, worktreeId: string): string | null {
  const normalizedPath = normalizeExtensionPath(path)
  for (const root of [worktreeId, workspaceId]) {
    const normalizedRoot = normalizeExtensionPath(root)
    if (normalizedRoot && normalizedPath.startsWith(`${normalizedRoot}/`)) {
      return normalizedPath.slice(normalizedRoot.length + 1)
    }
  }
  return null
}


export function extensionsPanelSourceKey(
  workspace: WorkspacePanelContext,
  sessionId: string,
  agents: readonly ExtensionsPanelAgent[],
): string {
  return `${workspace.directory}:${sessionId}:${agents.map((agent) => `${agent.id}:${(agent.extensionGrants ?? []).map(extensionGrantKey).join(",")}:${agent.mcpGrants.join(",")}`).join("|")}`
}

function grantForExtension(
  kind: ExtensionKind,
  name: string,
  state: ExtensionsPanelState,
): AgentExtensionGrant {
  if (kind === "script") {
    return {
      kind,
      name,
      environment: defaultEnvironmentForScript(state.selectedScript ?? state.scripts.find((script) => script.name === name) ?? null, state.environments),
    }
  }
  if (kind === "connector") {
    const connector = state.selectedConnector ?? state.connectors.find((candidate) => candidate.name === name) ?? null
    const credential = connector?.credential?.required
      ? selectedCredentialForUse(state, "connector")
      : null
    if (connector?.credential?.required && !credential) {
      throw new Error("select a connector credential before granting")
    }
    return {
      kind,
      name,
      max_safety: "read",
      ...(credential ? { credential } : {}),
    }
  }
  return { kind, name }
}

function selectedCredentialForUse(state: ExtensionsPanelState, use: string): string | null {
  const credentials = state.credentials.filter((credential) => !credential.allowed_uses?.length || credential.allowed_uses.includes(use))
  if (state.grantCredentialId && credentials.some((credential) => credential.id === state.grantCredentialId)) {
    return state.grantCredentialId
  }
  return credentials[0]?.id ?? null
}

function extensionPanelAgentTargetMatches(
  expected: ExtensionsPanelAgent,
  current: ExtensionsPanelAgent | null,
): boolean {
  return Boolean(current && current.id === expected.id && (current.agentRef || current.id) === (expected.agentRef || expected.id))
}

function mcpConfigFromForm(data: FormData): Record<string, unknown> {
  const name = formString(data, "name")
  const transport = formString(data, "transport") || "stdio"
  const common = {
    name,
    enabled: true,
    required: data.get("required") === "on",
    tool_timeout_sec: formNumber(data, "toolTimeoutSec"),
  }
  const credential = formString(data, "credential")
  if (transport === "http") {
    return {
      ...common,
      transport: {
        type: "streamable_http",
        url: formString(data, "url"),
        bearer_token_credential: credential || null,
        http_headers: {},
        credential_http_headers: {},
        env_http_headers: {},
      },
    }
  }
  const envName = formString(data, "credentialEnv") || "API_KEY"
  return {
    ...common,
    transport: {
      type: "stdio",
      command: formString(data, "command"),
      args: formList(data, "args"),
      env: {},
      credential_env: credential ? { [envName]: { credential } } : {},
      env_vars: [],
      cwd: formString(data, "cwd") || null,
    },
  }
}

function connectorFromForm(data: FormData): Record<string, unknown> {
  const operation = formString(data, "operation") || "call"
  return {
    kind: "connector",
    name: formString(data, "name"),
    description: formString(data, "description"),
    adapter: formString(data, "adapter") || "http",
    credential: data.get("credentialRequired") === "on" ? { required: true } : null,
    timeout_ms: formNumber(data, "timeoutMs") ?? 30000,
    max_response_bytes: formNumber(data, "maxResponseBytes") ?? 1048576,
    operations: [{
      name: operation,
      description: formString(data, "operationDescription") || operation,
      safety: formString(data, "safety") || "read",
      input_schema: connectorInputSchema(data),
      config: {
        method: formString(data, "method") || "GET",
        base_url: formString(data, "baseUrl"),
        path: formString(data, "path") || "",
        headers: formJsonObject(data, "headers"),
        query: formJsonObject(data, "query"),
        body_json: formJsonValue(data, "bodyJson"),
      },
    }],
  }
}

function connectorInputSchema(data: FormData): Record<string, unknown> {
  const raw = formString(data, "inputSchema")
  if (raw) {
    return formJsonValue(data, "inputSchema") as Record<string, unknown>
  }
  return { type: "object", additionalProperties: true }
}

function formString(data: FormData, name: string): string {
  const value = data.get(name)
  return typeof value === "string" ? value.trim() : ""
}

function formList(data: FormData, name: string): string[] {
  const value = formString(data, name)
  return value ? value.split(/\s+/).filter(Boolean) : []
}

function formNumber(data: FormData, name: string): number | null {
  const value = formString(data, name)
  if (!value) return null
  const parsed = Number(value)
  return Number.isFinite(parsed) ? parsed : null
}

function formJsonObject(data: FormData, name: string): Record<string, unknown> {
  const value = formJsonValue(data, name)
  return value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : {}
}

function formJsonValue(data: FormData, name: string): unknown {
  const value = formString(data, name)
  if (!value) return null
  return JSON.parse(value)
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

function normalizeExtensionPath(value: string): string {
  return value.trim().replace(/\/+/g, "/").replace(/\/$/, "")
}

function formatRemoteExtensionRetryMessage(agent: Record<string, unknown>): string {
  const sync = recordField(agent, "remote_extension_manifest_sync")
  const state = typeof sync.state === "string" ? sync.state : "requested"
  const parts = [
    `remote extension sync: ${state}`,
    typeof sync.manifest_hash === "string" ? `hash=${sync.manifest_hash.slice(0, 12)}` : null,
    sync.pending_revoke === true ? "pending revoke" : null,
    typeof sync.last_error === "string" && sync.last_error ? `error=${sync.last_error}` : null,
  ].filter(Boolean)
  return parts.join(", ")
}

function validateRemoteExtensionSyncAgent(
  agent: Record<string, unknown>,
  agentRef: string,
  expectedAgent: ExtensionsPanelAgent | null,
): void {
  const returnedId = stringField(agent, "id")
  const returnedRef = stringField(agent, "agent_ref") ?? stringField(agent, "agentRef")
  const expectedRefs = new Set([
    agentRef,
    expectedAgent?.id,
    expectedAgent?.agentRef ?? null,
  ].filter((value): value is string => Boolean(value)))
  if ((returnedId || returnedRef) && !expectedRefs.has(returnedId ?? "") && !expectedRefs.has(returnedRef ?? "")) {
    throw new Error(`machine returned remote extension sync for agent ${returnedRef ?? returnedId}, expected ${agentRef}`)
  }
}

function agentHasHomeProxyControlSurface(agent: ExtensionsPanelAgent | null): boolean {
  return Boolean(
    agent?.remoteExecution
      && (
        hasActiveHomeProxyExtensionGrants(agent.extensionGrants ?? [])
        || agent.remoteExtensionManifestSync?.pending_revoke === true
      ),
  )
}

function validateExtensionGrantAgent(
  agent: Record<string, unknown>,
  agentRef: string,
  expectedAgent: ExtensionsPanelAgent,
  action: "grant" | "revoke",
): void {
  const returnedId = stringField(agent, "id")
  const returnedRef = stringField(agent, "agent_ref") ?? stringField(agent, "agentRef")
  const expectedRefs = new Set([
    agentRef,
    expectedAgent.id,
    expectedAgent.agentRef ?? null,
  ].filter((value): value is string => Boolean(value)))
  if ((returnedId || returnedRef) && !expectedRefs.has(returnedId ?? "") && !expectedRefs.has(returnedRef ?? "")) {
    throw new Error(`machine returned extension ${action} for agent ${returnedRef ?? returnedId}, expected ${agentRef}`)
  }
}

function validateHomeExtensionAuditResponse(
  payload: Record<string, unknown>,
  agentRef: string,
  expectedAgent: ExtensionsPanelAgent | null,
): Record<string, unknown>[] {
  const events = payload.events
  if (!Array.isArray(events) || events.some((event) => !event || typeof event !== "object" || Array.isArray(event))) {
    throw new Error("machine returned malformed home extension audit response")
  }
  const expectedRefs = new Set([
    agentRef,
    expectedAgent?.id,
    expectedAgent?.agentRef ?? null,
  ].filter((value): value is string => Boolean(value)))
  const returnedRefs = auditAgentRefs(payload)
  const unexpected = returnedRefs.find((ref) => !expectedRefs.has(ref))
  if (unexpected) {
    throw new Error(`machine returned home extension audit for agent ${unexpected}, expected ${agentRef}`)
  }
  return events as Record<string, unknown>[]
}

function auditAgentRefs(payload: Record<string, unknown>): string[] {
  const refs = new Set<string>()
  addAuditAgentRefs(refs, payload)
  const events = payload.events
  if (Array.isArray(events)) {
    for (const event of events) {
      if (!event || typeof event !== "object" || Array.isArray(event)) {
        continue
      }
      const eventPayload = (event as Record<string, unknown>).payload
      if (eventPayload && typeof eventPayload === "object" && !Array.isArray(eventPayload)) {
        addAuditAgentRefs(refs, eventPayload as Record<string, unknown>)
      }
    }
  }
  return [...refs]
}

function addAuditAgentRefs(refs: Set<string>, value: Record<string, unknown>): void {
  for (const key of ["agent_ref", "agent_id", "home_agent_id"]) {
    const ref = stringField(value, key)
    if (ref) {
      refs.add(ref)
    }
  }
}

function recordField(value: Record<string, unknown>, field: string): Record<string, unknown> {
  const nested = value[field]
  return nested && typeof nested === "object" && !Array.isArray(nested)
    ? nested as Record<string, unknown>
    : {}
}

function objectArrayField(record: Record<string, unknown>, field: string, label: string): Record<string, unknown>[] {
  const value = record[field]
  if (!Array.isArray(value) || value.some((item) => !item || typeof item !== "object" || Array.isArray(item))) {
    throw new Error(`machine returned malformed extension ${label} response`)
  }
  return value as Record<string, unknown>[]
}

function stringField(value: Record<string, unknown>, field: string): string | null {
  const candidate = value[field]
  return typeof candidate === "string" && candidate.trim() ? candidate : null
}

/** Active installations only: an inactive App has no tools to bind. Null
 * when the answer is not an App list. */
export function extensionAppListFromResponse(response: Record<string, unknown> | undefined): ExtensionsPanelApp[] | null {
  const listed = response?.AppInstallationsListed as { installations?: unknown } | undefined
  if (!Array.isArray(listed?.installations)) return null
  return listed.installations.flatMap((entry): ExtensionsPanelApp[] => {
    if (!entry || typeof entry !== "object") return []
    const record = entry as Record<string, unknown>
    const release = record.active_release as { version?: unknown } | null | undefined
    if (typeof record.installation_id !== "string" || typeof record.app_id !== "string" || !release) return []
    return [{
      installation_id: record.installation_id,
      app_id: record.app_id,
      version: typeof release.version === "string" ? release.version : null,
    }]
  })
}

/** Up to 100 installations: the panel binds Apps, it does not page them. */
function listAppInstallationsRequest(): Record<string, unknown> {
  return { ListAppInstallations: { limit: 100 } }
}
