// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { clockTime, dateAndClockTime, dayAndClockTime, formatElapsed } from "@chariox/terminal-domain"

export const kernelLastSeenText = (heartbeat: number | null, now: number) =>
  `Last seen ${heartbeat === null ? "unknown" : `${formatElapsed(heartbeat, now)} ago`}`

export const shortKernelId = (kernelId: string) => kernelId.replace(/^kernel-/, "").slice(0, 8)

/** Short kernel id shown only when entries in a list share a computer or display name, so they can be told apart at a glance. */
export function siblingKernelTag(
  kernel: { readonly id: string; readonly name: string; readonly machineId?: string | null },
  all: readonly { readonly id: string; readonly name: string; readonly machineId?: string | null }[],
): string | null {
  const sameComputer = Boolean(kernel.machineId)
    && all.some(other => other.id !== kernel.id && other.machineId === kernel.machineId)
  const sameName = all.some(
    other => other.id !== kernel.id && other.name.trim().toLowerCase() === kernel.name.trim().toLowerCase(),
  )
  return sameComputer || sameName ? shortKernelId(kernel.id) : null
}

/** One line that tells a live kernel from a stale one: its own id, whether it is connected, and when it last did anything. */
export const kernelRemovalIdentityText = (kernelId: string, connected: boolean, heartbeat: number | null, now: number) =>
  `Machine ${shortKernelId(kernelId)} · ${connected ? "Connected" : "Offline"} · last active ${heartbeat === null ? "unknown" : `${formatElapsed(heartbeat, now)} ago`}`

const MS_PER_DAY = 86_400_000

const localCalendarDay = (date: Date): number =>
  Math.floor(Date.UTC(date.getFullYear(), date.getMonth(), date.getDate()) / MS_PER_DAY)

export function kernelUndoUntilText(undoUntil: string, nowMs: number = Date.now()): string {
  const atMs = Date.parse(undoUntil)
  if (!Number.isFinite(atMs)) return "Undo available"
  const at = new Date(atMs)
  const now = new Date(nowMs)
  const dayDiff = localCalendarDay(at) - localCalendarDay(now)
  if (dayDiff === 0) return `Undo until today, ${clockTime(at)}`
  if (dayDiff === 1) return `Undo until tomorrow, ${clockTime(at)}`
  return `Undo until ${at.getFullYear() === now.getFullYear() ? dayAndClockTime(at) : dateAndClockTime(at)}`
}

export function kernelRemovalNoticeText(kernel: string, undoable: boolean): string {
  const action = undoable ? "Use Undo Remove in Settings to reconnect." : "Run /cloud link on that machine to reconnect."
  return `${kernel} was removed from this account. ${action}`
}

export function kernelRemovalWarning(kernel: string, activity: { workflows: number; endpoints: number; recentRooms: number }, activityKnown: boolean): string | null {
  const counts: string[] = []
  if (activity.workflows) counts.push(`${activity.workflows} workflow${activity.workflows === 1 ? "" : "s"}`)
  if (activity.endpoints) counts.push(`${activity.endpoints} endpoint${activity.endpoints === 1 ? "" : "s"}`)
  if (activity.recentRooms) counts.push(`${activity.recentRooms} Room${activity.recentRooms === 1 ? "" : "s"} active in the last 24 hours`)
  if (!counts.length) return activityKnown ? null : `Remove ${kernel}? Removing it can interrupt workflows and endpoint requests.`
  const known = new Intl.ListFormat("en").format(counts)
  return `Remove ${kernel}? This machine has ${known}. Removing it can interrupt workflows and endpoint requests.`
}
