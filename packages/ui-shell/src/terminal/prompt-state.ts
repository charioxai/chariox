// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { TerminalPromptAttachment } from "./prompt-attachment-state.js"

export type TerminalPromptState = {
  attachments: TerminalPromptAttachment[]
  attachmentObjectUrls: Set<string>
}

export function createTerminalPromptState(): TerminalPromptState {
  return {
    attachments: [],
    attachmentObjectUrls: new Set(),
  }
}
