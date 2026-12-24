// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { SessionUsageReport } from "@chariox/kernel-client/kernel-types"
import { formatSessionUsage } from "@chariox/kernel-client/usage-report"
import type {
  RuntimeAttachment,
  RuntimeProviderRun,
  RuntimeSession,
  SessionConfigState,
  TranscriptEntry,
} from "./cli-types.js"
import { chooseNotificationSource } from "@chariox/kernel-client/notification-source-reference"
import type { AgentTriggerNotificationSource, WorkflowNotificationSourceSummary } from "@chariox/kernel-client/kernel-types"
import {
  createAgentNotificationTriggerRequest,
  createAgentScheduleTriggerRequest,
  deleteAgentTriggerRequest,
  updateAgentTriggerRequest,
  resendTriggerDeliveryRequest,
} from "@chariox/kernel-client/ipc-requests"
import { agentTriggersForAgent, triggerPromptOriginLabel, unconfirmedTriggerDeliveriesForAgent } from "@chariox/kernel-client/agent-trigger-state"
import { TRIGGER_USAGE, type ParsedSlashCommand } from "./commands.js"
import { createSkillsCommand, type SkillsCommandDeps } from "./skills-command.js"
import type { MultiAgentResponseLayout } from "./preferences.js"
import {
  ROOT_WORKFLOW_SHORTCUTS,
  focusedSessionAgent,
  formatRootWorkflowRunSummary,
  type RootWorkflowShortcutDescriptor,
} from "./root-workflow-shortcuts.js"
import {
  handleCollabSlashCommand,
  handleCloudSlashCommand,
  handleRelaySlashCommand,
  type CloudCommandHandlerDeps,
} from "./cloud-command-handlers.js"
import {
  handleProviderSlashCommand,
  type ProviderCommandHandlerDeps,
} from "./provider-command-handlers.js"
import {
  handleAccountSlashCommand,
  handleModelSlashCommand,
  handleModeSlashCommand,
  handlePermissionsSlashCommand,
  handleVariantSlashCommand,
  handleViewSlashCommand,
  type SelectionCommandHandlerDeps,
} from "./selection-command-handlers.js"
import {
  handleConfigSlashCommand,
  type ConfigCommandHandlerDeps,
} from "./config-command-handlers.js"
import {
  handleRemoteMachineSlashCommand,
  type RemoteMachineCommandHandlerDeps,
} from "./remote-machine-command-handlers.js"
import {
  handleMcpSlashCommand,
  handleEnvironmentSlashCommand,
  handleConnectorSlashCommand,
  handleCredentialSlashCommand,
  handleExtensionSlashCommand,
  handleScriptSlashCommand,
  type CapabilityCommandHandlerDeps,
} from "./capability-command-handlers.js"
import {
  handleSliceSlashCommand,
  type SliceCommandHandlerDeps,
} from "./slice-command-handlers.js"
import {
  handleRoomSlashCommand,
  type RoomCommandHandlerDeps,
} from "./room-command-handler.js"
import { handleRoomTerminalSlash, type RoomTerminalScreen } from "./room-terminal-slash.js"
import {
  handleWorkspaceSlashCommand,
  handleWorktreeSlashCommand,
  type WorkspaceCommandHandlerDeps,
} from "./workspace-command-handlers.js"
import {
  handleSessionSlashCommand,
  type SessionCommandHandlerDeps,
} from "./session-command-handlers.js"
import {
  handleAgentForkCommand,
  handleAgentSlashCommand,
  handleCycleAgentFocus as cycleAgentFocusCommand,
  handleTurnUndoCommand,
  type AgentCommandHandlerDeps,
} from "./agent-command-handlers.js"
import {
  handleKernelSlashCommand,
  type KernelCommandHandlerDeps,
} from "./kernel-command-handlers.js"
import {
  handleWorkflowSlashCommand,
  type WorkflowCommandHandlerDeps,
} from "./workflow-command-handlers.js"
import {
  handleNotificationSlashCommand,
  type NotificationCommandHandlerDeps,
} from "./notification-command-handler.js"
import { handlePromptSettingsSlashCommand } from "./prompt-settings-command-handler.js"
import { handleAppSlashCommand, type AppCommandHandlerDeps } from "./app-command-handler.js"
import type {
  LocalGitWorktreeOptions,
} from "./command-worktree-placement.js"

type FooterTone = "info" | "error"

export { parseRequestedViewLayout } from "./selection-command-handlers.js"
export {
  formatAgentListSummary,
} from "./agent-command-handlers.js"
export { formatAgentSubstituteSummary } from "./agent-substitute-command-handlers.js"
export {
  formatAgentCapabilityGrants,
  formatHomeExtensionAuditEvents,
  parseMcpInstallConfig,
} from "./capability-command-handlers.js"

type CommandActionDeps =
  & ProviderCommandHandlerDeps
  & CloudCommandHandlerDeps
  & SelectionCommandHandlerDeps
  & ConfigCommandHandlerDeps
  & RemoteMachineCommandHandlerDeps
  & CapabilityCommandHandlerDeps
  & Omit<SliceCommandHandlerDeps, "currentWorkspaceTarget" | "currentWorktreeTarget">
  & Omit<WorkspaceCommandHandlerDeps, "currentWorkspaceTarget" | "currentWorktreeTarget" | "setWorkspaceTarget" | "setWorktreeTarget" | "baseWorktree" | "hasDynamicWorktreeTarget">
  & Omit<SessionCommandHandlerDeps, "currentWorkspaceTarget" | "currentWorktreeTarget">
  & Omit<AgentCommandHandlerDeps, "currentWorkspaceTarget" | "currentWorktreeTarget">
  & KernelCommandHandlerDeps
  & Omit<WorkflowCommandHandlerDeps, "currentWorkspaceTarget">
  & NotificationCommandHandlerDeps
  & AppCommandHandlerDeps
  & {
  workspace: string
  worktree: string
  getWorkspaceTarget?: () => string
  getWorktreeTarget?: () => string
  setWorkspaceTarget?: (workspace: string) => void
  setWorktreeTarget?: (worktree: string) => void
  accountProfile?: string | null
  isAttached: () => boolean
  sessionState: () => RuntimeSession
  attachmentState: () => RuntimeAttachment | null
  providerRunState: () => RuntimeProviderRun | null
  currentModelId: () => string
  currentVariantId: () => string
  currentProviderId: () => string
  submitGoalPrompt?: (text: string, targetAgentId: string) => Promise<void>
  focusedAgentId: () => string | null
  /** Sends a trigger change and returns the session it answers with. */
  sendAgentTriggerRequest?: (request: Record<string, unknown>) => Promise<{ session: RuntimeSession }>
  listNotificationSources?: () => Promise<WorkflowNotificationSourceSummary[]>
  runWorkflowRegistryEntry?: (
    name: string,
    endpointRef: string,
    prompt: string,
    queueRef?: string | null,
    options?: {
      agentRebindings?: Array<{ node: string; agent_ref: string }>
    },
  ) => Promise<{ entry: { name: string }; result: { apply?: { apply?: { workflow_id?: string; agent_ids?: Record<string, string> } }; invocation?: { kind?: string } }; session: RuntimeSession }>
  multiAgentResponseLayout: () => MultiAgentResponseLayout
  maxAgentsPerScreen: () => number
  flashFooter: (message: string, tone: FooterTone) => void
  appendNotice: (message: string, emphasis?: TranscriptEntry["emphasis"], mergeKey?: string) => void
  sendRoomEnvironmentRequest?: RoomCommandHandlerDeps["send"]
  sendSkillsRequest?: SkillsCommandDeps["send"]
  reconnectRoomEventStream?: RoomCommandHandlerDeps["reconnectEventStream"]
  openRoomViewer?: RoomCommandHandlerDeps["openViewer"]
  captureRoomScreenshot?: RoomCommandHandlerDeps["captureScreenshot"]
  roomTerminalScreen?: RoomTerminalScreen
  formatError: (error: unknown) => string
  prepareLocalGitWorktree?: (options: LocalGitWorktreeOptions) => Promise<string>
  attachBinding: (
    session: Pick<RuntimeSession, "id">,
    createdSession: boolean,
  ) => Promise<void>
  deleteKernel?: () => Promise<{ kernelId: string; deletedSessions: RuntimeSession[] }>
  getDaemonHealth?: KernelCommandHandlerDeps["getDaemonHealth"]
  getContextTransferStatus?: KernelCommandHandlerDeps["getContextTransferStatus"]
  listKernelAccessGrants?: KernelCommandHandlerDeps["listKernelAccessGrants"]
  revokeKernelAccessGrant?: KernelCommandHandlerDeps["revokeKernelAccessGrant"]
  sendExtendKernelSudo?: (request: import("@chariox/kernel-client/kernel-types").ExtendKernelSudoRequest) => Promise<import("@chariox/kernel-client/kernel-types").KernelSudoTurn>
  exportDebugBundle?: KernelCommandHandlerDeps["exportDebugBundle"]
  transitionToNoSession: (message: string) => void
  updateSessionConfig: (
    sessionId: string,
    attachmentId: string,
    values: Record<string, string>,
    requiresIdle: boolean,
  ) => Promise<{ session: RuntimeSession; config: SessionConfigState }>
  applySessionState: (session: RuntimeSession) => void
  refreshAgentPanes: (session: RuntimeSession) => Promise<void>
  rebuildTranscript: () => void
  requestRender: () => void
}

export function createCommandActionHandlers(deps: CommandActionDeps) {
  const currentWorkspaceTarget = () => deps.getWorkspaceTarget?.() ?? deps.workspace
  const currentWorktreeTarget = () => deps.getWorktreeTarget?.() ?? deps.worktree
  const setWorkspaceTarget = (workspace: string) => deps.setWorkspaceTarget?.(workspace)
  const setWorktreeTarget = (worktree: string) => deps.setWorktreeTarget?.(worktree)
  const workspaceCommandDeps = (): WorkspaceCommandHandlerDeps => ({
    ...deps,
    currentWorkspaceTarget,
    currentWorktreeTarget,
    setWorkspaceTarget,
    setWorktreeTarget,
    baseWorktree: deps.worktree,
    hasDynamicWorktreeTarget: Boolean(deps.getWorktreeTarget),
  })
  const agentCommandDeps = (): AgentCommandHandlerDeps => ({
    ...deps,
    currentWorkspaceTarget,
    currentWorktreeTarget,
  })
  const workflowCommandDeps = (): WorkflowCommandHandlerDeps => ({
    ...deps,
    currentWorkspaceTarget,
  })

  const handleSessionCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "session" }>,
  ): Promise<boolean> => {
    if (command.action === "usage") {
      if (!deps.isAttached() || !deps.sendRoomEnvironmentRequest) {
        deps.flashFooter("attach to a session to inspect usage", "error")
        return true
      }
      const { SessionUsage } = await deps.sendRoomEnvironmentRequest<{ SessionUsage: { report: SessionUsageReport } }>({ GetSessionUsage: { session_id: deps.sessionState().id } })
      deps.appendNotice(formatSessionUsage(SessionUsage.report), "muted", `session-usage:${deps.sessionState().id}`)
      return true
    }
    return handleSessionSlashCommand({ ...deps, currentWorkspaceTarget, currentWorktreeTarget }, command)
  }

  const handleProviderCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "provider" }>,
  ): Promise<void> => {
    await handleProviderSlashCommand(deps, command)
  }

  const handleModelCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "model" }>,
  ): Promise<void> => {
    await handleModelSlashCommand(deps, command)
  }

  const handleAccountCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "account" }>,
  ): Promise<void> => {
    await handleAccountSlashCommand(deps, command)
  }

  const handleVariantCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "variant" }>,
  ): Promise<void> => {
    await handleVariantSlashCommand(deps, command)
  }

  const handleModeCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "mode" }>,
  ): Promise<void> => {
    await handleModeSlashCommand(deps, command)
  }

  const handlePermissionsCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "permissions" }>,
  ): Promise<void> => {
    await handlePermissionsSlashCommand(deps, command)
  }

  const handleViewCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "view" }>,
  ): Promise<void> => {
    await handleViewSlashCommand(deps, command)
  }

  const handleCycleAgentFocus = async (): Promise<void> => {
    await cycleAgentFocusCommand(agentCommandDeps())
  }

  const handleAgentCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "agent" }>,
  ): Promise<void> => {
    await handleAgentSlashCommand(agentCommandDeps(), command)
  }

  const handleUndoCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "undo" }>,
  ): Promise<void> => {
    await handleTurnUndoCommand(agentCommandDeps(), command.args)
  }

  const handleForkCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "fork" }>,
  ): Promise<void> => {
    await handleAgentForkCommand(agentCommandDeps(), command.args)
  }

  const handleRelayCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "relay" }>,
  ): Promise<void> => handleRelaySlashCommand(deps, command)

  const handleCloudCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "cloud" }>,
  ): Promise<void> => handleCloudSlashCommand(deps, command)

  const handleCollabCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "collab" }>,
  ): Promise<void> => handleCollabSlashCommand(deps, command)

  const handleConfigCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "config" }>,
  ): Promise<void> => {
    await handleConfigSlashCommand(deps, command)
  }

  const handleMachineCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "machine" }>,
  ): Promise<void> => {
    await handleRemoteMachineSlashCommand(deps, command)
  }

  const handleSliceCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "slice" }>,
  ): Promise<void> => {
    await handleSliceSlashCommand({
      ...deps,
      currentWorkspaceTarget,
      currentWorktreeTarget,
      sessionId: () => deps.sessionState().id,
      attachmentId: () => deps.attachmentState()?.id ?? null,
    }, command)
  }

  const handleKernelCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "kernel" }>,
  ): Promise<void> => {
    await handleKernelSlashCommand({
      ...deps,
      sudoWindows: () => deps.sessionState().sudo_windows ?? [],
      ...(deps.sendExtendKernelSudo ? {
        extendKernelSudo: (entryId: string, revision: number) => {
          const attachmentId = deps.attachmentState()?.id
          if (!attachmentId) throw new Error("attach to the session to extend sudo")
          return deps.sendExtendKernelSudo!({ session_id: deps.sessionState().id, attachment_id: attachmentId, entry_id: entryId, revision })
        },
      } : {}),
    }, command)
  }

  const handleRoomCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "room" }>,
  ): Promise<void> => {
    if (!deps.sendRoomEnvironmentRequest) {
      deps.flashFooter("Room environment controls are unavailable in this daemon", "error")
      return
    }
    if (command.args[0] === "terminal") {
      if (!deps.roomTerminalScreen) {
        deps.flashFooter("Room terminals need the full-screen client", "error")
        return
      }
      await handleRoomTerminalSlash({
        isAttached: deps.isAttached,
        sessionId: () => deps.sessionState().id,
        send: deps.sendRoomEnvironmentRequest,
        screen: deps.roomTerminalScreen,
        appendNotice: deps.appendNotice,
        flashFooter: deps.flashFooter,
      }, command.args.slice(1))
      return
    }
    await handleRoomSlashCommand({
      isAttached: deps.isAttached,
      attachmentId: () => deps.attachmentState()?.id ?? null,
      sessionId: () => deps.sessionState().id,
      focusedAgentId: deps.focusedAgentId,
      send: deps.sendRoomEnvironmentRequest,
      ...(deps.isRelayConnection ? { isRelayConnection: deps.isRelayConnection } : {}),
      ...(deps.createViewerPublicKey ? { createViewerPublicKey: deps.createViewerPublicKey } : {}),
      ...(deps.reconnectRoomEventStream
        ? { reconnectEventStream: deps.reconnectRoomEventStream }
        : {}),
      ...(deps.openRoomViewer ? { openViewer: deps.openRoomViewer } : {}),
      ...(deps.captureRoomScreenshot
        ? { captureScreenshot: deps.captureRoomScreenshot }
        : {}),
      appendNotice: deps.appendNotice,
      flashFooter: deps.flashFooter,
    }, command)
  }

  const handleMcpCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "mcp" }>,
  ): Promise<void> => {
    await handleMcpSlashCommand(deps, command)
  }

  const skillsCommand = createSkillsCommand({
    send: deps.sendSkillsRequest ?? (async () => { throw new Error("this client has no kernel connection for Skills") }),
    context: () => {
      if (!deps.isAttached()) return { sessionId: null, projectId: null, agentId: null, provider: null }
      const session = deps.sessionState()
      const agentId: string | null = deps.focusedAgentId() ?? null
      const provider = session.agents.find(candidate => candidate.id === agentId)?.provider
      // The kernel names native skills by provider family, so launch-mode names (claude-headless, claude-p) map to it here.
      const family = provider === "claude-headless" || provider === "claude-p" ? "claude" : provider
      return { sessionId: session.id, projectId: session.project_id, agentId, provider: family ?? null }
    },
    appendNotice: deps.appendNotice,
    flashFooter: deps.flashFooter,
  })
  const handleSkillCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "skill" }>,
  ): Promise<void> => {
    await skillsCommand(command.args)
  }

  const handleEnvCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "env" }>,
  ): Promise<void> => {
    await handleEnvironmentSlashCommand(deps, command)
  }

  const handleScriptCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "script" }>,
  ): Promise<void> => {
    await handleScriptSlashCommand(deps, command)
  }

  const handleCredentialCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "credential" }>,
  ): Promise<void> => {
    await handleCredentialSlashCommand(deps, command)
  }

  const handleConnectorCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "connector" }>,
  ): Promise<void> => {
    await handleConnectorSlashCommand(deps, command)
  }

  const handleExtensionCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "extension" }>,
  ): Promise<void> => {
    await handleExtensionSlashCommand(deps, command)
  }

  const handleWorkspaceCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "workspace" }>,
  ): Promise<void> => {
    await handleWorkspaceSlashCommand(workspaceCommandDeps(), command)
  }

  const handleWorktreeCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "worktree" }>,
  ): Promise<void> => {
    await handleWorktreeSlashCommand(workspaceCommandDeps(), command)
  }

  const handleWorkflowCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "workflow" }>,
  ): Promise<void> => {
    await handleWorkflowSlashCommand(workflowCommandDeps(), command)
  }

  const handleNotificationsCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "notifications" }>,
  ): Promise<void> => {
    await handleNotificationSlashCommand(deps, command)
  }

  const handleAppCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "app" }>,
  ): Promise<void> => {
    await handleAppSlashCommand(deps, command)
  }

  const handleSettingsCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "settings" }>,
  ): Promise<void> => {
    await handlePromptSettingsSlashCommand(deps, command)
  }

  const handleLoopCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "loop" }>,
  ): Promise<void> => {
    await handleRootWorkflowShortcut(deps, ROOT_WORKFLOW_SHORTCUTS.loop, command.prompt)
  }

  const handleGoalCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "goal" }>,
  ): Promise<void> => {
    if (!command.prompt.trim()) { deps.flashFooter("usage: /goal [--interval 1–60] <objective>", "error"); return }
    if (!deps.isAttached()) { deps.flashFooter("/goal requires an attached session", "error"); return }
    const agent = focusedSessionAgent(deps.sessionState(), deps.focusedAgentId())
    if (!agent) { deps.flashFooter("/goal requires a focused agent in this session", "error"); return }
    if (!deps.submitGoalPrompt) { deps.flashFooter("hybrid goals are unavailable; update this client", "error"); return }
    let raw = command.raw
    const control = /^(pause|resume|cancel|interval|edit)(?:\s+([\s\S]*))?$/.exec(command.prompt)
    if (control && !control[2]?.startsWith("goal:")) {
      const task = deps.sessionState().agent_work?.find((t) => t.agent_id === agent.id && t.goal && !["completed", "cancelled"].includes(t.state))
      if (!task?.goal) { deps.flashFooter("no active goal on the focused agent", "error"); return }
      const prefix = /^\/sudo\s+\/goal\s/u.test(command.raw) ? "/sudo /goal" : "/goal"
      raw = `${prefix} ${control[1]} ${task.goal.id} ${task.revision}${control[2] ? ` ${control[2]}` : ""}`
    }
    await deps.submitGoalPrompt(raw, agent.id)
  }

  const handleTriggerCommand = async (
    command: Extract<ParsedSlashCommand, { kind: "trigger" }>,
  ): Promise<void> => {
    const action = command.action
    if (command.error || !action) {
      deps.flashFooter(command.error ?? TRIGGER_USAGE, "error")
      return
    }
    if (!deps.isAttached()) {
      deps.flashFooter("must be attached to a session to use agent triggers", "error")
      return
    }
    const agentId = deps.focusedAgentId()
    if (!agentId) {
      deps.flashFooter("no focused agent", "error")
      return
    }
    const sessionId = deps.sessionState().id
    if (action.type === "list") {
      const deliveries = unconfirmedTriggerDeliveriesForAgent(deps.sessionState(), agentId)
      const triggers = agentTriggersForAgent(deps.sessionState(), agentId)
      deps.appendNotice(triggers.length === 0 && deliveries.length === 0
        ? "No triggers on this agent. Add one with /trigger every <minutes> [--steer] <prompt>."
        : ["Triggers", ...triggers.map((trigger) => [
          `${trigger.id}  ${trigger.label} · ${trigger.busyPolicy}`,
          trigger.done ? "done" : trigger.enabled ? trigger.localUrl ?? (trigger.offline ? "offline" : trigger.nextRunAtMs === null ? "listening" : `next ${new Date(trigger.nextRunAtMs).toLocaleTimeString()}`) : "off",
          `${trigger.fired} fired`,
          trigger.lastError ?? "",
        ].filter(Boolean).join(" · ")), ...deliveries.map(delivery => [
          triggerPromptOriginLabel(delivery.origin) ?? delivery.origin,
          "Not confirmed", delivery.busy_policy, `/trigger resend ${delivery.prompt_id}`,
          delivery.prompt.replace(/\s+/g, " ").slice(0, 120),
        ].join(" · "))].join("\n"))
      return
    }
    if (!deps.sendAgentTriggerRequest) {
      deps.flashFooter("agent triggers are unavailable in this kernel", "error")
      return
    }
    if (action.type === "notification") {
      const choice = deps.listNotificationSources
        ? chooseNotificationSource(action.words, await deps.listNotificationSources())
        : { error: "notification triggers are unavailable in this kernel" }
      if ("error" in choice) {
        deps.flashFooter(choice.error, "error")
        return
      }
      const created = await deps.sendAgentTriggerRequest(
        createAgentNotificationTriggerRequest({ sessionId, agentId, source: choice.source, prompt: choice.prompt }),
      )
      deps.applySessionState(created.session)
      await deps.refreshAgentPanes(created.session)
      deps.flashFooter("trigger on a notification", "info")
      return
    }
    const request = action.type === "add"
      ? { CreateAgentTrigger: { session_id: sessionId, agent_id: agentId, source: action.source, busy_policy: action.busyPolicy, ...(action.prompt ? { prompt: action.prompt } : {}) } }
      : action.type === "create"
      ? createAgentScheduleTriggerRequest({
        sessionId,
        agentId,
        repeat: action.repeat,
        intervalSeconds: Math.max(1, Math.round(action.minutes * 60)),
        busyPolicy: action.busyPolicy,
        prompt: action.prompt,
      })
      : action.type === "update"
        ? updateAgentTriggerRequest(sessionId, action.triggerId, action.change === "on" || action.change === "off"
          ? { enabled: action.change === "on" }
          : action.change === "new-key" ? { newKey: true } : { busyPolicy: action.change })
        : action.type === "resend" ? resendTriggerDeliveryRequest(sessionId, action.promptId)
        : deleteAgentTriggerRequest(sessionId, action.triggerId)
    const result = await deps.sendAgentTriggerRequest(request)
    deps.applySessionState(result.session)
    await deps.refreshAgentPanes(result.session)
    deps.flashFooter(
      action.type === "add" ? `trigger ${action.source.kind} · ${action.busyPolicy}`
        : action.type === "create"
        ? `trigger ${action.repeat === "every" ? "every" : "in"} ${action.minutes} ${action.minutes === 1 ? "minute" : "minutes"} · ${action.busyPolicy}`
        : action.type === "update" ? (action.change === "new-key" ? `trigger ${action.triggerId} has a new address; copy it from /trigger list` : `trigger ${action.triggerId} ${action.change}`)
        : action.type === "resend" ? `trigger firing ${action.promptId} sent again` : `trigger ${action.triggerId} removed`,
      "info",
    )
  }

  return {
    handleSessionCommand,
    handleProviderCommand,
    handleAccountCommand,
    handleModelCommand,
    handleVariantCommand,
    handleModeCommand,
    handlePermissionsCommand,
    handleViewCommand,
    handleCycleAgentFocus,
    handleAgentCommand,
    handleUndoCommand,
    handleForkCommand,
    handleKernelCommand,
    handleMachineCommand,
    handleSliceCommand,
    handleRoomCommand,
    handleRelayCommand,
    handleCloudCommand,
    handleCollabCommand,
    handleConfigCommand,
    handleWorkspaceCommand,
    handleWorktreeCommand,
    handleWorkflowCommand,
    handleNotificationsCommand,
    handleAppCommand,
    handleSettingsCommand,
    handleLoopCommand,
    handleGoalCommand,
    handleTriggerCommand,
    handleMcpCommand,
    handleSkillCommand,
    handleEnvCommand,
    handleScriptCommand,
    handleCredentialCommand,
    handleConnectorCommand,
    handleExtensionCommand,
  }
}

async function handleRootWorkflowShortcut(
  deps: CommandActionDeps,
  descriptor: RootWorkflowShortcutDescriptor,
  prompt: string,
): Promise<void> {
  if (!prompt.trim()) {
    deps.flashFooter(`usage: ${descriptor.commandName} <prompt>`, "error")
    return
  }
  if (!deps.isAttached()) {
    deps.flashFooter("must be attached to a session to run workflow shortcuts", "error")
    return
  }
  if (!deps.runWorkflowRegistryEntry) {
    deps.flashFooter(`${descriptor.commandName} is unavailable in this daemon`, "error")
    return
  }
  const focusedAgentId = deps.focusedAgentId()
  const focusedAgent = focusedSessionAgent(deps.sessionState(), focusedAgentId)
  if (!focusedAgentId || !focusedAgent) {
    deps.flashFooter(`${descriptor.commandName} requires a focused agent in this session`, "error")
    return
  }
  const payload = await deps.runWorkflowRegistryEntry(descriptor.registryEntryName, descriptor.endpointRef, prompt.trim(), null, {
    agentRebindings: [{ node: descriptor.entryNode, agent_ref: focusedAgent.id }],
  })
  deps.applySessionState(payload.session)
  const workflowId = payload.result.apply?.apply?.workflow_id ?? null
  if (workflowId) {
    deps.selectWorkflowCanvas(workflowId)
    deps.showWorkflowScreen()
  }
  deps.flashFooter(
    formatRootWorkflowRunSummary({
      descriptor,
      focusedAgentId: focusedAgent.id,
      workflowId,
      invocationKind: payload.result.invocation?.kind ?? "invoked",
      ...(payload.result.apply?.apply?.agent_ids !== undefined
        ? { agentIdsByNode: payload.result.apply.apply.agent_ids }
        : {}),
    }),
    "info",
  )
}
