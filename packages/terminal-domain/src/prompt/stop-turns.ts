// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Stops people have pressed and not yet seen through. The Navigator owns them, so a Stop keeps its outcome
// whatever the views do: switching to another agent or closing the node inspector never drops one.
import { promptStarting, StopScopeChanged, StopUnconfirmed, type PromptService, type StopScope } from "./prompt-service.js"
import type { AgentRef } from "../prompt-target.js"
import { agentsOfRoom, type AgentsState } from "../navigator/agents-store.js"
import type { AssistantsState } from "../navigator/assistants-store.js"
import { kernelConnectivity, type KernelsState } from "../navigator/kernels-store.js"
import { createStore, type Store } from "../store.js"
import type { KernelId } from "../platform/kernel-link.js"
import type { RoomAgent } from "../room/room-state.js"
import type { RoomStopTarget } from "../room/wait-reason.js"

/** How long Stopping… may last while the link is up, once the kernel has the request, before the person is told the turn is still running. */
export const stopSettleMs = 10_000

/** `asking`: the request is on its way, or its answer is being read back from the kernel. `accepted`: the kernel took it; the turn is ending while the Room list catches up. */
export interface StopTurn {
  readonly agent: AgentRef
  readonly phase: "asking" | "accepted"
  /** The kernel link is not connected: nothing is being decided until it returns. */
  readonly linkDown: boolean
}

/** What a person's Stop of each agent ends besides its turn, by agent, as the kernels of the open Rooms report it. */
export type StopEnds = Readonly<Record<string, readonly RoomStopTarget[]>>

export interface StopTurns {
  readonly turns: Store<readonly StopTurn[]>
  /** An agent with something here can be stopped while no turn runs; the person confirms ending it first. */
  readonly ends: Store<StopEnds>
  /**
   * Stops the agent within the `scope` the person approved, unless a Stop for it is already open. The outcome shows in `turns` and, when it did not take, as a failure in the prompt
   * service. When the kernel shows a turn or waits outside the scope nothing is sent and `rescoped` gets what a fresh confirmation asks about;
   * without `rescoped`, or when it returns false (it neither asks nor stops again), that is a failure, so a Stop never ends with nothing said.
   */
  stop(agent: AgentRef, scope: StopScope, rescoped?: (scope: StopScope) => boolean | void): void
  close(): void
}

export interface StopTurnsDeps {
  /** Sends the Stop; it reports a kernel refusal itself. */
  readonly request: (agent: AgentRef, scope: StopScope) => Promise<{ readonly startedNext: boolean; readonly cancelledPromptId: string | null }>
  readonly prompts: Pick<PromptService, "activePrompt" | "fail" | "failures" | "dismissFailure" | "pending">
  readonly agents: Store<AgentsState>
  /** Assistants live in hidden Rooms absent from `agents`; pass their store so Stop settles when they go idle or start a new turn. */
  readonly assistants?: Store<AssistantsState>
  readonly kernels: Store<KernelsState>
  readonly schedule: (run: () => void, delayMs: number) => () => void
  readonly ends: Store<StopEnds>
}

/** The turn the Stop targets as the kernel has it now: over, replaced by another, still ending after the Stop, or still running. */
type Standing = "ended" | "successor" | "cancelling" | "running"

/** `prompt` is the turn the Stop targets, known once the kernel answered or the request left. The attempt stays until the Room list reports the agent idle or another turn replaces `prompt`. */
interface Attempt {
  readonly agent: AgentRef
  phase: StopTurn["phase"]
  prompt: string | null
  linkDown: boolean
  cancelTimer: (() => void) | null
}

const sameAgent = (left: AgentRef, right: AgentRef) =>
  left.kernelId === right.kernelId && left.sessionId === right.sessionId && left.agentId === right.agentId

const EMPTY_STOP_ENDS: readonly RoomStopTarget[] = []

/** The open Stop for this agent, if any. */
export const stopTurnOf = (turns: readonly StopTurn[], agent: AgentRef | null) => agent ? turns.find(turn => sameAgent(turn.agent, agent)) : undefined

const keyOf = (agent: AgentRef) => JSON.stringify([agent.kernelId, agent.sessionId, agent.agentId])

/** What a Stop of the agent ends besides its turn; empty when nothing, or when no open Room shows the agent. */
export const stopEndsOf = (ends: StopEnds, agent: AgentRef | null): readonly RoomStopTarget[] => agent ? ends[keyOf(agent)] ?? EMPTY_STOP_ENDS : EMPTY_STOP_ENDS

/** The open Rooms' agents' `stop_ends`, keyed by agent. */
export function readStopEnds(rooms: Iterable<{ readonly kernelId: KernelId; readonly roomId: string; readonly agents: readonly RoomAgent[] }>): StopEnds {
  const ends: Record<string, readonly RoomStopTarget[]> = {}
  for (const room of rooms) for (const agent of room.agents) {
    if (agent.liveness?.stopEnds) ends[keyOf({ kernelId: room.kernelId, sessionId: room.roomId, agentId: agent.id })] = agent.liveness.stopEnds
  }
  return ends
}

/**
 * Stopping… is set in the click, as the classic terminal does, and ends when the kernel answers the request; the Room
 * list reports the agent idle a read later, and until then the button stays Send instead of going back to Stop. While
 * the link is down no timer decides anything: the Stop may or may not have reached the kernel, so when the link is back
 * the targeted turn is read once by id and the Stop ends as Cancelled or as an error with Stop available again. A
 * successor the kernel starts after the Stop ends the attempt, and a turn still ending after `stopSettleMs` is said in the pane.
 */
export function startStopTurns(deps: StopTurnsDeps): StopTurns {
  const { prompts, agents, kernels } = deps
  const turns = createStore<readonly StopTurn[]>([])
  const attempts = new Map<string, Attempt>()
  const publish = () => turns.update(() => [...attempts.values()].map(({ agent, phase, linkDown }) => ({ agent, phase, linkDown })))
  const listed = (agent: AgentRef) => agentsOfRoom(agents.get(), agent.kernelId, agent.sessionId).find(candidate => candidate.id === agent.agentId)
  const listedAssistant = (agent: AgentRef) =>
    deps.assistants?.get()[agent.kernelId]?.find(
      candidate => candidate.thread.session_id === agent.sessionId && candidate.thread.agent_id === agent.agentId,
    )
  const hasPendingTurn = (agent: AgentRef) =>
    promptStarting(prompts.pending.get(), agent)
    || prompts.pending.get().some(row => row.state === "accepted" && sameAgent(row.agent, agent))
  const idle = (agent: AgentRef) => {
    const row = listed(agent)
    if (row !== undefined) return !row.working && !hasPendingTurn(agent)
    const assistant = listedAssistant(agent)
    return assistant !== undefined && assistant.activity !== "working" && !hasPendingTurn(agent)
  }
  const linkDownFor = (agent: AgentRef) => { const kernel = kernels.get().byId[agent.kernelId]; return !kernel || kernel.link?.state !== "ready" || kernelConnectivity(kernel).state !== "connected" }
  const disarm = (mine: Attempt) => { mine.cancelTimer?.(); mine.cancelTimer = null }
  const arm = (mine: Attempt) => {
    disarm(mine)
    mine.cancelTimer = deps.schedule(() => { mine.cancelTimer = null; void settle(mine, false) }, stopSettleMs)
  }
  const end = (mine: Attempt) => {
    disarm(mine)
    if (attempts.get(keyOf(mine.agent)) !== mine) return
    attempts.delete(keyOf(mine.agent))
    publish()
  }
  const accept = (mine: Attempt) => { mine.phase = "accepted"; publish() }
  const standing = async (mine: Attempt): Promise<Standing> => {
    const active = await prompts.activePrompt(mine.agent)
    return active === null ? "ended" : active.id !== mine.prompt ? "successor" : active.status === "Cancelling" ? "cancelling" : "running"
  }
  /** `running`: the kernel has just said there is something to stop, whatever the Room list shows yet. */
  const fail = (mine: Attempt, reason: string, running = false) => {
    end(mine)
    if (!running && idle(mine.agent)) return
    prompts.fail({ agent: mine.agent, action: "stop", cause: { kind: "refused", reason }, kernelName: kernels.get().byId[mine.agent.kernelId]?.name ?? mine.agent.kernelId })
  }
  const open = (mine: Attempt) => attempts.get(keyOf(mine.agent)) === mine
  /** Reads the targeted turn from the kernel and ends the attempt by it. `back`: the link has just returned, so a turn the kernel is still ending gets one more settle window. */
  const settle = async (mine: Attempt, back: boolean) => {
    // The agent's program is still starting: the Stop holds until the kernel answers the prompt.
    if (mine.prompt === null && open(mine) && promptStarting(prompts.pending.get(), mine.agent)) { if (!mine.linkDown) arm(mine); return }
    if (mine.prompt === null) return open(mine) ? fail(mine, "the machine has not answered the Stop and this turn is still running") : undefined
    let result: Standing
    // A failed read is not an answer: keep what is shown and ask again at the next settle window.
    try { result = await standing(mine) } catch { if (open(mine) && !mine.linkDown) arm(mine); return }
    if (!open(mine)) return
    switch (result) {
      // The turn is over, but the Room list may still call the agent working: the attempt stays so a successor that starts before the list catches up is seen.
      case "ended":
        if (idle(mine.agent)) { end(mine); return }
        disarm(mine); accept(mine); return
      case "successor": end(mine); return
      case "cancelling":
        if (!back) return fail(mine, "it took the Stop but this turn is still running")
        accept(mine); arm(mine); return
      case "running": return fail(mine, "it did not take the Stop and this turn is still running")
    }
  }
  const endIfSuccessor = (mine: Attempt) => {
    if (mine.prompt === null) return
    void standing(mine).then(next => { if (next === "successor") end(mine) }, () => {})
  }
  const reconcileListed = () => {
    for (const mine of [...attempts.values()]) {
      if (linkDownFor(mine.agent)) continue
      if (idle(mine.agent)) end(mine)
      else endIfSuccessor(mine)
    }
    // With the turn over and nothing left waiting, a Stop that did not take has nothing left to say.
    for (const failure of prompts.failures.get()) {
      if (failure.action === "stop" && !linkDownFor(failure.agent) && idle(failure.agent) && stopEndsOf(deps.ends.get(), failure.agent).length === 0) {
        prompts.dismissFailure(failure.agent, "stop")
      }
    }
  }
  const stopListed = agents.subscribe(reconcileListed)
  const stopAssistants = deps.assistants?.subscribe(reconcileListed)
  const stopPending = prompts.pending.subscribe(reconcileListed)
  // The link decides when the outcome is read: nothing runs while it is down, and its return reads the turn once.
  const stopConnected = kernels.subscribe(() => {
    for (const mine of [...attempts.values()]) {
      const down = linkDownFor(mine.agent)
      if (down === mine.linkDown) continue
      mine.linkDown = down
      publish()
      if (down) disarm(mine)
      else if (mine.prompt === null) arm(mine)
      else void settle(mine, true)
    }
  })
  return {
    turns,
    ends: deps.ends,
    stop(agent, scope, rescoped) {
      if (attempts.has(keyOf(agent))) return
      const mine: Attempt = { agent, phase: "asking", prompt: null, linkDown: linkDownFor(agent), cancelTimer: null }
      attempts.set(keyOf(agent), mine)
      publish()
      if (!mine.linkDown) arm(mine)
      deps.request(agent, scope).then(({ startedNext, cancelledPromptId }) => {
        if (!open(mine)) return
        // No turn ran, so none is left to see end: the kernel ended what the agent waited on.
        if (startedNext || cancelledPromptId === null) { end(mine); return }
        mine.prompt = cancelledPromptId
        if (idle(mine.agent)) { end(mine); return }
        accept(mine)
        endIfSuccessor(mine)
      }, error => {
        if (!open(mine)) return
        if (error instanceof StopScopeChanged) {
          // A view that cannot ask again still says that nothing was stopped.
          const running = error.scope.turn || error.scope.ends.length > 0
          if (!rescoped) return fail(mine, "what this agent is doing changed since Stop was pressed, so nothing was stopped", running)
          end(mine)
          if (rescoped(error.scope) === false) fail(mine, "what this agent is doing changed again before the machine took the Stop, so nothing was stopped", running)
          return
        }
        if (error instanceof StopUnconfirmed) {
          mine.prompt = error.promptId
          if (!mine.linkDown) void settle(mine, true)
          return
        }
        end(mine)
      })
    },
    close() {
      stopListed()
      stopAssistants?.()
      stopPending()
      stopConnected()
      for (const mine of attempts.values()) disarm(mine)
      attempts.clear()
      turns.update(() => [])
    },
  }
}
