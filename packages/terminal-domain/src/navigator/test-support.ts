// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Fakes for the Navigator tests: a snapshot builder and ports a test can drive.
import type { KernelDirectory, KernelEntry } from "../control-plane/control-plane.js"
import type { PublicSnapshot } from "../inventory/public-snapshot.js"
import { KernelRefusal, type KernelEventSource, type KernelEventRecord, type KernelId, type KernelLink, type KernelLinkStatus, type KernelRequest, type KernelResourceWatch } from "../platform/kernel-link.js"

export const kernelId = (id: string) => id as KernelId

export function entry(id: string, overrides: Partial<KernelEntry> = {}): KernelEntry {
  return { kernelId: kernelId(id), displayName: id, issuer: "cloud", presence: "online", ...overrides }
}

type AgentFixture = { id: string; alias?: string; ref?: string; working?: boolean; unread?: boolean; error?: boolean; waiting?: boolean; waitingOn?: unknown; hidden?: boolean; prompted?: number; provider?: string; created?: number; directory?: string; branch?: string; slice?: string; runsOn?: string }
type RoomFixture = { id: string; repository?: "ready" | "not-repository"; alias?: string; project?: string; agents?: AgentFixture[]; workflows?: { id: string; alias?: string }[]; ended?: boolean; lastActive?: number; created?: number }

export function snapshot(rooms: RoomFixture[], projects: { id: string; name: string; pinned?: boolean; created_at_ms?: number }[] = [{ id: "p1", name: "Main" }]): PublicSnapshot {
  return {
    schema_version: 14,
    inventory_version: "v1",
    structural_version: "s1",
    activity_revision: "a1",
    sessions_total: rooms.length,
    projects: projects.map(project => ({ ...project, status: "active" })),
    sessions: rooms.map(room => ({
      id: room.id,
      alias: room.alias ?? null,
      project_id: room.project ?? "p1",
      repository_state: room.repository ?? null,
      status: room.ended ? "Ended" : "Active",
      last_activity_at_ms: room.lastActive ?? 1,
      ...(room.created === undefined ? {} : { created_at_ms: room.created }),
      workflows: (room.workflows ?? []).map(workflow => ({ id: workflow.id, alias: workflow.alias ?? null })),
      agents: (room.agents ?? []).map(agent => ({
        id: agent.id,
        alias: agent.alias ?? null,
        agent_ref: agent.ref ?? null,
        created_at_ms: agent.created ?? 1,
        provider: agent.provider ?? "codex",
        ...(agent.hidden ? { hidden: true } : {}),
        ...(agent.prompted === undefined ? {} : { last_prompt_sent_at_ms: agent.prompted }),
        directory: agent.directory ?? null,
        worktree_label: agent.branch ?? null,
        runtime_placement: agent.slice || agent.runsOn ? { slice_name: agent.slice ?? null, kernel_id: agent.runsOn ?? null } : null,
        activity: { working: agent.working === true, unread_idle_output: agent.unread === true, error: agent.error === true, ...(agent.waiting ? { waiting: true } : {}), ...(agent.waitingOn === undefined ? {} : { waiting_on: agent.waitingOn }) },
      })),
    })),
  }
}

/** What a link rejects with when the kernel itself refused the request. */
export const kernelRefusal = (message: string) => new KernelRefusal(message)

export const reply = (value: PublicSnapshot) => ({ RoomListSnapshot: { snapshot: value } })

export class FakeLink implements KernelLink {
  statusValue: KernelLinkStatus = { state: "connecting" }
  requests: KernelRequest[] = []
  closed = false
  watched = 0
  watchFails = false
  /** Attachments whose event subscription is registered, as the kernel sees them. */
  subscriptions = new Set<string>()
  answer: (request: KernelRequest) => unknown = () => ({})
  /** What the kernel says when asked which machines are online and offline; an Error fails the read. */
  machinesAnswer: (request: KernelRequest) => unknown = () => ({ RemoteMachinesListed: { machines: [], offline_machines: [] } })
  accessReply: unknown = { KernelAccessGrantsListed: { grants: [], sudo_turns: [] } }
  /** The kernel sends its passkey feed with each event subscription; until a connection has it the browser client refuses kernel-access requests. */
  feedOnWatch = true
  passkeyFeed = false
  private readonly statusListeners = new Set<(status: KernelLinkStatus) => void>()
  private readonly eventListeners = new Set<(event: KernelEventRecord, source?: KernelEventSource) => void>()
  constructor(readonly kernelId: KernelId) {}
  async send<TResponse>(request: KernelRequest): Promise<TResponse> {
    this.requests.push(request)
    const detached = (request.DetachFromSession as { attachment_id?: string } | undefined)?.attachment_id
    // The kernel ends the subscription of a detached attachment with `session_unavailable`.
    if (detached !== undefined && this.subscriptions.delete(detached)) queueMicrotask(() => this.emit({ event: "session_unavailable", session_id: "r1", message: "The attachment ended." } as unknown as KernelEventRecord, { attachmentId: detached }))
    if (("ListKernelAccessGrants" in request || "RevokeKernelAccessGrant" in request) && !this.passkeyFeed) throw new Error("Kernel access is not available on this connection yet. Wait for the passkey feed after connecting.")
    const result = ("ListRemoteMachines" in request || "ForgetRemoteMachine" in request || "ApproveRemoteMachine" in request ? this.machinesAnswer(request) : this.answer(request)) ?? ("ListKernelAccessGrants" in request ? this.accessReply : undefined)
    if (result instanceof Error) throw result
    return result as TResponse
  }
  onEvent(handler: (event: KernelEventRecord) => void) { this.eventListeners.add(handler); return () => { this.eventListeners.delete(handler) } }
  async watchSession(_roomId: string, attachmentId: string) {
    this.subscriptions.add(attachmentId)
    if (this.feedOnWatch) queueMicrotask(() => this.emit({ event: "passkey_prompts_changed", prompts: [] } as unknown as KernelEventRecord, { attachmentId }))
  }
  async unwatchSession(_roomId: string, attachmentId: string) { this.subscriptions.delete(attachmentId) }
  async watchRoomList() { this.watched++; if (this.watchFails) throw new Error("subscription refused") }
  readonly resourceWatches: (readonly KernelResourceWatch[])[] = []
  async watchResources(watches: readonly KernelResourceWatch[]) { this.resourceWatches.push(watches); return [] }
  status() { return this.statusValue }
  onStatus(listener: (status: KernelLinkStatus) => void) { this.statusListeners.add(listener); return () => { this.statusListeners.delete(listener) } }
  async close() { this.closed = true }
  setStatus(status: KernelLinkStatus) { this.statusValue = status; for (const listener of [...this.statusListeners]) listener(status) }
  emit(event: KernelEventRecord, source?: KernelEventSource) {
    if (event.event === "passkey_prompts_changed") this.passkeyFeed = true
    for (const listener of [...this.eventListeners]) listener(event, source)
  }
}

export class FakeDirectory implements KernelDirectory {
  entries: KernelEntry[] = []
  failure: Error | null = null
  private readonly listeners = new Set<() => void>()
  async list() { if (this.failure) throw this.failure; return this.entries }
  onChanged(listener: () => void) { this.listeners.add(listener); return () => { this.listeners.delete(listener) } }
  changed() { for (const listener of [...this.listeners]) listener() }
}

/** Timers a test steps by hand. */
export function manualTimers() {
  const pending: { run: () => void; delayMs: number; cancelled: boolean }[] = []
  return {
    schedule(run: () => void, delayMs: number) {
      const timer = { run, delayMs, cancelled: false }
      pending.push(timer)
      return () => { timer.cancelled = true }
    },
    delays: () => pending.filter(timer => !timer.cancelled).map(timer => timer.delayMs),
    fire() {
      const due = pending.splice(0).filter(timer => !timer.cancelled)
      for (const timer of due) timer.run()
    },
  }
}

export const settle = () => new Promise<void>(resolve => setTimeout(resolve, 0))

/** A clock a test advances by hand: timers run in order as time passes, and `every` repeats. */
export function virtualClock(start = 1_000_000) {
  let at = start
  let order = 0
  const pending: { readonly at: number; readonly order: number; readonly run: () => void; cancelled: boolean }[] = []
  const schedule = (run: () => void, delayMs: number) => {
    const timer = { at: at + delayMs, order: order++, run, cancelled: false }
    pending.push(timer)
    return () => { timer.cancelled = true }
  }
  const every = (run: () => void, everyMs: number) => {
    let stopped = false
    const tick = () => { if (stopped) return; run(); schedule(tick, everyMs) }
    schedule(tick, everyMs)
    return () => { stopped = true }
  }
  return {
    now: () => at,
    schedule,
    every,
    /** Runs everything due within `ms`, letting promises settle between timers. */
    async advance(ms: number) {
      const end = at + ms
      for (;;) {
        await settle()
        const due = pending.filter(timer => !timer.cancelled && timer.at <= end).sort((a, b) => a.at - b.at || a.order - b.order)[0]
        if (!due) break
        pending.splice(pending.indexOf(due), 1)
        at = Math.max(at, due.at)
        due.run()
      }
      at = end
      await settle()
    },
  }
}
