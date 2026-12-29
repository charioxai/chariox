// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { clockTime } from "@chariox/terminal-domain"
import { workspaceLiveSyncUiEnabled } from "./workspace-live-sync-mode.js"
import type {
  FreeformAgent,
  FreeformAgentDisplayStatus,
  FreeformAgentDisplayTone,
  FreeformAgentSliceControls,
  FreeformAgentRuntimeBadge,
  FreeformTranscriptLine,
  TerminalAgentState,
  TerminalAgentHistoryState,
  TerminalEmptyPaneState,
  TerminalAgentStatus,
  TerminalAgentTone,
  TerminalOutputEntry,
  TerminalQueuedPrompt,
  TerminalRuntimeState,
  TerminalTurnState,
} from "./runtime-state.js"
import type {
  FreeformPaneEmptyState,
  FreeformPaneShellState,
} from "../react/terminal/FreeformPaneShellMount.js"
import {
  defaultFreeformAgentAlias,
} from "./freeform-agent-defaults.js"
import {
  formatSliceProviderAccounts,
  sliceProviderAuthCoverage,
} from "../ui/slice-format.js"
import {
  freeformConfigFromValues,
  freeformModelDisplayValue,
  type FreeformConfigProjectionContext,
  type FreeformConfigValues,
} from "./freeform-config-projection.js"
import {
  formatRemoteExtensionSyncStatusLine,
} from "../ui/remote-extension-sync-next-action.js"
import {
  formatExtensionAuthorityBoundaryDetail,
  formatExtensionGrantRuntimeDetail,
  formatExtensionGrantPlacementSummary,
  hasActiveHomeProxyExtensionGrants,
} from "../ui/extension-grant-placement.js"
import {
  formatWorkspaceLiveSyncModeTitle,
} from "./workspace-live-sync-mode.js"
import {
  remoteWorkerProviderRunRecoveryAction,
} from "../ui/remote-provider-run-recovery.js"
import { activitySummaryWorkLabel } from "@chariox/terminal-domain"
import {
  terminalAgentHasActiveTurnWork,
} from "./focused-agent-working.js"
import {
  terminalOutputEntriesForTurnRender,
} from "./output-entry-state.js"
import {
  mergedTerminalTurnsForAgent,
} from "./turn-state.js"
import {
  reconcileObservedCopiesOfCharioxTurns,
} from "./history-outline-projection.js"

type TerminalAgentTranscriptProjection = {
  readonly agent: TerminalAgentState
  readonly entries: readonly TerminalOutputEntry[]
  readonly turns: Map<string, TerminalTurnState>
  readonly queuedPrompts: readonly TerminalQueuedPrompt[]
  readonly status: FreeformAgentDisplayStatus
  readonly tone: TerminalAgentTone
}

export function terminalAgentTranscriptProjection(
  state: TerminalRuntimeState | null,
  agentId: string,
  options: { readonly unavailable?: boolean } = {},
): TerminalAgentTranscriptProjection | null {
  const agent = state?.agents.get(agentId) ?? null
  if (!state || !agent) {
    return null
  }
  const turns = new Map<string, TerminalTurnState>()
  for (const [turnId, turn] of mergedTerminalTurnsForAgent(agentId, state.turns)) {
    turns.set(turnId, { ...turn })
  }
  const entriesByKey = new Map<string, TerminalOutputEntry>()
  for (const [key, entry] of agent.entries) {
    entriesByKey.set(key, { ...entry })
  }
  reconcileObservedCopiesOfCharioxTurns(entriesByKey, turns)
  let hasKernelActiveTurn = false
  for (const turn of turns.values()) {
    if (turn.completedAtMs === undefined && turn.kernelObservedActive) {
      hasKernelActiveTurn = true
      break
    }
  }
  const taskControlsState = agent.taskStatus?.state === "waiting" || agent.taskStatus?.state === "blocked"
  const status = options.unavailable
    ? "ERROR"
    : hasKernelActiveTurn && !taskControlsState ? "WORKING" : terminalAgentDisplayStatus(agent)
  const displayTone = terminalAgentDisplayTone(agent, options)
  return {
    agent,
    entries: terminalOutputEntriesForTurnRender([...entriesByKey.values()], turns),
    turns,
    queuedPrompts: state.queuedPromptsByAgentId.get(agentId) ?? [],
    status,
    tone: status === "WORKING" ? "working" : displayTone === "done" ? "idle" : displayTone,
  }
}

export function defaultFreeformAgentProjection(
  index: number,
  values: Pick<FreeformConfigValues, "provider" | "account" | "model" | "variant">,
  context: FreeformConfigProjectionContext,
): FreeformAgent {
  const config = freeformConfigFromValues(values, { live: context.live })
  const alias = defaultFreeformAgentAlias(index)
  return {
    id: alias,
    agentRef: alias,
    alias,
    provider: config.provider,
    account: config.account,
    model: context.live
      ? freeformModelDisplayValue(config.provider, config.model, context.providerCatalog)
      : config.model,
    variant: config.variant,
    mode: "build",
    permission: "yolo",
    status: "IDLE",
    tone: "idle",
    substitutes: [],
    runtimeBadges: [],
    lines: [],
  }
}

export function freeformPaneShellState(
  agent: FreeformAgent,
  logo: string,
  options: {
    readonly history?: TerminalAgentHistoryState | null
    readonly emptyPaneState?: TerminalEmptyPaneState
  } = {},
): FreeformPaneShellState {
  const hasOutput = agent.lines.length > 0
  return {
    hasOutput,
    emptyState: freeformPaneEmptyStateForOutput(
      hasOutput,
      options.history,
      options.emptyPaneState,
      agent.hasPriorWork === true,
    ),
    tone: agent.tone,
    status: agent.status,
    alias: agent.alias,
    agentRef: agent.agentRef,
    runtimeBadges: agent.runtimeBadges ?? [],
    ...(agent.sliceControls ? { sliceControls: agent.sliceControls } : {}),
    ...(freeformMetaagentTaskIsVisible(agent)
      ? { metaagentTask: freeformMetaagentTaskStrip(agent.metaagentTask) }
      : {}),
    logo,
  }
}

// A template pane (no session yet) has no history to load.
export function freeformTemplatePaneShellState(agent: FreeformAgent, logo: string): FreeformPaneShellState {
  return freeformPaneShellState(agent, logo, { emptyPaneState: "new-session-first-prompt" })
}

function freeformPaneEmptyStateForOutput(
  hasOutput: boolean,
  history: TerminalAgentHistoryState | null | undefined,
  emptyPaneState?: TerminalEmptyPaneState,
  hasPriorWork = false,
): FreeformPaneEmptyState {
  if (hasOutput) {
    return "has-output"
  }
  // Until the kernel history is applied the transcript is unknown: show
  // loading, never the first-prompt invite. A background re-fetch of applied
  // history keeps the applied state.
  const historyApplied = history?.bootstrapped === true
  // The kernel cannot answer: say so instead of loading for ever.
  if (emptyPaneState === "kernel-offline" && !historyApplied) {
    return "kernel-offline"
  }
  if (history?.error && !historyApplied) {
    return "prior-work"
  }
  if (hasPriorWork) {
    return historyApplied ? "prior-work" : "history-loading"
  }
  return historyApplied || emptyPaneState === "new-session-first-prompt" ? "first-prompt" : "history-loading"
}

function terminalAgentHasPriorWork(
  agent: Pick<
    TerminalAgentState,
    "activePromptCount" | "done" | "entries" | "hasPriorWork" | "lastCompletedTurn" | "queuedPromptCount" | "status"
  >,
): boolean {
  return agent.hasPriorWork === true
    || agent.entries.size > 0
    || agent.lastCompletedTurn != null
    || agent.done === true
    || agent.status === "WORKING"
    || agent.status === "ERROR"
    || (agent.activePromptCount ?? 0) > 0
    || (agent.queuedPromptCount ?? 0) > 0
}

export function terminalAgentToFreeformAgent(
  agent: TerminalAgentState,
  options: {
    readonly runtimeBadges?: readonly FreeformAgentRuntimeBadge[]
    readonly sliceControls?: FreeformAgentSliceControls | null
    readonly unavailable?: boolean
  } = {},
): FreeformAgent {
  const unavailable = options.unavailable
    ?? (options.sliceControls ? freeformAgentSliceUnavailableStatus(options.sliceControls.status) : false)
  return {
    id: agent.id,
    agentRef: agent.agentRef,
    alias: agent.alias,
    provider: agent.provider,
    ...(agent.account !== undefined ? { account: agent.account } : {}),
    model: agent.model,
    variant: agent.variant,
    mode: agent.mode,
    permission: agent.permission,
    ...(agent.metaMode ? { metaMode: agent.metaMode } : {}),
    status: terminalAgentDisplayStatus(agent, { unavailable }),
    tone: terminalAgentDisplayTone(agent, { unavailable }),
    substitutes: agent.substitutes,
    ...(agent.legacyActiveSubstituteIndex != null
      ? { legacyActiveSubstituteIndex: agent.legacyActiveSubstituteIndex }
      : {}),
    hasPriorWork: terminalAgentHasPriorWork(agent),
    runtimeBadges: options.runtimeBadges ?? freeformAgentRuntimeBadges(agent),
    ...(options.sliceControls ? { sliceControls: options.sliceControls } : {}),
    ...(freeformMetaagentTaskIsVisible(agent) ? { metaagentTask: agent.metaagentTask } : {}),
    lines: terminalEntriesToFreeformLines(agent.entries),
  }
}

function freeformMetaagentTaskIsVisible(
  agent: Pick<TerminalAgentState, "metaMode" | "metaagentTask">,
): agent is Pick<TerminalAgentState, "metaMode"> & {
  readonly metaagentTask: NonNullable<TerminalAgentState["metaagentTask"]>
} {
  return Boolean(
    agent.metaMode
    && agent.metaagentTask
    && ["active", "paused", "blocked"].includes(agent.metaagentTask.status),
  )
}

function freeformMetaagentTaskStrip(task: NonNullable<TerminalAgentState["metaagentTask"]>) {
  const title = firstNonEmptyLine(task.taskMarkdown) || firstNonEmptyLine(task.planMarkdown) || "task"
  return {
    metaagentId: task.metaagentId,
    status: task.status || "none",
    statusLabel: metaagentTaskStatusLabel(task.status || "none"),
    title,
    taskMarkdown: task.taskMarkdown,
    canPause: task.status === "active",
    canResume: task.status === "paused" || task.status === "blocked",
    canAbort: task.status !== "none" && task.status !== "aborted" && task.status !== "completed",
  }
}

function firstNonEmptyLine(markdown: string): string {
  let start = 0
  while (start < markdown.length) {
    const newline = markdown.indexOf("\n", start)
    const end = newline === -1 ? markdown.length : newline
    const raw = end > start && markdown.charCodeAt(end - 1) === 13 ? markdown.slice(start, end - 1) : markdown.slice(start, end)
    const stripped = raw.replace(/^#+\s*/, "").trim()
    if (stripped.length > 0) return stripped
    if (newline === -1) break
    start = newline + 1
  }
  return ""
}

function metaagentTaskStatusLabel(status: string): string {
  switch (status) {
    case "active":
      return "TASK"
    case "paused":
      return "PAUSED"
    case "blocked":
      return "BLOCKED"
    case "completed":
      return "DONE"
    case "aborted":
      return "ABORTED"
    default:
      return "NONE"
  }
}

type FreeformAgentRuntimeSlice = {
  readonly name?: string | null
  readonly id?: string | null
  readonly slice_ref?: string | null
  readonly status?: string | null
  readonly worker_kernel_ref?: string | null
  readonly worker_kernel_id?: string | null
  readonly worker_machine_id?: string | null
  readonly display_endpoint?: {
    readonly url?: string | null
  } | null
  readonly agent_ids?: readonly string[] | null
  readonly providers?: readonly string[] | null
  readonly provider_auth?: readonly {
    readonly provider: string
    readonly state: string
    readonly auth_type?: string | null
    readonly account_id?: string | null
    readonly email?: string | null
    readonly organization_id?: string | null
    readonly organization_name?: string | null
    readonly subscription_type?: string | null
    readonly alias?: string | null
  }[] | null
}

export function freeformAgentSliceControls(
  agent: Pick<TerminalAgentState, "id" | "remoteExecution">,
  slices: readonly FreeformAgentRuntimeSlice[],
): FreeformAgentSliceControls | null {
  const remote = agent.remoteExecution && agent.remoteExecution.kind !== "local" ? agent.remoteExecution : null
  if (!remote) {
    return null
  }
  const slice = remoteExecutionSlice(agent.id, remote, slices)
  const sliceRef = slice?.id || slice?.slice_ref || slice?.name || ""
  if (!slice || !sliceRef) {
    return null
  }
  const status = (slice.status || "").toLowerCase()
  const label = slice.name || sliceRef
  return {
    sliceRef,
    label,
    status: status || "unknown",
    canSave: status === "running",
    canStart: status === "stopped",
  }
}

function freeformAgentSliceUnavailableStatus(status: string | null | undefined): boolean {
  const normalized = status?.trim().toLowerCase() ?? ""
  return normalized !== "running" && normalized !== "starting"
}

export function terminalAgentPlacementUnavailable(
  agent: Pick<TerminalAgentState, "id" | "remoteExecution">,
  slices: readonly FreeformAgentPlacementSlice[],
): boolean {
  const remote = agent.remoteExecution && agent.remoteExecution.kind !== "local" ? agent.remoteExecution : null
  const workerKernelId = remote ? stringField(remote, "worker_kernel_id") : ""
  const workerMachineId = remote ? stringField(remote, "worker_machine_id") : ""
  let fallback: FreeformAgentPlacementSlice | null = null
  for (const candidate of slices) {
    if (candidate.agent_ids?.includes(agent.id)) {
      return freeformAgentSliceUnavailableStatus(candidate.status)
    }
    if (remote && !fallback && (
      (candidate.worker_kernel_id && candidate.worker_kernel_id === workerKernelId)
      || (candidate.worker_kernel_ref && candidate.worker_kernel_ref === workerKernelId)
      || (candidate.worker_machine_id && candidate.worker_machine_id === workerMachineId)
    )) {
      fallback = candidate
    }
  }
  return fallback ? freeformAgentSliceUnavailableStatus(fallback.status) : false
}

export function terminalAgentIdPlacementUnavailable(
  agentId: string,
  slices: readonly FreeformAgentPlacementSlice[],
): boolean {
  const slice = slices.find((candidate) => candidate.agent_ids?.includes(agentId))
  return slice ? freeformAgentSliceUnavailableStatus(slice.status) : false
}

type FreeformAgentPlacementSlice = Pick<
  FreeformAgentRuntimeSlice,
  "agent_ids" | "status" | "worker_kernel_id" | "worker_kernel_ref" | "worker_machine_id"
>

export function freeformAgentRuntimeBadges(
  agent: Pick<TerminalAgentState, "id" | "worktreeId" | "remoteExecution" | "extensionGrants" | "remoteExtensionManifestSync" | "activePromptCount" | "queuedPromptCount" | "taskStatus"> & { readonly agentRef?: string; readonly status?: string },
  options: {
    readonly slices?: readonly FreeformAgentRuntimeSlice[]
    readonly sessionId?: string | null
    readonly providerRun?: Record<string, unknown> | null
    readonly homeKernelId?: string | null
    readonly homeMachineId?: string | null
    readonly kernelConnected?: boolean
    readonly workspaceLiveSyncMode?: "managed" | "tracked" | "unrestricted" | null
  } = {},
): FreeformAgentRuntimeBadge[] {
  const badges: FreeformAgentRuntimeBadge[] = []
  if (agent.taskStatus?.state === "waiting" || agent.taskStatus?.state === "blocked") {
    const task = agent.taskStatus
    badges.push({
      label: task.deadline_ms ? `Wait until ${clockTime(task.deadline_ms)}` : "Task blocked",
      tone: task.state === "blocked" ? "warn" : "neutral",
      title: task.label,
    })
  }
  const remote = agent.remoteExecution && agent.remoteExecution.kind !== "local" ? agent.remoteExecution : null
  const connectionStatus = typeof options.kernelConnected === "boolean"
    ? options.kernelConnected ? "connected" : "disconnected"
    : null
  if (options.homeKernelId || options.homeMachineId) {
    badges.push({
      label: homeKernelBadgeLabel(options.homeKernelId, options.homeMachineId),
      tone: "neutral",
      ...(connectionStatus ? { connectionStatus } : {}),
      title: homeKernelBadgeTitle(options.homeKernelId, options.homeMachineId),
    })
  }
  if (!remote) {
    badges.push({
      label: "local",
      tone: "neutral",
      ...(connectionStatus ? { connectionStatus } : {}),
      title: localExecutionBadgeTitle(options.homeKernelId, options.homeMachineId),
    })
  }
  const liveSyncBadge = workspaceLiveSyncBadge(options.workspaceLiveSyncMode)
  if (workspaceLiveSyncUiEnabled && liveSyncBadge) { // OWNER-20: discontinued badge.
    badges.push(liveSyncBadge)
  }
  if (agent.worktreeId) {
    badges.push({
      label: worktreeBadgeLabel(agent.worktreeId),
      tone: "neutral",
      title: `worktree ${agent.worktreeId}`,
    })
  }
  const slice = remote ? remoteExecutionSlice(agent.id, remote, options.slices ?? []) : null
  if (remote) {
    const sliceAuthCoverage = slice ? sliceProviderAuthCoverage(slice) : null
    const sliceAuthSummary = slice && sliceAuthCoverage ? sliceProviderAuthSummary(slice, sliceAuthCoverage) : null
    const remoteConnectionStatus = remoteExecutionConnectionStatus(
      agent.status,
      slice,
      connectionStatus,
    )
    const remoteBadge: FreeformAgentRuntimeBadge = {
      label: slice ? sliceExecutionLabel(slice, remote) : remoteExecutionLabel(remote),
      tone: "neutral",
      ...(remoteConnectionStatus ? { connectionStatus: remoteConnectionStatus } : {}),
      title: slice ? sliceExecutionTitle(slice, remote, sliceAuthSummary) : remoteExecutionTitle(remote),
    }
    const sliceScreenUrl = slice?.display_endpoint?.url ?? ""
    const sliceRef = slice?.id || slice?.slice_ref || slice?.name || ""
    const sliceViewHref = sliceScreenUrl && options.sessionId && sliceRef
      ? `/slices?view_target=${encodeURIComponent(`${options.sessionId}:${agent.id}:${sliceRef}`)}`
      : sliceScreenUrl
    badges.push(sliceViewHref ? { ...remoteBadge, href: sliceViewHref } : remoteBadge)
    const sliceAuthBadge = slice && sliceAuthCoverage ? sliceProviderAuthBadge(slice, sliceAuthCoverage, sliceAuthSummary) : null
    if (sliceAuthBadge) {
      badges.push(sliceAuthBadge)
    }
  }
  const extensionCount = agent.extensionGrants?.length ?? 0
  if (extensionCount > 0) {
    badges.push({
      label: `${extensionCount} ext`,
      tone: "neutral",
      title: extensionGrantTitle(agent.extensionGrants ?? [], Boolean(remote)),
    })
  }
  if (remote && (agent.remoteExtensionManifestSync || hasActiveHomeProxyExtensionGrants(agent.extensionGrants ?? []))) {
    const sync = agent.remoteExtensionManifestSync ?? null
    if (!sync) {
      badges.push({ label: "manifest unknown", tone: "unknown", title: remoteManifestTitle(agent, null) })
    } else if (sync.pending_revoke) {
      badges.push({ label: "revoke pending", tone: "warn", title: remoteManifestTitle(agent, sync) })
    } else if (sync.state !== "synced") {
      badges.push({
        label: `manifest ${sync.state}`,
        tone: sync.state === "failed" || sync.state === "stale" ? "warn" : "neutral",
        title: remoteManifestTitle(agent, sync),
      })
    }
  }
  const workerProviderRunId = remote ? stringField(remote, "active_worker_provider_run_id") : ""
  if (remote && !workerProviderRunId && terminalAgentHasActiveTurnWork({
    status: agent.status === "WORKING" ? "WORKING" : "IDLE",
    activePromptCount: agent.activePromptCount,
  })) {
    const agentRef = agent.agentRef?.trim() || agent.id
    const workerMachine = stringField(remote, "worker_machine_id")
    const work = activitySummaryWorkLabel({
      working: true,
      active_prompt_count: agent.activePromptCount ?? 0,
      queued_prompt_count: agent.queuedPromptCount ?? 0,
    })
    badges.push({
      label: "run missing",
      tone: "warn",
      title: `missing active worker provider run while ${work}; next=${remoteWorkerProviderRunRecoveryAction(agentRef, workerMachine)}`,
    })
  }
  if (remote && workerProviderRunId) {
    badges.push({
      label: "worker run",
      tone: "neutral",
      title: workerProviderRunTitle(remote, workerProviderRunId),
    })
  }
  const providerRunId = providerRunIdForAgent(agent.id, options.providerRun)
  if (providerRunId) {
    badges.push({
      label: remote ? "session run" : "local run",
      tone: "neutral",
      title: `session provider run ${providerRunId}`,
    })
  }
  return badges
}

function remoteExecutionConnectionStatus(
  agentStatus: string | undefined,
  slice: FreeformAgentRuntimeSlice | null,
  homeConnectionStatus: "connected" | "disconnected" | null,
): "connected" | "disconnected" | null {
  const sliceStatus = slice?.status?.trim().toLowerCase() ?? ""
  if (sliceStatus) {
    return sliceStatus === "running" ? (homeConnectionStatus ?? "connected") : "disconnected"
  }
  if (agentStatus?.trim().toUpperCase() === "ERROR") {
    return "disconnected"
  }
  return homeConnectionStatus
}

function homeKernelBadgeLabel(homeKernelId: string | null | undefined, homeMachineId: string | null | undefined): string {
  const label = shortRuntimeLabel(homeMachineId || homeKernelId || "home")
  return `home ${label}`
}

function homeKernelBadgeTitle(homeKernelId: string | null | undefined, homeMachineId: string | null | undefined): string {
  const homeKernel = homeKernelId || "home machine"
  return homeMachineId ? `${homeKernel} on ${homeMachineId}` : homeKernel
}

function localExecutionBadgeTitle(homeKernelId: string | null | undefined, homeMachineId: string | null | undefined): string {
  const homeKernel = homeKernelId?.trim()
  const homeMachine = homeMachineId?.trim()
  if (homeKernel && homeMachine) {
    return `agent executes on the selected machine ${homeKernel} on ${homeMachine}`
  }
  if (homeKernel) {
    return `agent executes on the selected machine ${homeKernel}`
  }
  if (homeMachine) {
    return `agent executes on the selected machine on ${homeMachine}`
  }
  return "agent executes on the selected machine"
}

function workspaceLiveSyncBadge(mode: "managed" | "tracked" | "unrestricted" | null | undefined): FreeformAgentRuntimeBadge | null {
  if (mode !== "managed" && mode !== "tracked") {
    return null
  }
  return {
    label: `sync ${mode}`,
    tone: "neutral",
    title: formatWorkspaceLiveSyncModeTitle(mode),
  }
}

function providerRunIdForAgent(agentId: string, providerRun: Record<string, unknown> | null | undefined): string | null {
  const runId = providerRun ? stringField(providerRun, "id") : ""
  if (!runId) {
    return null
  }
  const runAgentId = providerRun
    ? stringField(providerRun, "agent_instance_id") || stringField(providerRun, "agent_id")
    : ""
  return !runAgentId || runAgentId === agentId ? runId : null
}

function workerProviderRunTitle(remote: Record<string, unknown>, workerProviderRunId: string): string {
  return [
    `worker provider run ${workerProviderRunId}`,
    stringField(remote, "execution_lease_id") ? `lease ${stringField(remote, "execution_lease_id")}` : null,
    stringField(remote, "leased_agent_id") ? `leased agent ${stringField(remote, "leased_agent_id")}` : null,
  ].filter(Boolean).join(", ")
}

function sliceProviderAuthSummary(
  slice: FreeformAgentRuntimeSlice,
  coverage = sliceProviderAuthCoverage(slice),
): string | null {
  const accounts = formatSliceProviderAccounts(slice, {
    emptyLabel: null,
    separator: ":",
    joiner: "; ",
    limit: 3,
  })
  if (accounts) {
    const gaps = [
      coverage.missingProviders.length > 0 ? `missing ${formatProviderList(coverage.missingProviders)}` : null,
      coverage.staleProviders.length > 0 ? `refresh ${formatProviderList(coverage.staleProviders)}` : null,
    ].filter(Boolean).join("; ")
    return gaps ? `auth ${accounts}; ${gaps}` : `auth ${accounts}`
  }
  if (coverage.providers.length === 0) {
    return null
  }
  return `auth missing ${formatProviderList(coverage.providers)}`
}

function sliceProviderAuthBadge(
  slice: FreeformAgentRuntimeSlice,
  coverage = sliceProviderAuthCoverage(slice),
  summary?: string | null,
): FreeformAgentRuntimeBadge | null {
  const auth = (slice.provider_auth ?? []).filter((entry) => entry.provider.trim())
  if (coverage.missingProviders.length > 0) {
    return {
      label: "auth missing",
      tone: "warn",
      title: `providers ${formatProviderList(coverage.missingProviders)} need login or import; open Slices to manage provider accounts before sending prompts to this slice agent`,
    }
  }
  if (auth.length > 0) {
    const needsAttention = coverage.staleProviders.length > 0
    return {
      label: `auth ${sliceProviderAuthBadgeLabel(auth)}`,
      tone: needsAttention ? "warn" : "neutral",
      title: (summary !== undefined ? summary : sliceProviderAuthSummary(slice, coverage)) ?? "slice provider auth",
    }
  }
  if (coverage.providers.length === 0) {
    return null
  }
  return {
    label: "auth missing",
    tone: "warn",
    title: `providers ${formatProviderList(coverage.providers)} need login or import; open Slices to manage provider accounts before sending prompts to this slice agent`,
  }
}

function sliceProviderAuthBadgeLabel(auth: readonly NonNullable<FreeformAgentRuntimeSlice["provider_auth"]>[number][]): string {
  const first = auth[0]
  if (!first) {
    return "unknown"
  }
  const identity = first.alias || first.email || first.account_id || first.auth_type || first.state || "unknown"
  return auth.length === 1 ? shortRuntimeLabel(identity) : `${auth.length} accounts`
}

function formatProviderList(providers: readonly string[]): string {
  const visible = providers.slice(0, 3).join(", ")
  const suffix = providers.length > 3 ? `, +${providers.length - 3} more` : ""
  return `${visible}${suffix}`
}

function extensionGrantTitle(
  grants: readonly { readonly kind: string }[],
  remote: boolean,
): string {
  const summary = formatExtensionGrantPlacementSummary(grants, {
    remote,
    countLabel: "granted extension",
  })
  const parts = [
    summary,
    formatExtensionGrantRuntimeDetail(grants, remote),
    remote ? formatExtensionAuthorityBoundaryDetail(grants, remote) : null,
  ].filter(Boolean)
  return parts.join(". ")
}

function remoteExecutionSlice(
  agentId: string,
  remote: Record<string, unknown>,
  slices: readonly FreeformAgentRuntimeSlice[],
): FreeformAgentRuntimeSlice | null {
  const workerKernelId = stringField(remote, "worker_kernel_id")
  const workerMachineId = stringField(remote, "worker_machine_id")
  let fallback: FreeformAgentRuntimeSlice | null = null
  for (const slice of slices) {
    if (slice.agent_ids?.includes(agentId)) return slice
    if (!fallback && (
      (slice.worker_kernel_id && slice.worker_kernel_id === workerKernelId)
      || (slice.worker_kernel_ref && slice.worker_kernel_ref === workerKernelId)
      || (slice.worker_machine_id && slice.worker_machine_id === workerMachineId)
    )) {
      fallback = slice
    }
  }
  return fallback
}

function sliceExecutionTitle(
  slice: FreeformAgentRuntimeSlice,
  remote: Record<string, unknown>,
  authSummary?: string | null,
): string {
  const label = slice.name || slice.slice_ref || stringField(remote, "worker_kernel_id") || "slice"
  const workerKernel = stringField(remote, "worker_kernel_id") || slice.worker_kernel_id || slice.worker_kernel_ref || ""
  const workerMachine = stringField(remote, "worker_machine_id") || slice.worker_machine_id || ""
  const lease = stringField(remote, "execution_lease_id")
  const leasedAgent = stringField(remote, "leased_agent_id")
  const workerRun = stringField(remote, "active_worker_provider_run_id")
  return [
    `slice ${label}`,
    workerKernel || workerMachine ? `worker ${formatWorkerPlacement(workerKernel, workerMachine)}` : null,
    lease ? `lease ${lease}` : null,
    leasedAgent ? `leased agent ${leasedAgent}` : null,
    workerRun ? `active worker run ${workerRun}` : null,
    authSummary !== undefined ? authSummary : sliceProviderAuthSummary(slice),
  ].filter(Boolean).join(", ")
}

function sliceExecutionLabel(slice: FreeformAgentRuntimeSlice, remote: Record<string, unknown>): string {
  const label = slice.name || slice.slice_ref || stringField(remote, "worker_machine_id") || stringField(remote, "worker_kernel_id") || "slice"
  return `slice ${shortRuntimeLabel(label)}`
}

function remoteExecutionTitle(remote: Record<string, unknown>): string {
  const worker = stringField(remote, "worker_machine_id") || stringField(remote, "worker_kernel_id") || "remote worker"
  const lease = stringField(remote, "execution_lease_id")
  const workerKernel = stringField(remote, "worker_kernel_id")
  const leasedAgent = stringField(remote, "leased_agent_id")
  const workerRun = stringField(remote, "active_worker_provider_run_id")
  return [
    `agent executes on remote worker ${worker}`,
    workerKernel && workerKernel !== worker ? `machine ${workerKernel}` : null,
    lease ? `lease ${lease}` : null,
    leasedAgent ? `leased agent ${leasedAgent}` : null,
    workerRun ? `active worker run ${workerRun}` : null,
  ].filter(Boolean).join(", ")
}

function formatWorkerPlacement(workerKernel: string, workerMachine: string): string {
  if (workerKernel && workerMachine) {
    return `${workerKernel} @ ${workerMachine}`
  }
  return workerMachine || workerKernel
}

function remoteExecutionLabel(remote: Record<string, unknown>): string {
  const worker = stringField(remote, "worker_machine_id") || stringField(remote, "worker_kernel_id") || "worker"
  return `remote ${shortRuntimeLabel(worker)}`
}

function remoteManifestTitle(
  agent: Pick<TerminalAgentState, "id" | "remoteExecution"> & { readonly agentRef?: string },
  sync: TerminalAgentState["remoteExtensionManifestSync"] | null,
): string {
  const agentRef = agent.agentRef?.trim() || agent.id
  const workerMachine = agent.remoteExecution && agent.remoteExecution.kind !== "local"
    ? stringField(agent.remoteExecution, "worker_machine_id")
    : ""
  const detail = formatRemoteExtensionSyncStatusLine(sync, {
    unknownLabel: "unknown",
    includeNext: false,
    hashPrefix: "",
    agentRef,
    workerMachine,
  })
  const next = freeformRemoteExtensionSyncNextAction(sync, agentRef, workerMachine)
  return next ? `${detail}, next=${next}` : detail
}

function freeformRemoteExtensionSyncNextAction(
  sync: TerminalAgentState["remoteExtensionManifestSync"] | null,
  agentRef: string,
  workerMachine: string,
): string | null {
  if (sync && sync.state === "synced" && !sync.pending_revoke && !sync.last_error) {
    return null
  }
  const worker = workerMachine.trim()
  if (sync?.pending_revoke) {
    const workerCheck = worker
      ? `run /machine kernels ${worker} if the revoke stays pending`
      : "run /kernel remote-runtime to identify worker connectivity if the revoke stays pending"
    return `keep the home revoke in place; open Extensions for ${agentRef} to inspect audit, or run /extension sync-status ${agentRef}; ${workerCheck}; use /extension sync-retry ${agentRef} after the worker reconnects`
  }
  const manifestState = !sync || sync.state === "pending" || sync.state === "syncing"
    ? "until the worker manifest settles"
    : ""
  const workerCheck = worker
    ? `run /machine kernels ${worker}${manifestState ? " if it does not settle" : ""}`
    : `run /kernel remote-runtime${manifestState ? " if it does not settle" : " to identify worker connectivity"}`
  const blocked = manifestState
    ? `home keeps stale home-proxy calls blocked ${manifestState}`
    : "home keeps stale home-proxy calls blocked"
  return `open Extensions for ${agentRef} to retry sync/audit, or ${blocked}; run /extension sync-status ${agentRef}; ${workerCheck}; use /extension sync-retry ${agentRef} after worker connectivity is healthy`
}

function worktreeBadgeLabel(worktreeId: string): string {
  const normalized = worktreeId.replace(/\/+$/, "")
  const leaf = normalized.split("/").filter(Boolean).pop() || normalized || worktreeId
  return `wt ${leaf}`
}

function shortRuntimeLabel(value: string): string {
  const trimmed = value.trim()
  if (!trimmed) {
    return "-"
  }
  const leaf = trimmed.replace(/\/+$/, "").split("/").filter(Boolean).pop() || trimmed
  return leaf.length > 18 ? `${leaf.slice(0, 15)}...` : leaf
}

function stringField(record: Record<string, unknown>, key: string): string {
  const value = record[key]
  return typeof value === "string" ? value : ""
}

export function terminalEntriesToFreeformLines(
  entries: Map<string, TerminalOutputEntry>,
): FreeformTranscriptLine[] {
  const lines: FreeformTranscriptLine[] = []
  for (const entry of entries.values()) {
    lines.push([
      entry.role === "assistant" ? "agent" : entry.role,
      entry.sourceText ?? entry.text,
    ] as FreeformTranscriptLine)
  }
  return lines
}

type TerminalAgentDisplayInput = Pick<
  TerminalAgentState,
  "status" | "done" | "activePromptCount" | "queuedPromptCount" | "taskStatus"
>

function terminalAgentDone(agent: TerminalAgentDisplayInput): boolean {
  return (!agent.taskStatus || agent.taskStatus.state === "completed")
    && !terminalAgentHasActiveTurnWork(agent) && agent.status === "IDLE" && agent.done === true
}

function terminalAgentDisplayStatus(
  agent: TerminalAgentDisplayInput,
  options: { readonly unavailable?: boolean } = {},
): FreeformAgentDisplayStatus {
  if (options.unavailable) {
    return "ERROR"
  }
  if (agent.taskStatus?.state === "waiting") return "WAITING"
  if (agent.taskStatus?.state === "blocked") return "BLOCKED"
  if (terminalAgentHasActiveTurnWork(agent)) {
    return "WORKING"
  }
  return terminalAgentDone(agent) ? "DONE" : agent.status
}

function terminalAgentDisplayTone(
  agent: TerminalAgentDisplayInput & Pick<TerminalAgentState, "tone">,
  options: { readonly unavailable?: boolean } = {},
): FreeformAgentDisplayTone {
  if (options.unavailable) {
    return "error"
  }
  if (agent.taskStatus?.state === "waiting") return "idle"
  if (agent.taskStatus?.state === "blocked") return "error"
  if (terminalAgentHasActiveTurnWork(agent)) {
    return "working"
  }
  return terminalAgentDone(agent) ? "done" : agent.tone
}

export function terminalToneForStatus(status: TerminalAgentStatus): TerminalAgentTone {
  return status === "WORKING"
    ? "working"
    : status === "ERROR"
      ? "error"
      : status === "READY"
        ? "ready"
        : "idle"
}
