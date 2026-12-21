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
  const handle = await open(localPath, constants.O_RDONLY | (constants.O_NONBLOCK ?? 0))
  try {
    const info = await handle.stat()
    if (!info.isFile()) {
      throw new Error(`Prompt attachment must be a regular file: ${localPath}`)
    }
    if (info.size > MAX_INLINE_ATTACHMENT_BYTES) {
      throw new Error(`Prompt attachment exceeds ${MAX_INLINE_ATTACHMENT_BYTES} bytes: ${localPath}`)
    }
    const buffer = Buffer.alloc(info.size + 1)
    let total = 0
    while (total < buffer.length) {
      const { bytesRead } = await handle.read(buffer, total, buffer.length - total, total)
      if (bytesRead === 0) break
      total += bytesRead
    }
    if (total > MAX_INLINE_ATTACHMENT_BYTES) {
      throw new Error(`Prompt attachment exceeds ${MAX_INLINE_ATTACHMENT_BYTES} bytes: ${localPath}`)
    }
    return {
      ...attachment,
      contents_base64: buffer.subarray(0, total).toString("base64"),
    }
  } finally {
    await handle.close()
  }
}

export function localAttachmentPath(url: string): string | null {
  if (typeof url !== "string" || url.includes("\0")) return null
  if (path.isAbsolute(url)) return url
  try {
    const parsed = new URL(url)
    if (parsed.protocol !== "file:") return null
    const resolved = fileURLToPath(parsed)
    return resolved.includes("\0") ? null : resolved
  } catch {
    return null
  }
}
