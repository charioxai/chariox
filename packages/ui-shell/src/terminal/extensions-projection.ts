// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { compactLocalDateTime } from "@chariox/terminal-domain"
import type {
  ExtensionsSidebarPanelDetailRowView,
  ExtensionsSidebarPanelDetailView,
  ExtensionsSidebarPanelView,
} from "../react/terminal/ExtensionsSidebarPanelMount.js"
import type {
  WorkspaceFileViewerView,
} from "../react/terminal/WorkspaceFileViewerMount.js"
import type {
  AgentExtensionGrant,
  CharioxConnectorDefinition,
  CharioxCredentialConfig,
  CharioxMcpServerConfig,
  CharioxScriptMetadata,
  ExtensionKind,
  RemoteExtensionManifestSyncStatus,
} from "@chariox/kernel-transport/kernel-requests"
import type {
  ExtensionsPanelApp,
  ExtensionsPanelFilter,
  ExtensionsPanelState,
} from "./extensions-state.js"
import {
  extensionGrantKey,
  hasExtensionGrant,
} from "./extension-grants.js"
import {
  extensionComposeLockReason,
  extensionGrantActionLockReason,
} from "./extension-action-authority.js"
import {
  activeHomeProxyGrantNeedsConfirmation,
  activeHomeProxyGrantConfirmationMessage,
  extensionGrantConfirmationMatches,
} from "./extension-grant-confirmation.js"
import {
  formatRemoteExtensionSyncNextAction,
} from "../ui/remote-extension-sync-next-action.js"
import {
  hasActiveHomeProxyExtensionGrants,
} from "../ui/extension-grant-placement.js"
import {
  homeExtensionAuditRecoveryAction,
} from "./home-extension-audit-policy.js"

export type ExtensionsPanelProjectionAgent = {
  readonly id: string
  readonly alias?: string | null
  readonly agentRef?: string | null
  readonly remoteExecution?: Record<string, unknown> | null
  readonly extensionGrants?: readonly AgentExtensionGrant[]
  readonly mcpGrants: readonly string[]
  readonly remoteExtensionManifestSync?: RemoteExtensionManifestSyncStatus | null
}

type ExtensionsSidebarPanelProjectionInput = {
  readonly state: ExtensionsPanelState
  readonly agents: readonly ExtensionsPanelProjectionAgent[]
  readonly currentUserId?: string | null
  readonly sessionOwnerUserId?: string | null
  readonly sessionSelected: boolean
  readonly sessionLabel: string
  readonly fileViewer: WorkspaceFileViewerView | null
}

export type ExtensionPanelItem = {
  readonly kind: ExtensionKind
  readonly name: string
  readonly description: string
  readonly effective: "now" | "reload"
  readonly mcp?: CharioxMcpServerConfig
  readonly script?: CharioxScriptMetadata
  readonly connector?: CharioxConnectorDefinition
  readonly app?: ExtensionsPanelApp
}

type ExtensionPlacement = {
  readonly label: "worker-local" | "home-proxy"
  readonly authority: "worker" | "home"
  readonly definitionOrigin: "worker" | "home"
  readonly executionLocation: "worker" | "home"
}

const extensionSectionOrder = ["mcp", "script", "connector", "app"] as const
const HOME_EXTENSION_AUDIT_BOUNDARY = "home grants, validates, and executes; worker receives projected tools only; credentials stay home"

export function extensionsSidebarPanelViewForState(
  input: ExtensionsSidebarPanelProjectionInput,
): ExtensionsSidebarPanelView {
  const selectedAgent = selectedExtensionsPanelAgent(input.state, input.agents)
  const grantedKeys = selectedAgent
    ? new Set((selectedAgent.extensionGrants ?? []).map(extensionGrantKey))
    : null
  const items = filteredExtensionsPanelItems(input.state, selectedAgent, grantedKeys)
  const selected = selectedExtensionsPanelItem(input.state, items)
  const composeLockReason = extensionComposeLockReason(input)
  const itemViews = items.map((item) => extensionsPanelItemView(input.state, item, selectedAgent, input, grantedKeys))
  const itemsByKind = new Map<ExtensionKind, ExtensionsSidebarPanelView["items"][number][]>()
  for (let i = 0; i < items.length; i += 1) {
    const kind = items[i]!.kind
    const bucket = itemsByKind.get(kind)
    if (bucket) bucket.push(itemViews[i]!)
    else itemsByKind.set(kind, [itemViews[i]!])
  }
  return {
    sessionSelected: input.sessionSelected,
    sessionLabel: input.sessionLabel,
    composeLockReason,
    agents: input.agents.map((agent) => ({
      id: agent.id,
      label: extensionAgentLabel(agent),
      ref: extensionAgentTitle(agent),
      detail: extensionAgentRuntimeDetail(agent),
      selected: input.state.selectedAgentId === agent.id,
    })),
    search: input.state.search,
    filter: input.state.filter,
    listMessage: extensionsPanelListMessage(input.state, items),
    filters: (["all", "mcp", "script", "connector", "app", "granted"] as const).map((filter) => ({
      key: filter,
      label: extensionsPanelFilterLabel(filter),
      selected: input.state.filter === filter,
    })),
    items: itemViews,
    sections: extensionSectionOrder.map((kind) => ({
      kind,
      title: extensionsPanelFilterLabel(kind),
      items: itemsByKind.get(kind) ?? [],
    })),
    detail: selected ? extensionsPanelDetailView(input.state, selected, selectedAgent, input) : null,
    composer: input.state.composerKind && !composeLockReason
      ? {
        kind: input.state.composerKind,
        busy: input.state.actionInFlight === `compose:${input.state.composerKind}`,
        message: input.state.composerMessage,
        credentials: credentialsForUse(input.state.credentials, "mcp").map((credential) => ({
          id: credential.id,
          label: credentialLabel(credential),
        })),
        adapters: input.state.connectorAdapters.map((adapter) => ({
          name: String(adapter.name ?? ""),
          label: String(adapter.description ?? adapter.name ?? "adapter"),
        })).filter((adapter) => adapter.name),
      }
      : null,
    fileViewer: input.fileViewer,
  }
}


function remoteManifestNeedsAttention(status: RemoteExtensionManifestSyncStatus | null | undefined): boolean {
  return !status || Boolean(status.pending_revoke) || status.state !== "synced"
}


function extensionAgentLabel(agent: ExtensionsPanelProjectionAgent): string {
  return agent.alias?.trim() || agent.agentRef || agent.id
}

function extensionAgentTitle(agent: ExtensionsPanelProjectionAgent): string {
  const ref = agent.agentRef || agent.id
  return agent.id && agent.id !== ref ? `${ref} [id=${agent.id}]` : ref
}

function extensionAgentRuntimeDetail(agent: ExtensionsPanelProjectionAgent): string {
  const remote = isRemoteExecution(agent.remoteExecution) ? agent.remoteExecution : null
  if (!remote) {
    return "executes on home"
  }
  const worker = stringField(remote, "worker_machine_id") || stringField(remote, "worker_kernel_id") || "remote worker"
  const lease = stringField(remote, "execution_lease_id")
  const workerRun = stringField(remote, "active_worker_provider_run_id")
  const sync = agent.remoteExtensionManifestSync
  const grants = agent.extensionGrants ?? []
  const syncLabel = !sync
    ? hasActiveHomeProxyExtensionGrants(grants)
      ? "manifest pending"
      : "no home-proxy grants"
    : sync.pending_revoke
      ? "pending revoke"
      : sync.state === "synced"
        ? "home-proxy synced"
        : `home-proxy ${sync.state}`
  const showSyncNext = Boolean(sync || hasActiveHomeProxyExtensionGrants(grants))
  const syncNext = showSyncNext && remoteManifestNeedsAttention(sync)
    ? formatRemoteExtensionSyncNextAction(
      sync,
      agent.agentRef || agent.id,
      stringField(remote, "worker_machine_id"),
    )
    : null
  return [
    `remote ${worker}`,
    lease ? `lease ${lease}` : null,
    workerRun ? `worker run ${workerRun}` : null,
    syncLabel,
    syncNext ? `next: ${syncNext}` : null,
  ].filter(Boolean).join(" · ")
}

function selectedExtensionsPanelAgent(
  state: ExtensionsPanelState,
  agents: readonly ExtensionsPanelProjectionAgent[],
): ExtensionsPanelProjectionAgent | null {
  return state.selectedAgentId
    ? agents.find((agent) => agent.id === state.selectedAgentId) ?? null
    : null
}

export function filteredExtensionsPanelItems(
  state: ExtensionsPanelState,
  agent = selectedExtensionsPanelAgent(state, []),
  grantedKeys?: ReadonlySet<string> | null,
): ExtensionPanelItem[] {
  const query = state.search.trim().toLowerCase()
  const mcps = state.mcps.map((mcp): ExtensionPanelItem => ({
    kind: "mcp",
    name: mcp.name,
    description: mcp.description?.trim() || mcpTransportLabel(mcp),
    effective: "reload",
    mcp,
  }))
  const scripts = state.scripts.map((script): ExtensionPanelItem => ({
    kind: "script",
    name: script.name,
    description: script.description || script.path,
    effective: "now",
    script,
  }))
  const connectors = state.connectors.map((connector): ExtensionPanelItem => ({
    kind: "connector",
    name: connector.name,
    description: connector.description || connector.adapter,
    effective: "now",
    connector,
  }))
  // Binding an App grants its tools under the agent's existing permissions.
  // A binding to an App that is no longer active stays listed so it can be
  // revoked; the kernel allows that after an uninstall.
  const listed = state.apps ?? []
  const active = new Set(listed.map((app) => app.installation_id))
  const status = state.apps ? "inactive" as const : "unknown" as const
  const bound = (agent?.extensionGrants ?? [])
    .filter((grant) => grant.kind === "app" && !active.has(grant.name))
    .map((grant): ExtensionsPanelApp => ({ installation_id: grant.name, app_id: grant.name, version: null, status }))
  const apps = [...listed, ...bound].map((app): ExtensionPanelItem => ({
    kind: "app",
    name: app.installation_id,
    description: app.status === "inactive"
      ? "not active: revoke to remove"
      : app.status === "unknown"
        ? "status unknown: the App list is not loaded"
        : app.version ? `${app.app_id} ${app.version}` : app.app_id,
    effective: "reload",
    app,
  }))
  const resolvedGrants = state.filter === "granted"
    ? (grantedKeys !== undefined ? grantedKeys : (agent ? new Set((agent.extensionGrants ?? []).map(extensionGrantKey)) : null))
    : null
  return [...mcps, ...scripts, ...connectors, ...apps]
    .filter((item) => state.filter === "all"
      || state.filter === item.kind
      || (state.filter === "granted" && Boolean(resolvedGrants?.has(extensionGrantKey(item)))))
    .filter((item) => !query || `${item.name} ${item.description}`.toLowerCase().includes(query))
    .sort((left, right) => {
      const leftKind = extensionSectionOrder.indexOf(left.kind)
      const rightKind = extensionSectionOrder.indexOf(right.kind)
      return leftKind === rightKind ? left.name.localeCompare(right.name) : leftKind - rightKind
    })
}

export function selectedExtensionsPanelItem(
  state: ExtensionsPanelState,
  items = filteredExtensionsPanelItems(state),
): ExtensionPanelItem | null {
  if (!state.selectedKind || !state.selectedName) {
    return items[0] ?? null
  }
  return items.find((item) => item.kind === state.selectedKind && item.name === state.selectedName) ?? null
}

export function extensionGrantedToAgent(
  item: ExtensionPanelItem,
  agent: ExtensionsPanelProjectionAgent | null,
): boolean {
  if (!agent) {
    return false
  }
  return hasExtensionGrant(agent.extensionGrants ?? [], item.kind, item.name)
}

export function extensionsPanelListMessage(
  state: ExtensionsPanelState,
  items: readonly ExtensionPanelItem[],
): string {
  if (state.listStatus === "loading" && !items.length) {
    return "loading extensions..."
  }
  if (state.listStatus === "error" && !items.length) {
    return state.listMessage || "extensions unavailable"
  }
  return "no extensions match"
}

export function extensionsPanelFilterLabel(filter: ExtensionsPanelFilter): string {
  return filter === "mcp" ? "MCPs"
    : filter === "script" ? "Scripts"
        : filter === "connector" ? "Connectors"
          : filter === "app" ? "Apps"
          : filter === "granted" ? "Granted"
            : "All"
}

function extensionsPanelItemView(
  state: ExtensionsPanelState,
  item: ExtensionPanelItem,
  agent: ExtensionsPanelProjectionAgent | null,
  authority: Pick<ExtensionsSidebarPanelProjectionInput, "currentUserId" | "sessionOwnerUserId"> = {},
  grantedKeys?: ReadonlySet<string> | null,
): ExtensionsSidebarPanelView["items"][number] {
  const selected = state.selectedKind === item.kind && state.selectedName === item.name
  const granted = grantedKeys !== undefined
    ? Boolean(grantedKeys?.has(extensionGrantKey(item)))
    : extensionGrantedToAgent(item, agent)
  const transport = item.mcp ? mcpTransportLabel(item.mcp) : item.kind
  const actionKey = `${item.kind}:${item.name}`
  const actionBusy = state.actionInFlight === actionKey
  const lockReason = extensionGrantActionLockReason({
    agent,
    currentUserId: authority.currentUserId,
    sessionOwnerUserId: authority.sessionOwnerUserId,
  })
  const canAct = Boolean(agent && item.name && !actionBusy && !lockReason)
  const placement = extensionPlacement(item, agent)
  const agentRef = agent?.agentRef ?? agent?.id ?? ""
  const confirmingGrant = !granted
    && activeHomeProxyGrantNeedsConfirmation(item.kind, "grant", agent?.remoteExecution)
    && extensionGrantConfirmationMatches(state.grantConfirmation, item.kind, item.name, agentRef)
  const grantTitle = confirmingGrant
    ? activeHomeProxyGrantConfirmationMessage(item.kind, item.name, agentRef)
    : itemGrantActionTitle(item.name, granted, actionBusy, lockReason)
  return {
    kind: item.kind,
    name: item.name,
    description: item.description || transport,
    selected,
    granted,
    actionBusy,
    grantTitle,
    revokeTitle: itemRevokeActionTitle(item.name, granted, actionBusy, lockReason),
    canGrant: canAct && !granted,
    canRevoke: canAct && granted,
    badges: extensionPanelBadges(item, granted, placement, agent, lockReason),
  }
}

export function extensionsPanelDetailView(
  state: ExtensionsPanelState,
  item: ExtensionPanelItem,
  agent: ExtensionsPanelProjectionAgent | null,
  authority: Pick<ExtensionsSidebarPanelProjectionInput, "currentUserId" | "sessionOwnerUserId"> = {},
): ExtensionsSidebarPanelDetailView {
  const granted = extensionGrantedToAgent(item, agent)
  const actionKey = `${item.kind}:${item.name}`
  const actionBusy = state.actionInFlight === actionKey
  const lockReason = extensionGrantActionLockReason({
    agent,
    currentUserId: authority.currentUserId,
    sessionOwnerUserId: authority.sessionOwnerUserId,
  })
  const canAct = Boolean(agent && item.name && !actionBusy && !lockReason)
  const selectedMcp = item.kind === "mcp" ? state.selectedMcp ?? item.mcp ?? null : null
  const selectedScript = item.kind === "script" ? state.selectedScript ?? item.script ?? null : null
  const selectedConnector = item.kind === "connector" ? state.selectedConnector ?? item.connector ?? null : null
  const connectorCredentials = selectedConnector?.credential?.required
    ? credentialsForUse(state.credentials, "connector").map((credential) => ({ id: credential.id, label: credentialLabel(credential) }))
    : []
  const selectedCredential = state.grantCredentialId && connectorCredentials.some((credential) => credential.id === state.grantCredentialId)
    ? state.grantCredentialId
    : connectorCredentials[0]?.id ?? ""
  const placement = extensionPlacement(item, agent)
  const agentRef = agent?.agentRef ?? agent?.id ?? ""
  const isHomeProxy = placement.label === "home-proxy"
  const remoteExecution = isRemoteExecution(agent?.remoteExecution) ? agent.remoteExecution : null
  const remoteExtensionSync = agent?.remoteExtensionManifestSync ?? null
  const confirmingGrant = !granted
    && activeHomeProxyGrantNeedsConfirmation(item.kind, "grant", agent?.remoteExecution)
    && extensionGrantConfirmationMatches(state.grantConfirmation, item.kind, item.name, agentRef)
  return {
    kind: item.kind,
    name: item.name,
    description: item.kind === "mcp"
      ? selectedMcp?.description?.trim() || "No MCP description available."
      : item.description || `No ${item.kind} description available.`,
    granted,
    action: granted ? "revoke" : "grant",
    actionLabel: confirmingGrant ? "confirm grant" : granted ? "revoke" : "grant",
    actionBusy,
    actionTitle: lockReason
      ?? (confirmingGrant
        ? activeHomeProxyGrantConfirmationMessage(item.kind, item.name, agentRef)
        : actionBusy ? `${granted ? "Revoke" : "Grant"} in progress` : granted ? "Revoke from focused agent" : "Grant to focused agent"),
    canAct,
    detailStatus: state.detailStatus,
    detailMessage: state.detailMessage,
    badges: extensionPanelBadges(item, granted, placement, agent, lockReason),
    rows: [
      extensionRuntimeSummaryRow(placement, isHomeProxy ? remoteExecution : null),
      extensionAuthorityBoundaryRow(placement),
      ...extensionPlacementRows(placement),
      ...remoteExecutionPlacementRows(isHomeProxy ? remoteExecution : null),
      ...remoteExtensionSyncRows(placement, remoteExtensionSync, lockReason, agentRef, remoteExecution),
      ...remoteExtensionAuditRows(state, isHomeProxy ? agentRef : ""),
      ...(selectedMcp ? mcpExtensionDetailRows(selectedMcp)
      : selectedScript ? scriptExtensionDetailRows(selectedScript)
          : selectedConnector ? connectorExtensionDetailRows(selectedConnector)
            : item.app ? appExtensionDetailRows(item.app)
              : []),
    ],
    rawConfig: selectedMcp || selectedScript || selectedConnector
      ? JSON.stringify(selectedMcp ?? selectedScript ?? selectedConnector, null, 2)
      : "",
    contentAction: extensionContentAction(item.kind),
    remoteExtension: isHomeProxy && agentRef
      ? {
        agentRef,
        syncState: remoteExtensionSync?.state ?? "pending",
        nextAction: formatRemoteExtensionSyncNextAction(
          remoteExtensionSync,
          agentRef,
          remoteExecution ? stringField(remoteExecution, "worker_machine_id") : "",
        ) ?? "",
        canRetrySync: remoteExtensionSyncNeedsRetry(remoteExtensionSync),
        syncBusy: state.actionInFlight === `sync:${agentRef}`,
        canLoadAudit: true,
        auditBusy: state.actionInFlight === `audit:${agentRef}`,
        auditStatus: remoteExtensionAuditStatus(state, agentRef),
        auditSummary: remoteExtensionAuditSummary(state, agentRef),
        auditMessage: state.auditAgentRef === agentRef && state.auditStatus === "error"
          ? state.auditMessage
          : "",
      }
      : null,
    credentialSelector: {
      visible: Boolean(selectedConnector?.credential?.required && !granted),
      value: selectedCredential,
      options: connectorCredentials,
    },
  }
}

function extensionContentAction(kind: ExtensionKind): ExtensionsSidebarPanelDetailView["contentAction"] {
  // An App's definition is its signed package; the panel has no viewer for it.
  if (kind === "app") return null
  if (kind === "script") {
    return { label: "view script", title: "Open the complete script source file." }
  }
  return { label: "view definition", title: `Open the complete ${kind} definition.` }
}

function remoteExtensionSyncNeedsRetry(status: RemoteExtensionManifestSyncStatus | null): boolean {
  if (!status) {
    return true
  }
  return Boolean(status.pending_revoke || status.state !== "synced")
}

function extensionRuntimeSummaryRow(
  placement: ExtensionPlacement,
  remoteExecution: Record<string, unknown> | null,
): ExtensionsSidebarPanelDetailRowView {
  const authority = placement.authority === "home" ? "home authority" : "worker authority"
  const definition = `${placement.definitionOrigin} definition`
  const execution = `executes on ${placement.executionLocation}`
  const worker = remoteExecution
    ? stringField(remoteExecution, "worker_machine_id") || stringField(remoteExecution, "worker_kernel_id")
    : ""
  return {
    key: "runtime",
    value: [authority, definition, execution, worker ? `worker ${worker}` : null].filter(Boolean).join(" · "),
  }
}

function extensionAuthorityBoundaryRow(placement: ExtensionPlacement): ExtensionsSidebarPanelDetailRowView {
  if (placement.label === "home-proxy") {
    return {
      key: "authority boundary",
      value: "home validates every call; credentials never leave home",
    }
  }
  return {
    key: "authority boundary",
    value: "definition and execution stay on the selected machine",
  }
}

export function extensionPlacement(
  item: Pick<ExtensionPanelItem, "kind">,
  agent: Pick<ExtensionsPanelProjectionAgent, "remoteExecution"> | null,
): ExtensionPlacement {
  const remote = isRemoteExecution(agent?.remoteExecution)
  if (!remote) {
    return {
      label: "worker-local",
      authority: "worker",
      definitionOrigin: "worker",
      executionLocation: "worker",
    }
  }
  return {
    label: "home-proxy",
    authority: "home",
    definitionOrigin: "home",
    executionLocation: "home",
  }
}

function itemGrantActionTitle(
  name: string,
  granted: boolean,
  actionBusy: boolean,
  lockReason: string | null,
): string {
  if (lockReason) return lockReason
  if (actionBusy) return "Grant in progress"
  if (granted) return "Already granted"
  return `Grant ${name} to focused agent`
}

function itemRevokeActionTitle(
  name: string,
  granted: boolean,
  actionBusy: boolean,
  lockReason: string | null,
): string {
  if (lockReason) return lockReason
  if (actionBusy) return "Revoke in progress"
  if (granted) return `Revoke ${name} from focused agent`
  return "Not granted"
}

function extensionPlacementRows(placement: ExtensionPlacement): readonly ExtensionsSidebarPanelDetailRowView[] {
  return [
    { key: "placement", value: placement.label },
    { key: "authority", value: placement.authority },
    { key: "definition", value: placement.definitionOrigin },
    { key: "execution", value: placement.executionLocation },
  ]
}

function remoteExecutionPlacementRows(remoteExecution: Record<string, unknown> | null): readonly ExtensionsSidebarPanelDetailRowView[] {
  if (!remoteExecution) return []
  const workerMachine = stringField(remoteExecution, "worker_machine_id")
  const workerKernel = stringField(remoteExecution, "worker_kernel_id")
  const lease = stringField(remoteExecution, "execution_lease_id")
  const leasedAgent = stringField(remoteExecution, "leased_agent_id")
  const activeRun = stringField(remoteExecution, "active_worker_provider_run_id")
  return [
    workerMachine ? { key: "worker machine", value: workerMachine } : null,
    workerKernel ? { key: "worker machine id", value: workerKernel } : null,
    lease ? { key: "execution lease", value: lease } : null,
    leasedAgent ? { key: "leased agent", value: leasedAgent } : null,
    activeRun ? { key: "active worker run", value: activeRun } : null,
  ].filter((row): row is ExtensionsSidebarPanelDetailRowView => Boolean(row))
}

function remoteExtensionSyncBadge(
  placement: ExtensionPlacement,
  status: RemoteExtensionManifestSyncStatus | null,
): ExtensionsSidebarPanelView["items"][number]["badges"][number] | null {
  if (placement.label !== "home-proxy") return null
  if (!status) return { state: "muted", label: "sync pending", title: "Worker has not confirmed the home extension manifest yet." }
  if (status.pending_revoke) return { state: "warn", label: "pending revoke", title: "Home already blocks stale invocations; worker acknowledgement is still pending." }
  if (status.state === "failed" || status.state === "stale") return { state: "warn", label: `sync ${status.state}`, title: "The worker manifest is not current; inspect sync status before relying on projected tools." }
  if (status.state === "synced") return { state: "plain", label: "synced", title: "Worker has acknowledged the current home extension manifest." }
  return { state: "muted", label: status.state, title: "Home extension manifest update is in progress." }
}

function extensionPanelBadges(
  item: ExtensionPanelItem,
  granted: boolean,
  placement: ExtensionPlacement,
  agent: ExtensionsPanelProjectionAgent | null,
  lockReason: string | null,
): readonly ExtensionsSidebarPanelView["items"][number]["badges"][number][] {
  const syncBadge = remoteExtensionSyncBadge(placement, agent?.remoteExtensionManifestSync ?? null)
  return [
    granted
      ? { state: "granted" as const, label: "granted", title: "This extension is granted to the focused agent." }
      : { state: "plain" as const, label: "available", title: "This extension is available but not granted to the focused agent." },
    {
      state: placement.label === "home-proxy" ? "warn" as const : "plain" as const,
      label: placement.label,
      title: extensionPlacementTitle(placement),
    },
    ...(lockReason ? [{ state: "warn" as const, label: "home owner only", title: lockReason }] : []),
    ...(syncBadge ? [syncBadge] : []),
    ...(item.mcp?.enabled === false ? [{ state: "muted" as const, label: "disabled", title: "This MCP server is configured but disabled." }] : []),
    ...(item.mcp?.required ? [{ state: "warn" as const, label: "required", title: "This MCP server is required by the runtime configuration." }] : []),
  ]
}

function extensionPlacementTitle(placement: ExtensionPlacement): string {
  if (placement.label === "home-proxy") {
    return "Home owns the definition, grant, credentials, and execution; the worker receives only a projected tool."
  }
  return "Definition and execution stay on the selected worker or local machine."
}

function remoteExtensionSyncRows(
  placement: ExtensionPlacement,
  status: RemoteExtensionManifestSyncStatus | null,
  lockReason: string | null,
  agentRef: string,
  remoteExecution: ExtensionsPanelProjectionAgent["remoteExecution"] | null,
): readonly ExtensionsSidebarPanelDetailRowView[] {
  if (placement.label !== "home-proxy") {
    return lockReason ? [{ key: "grant control", value: lockReason }] : []
  }
  const rows: ExtensionsSidebarPanelDetailRowView[] = [
    { key: "sync state", value: status ? status.state : "pending" },
  ]
  if (status?.manifest_hash) rows.push({ key: "manifest hash", value: status.manifest_hash, title: status.manifest_hash })
  if (status?.last_synced_at_ms) rows.push({ key: "last synced", value: compactLocalDateTime(status.last_synced_at_ms) })
  if (status?.last_attempted_at_ms) rows.push({ key: "last attempted", value: compactLocalDateTime(status.last_attempted_at_ms) })
  if (status?.last_error) rows.push({ key: "last error", value: status.last_error, title: status.last_error })
  if (status?.pending_revoke) rows.push({ key: "revoke", value: "pending worker acknowledgement" })
  const workerMachine = remoteExecution ? stringField(remoteExecution, "worker_machine_id") : ""
  const nextAction = formatRemoteExtensionSyncNextAction(status, agentRef, workerMachine)
  if (nextAction) rows.push({ key: "next", value: nextAction })
  if (lockReason) rows.push({ key: "grant control", value: lockReason })
  return rows
}

function isRemoteExecution(remoteExecution: Record<string, unknown> | null | undefined): remoteExecution is Record<string, unknown> {
  return Boolean(remoteExecution && remoteExecution.kind !== "local")
}

function remoteExtensionAuditRows(
  state: ExtensionsPanelState,
  agentRef: string,
): readonly ExtensionsSidebarPanelDetailRowView[] {
  if (!agentRef || state.auditAgentRef !== agentRef) {
    return []
  }
  if (state.auditStatus === "ready" && !state.auditEvents.length) {
    return [{ key: "audit", value: "no events" }]
  }
  return state.auditEvents.slice(0, 5).flatMap((event, index) => {
    const kind = typeof event.kind === "string" ? event.kind : "event"
    const timestamp = typeof event.timestamp_ms === "number"
      ? compactLocalDateTime(event.timestamp_ms)
      : ""
    const payload = event.payload && typeof event.payload === "object" && !Array.isArray(event.payload)
      ? event.payload as Record<string, unknown>
      : null
    const status = typeof payload?.status === "string" ? ` (${payload.status})` : ""
    const value = `${timestamp ? `${timestamp} ` : ""}${kind}${status}`.trim()
    const rows: ExtensionsSidebarPanelDetailRowView[] = [{
      key: `audit ${index + 1}`,
      value,
      title: payload ? JSON.stringify(payload) : value,
    }]
    if (!payload) return rows
    const actor = [
      auditFieldPart("home", payload.home_user_id),
      auditFieldPart("caller", payload.caller_user_id),
      auditFieldPart("agent", payload.agent_id ?? payload.home_agent_id),
      auditFieldPart("lease", payload.lease_id),
      auditFieldPart("worker", payload.worker_kernel_id),
      auditFieldPart("run", payload.worker_provider_run_id ?? payload.active_worker_provider_run_id),
    ].filter(Boolean)
    if (actor.length) rows.push({ key: `audit ${index + 1} actor`, value: actor.join(" ") })
    rows.push({ key: `audit ${index + 1} boundary`, value: HOME_EXTENSION_AUDIT_BOUNDARY })
    const tool = payload.tool && typeof payload.tool === "object" && !Array.isArray(payload.tool)
      ? payload.tool as Record<string, unknown>
      : null
    const grant = payload.grant && typeof payload.grant === "object" && !Array.isArray(payload.grant)
      ? payload.grant as Record<string, unknown>
      : null
    if (tool) {
      const details = [
        typeof tool.kind === "string" && typeof tool.name === "string" ? `${tool.kind}:${tool.name}` : null,
        auditFieldPart("as", tool.tool_name),
        auditFieldPart("safety", tool.safety),
        auditFieldPart("timeout", typeof tool.timeout_sec === "number" ? `${tool.timeout_sec}s` : tool.timeout_sec),
        auditFieldPart("hash", tool.version_hash),
      ].filter(Boolean)
      if (details.length) rows.push({ key: `audit ${index + 1} tool`, value: details.join(" ") })
    }
    if (grant) {
      const details = [
        typeof grant.kind === "string" && typeof grant.name === "string" ? `${grant.kind}:${grant.name}` : null,
        auditFieldPart("env", grant.environment),
        typeof grant.credential_present === "boolean" ? `credential=${grant.credential_present ? "yes" : "no"}` : null,
        auditFieldPart("allow", grant.max_safety),
      ].filter(Boolean)
      if (details.length) rows.push({ key: `audit ${index + 1} grant`, value: details.join(" ") })
    }
    const invocation = payload.invocation && typeof payload.invocation === "object" && !Array.isArray(payload.invocation)
      ? payload.invocation as Record<string, unknown>
      : null
    if (invocation) {
      const details = [
        auditFieldPart("id", invocation.invocation_id),
        auditFieldPart("call", invocation.provider_tool_call_id),
        auditFieldPart("attempt", invocation.attempt),
        auditFieldPart("idempotency", invocation.idempotency_key),
      ].filter(Boolean)
      if (details.length) rows.push({ key: `audit ${index + 1} invocation`, value: details.join(" ") })
    }
    const result = [
      auditFieldPart("ok", payload.ok),
      auditFieldPart("bytes", payload.result_bytes),
      auditFieldPart("duration", typeof payload.duration_ms === "number" ? `${payload.duration_ms}ms` : payload.duration_ms),
    ].filter(Boolean)
    if (result.length) rows.push({ key: `audit ${index + 1} result`, value: result.join(" ") })
    if (typeof payload.error === "string" && payload.error) rows.push({ key: `audit ${index + 1} error`, value: payload.error, title: payload.error })
    const next = homeExtensionAuditRecoveryAction(kind, payload)
    if (next) rows.push({ key: `audit ${index + 1} next`, value: next })
    return rows
  })
}

function remoteExtensionAuditStatus(state: ExtensionsPanelState, agentRef: string): "idle" | "loading" | "ready" | "error" {
  return state.auditAgentRef === agentRef ? state.auditStatus : "idle"
}

function remoteExtensionAuditSummary(state: ExtensionsPanelState, agentRef: string): string {
  if (state.auditAgentRef !== agentRef) {
    return "not loaded"
  }
  if (state.auditStatus === "loading") {
    return state.auditMessage || "loading home audit events"
  }
  if (state.auditStatus === "error") {
    return state.auditMessage || "home audit unavailable"
  }
  if (state.auditStatus === "ready") {
    const events = state.auditEvents.length
    return events ? `${events} event${events === 1 ? "" : "s"} loaded` : "ready, no events"
  }
  return "not loaded"
}

function auditFieldPart(label: string, value: unknown): string | null {
  if (value === null || value === undefined || value === "") return null
  if (typeof value === "string" || typeof value === "number" || typeof value === "boolean") {
    return `${label}=${value}`
  }
  return null
}

function stringField(record: Record<string, unknown>, field: string): string {
  const value = record[field]
  return typeof value === "string" ? value : ""
}

export function mcpExtensionDetailRows(mcp: CharioxMcpServerConfig): readonly ExtensionsSidebarPanelDetailRowView[] {
  const enabledTools = mcp.enabled_tools?.length ? mcp.enabled_tools.join(", ") : "all"
  const disabledTools = mcp.disabled_tools?.length ? mcp.disabled_tools.join(", ") : "none"
  return [
    { key: "transport", value: mcpTransportLabel(mcp) },
    { key: "enabled tools", value: enabledTools },
    { key: "disabled tools", value: disabledTools },
    { key: "startup timeout", value: mcp.startup_timeout_sec == null ? "default" : `${mcp.startup_timeout_sec}s` },
    { key: "tool timeout", value: mcp.tool_timeout_sec == null ? "default" : `${mcp.tool_timeout_sec}s` },
  ]
}

function scriptExtensionDetailRows(script: CharioxScriptMetadata): readonly ExtensionsSidebarPanelDetailRowView[] {
  return [
    { key: "runtime", value: script.runtime },
    { key: "path", value: script.path, title: script.path },
    { key: "hash", value: script.definition_hash },
  ]
}

function connectorExtensionDetailRows(connector: CharioxConnectorDefinition): readonly ExtensionsSidebarPanelDetailRowView[] {
  return [
    { key: "adapter", value: connector.adapter },
    { key: "credential", value: connector.credential?.required ? "required" : "not required" },
    { key: "operations", value: String(connector.operations.length) },
  ]
}

export function mcpTransportLabel(mcp: CharioxMcpServerConfig): string {
  const transport = typeof mcp.transport?.type === "string"
    ? mcp.transport.type
    : Object.keys(mcp.transport ?? {})[0] ?? "transport"
  return `${mcp.enabled === false ? "disabled " : ""}${transport}`
}

function credentialsForUse(credentials: readonly CharioxCredentialConfig[], use: string): readonly CharioxCredentialConfig[] {
  return credentials.filter((credential) => !credential.allowed_uses?.length || credential.allowed_uses.includes(use))
}

function credentialLabel(credential: CharioxCredentialConfig): string {
  return credential.description ? `${credential.id} - ${credential.description}` : credential.id
}

function appExtensionDetailRows(app: ExtensionsPanelApp): readonly ExtensionsSidebarPanelDetailRowView[] {
  return [
    { key: "App", value: app.app_id },
    { key: "Version", value: app.status === "inactive" ? "not active" : app.version ?? "unknown" },
    { key: "Installation", value: app.installation_id },
  ]
}
