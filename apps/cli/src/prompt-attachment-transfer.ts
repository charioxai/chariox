import { constants } from "node:fs"
import { open } from "node:fs/promises"
import path from "node:path"
import { fileURLToPath } from "node:url"

import type { PromptAttachmentPart } from "./cli-types.js"

const MAX_INLINE_ATTACHMENT_BYTES = 32 * 1024 * 1024

export type PromptAttachmentTransferOptions = {
  inlineLocalFiles: boolean
}

export async function preparePromptAttachmentsForSubmit(
  attachments: PromptAttachmentPart[],
  options: PromptAttachmentTransferOptions,
): Promise<PromptAttachmentPart[]> {
  if (!options.inlineLocalFiles || attachments.length === 0) {
    return attachments
  }
  return Promise.all(attachments.map(inlineAttachmentContents))
}

export function promptAttachmentTransferIsForced(): boolean {
  return process.env.CHARIOX_PROMPT_ATTACHMENT_TRANSFER === "1"
    || process.env.CHARIOX_NATIVE_TUI_FORCE_ATTACHMENT_TRANSFER === "1"
}

async function inlineAttachmentContents(attachment: PromptAttachmentPart): Promise<PromptAttachmentPart> {
  if (attachment.contents_base64) return attachment
  const localPath = localAttachmentPath(attachment.url)
  if (!localPath) return attachment
  const handle = await open(localPath, constants.O_RDONLY | constants.O_NONBLOCK)
  try {
    const stat = await handle.stat()
    if (!stat.isFile()) {
      throw new Error(`prompt attachment ${localPath} must be a regular file`)
    }
    if (stat.size > MAX_INLINE_ATTACHMENT_BYTES) {
      throw new Error(`prompt attachment ${localPath} exceeds maximum inline size of ${MAX_INLINE_ATTACHMENT_BYTES} bytes`)
    }
    const bytes = await handle.readFile()
    if (bytes.byteLength > MAX_INLINE_ATTACHMENT_BYTES) {
      throw new Error(`prompt attachment ${localPath} exceeds maximum inline size of ${MAX_INLINE_ATTACHMENT_BYTES} bytes`)
    }
    return {
      ...attachment,
      contents_base64: bytes.toString("base64"),
    }
  } finally {
    await handle.close()
  }
}

export function localAttachmentPath(url: string): string | null {
  if (typeof url !== "string" || !url || url.includes("\0")) return null
  if (path.isAbsolute(url)) return url
  try {
    const parsed = new URL(url)
    if (parsed.protocol !== "file:") return null
    const filePath = fileURLToPath(parsed)
    return filePath.includes("\0") ? null : filePath
  } catch {
    return null
  }
}
