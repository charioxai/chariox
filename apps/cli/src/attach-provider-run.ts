import {
  resolveAttachTimeProviderLaunch,
  resolveAgentLaunchAccountProfile,
  type SessionLifecycleLaunchSelection,
} from "@chariox/kernel-client/session-lifecycle-state"

import type {
  RuntimeProviderRun,
  RuntimeSession,
} from "./cli-types.js"
import { LocalIpcError } from "./ipc.js"

type RuntimeAgent = RuntimeSession["agents"][number]
type SkipReason = "no_visible_agents" | "missing_focused_agent" | "remote_backed_agent" | "credential_vault_locked" | "pending_interaction"

export type AttachProviderRunSettlement =
  | {
    action: "deferred"
    session: RuntimeSession
    providerRun: null
    targetAgentId: string | null
    isPending: () => boolean
    start: () => Promise<AttachProviderRunSettlement>
  }
  | {
    action: "launched"
    session: RuntimeSession
    providerRun: RuntimeProviderRun
    launch: SessionLifecycleLaunchSelection
    targetAgentId: string | null
  }
  | {
    action: "loaded"
    session: RuntimeSession
    providerRun: RuntimeProviderRun | null
    providerRunId: string
  }
  | {
    action: "skipped"
    session: RuntimeSession
    providerRun: null
    launch: SessionLifecycleLaunchSelection
    reason: SkipReason
    targetAgent: RuntimeAgent | null
    recoveredRemotePlacement: boolean
  }

type AttachProviderRunDeps = {
  getCredentialVaultStatus?: () => Promise<Record<string, unknown>>
  /** Bootstrap has no rendered terminal in which to answer an interaction. */
  deferLaunch?: boolean
  launchProviderRun: (
    sessionId: string,
    provider: string,
    accountProfile: string,
    model: string,
    effort: string,
    targetAgentId?: string | null,
  ) => Promise<RuntimeProviderRun>
  getSessionState: (sessionId: string) => Promise<RuntimeSession>
  tryGetProviderRun: (providerRunId: string) => Promise<RuntimeProviderRun | null>
}

export function settleAttachProviderRun(
  session: RuntimeSession,
  fallback: SessionLifecycleLaunchSelection,
  accountProfile: string,
  createdSession: boolean,
  deps: AttachProviderRunDeps & { deferLaunch?: false },
): Promise<Exclude<AttachProviderRunSettlement, { action: "deferred" }>>
export function settleAttachProviderRun(
  session: RuntimeSession,
  fallback: SessionLifecycleLaunchSelection,
  accountProfile: string,
  createdSession: boolean,
  deps: AttachProviderRunDeps,
): Promise<AttachProviderRunSettlement>
export async function settleAttachProviderRun(
  session: RuntimeSession,
  fallback: SessionLifecycleLaunchSelection,
  accountProfile: string,
  createdSession: boolean,
  deps: AttachProviderRunDeps,
): Promise<AttachProviderRunSettlement> {
  const decision = resolveAttachTimeProviderLaunch(session, fallback, createdSession)
  switch (decision.action) {
    case "load_provider_run":
      return {
        action: "loaded",
        session,
        providerRun: await deps.tryGetProviderRun(decision.providerRunId),
        providerRunId: decision.providerRunId,
      }
    case "skip_launch":
      return {
        action: "skipped",
        session,
        providerRun: null,
        launch: decision.launch,
        reason: decision.reason,
        targetAgent: decision.targetAgent,
        recoveredRemotePlacement: false,
      }
    case "launch_provider_run": {
      // MP-08 / MP-10: another client may already own the launch awaiting this
      // interaction. Attach and project it without starting a competing run.
      if (
        decision.targetAgentId !== null
        && Array.isArray(session.active_interactions)
        && session.active_interactions.some(interaction => interaction.agent_id === decision.targetAgentId)
      ) {
        return {
          action: "skipped", session, providerRun: null, launch: decision.launch,
          reason: "pending_interaction", targetAgent: decision.targetAgent, recoveredRemotePlacement: false,
        }
      }
      if (deps.deferLaunch) {
        let pending = true
        let launch: Promise<AttachProviderRunSettlement> | undefined
        return {
          action: "deferred",
          session,
          providerRun: null,
          targetAgentId: decision.targetAgentId,
          isPending: () => pending,
          start: () => launch ??= settleAttachProviderRun(session, fallback, accountProfile, createdSession, {
            ...deps, deferLaunch: false,
          }).finally(() => { pending = false }),
        }
      }
      // A bootstrap has no interaction UI yet. Leave eager Claude startup to
      // the normal kernel prompt path when its Vault is locked, so the TUI can
      // render the kernel-owned unlock interaction before a launch waits on it.
      if (["claude", "claude-p", "claude-headless"].includes(decision.launch.provider)
        && (await deps.getCredentialVaultStatus?.())?.unlocked === false) {
        return {
          action: "skipped",
          session,
          providerRun: null,
          launch: decision.launch,
          reason: "credential_vault_locked",
          targetAgent: decision.targetAgent,
          recoveredRemotePlacement: false,
        }
      }
      try {
        return {
          action: "launched",
          session,
          providerRun: await deps.launchProviderRun(
            session.id,
            decision.launch.provider,
            createdSession ? accountProfile : resolveAgentLaunchAccountProfile(decision.targetAgent, accountProfile),
            decision.launch.model,
            decision.launch.effort,
            decision.targetAgentId,
          ),
          launch: decision.launch,
          targetAgentId: decision.targetAgentId,
        }
      } catch (launchError) {
        if (isCredentialVaultLockedError(launchError)) {
          return {
            action: "skipped",
            session,
            providerRun: null,
            launch: decision.launch,
            reason: "credential_vault_locked",
            targetAgent: decision.targetAgent,
            recoveredRemotePlacement: false,
          }
        }
        let refreshedSession: RuntimeSession
        try {
          refreshedSession = await deps.getSessionState(session.id)
        } catch {
          throw launchError
        }
        // Placement may commit between the attach snapshot and launch request.
        const refreshedAgents = Array.isArray(refreshedSession?.agents) ? refreshedSession.agents : []
        const transitionedAgent = decision.targetAgentId
          ? refreshedAgents.find((agent) => agent.id === decision.targetAgentId) ?? null
          : null
        if (!transitionedAgent?.remote_execution) {
          throw launchError
        }
        return {
          action: "skipped",
          session: refreshedSession,
          providerRun: null,
          launch: decision.launch,
          reason: "remote_backed_agent",
          targetAgent: transitionedAgent,
          recoveredRemotePlacement: true,
        }
      }
    }
    default: {
      const exhaustive: never = decision
      throw new Error(`unhandled attach provider launch decision ${String(exhaustive)}`)
    }
  }
}

function isCredentialVaultLockedError(error: unknown): boolean {
  if (!(error instanceof LocalIpcError)) return false
  if (error.code === "credential_vault_locked") return true
  return error.code === "local_transport_error"
    && error.message.includes("`credential_vault_locked`")
}
