// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useMemo, useSyncExternalStore } from "react"
import { stopEndsOf, stopTurnOf, type AgentRef, type Navigator, type RoomStopTarget, type StopScope } from "@chariox/terminal-domain"

export interface StopTurn {
  /** From the click until the kernel has answered the request. */
  readonly stopping: boolean
  /** The kernel took the Stop; the turn is ending, so the button offers Send again while the Room list catches up. */
  readonly accepted: boolean
  /** What the Stop ends besides the turn, as the kernel reports it; with something here the agent can be stopped while no turn runs. */
  readonly ends: readonly RoomStopTarget[]
  /**
   * Stops `target` within the `scope` the person approved. The caller names the agent so an action bound to one agent never stops another the view moved to; `rescoped` gets what to
   * confirm when the kernel shows a turn or waits outside the scope, and nothing was sent.
   */
  readonly stop: (target: AgentRef, scope: StopScope, rescoped?: (scope: StopScope) => boolean | void) => void
}

/** Stop for the agent the Prompt bar or a node points at. The Navigator owns the attempt, so it is the same whichever view shows it. */
export function useStopTurn(navigator: Navigator, agent: AgentRef | null): StopTurn {
  const kernelId = agent?.kernelId ?? null
  const sessionId = agent?.sessionId ?? null
  const agentId = agent?.agentId ?? null
  const targetRef = useMemo<AgentRef | null>(
    () => (kernelId !== null && sessionId !== null && agentId !== null ? { kernelId, sessionId, agentId } : null),
    [kernelId, sessionId, agentId],
  )
  const getPhase = useCallback(() => stopTurnOf(navigator.stops.turns.get(), targetRef)?.phase, [navigator, targetRef])
  const getEnds = useCallback(() => stopEndsOf(navigator.stops.ends.get(), targetRef), [navigator, targetRef])
  const phase = useSyncExternalStore(navigator.stops.turns.subscribe, getPhase)
  const ends = useSyncExternalStore(navigator.stops.ends.subscribe, getEnds)
  const stop = useCallback(
    (target: AgentRef, scope: StopScope, rescoped?: (scope: StopScope) => boolean | void) => navigator.stops.stop(target, scope, rescoped),
    [navigator],
  )
  return useMemo(
    () => ({ stopping: phase === "asking", accepted: phase === "accepted", ends, stop }),
    [phase, ends, stop],
  )
}
