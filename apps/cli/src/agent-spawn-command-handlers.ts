import { withCompactedReceiptAgent } from "@chariox/kernel-client/runtime-session-normalization"
import type {
  AgentInstance,
  RuntimeProviderRun,
  RuntimeSession,
  SliceRecord,
  RoomListRemoteKernelView,
} from "./cli-types.js"
import {
  gitWorktreePlacementFromParse,
  parseAgentSpawnOptions,
  resolveLocalPlacement,
  type RemoteGitWorktreePlacement,
} from "./command-worktree-placement.js"
import {
  remoteKernelReadiness,
  remoteKernelReadinessForProvider,
} from "@chariox/kernel-client/shell-remote-format"

import type { SpawnedAgent } from "./agent-api.js"
import { formatAgentLabel } from "./agent-label.js"

type FooterTone = "info" | "error"

type AgentSpawnPayload = SpawnedAgent & {
  session: RuntimeSession
}

type AgentSpawnBatchPayload = {
  agents: AgentInstance[]
  session: RuntimeSession
}

export type AgentSpawnCommandHandlerDeps = {
  currentWorkspaceTarget: () => string
  currentWorktreeTarget: () => string
  currentModelId: () => string
  currentVariantId: () => string
  currentProviderId: () => string
  currentAccountProfileId?: () => string
  flashFooter: (message: string, tone: FooterTone) => void
  formatError: (error: unknown) => string
  createSlice?: (options: {
    name: string
    displayMode: "headless" | "headed"
    workspaceId: string
    worktreeId: string
    workspaceMount: string
    workerKernelRef?: string | null
  }) => Promise<SliceRecord>
  getSlice?: (sliceRef: string) => Promise<SliceRecord>
  startSlice?: (sliceRef: string) => Promise<SliceRecord>
  sessionState?: () => RuntimeSession
  applySessionState: (session: RuntimeSession) => void
  refreshAgentPanes: (session: RuntimeSession) => Promise<void>
  rebuildTranscript: () => void
  launchAgentProviderRun: (
    provider: string,
    model: string,
    variant: string,
    agentId: string,
    accountProfile?: string,
  ) => Promise<RuntimeProviderRun>
  setProviderRunState: (run: RuntimeProviderRun | null) => void
  refreshSessionState: (sessionId: string) => Promise<RuntimeSession>
  spawnAgent: (
    provider?: string | null,
    alias?: string,
    model?: string | null,
    effort?: string | null,
    worktreeId?: string,
    machineRef?: string,
    worktreePlacement?: RemoteGitWorktreePlacement | undefined,
    sliceRef?: string,
    accountProfile?: string | null,
  ) => Promise<AgentSpawnPayload>
  spawnAgents?: (
    agents: Array<{
      provider?: string | null | undefined
      accountProfile?: string | null | undefined
      alias?: string | undefined
      model?: string | null | undefined
      effort?: string | null | undefined
      worktreeId?: string | undefined
      machineRef?: string | undefined
      worktreePlacement?: RemoteGitWorktreePlacement | undefined
      sliceRef?: string | undefined
    }>,
  ) => Promise<AgentSpawnBatchPayload>
  launchAgentProviderRuns?: (
    provider: string,
    model: string,
    variant: string,
    agentIds: readonly string[],
    accountProfile?: string,
  ) => Promise<{ runs: RuntimeProviderRun[]; failures: Array<{ index: number; agent_id?: string | null; message: string }> }>
  importExternalProviderAgent?: (
    externalSessionId: string,
  ) => Promise<AgentSpawnPayload & { providerRun?: RuntimeProviderRun | null }>
  listRemoteMachineKernels?: (machineRef: string) => Promise<RoomListRemoteKernelView[]>
  refreshSplitPaneFocusRepaint: () => void
}

export async function handleAgentSpawnCommand(
  deps: AgentSpawnCommandHandlerDeps,
  spawnArgs: string[],
): Promise<void> {
  try {
    const parsed = parseAgentSpawnOptions(spawnArgs)
    if (parsed.error) {
      deps.flashFooter(parsed.error, "error")
      return
    }
    const parsedCount = parseSpawnCount(parsed.positional[0])
    if (parsedCount.kind === "invalid") {
      deps.flashFooter(parsedCount.error, "error")
      return
    }
    const count = parsedCount.kind === "valid" ? parsedCount.count : null
    if (
      count !== null
      && (parsed.positional.length > 1 || parsed.directory || parsed.machineRef || parsed.kernelRef || parsed.sliceRef || parsed.sliceDisplayMode || parsed.gitWorktree || parsed.branch || parsed.fromRef || parsed.externalSessionId)
    ) {
      deps.flashFooter("usage: /agent spawn <count>", "error")
      return
    }
    if (parsed.externalSessionId) {
      if (!deps.importExternalProviderAgent) {
        deps.flashFooter("unattached agent import is unavailable", "error")
        return
      }
      const payload = await deps.importExternalProviderAgent(parsed.externalSessionId)
      const nextSession = withCompactedReceiptAgent(payload.session, payload.agent)
      deps.applySessionState(nextSession)
      await deps.refreshAgentPanes(deps.sessionState?.() ?? nextSession)
      deps.setProviderRunState(payload.providerRun ?? null)
      deps.rebuildTranscript()
      deps.refreshSplitPaneFocusRepaint()
      deps.flashFooter(`attached agent ${parsed.externalSessionId} as ${formatAgentLabel(payload.agent)}`, "info")
      return
    }
    if (count !== null && parsed.positional.length === 1) {
      if (!deps.spawnAgents || !deps.launchAgentProviderRuns) {
        for (let index = 0; index < count; index += 1) {
          await spawnAndLaunchAgent(deps, { accountProfile: parsed.accountProfile })
        }
        deps.flashFooter(
          `spawned ${count} agent${count === 1 ? "" : "s"} from session defaults`,
          "info",
        )
        return
      }
      // Session defaults name the provider, model and account together; the
      // focused agent may use another provider, so launch what was spawned.
      const payload = await deps.spawnAgents(Array.from({ length: count }, () => ({
        ...(parsed.accountProfile ? { accountProfile: parsed.accountProfile } : {}),
      })))
      const agents = Array.isArray(payload.agents) ? payload.agents : []
      deps.applySessionState(payload.session)
      await deps.refreshAgentPanes(payload.session)
      const spawnedAgent = agents[0]
      const provider = spawnedAgent?.provider || deps.currentProviderId()
      const model = spawnedAgent?.model || deps.currentModelId()
      const variant = spawnedAgent?.effort || deps.currentVariantId()
      const launched = await deps.launchAgentProviderRuns(
        provider,
        model,
        variant,
        agents.map((agent) => agent.id),
        spawnedAgent?.account_profile || accountProfileForProvider(deps, provider),
      )
      const runs = Array.isArray(launched.runs) ? launched.runs : []
      const failures = Array.isArray(launched.failures) ? launched.failures : []
      deps.setProviderRunState(runs.at(-1) ?? null)
      const refreshedSession = await deps.refreshSessionState(payload.session.id)
      deps.applySessionState(refreshedSession)
      await deps.refreshAgentPanes(refreshedSession)
      deps.rebuildTranscript()
      deps.refreshSplitPaneFocusRepaint()
      const failureSummary = failures.length
        ? `; ${failures.length} launch failure${failures.length === 1 ? "" : "s"}`
        : ""
      deps.flashFooter(
        `spawned ${agents.length} agent${agents.length === 1 ? "" : "s"} from session defaults${failureSummary}`,
        failures.length ? "error" : "info",
      )
      if (failures.length) {
        return
      }
      return
    }

    const alias = parsed.positional[0]
    const model = parsed.positional[1]
    const provider = model ? deps.currentProviderId() : null
    const effectiveProvider = provider ?? deps.currentProviderId()
    const effort = model ? deps.currentVariantId() : null
    if (parsed.metaagent) {
      throw new Error("creating separate metaagents is deprecated; send /meta <task> to a regular agent to enter meta mode")
    }
    const remoteRef = parsed.kernelRef ?? parsed.machineRef
    const worktreePlacement = gitWorktreePlacementFromParse(parsed)
    if (parsed.machineRef) {
      await validateRemoteMachineSpawnTarget(deps, parsed.machineRef, effectiveProvider)
    }
    const worktreeId = await resolveLocalPlacement({
      directory: parsed.directory,
      machineRef: parsed.machineRef,
      kernelRef: parsed.kernelRef,
      label: "agent working directory",
    }, {
      baseDirectory: deps.currentWorktreeTarget(),
    })
    const sliceRef = await prepareSliceForSpawn(deps, parsed.sliceRef, parsed.sliceDisplayMode, worktreeId, remoteRef)
    const payload = await spawnAndLaunchAgent(deps, {
      provider,
      // Without a model the kernel takes the session defaults' provider, so the
      // account comes from them too; the focused agent's account would belong
      // to its own provider.
      accountProfile: parsed.accountProfile ?? (model ? currentAccountProfileId(deps) : undefined),
      alias,
      model: model ?? null,
      effort,
      worktreeId,
      machineRef: sliceRef ? undefined : remoteRef,
      worktreePlacement,
      sliceRef,
    })
    deps.flashFooter(formatSpawnedAgentFooter(payload.agent, {
      deadlineMs: payload.deadline_ms,
      branch: payload.branch,
      requestedAlias: alias,
      requestedMachineRef: parsed.machineRef,
      resolvedWorktreeId: worktreeId,
      sliceRef,
    }), "info")
  } catch (error) {
    deps.flashFooter(deps.formatError(error), "error")
  }
}

async function validateRemoteMachineSpawnTarget(
  deps: AgentSpawnCommandHandlerDeps,
  machineRef: string,
  provider: string,
): Promise<void> {
  if (!deps.listRemoteMachineKernels) {
    return
  }
  const kernels = await deps.listRemoteMachineKernels(machineRef)
  if (kernels.length === 0) {
    throw new Error(`remote machine ${machineRef} has no live worker kernels; next: run /machine kernels ${machineRef} or choose another worker`)
  }
  if (kernels.every((kernel) => remoteKernelReadiness(kernel) === "blocked")) {
    const kernelTargets = formatKernelTargets(kernels)
    throw new Error(`remote machine ${machineRef} has no kernel accepting remote agents; next: enable remote leases on ${kernelTargets} or choose another worker`)
  }
  const accepting = kernels.filter((kernel) => kernel.accepting_remote_leases === true)
  if (accepting.length > 0 && accepting.every((kernel) => (kernel.available_providers ?? []).length === 0)) {
    const kernelTargets = formatKernelTargets(kernels)
    throw new Error(`remote machine ${machineRef} has no accepting kernel with provider CLIs; next: configure provider CLIs on ${kernelTargets} or choose another worker`)
  }
  if (accepting.length === 0 && kernels.every((kernel) => remoteKernelReadiness(kernel) === "unknown")) {
    throw new Error(`remote machine ${machineRef} has no kernel with known remote readiness; next: run /machine kernels ${machineRef}, refresh relay inventory, or choose another worker`)
  }
  const providerCandidates = accepting.filter((kernel) => (
    (kernel.available_providers ?? []).includes(provider)
  ))
  if (providerCandidates.length === 0) {
    throw new Error(`remote machine ${machineRef} has no accepting kernel with provider ${provider}; next: choose a worker with ${provider} or change the agent provider`)
  }
  if (providerCandidates.some((kernel) => remoteKernelReadinessForProvider(kernel, provider) === "ready")) return
  if (providerCandidates.every((kernel) => remoteKernelReadinessForProvider(kernel, provider) === "needs-account")) {
    const kernelTargets = formatKernelTargets(providerCandidates)
    throw new Error(`remote machine ${machineRef} has no ready worker kernel with a usable ${provider} account; next: configure/import or refresh the ${provider} account on ${kernelTargets} or choose another worker`)
  }
  throw new Error(`remote machine ${machineRef} has no ready worker kernel; next: run /machine kernels ${machineRef}, fix the listed readiness issue, or choose another worker`)
}

function formatKernelTargets(kernels: readonly { kernel_id?: string | null; kernel_alias?: string | null; relay_alias?: string | null }[]): string {
  const labels = kernels
    .map((kernel) => kernel.relay_alias || kernel.kernel_alias || kernel.kernel_id)
    .filter((label): label is string => Boolean(label))
  if (labels.length === 0) {
    return "the listed worker kernel"
  }
  if (labels.length === 1) {
    return `kernel ${labels[0]}`
  }
  return `kernels ${labels.join(",")}`
}

async function prepareSliceForSpawn(
  deps: AgentSpawnCommandHandlerDeps,
  sliceSelection: string | undefined,
  sliceDisplayMode: "headless" | "headed" | undefined,
  worktreeId: string | undefined,
  workerKernelRef: string | undefined,
): Promise<string | undefined> {
  if (!sliceSelection || sliceSelection === "off") {
    return undefined
  }
  const createMode = sliceCreateMode(sliceSelection, sliceDisplayMode)
  if (!createMode) {
    if (!deps.getSlice || !deps.startSlice) {
      throw new Error("slice reuse is unavailable in this build")
    }
    // Starting a running slice re-provisions it under its agents.
    const existing = await deps.getSlice(sliceSelection)
    const slice = existing.status === "running" ? existing : await deps.startSlice(sliceSelection)
    validateReusableSliceForSpawn(slice, {
      requestedRef: sliceSelection,
      workspaceId: deps.currentWorkspaceTarget(),
      worktreeId: worktreeId || deps.currentWorktreeTarget(),
      workerKernelRef,
    })
    return slice.id
  }
  if (!deps.createSlice || !deps.startSlice) {
    throw new Error("slice creation is unavailable in this build")
  }
  const resolvedWorktree = worktreeId || deps.currentWorktreeTarget()
  const slice = await deps.createSlice({
    name: defaultSliceName(resolvedWorktree),
    displayMode: createMode.displayMode,
    workspaceId: deps.currentWorkspaceTarget(),
    worktreeId: resolvedWorktree,
    workspaceMount: resolvedWorktree,
    ...(workerKernelRef ? { workerKernelRef } : {}),
  })
  const started = await deps.startSlice(slice.id)
  return started.id
}

function sliceCreateMode(value: string, displayMode: "headless" | "headed" | undefined): { displayMode: "headless" | "headed" } | null {
  if (value === "new" || value === "new:headless") {
    return { displayMode: displayMode ?? "headless" }
  }
  if (value === "new:headed") return { displayMode: "headed" }
  return null
}

function defaultSliceName(worktreePath: string): string {
  const leaf = worktreePath.split("/").filter(Boolean).pop() || "workspace"
  const suffix = Date.now().toString(36).slice(-5)
  return `${leaf}-slice-${suffix}`.replace(/[^a-zA-Z0-9_.-]/g, "-")
}

function validateReusableSliceForSpawn(
  slice: SliceRecord,
  expected: {
    requestedRef: string
    workspaceId: string
    worktreeId: string
    workerKernelRef?: string | undefined
  },
): void {
  const label = slice.name || slice.id || expected.requestedRef
  if (slice.status !== "running") {
    throw new Error(`slice ${label} is ${slice.status}; next: run /slice status ${expected.requestedRef}, /slice logs ${expected.requestedRef}, then retry after it is running`)
  }
  if (slice.workspace_id && expected.workspaceId && slice.workspace_id !== expected.workspaceId) {
    throw new Error(`slice ${label} is scoped to workspace ${slice.workspace_id}, not ${expected.workspaceId}; choose a slice for this workspace, use --slice new, or use --slice off`)
  }
  const sliceWorktree = slice.worktree_id || slice.workspace_mount || ""
  if (sliceWorktree && expected.worktreeId && sliceWorktree !== expected.worktreeId) {
    throw new Error(`slice ${label} is scoped to worktree ${sliceWorktree}, not ${expected.worktreeId}; choose a slice for this worktree, use --slice new, or use --slice off`)
  }
  if (expected.workerKernelRef && !sliceMatchesWorkerRef(slice, expected.workerKernelRef)) {
    throw new Error(`slice ${label} runs on ${formatSliceWorker(slice)}, not ${expected.workerKernelRef}; choose a slice on that worker, use --slice new, or use --slice off`)
  }
}

function sliceMatchesWorkerRef(slice: SliceRecord, workerRef: string): boolean {
  return [
    slice.worker_kernel_id,
    slice.worker_kernel_ref,
    slice.worker_machine_id,
  ].some((candidate) => candidate === workerRef)
}

function formatSliceWorker(slice: SliceRecord): string {
  return slice.worker_machine_id || slice.worker_kernel_id || slice.worker_kernel_ref || "unknown worker"
}

function parseSpawnCount(
  value: string | undefined,
): { kind: "none" } | { kind: "valid"; count: number } | { kind: "invalid"; error: string } {
  if (!value || !/^\d+$/.test(value)) {
    return { kind: "none" }
  }
  const count = Number(value)
  if (!Number.isSafeInteger(count) || count < 1 || count > 64) {
    return { kind: "invalid", error: "spawn count must be between 1 and 64" }
  }
  return { kind: "valid", count }
}

function formatSpawnedAgentFooter(
  agent: AgentInstance,
  options: {
    deadlineMs?: number | null | undefined
    branch?: string | null | undefined
    requestedAlias?: string | undefined
    requestedMachineRef?: string | undefined
    resolvedWorktreeId?: string | undefined
    sliceRef?: string | undefined
  },
): string {
  // What the kernel applied, as the agent carries it; options nobody set stay out.
  const alias = agent.alias ?? options.requestedAlias ?? null
  const remote = agent.remote_execution ?? null
  const worker = remote?.worker_machine_id || remote?.worker_kernel_id || options.requestedMachineRef || null
  const placement = options.sliceRef
    ? `slice ${options.sliceRef}`
    : remote
      ? `remote ${worker ?? "worker"}`
      : "local"
  // A remote agent works in its worker's folder; the room's is the home's, so an unnamed one stays out.
  const worktree = remote
    ? remote.worker_worktree_id || null
    : agent.worktree_id || options.resolvedWorktreeId || null
  const parts = [
    `spawned ${formatAgentLabel({ ...agent, alias })}`,
    placement,
    agent.account_profile ? `profile ${agent.account_profile}` : null,
    agent.effort ? `effort ${agent.effort}` : null,
    agent.permission_level_override ? `permission ${agent.permission_level_override}` : null,
    options.deadlineMs && Number.isFinite(options.deadlineMs) && Math.abs(options.deadlineMs) <= 8_640_000_000_000_000
      ? `deadline ${new Date(options.deadlineMs).toISOString().replace(/\.\d{3}Z$/, "Z")}`
      : null,
    worktree ? `worktree ${worktree}` : null,
    options.branch ? `branch ${options.branch}` : null,
    options.sliceRef && worker ? `worker ${worker}` : null,
  ].filter(Boolean)
  return parts.join(" · ")
}

async function spawnAndLaunchAgent(
  deps: AgentSpawnCommandHandlerDeps,
  options: {
    provider?: string | null
    accountProfile?: string | null | undefined
    alias?: string | undefined
    model?: string | null
    effort?: string | null
    worktreeId?: string | undefined
    machineRef?: string | undefined
    worktreePlacement?: RemoteGitWorktreePlacement | undefined
    sliceRef?: string | undefined
  },
): Promise<AgentSpawnPayload> {
  const payload = await deps.spawnAgent(
    options.provider,
    options.alias,
    options.model,
    options.effort,
    options.worktreeId,
    options.machineRef,
    options.worktreePlacement,
    options.sliceRef,
    options.accountProfile,
  )
  deps.applySessionState(payload.session)
  await deps.refreshAgentPanes(payload.session)
  if (options.machineRef || options.sliceRef || payload.agent.remote_execution) {
    deps.setProviderRunState(null)
    const refreshedSession = await deps.refreshSessionState(payload.session.id)
    deps.applySessionState(refreshedSession)
    await deps.refreshAgentPanes(refreshedSession)
    deps.rebuildTranscript()
    deps.refreshSplitPaneFocusRepaint()
    return { ...payload, session: refreshedSession }
  }
  const launchProvider = payload.agent.provider || options.provider || deps.currentProviderId()
  const launchModel = payload.agent.model || options.model || deps.currentModelId()
  const launchEffort = payload.agent.effort || options.effort || deps.currentVariantId()
  const launchAccountProfile = payload.agent.account_profile || options.accountProfile || accountProfileForProvider(deps, launchProvider)
  const run = await deps.launchAgentProviderRun(
    launchProvider,
    launchModel,
    launchEffort,
    payload.agent.id,
    launchAccountProfile,
  )
  deps.setProviderRunState(run)
  const refreshedSession = await deps.refreshSessionState(payload.session.id)
  deps.applySessionState(refreshedSession)
  await deps.refreshAgentPanes(refreshedSession)
  deps.rebuildTranscript()
  deps.refreshSplitPaneFocusRepaint()
  return { ...payload, session: refreshedSession }
}

function currentAccountProfileId(deps: AgentSpawnCommandHandlerDeps): string {
  return deps.currentAccountProfileId?.() || "default"
}

// The current account belongs to the focused agent's provider only.
function accountProfileForProvider(deps: AgentSpawnCommandHandlerDeps, provider: string): string {
  return provider === deps.currentProviderId() ? currentAccountProfileId(deps) : "default"
}
