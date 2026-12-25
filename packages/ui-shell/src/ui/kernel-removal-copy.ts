// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { exactDateTime, formatElapsed } from "@chariox/terminal-domain"

export const kernelLastSeenText = (heartbeat: number | null, now: number) =>
  `Last seen ${heartbeat === null ? "unknown" : `${formatElapsed(heartbeat, now)} ago`}`

export const shortKernelId = (kernelId: string) => kernelId.replace(/^kernel-/, "").slice(0, 8)

/** One line that tells a live kernel from a stale one: its own id, whether it is connected, and when it last did anything. */
export const kernelRemovalIdentityText = (kernelId: string, connected: boolean, heartbeat: number | null, now: number) =>
  `Machine ${shortKernelId(kernelId)} · ${connected ? "Connected" : "Offline"} · last active ${heartbeat === null ? "unknown" : `${formatElapsed(heartbeat, now)} ago`}`

export const kernelUndoUntilText = (undoUntil: string) => `Undo until ${exactDateTime(Date.parse(undoUntil))}`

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
