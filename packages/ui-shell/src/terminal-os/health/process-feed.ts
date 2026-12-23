// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Machines watches resource samples without opening or attaching to the Room.
import type { KernelLinkStatus } from "@chariox/terminal-domain"
export interface HealthProcess {
  readonly process_id: string; readonly pid: number; readonly command: string
  readonly owner: {readonly kind: "agent" | "terminal"; readonly id: string}
  readonly resident_set_bytes: number; readonly cpu_millis: number; readonly age_ms: number; readonly sampled_at_ms: number
  readonly disk_io_bytes: number | null
  readonly placement?: { readonly machine_label: string; readonly address: string | null }
  readonly state: {readonly kind: "running"} | {readonly kind: "held"; readonly reason: "memory" | "disk"; readonly position: number; readonly need_bytes: number; readonly free_bytes: number; readonly command_line: string} | {readonly kind: "paused"; readonly reason: "memory" | "disk"; readonly command_line: string}
}
/** The kernel sends a changed process at once and a quiet one every 30 s: a row not heard of for longer is unknown. */
export const processRowFreshMs = 45_000
export const healthMinimumProtocolVersion = 1013
export const supportsHealthProcesses = (status: KernelLinkStatus | null | undefined) => status?.state === "ready" && status.protocol !== null && status.protocol >= healthMinimumProtocolVersion
const record = (value: unknown): Record<string, unknown> | null => typeof value === "object" && value !== null && !Array.isArray(value) ? value as Record<string, unknown> : null
const unsigned = (value: unknown) => typeof value === "number" && Number.isSafeInteger(value) && value >= 0
const processState = (value: unknown) => {
  const state = record(value)
  return state && (state.kind === "running" || (state.kind === "held" || state.kind === "paused") && (state.reason === "memory" || state.reason === "disk") && typeof state.command_line === "string" && (state.kind === "paused" || [state.position, state.need_bytes, state.free_bytes].every(unsigned)))
}
export function readProcesses(value: unknown): readonly HealthProcess[] | null {
  if (!Array.isArray(value)) return null
  const rows: HealthProcess[] = []
  for (const item of value) {
    const row = record(item), owner = record(row?.owner)
    if (!row || !owner || (owner.kind !== "agent" && owner.kind !== "terminal") || typeof owner.id !== "string" || typeof row.process_id !== "string" || typeof row.command !== "string" || ![row.pid, row.resident_set_bytes, row.cpu_millis, row.age_ms, row.sampled_at_ms].every(unsigned) || !(row.disk_io_bytes === null || unsigned(row.disk_io_bytes)) || !processState(row.state)) return null
    if (row.placement !== undefined && row.placement !== null) { const placement = record(row.placement); if (!placement || typeof placement.machine_label !== "string" || !(placement.address === null || typeof placement.address === "string")) return null }
    rows.push(row as unknown as HealthProcess)
  }
  return rows
}
