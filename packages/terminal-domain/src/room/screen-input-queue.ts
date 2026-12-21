// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { RoomEnvironmentSnapshot } from "@chariox/kernel-transport/room-environment-requests"

/** Input queued before a navigation, viewport change or restart stays there. */
export class RoomScreenInputQueue {
  private pending: Promise<void> = Promise.resolve()

  enqueue(identity: string | null, currentIdentity: () => string | null, dispatch: () => Promise<void>): Promise<void> {
    const next = this.pending.then(async () => {
      if (identity && currentIdentity() === identity) await dispatch()
    })
    this.pending = next.catch(() => undefined)
    return next
  }
}

export function roomScreenInputIdentity(key: string | undefined, snapshot: RoomEnvironmentSnapshot | null): string | null {
  return key && snapshot
    ? JSON.stringify([key, snapshot.environment_id, snapshot.runtime_generation, snapshot.viewport.revision])
    : null
}
