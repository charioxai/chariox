// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { OutlineKernel } from "@chariox/terminal-domain"

/** Whether this kernel keeps pinned Rooms: it says so by its protocol, or already sent a Room with a pin. */
export function kernelPinsRooms(kernel: OutlineKernel): boolean {
  return (kernel.connectivity.state === "connected" && (kernel.connectivity.protocol ?? 0) >= 588)
    || kernel.projects.some(project => project.rooms.some(entry => entry.room.pinned !== undefined))
}
