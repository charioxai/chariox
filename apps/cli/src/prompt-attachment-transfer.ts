import { constants } from "node:fs"
import { open } from "node:fs/promises"
import path from "node:path"
import { fileURLToPath } from "node:url"

import type { PromptAttachmentPart } from "./cli-types.js"

const MAX_INLINE_ATTACHMENT_BYTES = 32 * 1024 * 1024
const READ_CHUNK_BYTES = 64 * 1024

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
      throw new Error(`Prompt attachment exceeds maximum inline size of ${MAX_INLINE_ATTACHMENT_BYTES} bytes: ${localPath}`)
    }
    // Read until EOF rather than trusting stat.size: virtual regular files like /proc/* report size 0.
    const chunks: Buffer[] = []
    let total = 0
    while (true) {
      const remaining = MAX_INLINE_ATTACHMENT_BYTES + 1 - total
      const chunk = Buffer.allocUnsafe(Math.min(READ_CHUNK_BYTES, remaining))
      const { bytesRead } = await handle.read(chunk, 0, chunk.length, null)
      if (bytesRead === 0) break
      total += bytesRead
      if (total > MAX_INLINE_ATTACHMENT_BYTES) {
        throw new Error(`Prompt attachment exceeds maximum inline size of ${MAX_INLINE_ATTACHMENT_BYTES} bytes: ${localPath}`)
      }
      chunks.push(bytesRead === chunk.length ? chunk : chunk.subarray(0, bytesRead))
    }
    return {
      ...attachment,
      contents_base64: Buffer.concat(chunks, total).toString("base64"),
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
