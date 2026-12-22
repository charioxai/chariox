import type {
  RuntimeProviderRun,
  RuntimeSession,
} from "./cli-types.js"
import {
  sessionSnapshotRefreshTransition,
} from "@chariox/kernel-client/session-runtime-transition"

const RESYNC_FORCE_PANE_REFRESH_REASONS = [
  "transport_resumed",
  "replay_gap",
  "focused_agent_changed",
] as const

type KernelResyncAttachment = {
  id: string
}

type KernelResyncControllerOptions = {
  getAttachment: () => KernelResyncAttachment | null
  isAttached: () => boolean
  getSessionId: () => string
  getSessionStateSnapshot: () => RuntimeSession
  catchUpAttachedSession: (sessionId: string, attachmentId: string, session: RuntimeSession) => Promise<void>
  getSessionState: (sessionId: string) => Promise<RuntimeSession>
  getActiveProviderRunId: (session: RuntimeSession) => string | null
  getProviderRunState: () => RuntimeProviderRun | null
  tryGetProviderRun: (providerRunId: string) => Promise<RuntimeProviderRun | null>
  sameProviderRun: (currentRun: RuntimeProviderRun, nextRun: RuntimeProviderRun) => boolean
  projectSession: (session: RuntimeSession, providerRun: RuntimeProviderRun | null) => RuntimeSession
  shouldRefreshAgentPanesForSessionChange: (session: RuntimeSession) => boolean
  applySession: (session: RuntimeSession) => void
  applyProviderRun: (providerRun: RuntimeProviderRun | null) => void
  refreshAgentPanes: (session: RuntimeSession) => Promise<void>
  clearLocalBusyStateForAuthoritativeIdle: (session: RuntimeSession) => void
  onProviderRunCleared: (run: RuntimeProviderRun, sessionId: string, reason: string) => void
  onProviderRunRefreshed: (
    run: RuntimeProviderRun,
    sessionId: string,
    previousProviderRunId: string | null,
    reason: string,
  ) => void
  onResyncStart: (sessionId: string, attachmentId: string, reason: string) => void
  onResyncComplete: (reason: string) => void
  onResyncFailed: (reason: string, error: unknown) => void
}

export type KernelResyncController = {
  resync(reason: string): Promise<void>
  isInFlight(): boolean
}

export function createKernelResyncController(options: KernelResyncControllerOptions): KernelResyncController {
  let inFlight: Promise<void> | null = null
  let inFlightBinding: { sessionId: string; attachmentId: string } | null = null

  return {
    resync(reason) {
      const attachment = options.getAttachment()
      if (!attachment || !options.isAttached()) {
        return Promise.resolve()
      }
      const sessionId = options.getSessionId()
      if (inFlight && inFlightBinding
        && inFlightBinding.sessionId === sessionId
        && inFlightBinding.attachmentId === attachment.id) {
        return inFlight
      }
      const binding = { sessionId, attachmentId: attachment.id }
      const run = (async () => {
        const bindingStillCurrent = () => options.isAttached()
          && options.getSessionId() === sessionId
          && options.getAttachment()?.id === attachment.id
        options.onResyncStart(sessionId, attachment.id, reason)
        await options.catchUpAttachedSession(sessionId, attachment.id, options.getSessionStateSnapshot())
        if (!bindingStillCurrent()) return
        const previousSession = options.getSessionStateSnapshot()
        const preFetchRun = options.getProviderRunState()
        const nextSession = await options.getSessionState(sessionId)
        if (!bindingStillCurrent()) {
          return
        }

        const liveProviderRunChanged = (currentRun: RuntimeProviderRun | null) =>
          preFetchRun === null
            ? currentRun !== null
            : (currentRun === null || !options.sameProviderRun(preFetchRun, currentRun))

        const projectedSession = options.projectSession(nextSession, options.getProviderRunState())
        const refreshTransition = sessionSnapshotRefreshTransition({
          previousSession,
          nextSession: projectedSession,
          sessionChangeRequiresPaneRefresh:
            options.shouldRefreshAgentPanesForSessionChange(projectedSession),
          reason,
          forcePaneRefreshReasons: RESYNC_FORCE_PANE_REFRESH_REASONS,
        })
        options.applySession(projectedSession)

        const nextProviderRunId = options.getActiveProviderRunId(nextSession)
        if (!nextProviderRunId) {
          const activeRun = options.getProviderRunState()
          if (activeRun && !liveProviderRunChanged(activeRun)) {
            options.onProviderRunCleared(activeRun, sessionId, reason)
            options.applyProviderRun(null)
          }
        } else {
          const fetchedRun = await options.tryGetProviderRun(nextProviderRunId)
          if (!bindingStillCurrent()) return
          const activeRun = options.getProviderRunState()
          // Preserve any live provider-run update that landed after the resync snapshot began.
          if (!liveProviderRunChanged(activeRun)
            && fetchedRun
            && (!activeRun || !options.sameProviderRun(activeRun, fetchedRun))) {
            options.onProviderRunRefreshed(
              fetchedRun,
              sessionId,
              activeRun?.id ?? null,
              reason,
            )
            options.applyProviderRun(fetchedRun)
            options.applySession(options.projectSession(options.getSessionStateSnapshot(), fetchedRun))
          }
        }

        if (refreshTransition.shouldRefreshAgentPanes) {
          await options.refreshAgentPanes(options.getSessionStateSnapshot())
        }
        if (!bindingStillCurrent()) return
        options.clearLocalBusyStateForAuthoritativeIdle(options.getSessionStateSnapshot())
        options.onResyncComplete(reason)
      })().catch((error) => {
        options.onResyncFailed(reason, error)
      }).finally(() => {
        if (inFlight === run) {
          inFlight = null
          inFlightBinding = null
        }
      })
      inFlight = run
      inFlightBinding = binding
      return run
    },
    isInFlight() {
      return inFlight !== null
    },
  }
}
