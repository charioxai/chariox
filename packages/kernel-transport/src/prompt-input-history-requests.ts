// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
export type PromptInputHistoryEntry = {
  readonly sequence: number
  readonly timestamp_ms: number
  readonly session_id: string
  readonly source_attachment_id?: string | null
  readonly kind: "prompt" | "command"
  readonly text: string
}

export function getPromptInputHistoryRequest(
  sessionId: string,
  afterSequence?: number | null,
  limit?: number | null,
) {
  return {
    GetPromptInputHistory: {
      session_id: sessionId,
      after_sequence: afterSequence ?? null,
      limit: limit ?? null,
    },
  }
}

export function recordPromptInputHistoryRequest(
  sessionId: string,
  attachmentId: string | null,
  kind: "prompt" | "command",
  text: string,
) {
  return {
    RecordPromptInputHistory: {
      session_id: sessionId,
      attachment_id: attachmentId,
      kind,
      text,
    },
  }
}
