// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { readFileSync } from "node:fs"

type RecordedRecord = Record<string, unknown>

export type RecordedSessionStateReply = RecordedRecord & {
  SessionState: RecordedRecord & {
    session: RecordedRecord
    room_workflows: RecordedRecord
  }
}

/**
 * A fresh copy of a recorded SessionState reply from apps/kernel/tests/client-wire/session-state.json,
 * with only the test-specific fields replaced or merged.
 */
export function recordedSessionStateReply(overrides?: {
  readonly session?: Record<string, unknown>
  readonly replaceSession?: unknown
  readonly agent_activity?: Record<string, unknown>
  readonly agent_activity_revision?: number
  readonly room_workflows?: unknown
}): RecordedSessionStateReply {
  const reply = JSON.parse(
    readFileSync(new URL("../../../apps/kernel/tests/client-wire/session-state.json", import.meta.url), "utf8"),
  ) as RecordedSessionStateReply
  const payload = reply.SessionState
  if (overrides?.replaceSession !== undefined) {
    payload.session = overrides.replaceSession as RecordedRecord
  } else if (overrides?.session) {
    Object.assign(payload.session, overrides.session)
  }
  if (overrides?.agent_activity !== undefined) {
    payload.agent_activity = overrides.agent_activity as RecordedRecord
  }
  if (overrides?.agent_activity_revision !== undefined) {
    payload.agent_activity_revision = overrides.agent_activity_revision
  }
  if (overrides?.room_workflows !== undefined) {
    payload.room_workflows = overrides.room_workflows as RecordedRecord
  }
  return reply
}
