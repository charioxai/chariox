// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { connectivityLabel } from "./kernels-store.js"
import type { OutlineKernel } from "./outline.js"

export function kernelManagementGroups(kernels: readonly OutlineKernel[]) {
  const active: OutlineKernel[] = []
  const offline: OutlineKernel[] = []
  for (const kernel of kernels) {
    if (kernel.shared) continue
    const state = kernel.connectivity.state
    const group = state === "offline" || state === "unreachable" ? offline : active
    group.push(kernel)
  }
  return { active, offline }
}

/**
 * Whether a person may remove a kernel from the Machines window, and whether it asks first. A kernel the page cannot reach (offline,
 * unreachable, access expired) goes at once; one that is Reconnecting may come back, so it asks as it does for a connected one. A kernel
 * that is connected, still connecting, unknown or too old is not offered (Update needed has its own action); a shared one is not the
 * person's to remove.
 */
export function kernelRemovable(kernel: Pick<OutlineKernel, "connectivity" | "shared">): "plain" | "confirm" | null {
  if (kernel.shared) return null
  switch (kernel.connectivity.state) {
    case "offline": case "unreachable": case "access-expired": return "plain"
    case "reconnecting": return "confirm"
    default: return null
  }
}

export function kernelManagementStatus(kernel: OutlineKernel) {
  const indicator = kernel.connectivity
  const label = kernel.stale && indicator.state === "offline" ? "Stale" : connectivityLabel(indicator)
  return { indicator, label, connected: indicator.state === "connected" }
}

const oneDayMs = 24 * 60 * 60 * 1000

export function kernelRemovalActivity(kernel: OutlineKernel, now: number) {
  const cutoff = now - oneDayMs
  let workflows = 0
  let endpoints = 0
  let recentRooms = 0
  for (let i = 0; i < kernel.projects.length; i++) {
    const rooms = kernel.projects[i]!.rooms
    for (let j = 0; j < rooms.length; j++) {
      const entry = rooms[j]!
      if (entry.room.lastActiveMs > cutoff) recentRooms++
      const list = entry.workflows
      workflows += list.length
      for (let k = 0; k < list.length; k++) {
        endpoints += list[k]!.endpointCount ?? 0
      }
    }
  }
  return { workflows, endpoints, recentRooms }
}
