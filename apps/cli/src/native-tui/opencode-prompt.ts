import type { PromptAttachmentPart } from "../cli-types.js"

export type OpenCodePromptBody = {
  id?: unknown
  text?: unknown
  files?: unknown
}

/** What the client sends when the person chooses a model: `{model: {providerID, id, variant?}}`. */
export type OpenCodeModelBody = {
  model?: unknown
}

export type NativeProviderSelection = {
  model?: string
  variant?: string
}

function objectBody(body: unknown): Record<string, unknown> | null {
  return body && typeof body === "object" && !Array.isArray(body)
    ? body as Record<string, unknown>
    : null
}

export function extractPromptText(body: OpenCodePromptBody): string {
  const text = objectBody(body)?.text
  return typeof text === "string" ? text : ""
}

export function extractPromptAttachments(body: OpenCodePromptBody): PromptAttachmentPart[] {
  const files = objectBody(body)?.files
  return (Array.isArray(files) ? files : []).flatMap((file) => {
    const entry = objectBody(file)
    if (!entry || typeof entry.uri !== "string") return []
    return [{
      url: entry.uri,
      mime: attachmentMime(entry),
      filename: typeof entry.name === "string" ? entry.name : null,
    }]
  })
}

function attachmentMime(file: Record<string, unknown>): string {
  if (typeof file.mime === "string") return file.mime
  return /^data:([^;,]+)/.exec(file.uri as string)?.[1] ?? "application/octet-stream"
}

export function extractOpenCodeSelection(body: OpenCodeModelBody): NativeProviderSelection | null {
  const model = objectBody(objectBody(body)?.model)
  if (!model || typeof model.providerID !== "string" || typeof model.id !== "string") return null
  return {
    model: `${model.providerID}/${model.id}`,
    ...(typeof model.variant === "string" && model.variant.trim() ? { variant: model.variant } : {}),
  }
}

export function sameSelection(left: NativeProviderSelection, right: NativeProviderSelection): boolean {
  const plain = (value: string | null | undefined) => value?.trim() ?? ""
  return plain(left.model) === plain(right.model) && plain(left.variant) === plain(right.variant)
}
