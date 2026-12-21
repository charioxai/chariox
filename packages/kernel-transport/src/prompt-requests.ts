// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
export type PromptAttachmentPart = {
  readonly url: string
  readonly mime: string
  readonly filename: string | null
  readonly contents_base64?: string | null
}

export function submitPromptRequest(
  sessionId: string,
  attachmentId: string,
  targetAgentId: string | null,
  prompt: string,
  attachments: readonly PromptAttachmentPart[] = [],
) {
  return {
    SubmitPrompt: {
      session_id: sessionId,
      attachment_id: attachmentId,
      target_agent_id: targetAgentId,
      prompt,
      attachments,
    },
  }
}

export type SubmitPromptsRequestItem = {
  readonly sessionId?: string | null
  readonly attachmentId?: string | null
  readonly targetAgentId: string
  readonly prompt: string
  readonly attachments?: readonly PromptAttachmentPart[]
}

export function submitPromptsRequest(
  sessionId: string,
  attachmentId: string,
  prompts: readonly SubmitPromptsRequestItem[],
  maxConcurrency?: number | null,
) {
  validatePromptBatch(sessionId, prompts)
  return {
    SubmitPrompts: {
      session_id: sessionId,
      attachment_id: attachmentId,
      max_concurrency: maxConcurrency ?? null,
      prompts: prompts.map((prompt) => ({
        session_id: prompt.sessionId ?? null,
        attachment_id: prompt.attachmentId ?? null,
        target_agent_id: prompt.targetAgentId,
        prompt: prompt.prompt,
        attachments: prompt.attachments ?? [],
      })),
    },
  }
}

function validatePromptBatch(sessionId: string, prompts: readonly SubmitPromptsRequestItem[]): void {
  const seenTargets = new Set<string>()
  for (const prompt of prompts) {
    const targetKey = `${prompt.sessionId ?? sessionId}\0${prompt.targetAgentId}`
    if (seenTargets.has(targetKey)) {
      throw new Error("prompt batch contains duplicate target agents")
    }
    seenTargets.add(targetKey)
  }
}

export function cancelActivePromptRequest(sessionId: string, attachmentId: string, targetAgentId?: string | null) {
  return {
    CancelActivePrompt: {
      session_id: sessionId,
      attachment_id: attachmentId,
      ...(targetAgentId ? { target_agent_id: targetAgentId } : {}),
    },
  }
}

export function steerQueuedPromptRequest(
  sessionId: string,
  attachmentId: string,
  targetAgentId: string,
  promptId: string,
) {
  return {
    SteerQueuedPrompt: {
      session_id: sessionId,
      attachment_id: attachmentId,
      target_agent_id: targetAgentId,
      prompt_id: promptId,
    },
  }
}

export function cancelQueuedPromptRequest(
  sessionId: string,
  attachmentId: string,
  targetAgentId: string,
  promptId: string,
) {
  return {
    CancelQueuedPrompt: {
      session_id: sessionId,
      attachment_id: attachmentId,
      target_agent_id: targetAgentId,
      prompt_id: promptId,
    },
  }
}

export function updateQueuedPromptRequest(
  sessionId: string,
  attachmentId: string,
  targetAgentId: string,
  promptId: string,
  prompt: string,
) {
  return {
    UpdateQueuedPrompt: {
      session_id: sessionId,
      attachment_id: attachmentId,
      target_agent_id: targetAgentId,
      prompt_id: promptId,
      prompt,
    },
  }
}
