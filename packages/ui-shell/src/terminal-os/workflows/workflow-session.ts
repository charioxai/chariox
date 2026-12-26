// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The canvas uses the same design subscription, reconciliation and acknowledged operations as
// the classic editor. It owns one link; the Room transcript stays with the Room service.
import { controlWorkflowPublicationRuntimeRequest, detachFromSession, loadWorkflowCodeSource, workflowPublicationRuntimeOutcome, type WorkflowPublicationRuntimeControlAction, type WorkflowPublicationRuntimeOutcome } from "@chariox/terminal-domain"
import { agentDisplayName, announcesMissedEvents, spawnAgentRequest, isKernelAwayMessage } from "@chariox/terminal-domain"
import { readStringField, variantPayload, validateMatchingSessionIdIfPresent } from "@chariox/terminal-domain"
import { workflowProviderRunUsage } from "./provider-run-usage.js"
import {
  createStore,
  type KernelLink,
  type KernelSendOptions,
  type RoomSession,
  type Store,
  exportWorkflowCodeSourceRequest,
  updateWorkflowCanvasLayoutRequest,
  type WorkflowCanvasLayoutPatch,
  type WorkflowDesignOp,
} from "@chariox/terminal-domain"
import { controlPublicationRuntime } from "./publication-runtime.js"
import { startingWorkflows, workflowsAfter } from "../data/workflow-changes.js"
import { kernelEventSessionId, type KernelEvent } from "@chariox/kernel-transport/browser-kernel-events"
import { terminalRuntimeInteractionsChangedEventProjection } from "../../terminal/runtime-interactions.js"
import type { WorkflowKernelBridge, WorkflowKernelBridgeDeps } from "../../terminal/workflow-kernel-bridge.js"
import { WorkflowSessionStore, workflowKernelResponseSession } from "../../terminal/workflow-session-store.js"
import type { WorkflowKernelLogEntry } from "../../workflow-kernel-log.js"
import type { RuntimeSessionSummary, RuntimeWorkflowRunSummary, RuntimeWorkflowSummary } from "@chariox/kernel-transport/runtime-types"
import { reportUiError } from "../ui-error.js"

export function isTerminalWorkflowRunStatus(status: string | null | undefined): boolean {
  return status === "Completed" || status === "Failed" || status === "Stopped" || status === "Cancelled"
}

/** An edit the kernel refused twice because the workflow kept moving on; the owner decides whether to make it again. */
export class WorkflowChangedError extends Error {
  constructor() { super("This workflow changed while you were editing. Its latest version is loaded; check it and make the change again.") }
}
const STALE_REVISION = /has revision \d+, expected \d+; refresh and retry/
const failureText = (error: unknown) => error instanceof Error ? error.message : String(error)

/** Extracts a workflow_run returned directly by a lifecycle reply (Cancel/Pause/Resume/Invoke). */
function responseWorkflowRun(response: Record<string, unknown>): RuntimeWorkflowRunSummary | null {
  for (const payload of Object.values(response)) {
    if (!payload || typeof payload !== "object") continue
    const run = (payload as { readonly workflow_run?: unknown }).workflow_run
    if (run && typeof run === "object" && typeof (run as { readonly id?: unknown }).id === "string") {
      return run as RuntimeWorkflowRunSummary
    }
  }
  return null
}

/** Authoritative non-terminal run IDs projected by `SessionState.room_workflows`, or null if absent. */
function roomWorkflowsActiveRunIds(roomWorkflows: unknown): ReadonlySet<string> | null {
  if (!roomWorkflows || typeof roomWorkflows !== "object") return null
  const workflows = (roomWorkflows as { readonly workflows?: unknown }).workflows
  if (!Array.isArray(workflows)) return null
  const active = new Set<string>()
  for (const entry of workflows) {
    if (!entry || typeof entry !== "object") continue
    const runs = (entry as { readonly runs?: unknown }).runs
    if (!Array.isArray(runs)) continue
    for (const run of runs) {
      if (!run || typeof run !== "object") continue
      const id = (run as { readonly run_id?: unknown }).run_id
      if (typeof id === "string" && id.length > 0) active.add(id)
    }
  }
  return active
}

export interface WorkflowState {
  readonly closingWorkflow?: RuntimeWorkflowSummary | null
  /** A workflow the kernel is still creating: its window opens at once and keeps this until the kernel's own copy arrives. */
  readonly creatingWorkflow?: { readonly workflow: RuntimeWorkflowSummary; readonly error: string | null } | null
  /** With the changes still on their way to the machine; one it refuses goes back. */
  readonly session: RuntimeSessionSummary | null
  /** The workflows whose start the machine has not answered yet. */
  readonly starting?: ReadonlySet<string>
  readonly phase: "loading" | "ready" | "failed"
  readonly bridgeLoadFailed?: true
  readonly error: string | null
  readonly kernelLogs: readonly WorkflowKernelLogEntry[]
  readonly providerRuns: ReadonlyMap<string, Record<string, unknown>>
}
export interface WorkflowSession {
  readonly state: Store<WorkflowState>
  refresh(): Promise<void>
  addAgentNode(workflowId: string): Promise<void>
  design(op: WorkflowDesignOp): Promise<void>
  move(workflowId: string, patch: WorkflowCanvasLayoutPatch): Promise<void>
  /** Changes the Room's workflows: what the change does shows at once and goes back when the machine refuses. Resolves with the machine's answer. */
  request(request: Record<string, unknown>): Promise<Record<string, unknown>>
  query(request: Record<string, unknown>): Promise<Record<string, unknown>>
  /** Starts, stops, restarts or inspects a trigger's runtime; a start is followed by inspections until the kernel reports its address. */
  publicationRuntime(publicationRef: string, action: WorkflowPublicationRuntimeControlAction, port?: number | null): Promise<WorkflowPublicationRuntimeOutcome>
  code(workflowId: string): Promise<string>
  close(): Promise<void>
}

/** Where a Room's own session keeps its `SessionState` reply; a workflow view of that Room reads it from there instead of asking the kernel again. */
export interface RoomStateSource {
  readonly state?: Pick<RoomSession["state"], "get" | "subscribe">
  sessionState(fresh?: boolean): Promise<Record<string, unknown> | null>
}

/** The data layer's copy of the Room's workflows: drawn before the kernel's first answer, and replaced by every answer. */
export interface RememberedWorkflows {
  readonly session: RuntimeSessionSummary | null
  save(session: RuntimeSessionSummary): void
}

export function startWorkflowSession(link: KernelLink, roomId: string, room?: RoomStateSource, remembered?: RememberedWorkflows, deferred = false): WorkflowSession {
  const state = createStore<WorkflowState>({ session: null, phase: "loading", error: null, kernelLogs: [], providerRuns: new Map() })
  const store = new WorkflowSessionStore(() => [])
  const usage = workflowProviderRunUsage(link, roomId, providerRuns => state.update(current => ({ ...current, providerRuns })))
  let closed = false
  let started = !deferred
  let pending: Promise<void> | null = null
  let pendingForRecovery = false
  let again = false
  let againFresh = false
  let replay = false
  /** The last reply this view reconciled; the Room's session hands out the same object until the Room's state changes. */
  let reconciled: Record<string, unknown> | null = null
  let definitions: { readonly epoch: number; readonly revision: string | null; readonly workflows: RuntimeWorkflowSummary[] } | null = null
  const attachments = new Set<string>()
  const timers = new Set<ReturnType<typeof setTimeout>>()
  const eventDisposers = new Set<() => void>()
  const operations = new Set<Promise<unknown>>()
  let closePromise: Promise<void> | null = null
  let generation = 0
  let historyGeneration = -1
  let observations = 0
  let connected = link.status().state === "ready"
  const fail = (error: unknown) => { if (!closed && !state.get().bridgeLoadFailed) state.update(current => isKernelAwayMessage(failureText(error)) ? { ...current, phase: "loading", error: null } : { ...current, phase: "failed", error: failureText(error) }) }
  let bridge: WorkflowKernelBridge | undefined
  /** The changes the machine has not answered yet, oldest first. */
  const changes = new Set<Record<string, unknown>>()
  const answered = () => store.routeSessions().find(session => session.id === roomId) ?? null
  const show = () => {
    if (closed) return
    const session = answered()
    state.update(current => ({ ...current, session: session && workflowsAfter(session, changes), starting: startingWorkflows(changes), kernelLogs: [...(bridge?.kernelLogs(roomId) ?? [])] }))
  }
  const publish = () => { if (!closed) { observations++; show() } }
  const makeClient = (): Awaited<ReturnType<WorkflowKernelBridgeDeps["client"]>> => {
    const epoch = generation
    return {
    send: <T,>(request: unknown, options?: KernelSendOptions) => closed ? Promise.reject(new Error("This workflow view is closed. Open it again to continue.")) : link.send<T>(request as Record<string, unknown>, options),
    subscribeToKernelEvents: async (sessionId, attachmentId) => {
      attachments.add(attachmentId)
      if (closed || epoch !== generation) return
      await link.watchSession(sessionId, attachmentId)
      // Like the Room service, retire old view attachments after a replacement is watching.
      for (const retired of [...attachments]) if (retired !== attachmentId) {
        await link.unwatchSession(roomId, retired).catch(() => {})
        await detachFromSession(link, retired, { timeoutMs: 3_000 }).catch(() => {})
        attachments.delete(retired)
      }
    },
    onKernelEvent: handler => {
      const stop = link.onEvent(event => { if (!closed && epoch === generation) handler(event as KernelEvent) })
      eventDisposers.add(stop)
      return () => { stop(); eventDisposers.delete(stop) }
    },
    }
  }
  let client = makeClient()
  const renew = () => { generation++; for (const stop of eventDisposers) stop(); eventDisposers.clear(); client = makeClient() }
  let bridgeLoad: Promise<WorkflowKernelBridge> | undefined
  const getBridge = () => bridgeLoad ??= import("../../terminal/workflow-kernel-bridge.js").then(({ WorkflowKernelBridge }) => {
    if (closed) throw new Error("This workflow view is closed. Open it again to continue.")
    return bridge = new WorkflowKernelBridge({
      client: async () => client,
      store, createDesignId: prefix => `${prefix}-${crypto.randomUUID()}`, currentSessionId: () => roomId, currentPathname: () => "/workflows",
      refreshRoute: publish, refreshWorkflowSurfaces: publish,
      // A refusal for naming an older revision is rebased or reported by the edit itself, not a failure of the whole view.
      setStatus: (message, phase) => { if (phase === "failed" && !STALE_REVISION.test(message)) fail(new Error(message)) },
      setTimeout: (callback, delay) => { const timer = setTimeout(() => { timers.delete(timer); if (!closed) callback() }, delay); timers.add(timer); return timer as unknown as number },
      clearTimeout: id => { const timer = id as unknown as ReturnType<typeof setTimeout>; clearTimeout(timer); timers.delete(timer) },
    })
  }, error => {
    // A failed module is cached for this page. Only a page reload can load the bridge again.
    again = false
    againFresh = false
    if (!closed) {
      state.update(current => ({ ...current, phase: "failed", error: null, bridgeLoadFailed: true }))
      reportUiError("workflow.bridge", error)
    }
    throw error
  })
  let roomPhase = room?.state?.get().phase
  let answerRoom = () => {}
  /** The Room's own view attaches and reads first: this view's attach, sent meanwhile, would queue the Room's first answer behind it in the kernel. */
  const roomAnswered = roomPhase === "loading" ? new Promise<void>(resolve => { answerRoom = resolve }) : null
  // `fresh` asks the kernel again; without it the Room's state as of the events heard is enough.
  const refresh = (fresh = false): Promise<void> => {
    if (closed || state.get().bridgeLoadFailed) return Promise.resolve()
    started = true
    if (pending) { again = true; againFresh ||= fresh; return pending }
    againFresh = fresh
    pending = (async () => {
      if (roomAnswered) { await roomAnswered; if (closed) return }
      // Parse the bridge only after the Room can show its first state, before attaching its workflow view.
      const bridge = await getBridge()
      if (closed) return
      do {
        again = false
        const wantFresh = againFresh; againFresh = false
        const epoch = generation
        await bridge.ensureDesignSubscription(roomId)
        if (closed) return
        const observed = observations
        const response = (await room?.sessionState(wantFresh)) ?? await client.send<Record<string, unknown>>({ GetSessionState: { session_id: roomId } })
        if (closed) return
        if (response === reconciled && observed === observations) { state.update(current => current.phase === "ready" ? current : { ...current, phase: "ready", error: null }); continue }
        // A workflow event can be newer than the snapshot this read captured.
        if (epoch !== generation || observed !== observations) { again = true; continue }
        const session = workflowKernelResponseSession(response)
        if (!session || session.id !== roomId) throw new Error("The machine did not return this Room's workflows. Reopen the Room.")
        const statePayload = variantPayload<{ room_workflows?: unknown }>(response, "SessionState")
        const revision = readStringField(statePayload?.room_workflows, "revision")
        if (definitions?.epoch !== epoch || definitions.revision !== revision || wantFresh) {
          const listed = await client.send<Record<string, unknown>>({ ListWorkflows: { session_id: roomId } })
          if (closed) return
          if (epoch !== generation || observed !== observations) { again = true; continue }
          const payload = variantPayload<{ workflows: RuntimeWorkflowSummary[] }>(listed, "WorkflowsListed")
          if (!payload || !Array.isArray(payload.workflows)) throw new Error("The machine did not return this Room's workflows. Reopen the Room.")
          definitions = { epoch, revision, workflows: payload.workflows }
        }
        reconciled = response
        usage.snapshot(response.SessionState)
        bridge.reconcileSessionSnapshot({ ...session, workflows: definitions.workflows })
        const activeInventoryIds = roomWorkflowsActiveRunIds(statePayload?.room_workflows)
        const currentRuns = store.findRouteSession(roomId)?.workflow_runs ?? []
        const currentRunIds = new Set(currentRuns.map(run => run.id))
        // Ended here but active on the machine is a resumed run; active here but ended there is a missed stop;
        // an active id missing here is a run started while the stream was away.
        const runsDisagree = activeInventoryIds !== null && (
          currentRuns.some(run => isTerminalWorkflowRunStatus(run.status) === activeInventoryIds.has(run.id))
          || [...activeInventoryIds].some(id => !currentRunIds.has(id))
        )
        if (historyGeneration !== epoch || runsDisagree) {
          // The Room snapshot omits workflow_runs (without_room_workflow_details). Hydrate on first
          // load and whenever room_workflows disagrees with a run held here.
          await bridge.hydrateWorkflowRunHistory(roomId, activeInventoryIds)
          if (closed) return
          if (epoch !== generation) { again = true; continue }
          historyGeneration = epoch
        }
        state.update(current => ({ ...current, phase: "ready", error: null }))
        publish()
        const known = answered()
        if (known) remembered?.save(known)
      } while (again && !closed)
    })().catch(error => {
      fail(error)
      // A read that was asked for while this one ran is not lost with it, as the Extensions read: the link it was asked on is the one that answers now.
      replay = again && !state.get().bridgeLoadFailed && link.status().state === "ready"
    }).finally(() => {
      pending = null
      pendingForRecovery = false
      if (replay && !closed) { replay = false; void refresh(againFresh) }
    })
    return pending
  }
  const unwatch = link.onEvent(event => {
    const eventRoom = kernelEventSessionId(event as KernelEvent)
    if (closed || !started || state.get().bridgeLoadFailed || eventRoom !== null && eventRoom !== roomId) return
    if (eventRoom === null && !["terminal_output", "transport_resumed", "transport_reconnect_completed", "replay_gap"].includes(event.event)) return
    if (event.event === "transport_closed") {
      pendingForRecovery = false
      if ((event as { readonly recoverable?: unknown }).recoverable === false) { renew(); void refresh() }
      return
    }
    if (announcesMissedEvents(event)) {
      const cursorless = event.event === "replay_gap"
        || (event.event === "transport_resumed" && (event as { readonly resumed_from_event_id?: unknown }).resumed_from_event_id == null)
      if (cursorless) historyGeneration = -1
      if (!cursorless && (event.event === "transport_reconnect_completed" || event.event === "transport_resumed") && pending !== null && pendingForRecovery) return
      pendingForRecovery = true
      void refresh()
      return
    }
    pendingForRecovery = false
    if (event.event === "provider_run_changed") usage.event(event)
    if (event.event === "runtime_interactions_changed") {
      const reconcile = (bridge: WorkflowKernelBridge) => {
        if (closed) return
        const projected = terminalRuntimeInteractionsChangedEventProjection(roomId, event)
        bridge.reconcileRuntimeInteractions(roomId, projected.activeInteractions)
        publish()
      }
      if (bridge) {
        try { reconcile(bridge) } catch (error) { fail(error) }
      } else {
        void getBridge().then(reconcile).catch(fail)
      }
    }
    void refresh()
  })
  const unstatus = link.onStatus(status => {
    if (closed || !started || state.get().bridgeLoadFailed) return
    if (status.state === "ready") { connected = true; void refresh() }
    else if (connected || status.state !== "connecting") { if (connected) renew(); connected = false; state.update(current => ({ ...current, phase: "loading", error: null })) }
  })
  const unroom = room?.state?.subscribe(() => {
    if (state.get().bridgeLoadFailed) return
    const next = room.state!.get().phase
    if (next !== "loading") answerRoom()
    // A Room view's first readiness is no recovery: the attachment this view made meanwhile is still the one.
    const recovered = next === "ready" && roomPhase !== "ready" && roomPhase !== "loading"
    roomPhase = next
    if (recovered && started) void refresh()
  }) ?? (() => {})
  // The remembered workflows are on screen until the kernel's first answer replaces them; the phase stays loading until then.
  if (remembered?.session?.id === roomId) { store.applySessionState(roomId, remembered.session); publish() }
  if (started) void refresh()
  const perform = <T,>(action: () => Promise<T>): Promise<T> => {
    if (closed) return Promise.reject(new Error("This workflow view is closed. Open it again to continue."))
    const operation = Promise.resolve().then(action)
    operations.add(operation)
    void operation.then(() => operations.delete(operation), () => operations.delete(operation))
    return operation
  }
  // Edits reach the kernel in the order they were made: one that follows another waits for it, so the entry point an
  // HTTP trigger belongs to exists, and the revision it names is the one the kernel reached, when the trigger arrives.
  const sequenced = <T,>(action: () => Promise<T>): Promise<T> => {
    const earlier = [...operations]
    return perform(async () => { await Promise.allSettled(earlier); return action() })
  }
  const send = async (value: Record<string, unknown>) => {
    const response = await (await getBridge()).sendKernelRequest(value)
    const updatedRun = responseWorkflowRun(response)
    if (updatedRun && store.applyWorkflowRun(roomId, updatedRun, "WorkflowRunResumed" in response) === "changed") {
      publish()
      const answered = state.get().session
      if (answered) remembered?.save(answered)
    }
    await refresh(true)
    return response
  }
  // An edit refused for naming an older revision is applied to the newest one once; a second refusal is the owner's to resolve.
  const sendRebased = async (value: Record<string, unknown>) => {
    try { return await send(value) } catch (error) {
      const [name, payload] = Object.entries(value)[0] ?? []
      if (!STALE_REVISION.test(failureText(error)) || !name || !payload || typeof payload !== "object" || typeof (payload as { expected_workflow_revision?: unknown }).expected_workflow_revision !== "number") throw error
      await refresh(true)
      const ref = (payload as { workflow_ref?: unknown }).workflow_ref
      const revision = state.get().session?.workflows?.find(workflow => workflow.id === ref || workflow.alias === ref)?.revision
      if (typeof revision !== "number") throw new WorkflowChangedError()
      try { return await send({ [name]: { ...payload, expected_workflow_revision: revision } }) }
      catch (retry) { throw STALE_REVISION.test(failureText(retry)) ? new WorkflowChangedError() : retry }
    }
  }
  const sendEdit = async (value: Record<string, unknown>) => {
    try { return await sendRebased(value) } catch (error) { if (!(error instanceof WorkflowChangedError)) fail(error); throw error }
  }
  const request = (value: Record<string, unknown>) => {
    if (closed) return sequenced(() => sendEdit(value))
    changes.add(value); show()
    return sequenced(() => sendEdit(value)).finally(() => { changes.delete(value); show() })
  }
  const later = (delay: number, callback: () => void) => { const timer = setTimeout(() => { timers.delete(timer); if (!closed) callback() }, delay); timers.add(timer) }
  return {
    state, refresh: () => refresh(state.get().phase !== "loading"), request,
    query: value => perform(() => client.send<Record<string, unknown>>(value)),
    publicationRuntime: (publicationRef, action, port = null) => sequenced(async () => {
      // Runtime refusals belong on their trigger card. Intermediate busy ports must not fail the whole pane.
      const response = await controlPublicationRuntime(value => client.send<Record<string, unknown>>(value), roomId, publicationRef, action, port)
      await refresh()
      if (action === "start" || action === "restart") for (const delay of [500, 1_500, 3_000]) later(delay, () => { void request(controlWorkflowPublicationRuntimeRequest(roomId, publicationRef, "inspect")).catch(() => {}) })
      return workflowPublicationRuntimeOutcome(response, action)
    }),
    code: workflowId => sequenced(async () => {
      const bridge = await getBridge()
      const workflow = state.get().session?.workflows?.find(workflow => workflow.id === workflowId)
      if (!workflow) throw new Error("This workflow is no longer in the Room. Select another workflow.")
      return loadWorkflowCodeSource(roomId, workflow, request => bridge.sendKernelRequest(request), async response => {
        const session = workflowKernelResponseSession(response)
        if (session) { bridge.reconcileSessionSnapshot(session); publish() }
        await refresh(true)
      })
    }),
    addAgentNode: workflowId => sequenced(async () => {
      try {
        const bridge = await getBridge()
        const response = await bridge.sendKernelRequest(spawnAgentRequest(roomId, null))
        const agent = variantPayload<{ agent?: Record<string, unknown> }>(response, "AgentSpawned")?.agent
        const id = readStringField(agent, "id")
        if (!id) throw new Error("The machine did not return the created agent. Refresh the Room before trying again.")
        validateMatchingSessionIdIfPresent(agent, roomId, "created workflow agent", "session_id")
        await bridge.sendDesignOpAcknowledged(roomId, { kind: "node_add", workflow_id: workflowId, node: { id: crypto.randomUUID(), agent_id: id, label: agentDisplayName({ id, alias: readStringField(agent, "alias"), agent_ref: readStringField(agent, "agent_ref") }) } })
        await refresh(true)
      } catch (error) { fail(error); throw error }
    }),
    design: op => {
      // Set before the kernel answers, so the window that opens for it is already in its final layout.
      if (op.kind === "workflow_create") state.update(current => ({ ...current, creatingWorkflow: { workflow: { id: op.workflow.id, alias: op.workflow.alias, nodes: [], edges: [], endpoints: [] }, error: null } }))
      return perform(async () => {
      const removing = op.kind === "workflow_remove"
      if (removing) state.update(current => ({ ...current, closingWorkflow: current.session?.workflows?.find(workflow => workflow.id === op.workflow_id) ?? null }))
      try {
        await (await getBridge()).sendDesignOpAcknowledged(roomId, op)
        // Removal already carries the authoritative snapshot; let the window close before another relay trip.
        if (!removing) await refresh(true)
        if (op.kind === "workflow_create") state.update(current => ({ ...current, creatingWorkflow: null }))
      } catch (error) {
        if (removing) state.update(current => ({ ...current, closingWorkflow: null }))
        // A creation that fails stays in its own window, where the owner is looking.
        if (op.kind === "workflow_create") state.update(current => ({ ...current, creatingWorkflow: current.creatingWorkflow ? { ...current.creatingWorkflow, error: error instanceof Error ? error.message : String(error) } : null }))
        else fail(error)
        throw error
      }
      })
    },
    async move(workflowId, patch) { await request(updateWorkflowCanvasLayoutRequest(roomId, workflowId, [patch])) },
    close() {
      if (closePromise) return closePromise
      closed = true; unwatch(); unstatus(); unroom(); answerRoom()
      for (const stop of eventDisposers) stop()
      eventDisposers.clear()
      for (const timer of timers) clearTimeout(timer)
      // Closing a fresh link must cancel its connection before waiting for requests.
      const earlyClose = link.status().state === "ready" ? null : link.close()
      if (earlyClose) void earlyClose.catch(() => {})
      closePromise = (async () => {
      // A shared Room owns its pending state read; closing this view must not wait for that Room to connect.
      if (!room) await pending
      await usage.close()
      await Promise.allSettled([...operations])
      if (!earlyClose) await Promise.all([...attachments].map(async id => {
        await link.unwatchSession(roomId, id).catch(() => {})
        await detachFromSession(link, id, { timeoutMs: 3_000 }).catch(() => {})
      }))
      await (earlyClose ?? link.close())
      })()
      return closePromise
    },
  }
}
