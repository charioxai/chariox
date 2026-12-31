// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { NewRoomOptions } from "./new-room-form.js"

/** Preparation succeeded, so correcting a refused Room need not create another slice or worktree. */
export class PreparedRoomCreationError extends Error {
  constructor(readonly prepared: NewRoomOptions, cause: unknown) {
    super(cause instanceof Error ? cause.message : String(cause), { cause })
  }
}
