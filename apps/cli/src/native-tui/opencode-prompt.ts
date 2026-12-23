import {
  type PromptAttachmentPart,
  type RuntimeProviderRun,
} from "../cli-types.js"

export type OpenCodePromptBody = {
  parts?: unknown
  text?: unknown
  prompt?: unknown
  model?: unknown
  variant?: unknown
  agent?: unknown
}

export type NativeProviderSelection = {
  model?: string
  variant?: string
  agent?: string
}

function objectBody(body: unknown): OpenCodePromptBody | null {
  return body && typeof body === "object" && !Array.isArray(body)
    ? body as OpenCodePromptBody
    : null
}

export function extractPromptText(body: OpenCodePromptBody): string {
  const record = objectBody(body)
  if (!record) return ""
  const parts = Array.isArray(record.parts) ? record.parts : []
  const textParts = parts.flatMap((part) => {
    if (!part || typeof part !== "object") return []
    const entry = part as Record<string, unknown>
    return entry.type === "text" && typeof entry.text === "string" ? [entry.text] : []
  })
  if (textParts.length > 0) {
    return textParts.join("\n")
  }
  if (typeof record.text === "string") return record.text
  if (typeof record.prompt === "string") return record.prompt
  return ""
}

export function extractPromptAttachments(body: OpenCodePromptBody): PromptAttachmentPart[] {
  const record = objectBody(body)
  if (!record) return []
  const parts = Array.isArray(record.parts) ? record.parts : []
  return parts.flatMap((part) => {
    if (!part || typeof part !== "object") return []
    const entry = part as Record<string, unknown>
    if (entry.type !== "file" || typeof entry.url !== "string") return []
    return [{
      url: entry.url,
      mime: typeof entry.mime === "string" ? entry.mime : "application/octet-stream",
      filename: typeof entry.filename === "string" ? entry.filename : null,
    }]
  })
}

export function extractOpenCodeSelection(body: OpenCodePromptBody): NativeProviderSelection | null {
  const record = objectBody(body)
  if (!record) return null
  const selection: NativeProviderSelection = {}
  if (record.model && typeof record.model === "object" && !Array.isArray(record.model)) {
    const model = record.model as Record<string, unknown>
    const providerId = typeof model.providerID === "string" ? model.providerID : null
    const modelId = typeof model.modelID === "string" ? model.modelID : null
    if (providerId && modelId) {
      selection.model = `${providerId}/${modelId}`
    }
  } else if (typeof record.model === "string") {
    selection.model = record.model
  }
  if (typeof record.variant === "string" && record.variant.trim()) {
    selection.variant = record.variant
  }
  if (typeof record.agent === "string" && record.agent.trim()) {
    selection.agent = record.agent
  }
  return selection.model || selection.variant || selection.agent ? selection : null
}

export function shouldApplyNativeSelection(
  incoming: NativeProviderSelection,
  lastNativeSelection: NativeProviderSelection | null,
  run: RuntimeProviderRun,
) {
  const incomingModel = incoming.model?.trim() || undefined
  const incomingVariant = incoming.variant?.trim() || undefined
  if (!incomingModel && incomingVariant === undefined) {
    return false
  }
  const currentModel = run.model?.trim() || undefined
  const currentVariant = run.variant?.trim() || undefined
  if (incomingModel === currentModel && incomingVariant === currentVariant) {
    return false
  }
  if (
    lastNativeSelection
    && incomingModel === (lastNativeSelection.model?.trim() || undefined)
    && incomingVariant === (lastNativeSelection.variant?.trim() || undefined)
  ) {
    return false
  }
  return true
}

export function compactSelection(selection: NativeProviderSelection): NativeProviderSelection {
  return {
    ...(selection.model ? { model: selection.model } : {}),
    ...(selection.variant ? { variant: selection.variant } : {}),
    ...(selection.agent ? { agent: selection.agent } : {}),
  }
}
