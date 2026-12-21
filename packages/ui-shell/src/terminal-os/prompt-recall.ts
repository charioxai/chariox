// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createStore, type AgentRef, type PromptAttachment } from "@chariox/terminal-domain"

/** A sent prompt put back for editing; the Prompt bar takes it as that agent's draft and clears it. */
export interface PromptRecall { readonly agent: AgentRef; readonly text: string; readonly attachments: readonly PromptAttachment[] }

export const promptRecalls = createStore<PromptRecall | null>(null)

/** Edit and resend: the prompt and the pictures its turn still holds go back to the Prompt bar; the history is not rewound. */
export function recallPrompt(agent: AgentRef, text: string, pictures: readonly { readonly id: string; readonly filename: string; readonly previewUrl: string | null }[]): void {
  const attachments = pictures.flatMap(picture => {
    const data = /^data:([^;,]+);base64,(.+)$/.exec(picture.previewUrl ?? "")
    return data ? [{ url: `chariox-terminal://attachment/recalled-${picture.id}`, mime: data[1]!, filename: picture.filename, contents_base64: data[2]! }] : []
  })
  promptRecalls.update(() => ({ agent, text, attachments }))
}
