// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createStore, type AgentRef, type PromptAttachment } from "@chariox/terminal-domain"

export type PromptRecallPicture = {
  readonly id: string
  readonly filename: string
  readonly previewUrl: string | null
}

/** A sent prompt put back for editing or offered as a draft after an interrupted worker start. */
export type PromptRecall =
  | {
      readonly mode: "append"
      readonly agent: AgentRef
      readonly text: string
      readonly attachments: readonly PromptAttachment[]
    }
  | {
      readonly mode: "if-empty"
      readonly agent: AgentRef
      readonly turnId: string
      readonly text: string
      readonly attachments: readonly PromptAttachment[]
      readonly note: string
    }

export const promptRecalls = createStore<readonly PromptRecall[]>([])

function attachmentsFromPictures(pictures: readonly PromptRecallPicture[]): PromptAttachment[] {
  return pictures.flatMap(picture => {
    const data = /^data:([^;,]+);base64,(.+)$/.exec(picture.previewUrl ?? "")
    return data
      ? [{ url: `chariox-terminal://attachment/recalled-${picture.id}`, mime: data[1]!, filename: picture.filename, contents_base64: data[2]! }]
      : []
  })
}

/** Edit and resend: the prompt and the pictures its turn still holds go back to the Prompt bar; the history is not rewound. */
export function recallPrompt(agent: AgentRef, text: string, pictures: readonly PromptRecallPicture[]): void {
  const attachments = attachmentsFromPictures(pictures)
  promptRecalls.update(queue => [...queue, { mode: "append", agent, text, attachments }])
}

/** Row 2159: a turn interrupted by a worker restart may have partly run, so offer it once into an empty Prompt bar with its explanation. */
export function offerInterruptedPrompt(
  agent: AgentRef,
  turnId: string,
  text: string,
  pictures: readonly PromptRecallPicture[],
  note: string,
): void {
  const attachments = attachmentsFromPictures(pictures)
  if (!text && attachments.length === 0) return
  promptRecalls.update(queue => [
    ...queue.filter(item => !(item.mode === "if-empty" && item.turnId === turnId && item.agent.kernelId === agent.kernelId && item.agent.sessionId === agent.sessionId && item.agent.agentId === agent.agentId)),
    { mode: "if-empty", agent, turnId, text, attachments, note },
  ])
}

/** Atomically take every queued recall or interrupted-draft offer. */
export function drainPromptRecalls(): readonly PromptRecall[] {
  const queued = promptRecalls.get()
  if (queued.length === 0) return queued
  promptRecalls.update(() => [])
  return queued
}
