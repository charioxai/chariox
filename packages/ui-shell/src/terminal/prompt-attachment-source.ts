// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
const terminalPromptAttachmentSourceScheme = "chariox-terminal"

export function createTerminalPromptAttachmentSourceUrl(id: string, filename: string): string {
  return `${terminalPromptAttachmentSourceScheme}://prompt-attachment/${id}/${encodeURIComponent(filename || "attachment")}`
}
