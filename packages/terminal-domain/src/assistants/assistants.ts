// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared domain model for Chariox assistants (Rows 1134 / 1135 / 1136).
// Matches docs/ASSISTANTS.md: AssistantView, Assistants { action: list|create|ensure_default|set_default|rename|delete },
// and RoomListSnapshot.assistants + room-list change events.
// Until Row 1134's kernel protocol lands, createMemoryAssistantsController backs the exact same interface.
import type { PersonAgentStatus } from "../agents/person-agents.js"
import type { KernelConnectivity } from "../navigator/kernels-store.js"
import type { KernelId } from "../platform/kernel-link.js"
import { createStore, type Store } from "../store.js"

/** Wire shape from Row 1134 (docs/ASSISTANTS.md). */
export type AssistantActivity = "idle" | "working" | "waiting"

export interface AssistantThreadRef {
  readonly session_id: string
  readonly agent_id: string
}

export interface AssistantView {
  readonly assistant_id: string
  readonly name: string
  readonly provider: string
  readonly model?: string | null
  readonly account_profile?: string | null
  readonly effort?: string | null
  readonly is_default: boolean
  readonly default_since_ms?: number | null
  readonly thread: AssistantThreadRef
  readonly created_at_ms: number
  readonly machine_alias?: string | null
  readonly activity?: AssistantActivity | null
}

export interface PersonAssistantRow {
  readonly id: string
  readonly kernel_id: KernelId
  readonly machine: string
  readonly unreachable: boolean
  /** The machine's connectivity from the one `kernelConnectivity` derivation, shared with every machine dot. */
  readonly connectivity?: KernelConnectivity | null
  readonly name: string
  readonly is_default: boolean
  readonly default_since_ms?: number | null
  readonly status: PersonAgentStatus
  readonly provider: string
  readonly model: string
  readonly account_profile: string | null
  readonly effort?: string | null
  readonly last_active_ms: number | null
  /** Backing hidden-Room thread identifiers (never shown as a Room). */
  readonly session_id?: string | null
  readonly agent_id?: string | null
}

export interface AssistantCreateOptions {
  readonly kernelId: KernelId
  readonly machineName: string
  readonly name?: string
  readonly provider?: string
  readonly model?: string
  readonly accountProfile?: string | null
  readonly effort?: string | null
  readonly makeDefault?: boolean
}

export interface AssistantEnsureDefaultResult {
  readonly assistant: PersonAssistantRow
  readonly created: boolean
}

export interface AssistantsController {
  readonly rows: Store<readonly PersonAssistantRow[]>
  readonly create: (options: AssistantCreateOptions) => PersonAssistantRow | Promise<PersonAssistantRow>
  readonly ensureDefault: (options: Omit<AssistantCreateOptions, "name" | "makeDefault">) => AssistantEnsureDefaultResult | Promise<AssistantEnsureDefaultResult>
  readonly setDefault: (key: string) => void | Promise<void>
  readonly clearDefault?: (key: string) => void | Promise<void>
  readonly rename: (key: string, name: string) => void | Promise<void>
  readonly remove: (key: string) => void | Promise<void>
  readonly replace: (rows: readonly PersonAssistantRow[]) => void
}

/** Row 2739: how long the client holds a chosen default assistant while its machine is away before letting another machine's older mark take over. */
export const DEFAULT_ASSISTANT_AWAY_GRACE_MS = 5 * 60_000

export const assistantKey = (row: Pick<PersonAssistantRow, "kernel_id" | "id">): string =>
  `${row.kernel_id}/${row.id}`

/** Map a Row 1134 AssistantView from a machine into the unified client row. */
export function assistantRowFromView(
  kernelId: KernelId,
  view: AssistantView,
  options: { readonly machineName?: string; readonly unreachable?: boolean; readonly connectivity?: KernelConnectivity | null } = {},
): PersonAssistantRow {
  const activity = view.activity ?? "idle"
  const status: PersonAgentStatus = activity === "working" ? "working" : activity === "waiting" ? "waiting" : "idle"
  return {
    id: view.assistant_id,
    kernel_id: kernelId,
    // Prefer the machine's authoritative display name (from Cloud/directory) so menu, list, footer, and composer never disagree.
    machine: options.machineName?.trim() || view.machine_alias?.trim() || kernelId,
    unreachable: options.unreachable ?? false,
    ...(options.connectivity !== undefined ? { connectivity: options.connectivity } : {}),
    name: view.name,
    is_default: view.is_default,
    default_since_ms: view.default_since_ms ?? null,
    status,
    provider: view.provider,
    model: view.model ?? "default",
    account_profile: view.account_profile ?? null,
    effort: view.effort ?? null,
    last_active_ms: view.created_at_ms,
    session_id: view.thread.session_id,
    agent_id: view.thread.agent_id,
  }
}

/** Same status-dot mapping used by Room agents (desktop menu, Assistants window, and phone edge tab). */
export const assistantStatusDot = (
  row: Pick<PersonAssistantRow, "unreachable" | "status">,
): "unreachable" | "working" | "waiting" | "error" | "unread" | "idle" =>
  row.unreachable
    ? "unreachable"
    : ({ working: "working", waiting: "waiting", blocked: "error", done: "unread", idle: "idle" } as const)[row.status]

/** Person's default assistant: newest default_since_ms among machines the client sees that is strictly newer than any clear decision (docs/ASSISTANTS.md). None marked: the machine is asked for one, as a listed assistant can be another person's. */
export function defaultAssistantOf(
  rows: readonly PersonAssistantRow[],
  clearedAtMs?: number | null,
): PersonAssistantRow | null {
  const clearFloor = typeof clearedAtMs === "number" && clearedAtMs > 0 ? clearedAtMs : 0
  const defaults = rows.filter(row => row.is_default && (clearFloor === 0 || (row.default_since_ms ?? 0) > clearFloor))
  return [...defaults].sort((a, b) => (b.default_since_ms ?? 0) - (a.default_since_ms ?? 0))[0] ?? null
}

/** Highest default or clear decision timestamp seen across all known machines, used so a slower clock still stamps strictly after it. */
export function highestDefaultDecisionMs(
  rows: readonly PersonAssistantRow[],
  clearedByKernel?: Readonly<Record<string, number>>,
): number {
  let max = 0
  for (const row of rows) {
    if (typeof row.default_since_ms === "number" && row.default_since_ms > max) max = row.default_since_ms
  }
  if (clearedByKernel) {
    for (const stamp of Object.values(clearedByKernel)) {
      if (typeof stamp === "number" && stamp > max) max = stamp
    }
  }
  return max
}

export function sortAssistants(rows: readonly PersonAssistantRow[]): readonly PersonAssistantRow[] {
  return [...rows].sort((a, b) => {
    if (a.is_default !== b.is_default) return a.is_default ? -1 : 1
    if (a.is_default && b.is_default) {
      const diff = (b.default_since_ms ?? 0) - (a.default_since_ms ?? 0)
      if (diff !== 0) return diff
    }
    const aTime = a.last_active_ms ?? 0
    const bTime = b.last_active_ms ?? 0
    if (aTime !== bTime) return bTime - aTime
    return a.name.localeCompare(b.name, undefined, { sensitivity: "base" })
  })
}

export interface MemoryAssistantsController extends AssistantsController {
  readonly create: (options: AssistantCreateOptions) => PersonAssistantRow
  readonly ensureDefault: (options: Omit<AssistantCreateOptions, "name" | "makeDefault">) => AssistantEnsureDefaultResult
  readonly setDefault: (key: string) => void
  readonly clearDefault: (key: string) => void
  readonly rename: (key: string, name: string) => void
  readonly remove: (key: string) => void
}

/** In-memory controller implementing the Row 1134 action semantics for tests and offline drills. */
export function createMemoryAssistantsController(
  initial: readonly PersonAssistantRow[] = [],
): MemoryAssistantsController {
  let seq = initial.length
  const rows = createStore<readonly PersonAssistantRow[]>(initial)

  const nextDefaultStamp = (list: readonly PersonAssistantRow[]): number => {
    const newest = list.reduce((max, row) => Math.max(max, row.default_since_ms ?? 0), 0)
    return Math.max(Date.now(), newest + 1)
  }

  const create = (options: AssistantCreateOptions): PersonAssistantRow => {
    const current = rows.get()
    seq += 1
    const now = Date.now()
    const makeDefault = options.makeDefault === true
    const defaultName = current.length === 0 ? "Assistant" : `Assistant ${seq}`
    const created: PersonAssistantRow = {
      id: `assistant-${seq}`,
      kernel_id: options.kernelId,
      machine: options.machineName.trim() || options.kernelId,
      unreachable: false,
      name: options.name?.trim() || defaultName,
      is_default: makeDefault,
      default_since_ms: makeDefault ? nextDefaultStamp(current) : null,
      status: "idle",
      provider: options.provider ?? "claude-p",
      model: options.model ?? "default",
      account_profile: options.accountProfile ?? null,
      effort: options.effort ?? null,
      last_active_ms: now,
    }
    rows.update(list => {
      const base = makeDefault
        ? list.map(row => (row.kernel_id === options.kernelId ? { ...row, is_default: false } : row))
        : list
      return [...base, created]
    })
    return created
  }

  const ensureDefault = (options: Omit<AssistantCreateOptions, "name" | "makeDefault">): AssistantEnsureDefaultResult => {
    const existing = defaultAssistantOf(rows.get())
    if (existing) return { assistant: existing, created: false }
    return { assistant: create({ ...options, makeDefault: true }), created: true }
  }

  const setDefault = (key: string): void => {
    const current = rows.get()
    const target = current.find(row => assistantKey(row) === key)
    if (!target) return
    const stamp = nextDefaultStamp(current)
    rows.update(list =>
      list.map(row => {
        if (assistantKey(row) === key) return { ...row, is_default: true, default_since_ms: stamp }
        if (row.kernel_id === target.kernel_id) return { ...row, is_default: false }
        return row
      }),
    )
  }

  const clearDefault = (key: string): void => {
    const current = rows.get()
    const winner = defaultAssistantOf(current)
    const clearingWinner = winner !== null && assistantKey(winner) === key
    rows.update(list =>
      list.map(row => {
        if (assistantKey(row) === key || (clearingWinner && row.is_default)) {
          return { ...row, is_default: false, default_since_ms: null }
        }
        return row
      }),
    )
  }

  const rename = (key: string, name: string): void => {
    const trimmed = name.trim()
    if (!trimmed) return
    rows.update(list => list.map(row => (assistantKey(row) === key ? { ...row, name: trimmed } : row)))
  }

  const remove = (key: string): void => {
    rows.update(list => {
      const removed = list.find(row => assistantKey(row) === key)
      const remaining = list.filter(row => assistantKey(row) !== key)
      if (removed?.is_default && remaining.length > 0 && !remaining.some(row => row.is_default)) {
        const now = Date.now()
        return remaining.map((row, index) => (index === 0 ? { ...row, is_default: true, default_since_ms: now } : row))
      }
      return remaining
    })
  }

  const replace = (next: readonly PersonAssistantRow[]): void => {
    rows.update(() => [...next])
  }

  return { rows, create, ensureDefault, setDefault, clearDefault, rename, remove, replace }
}
