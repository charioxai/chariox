// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { isPendingUploadAttachment, noteMime, PROMPT_UPLOAD_ATTACHMENT_PREFIX, sanitizeExternalFileName, type PromptAttachment } from "@chariox/terminal-domain"

/** Single files above this raw size skip base64 FileReader and upload via kernel file transfer on send (Row 3036). */
export const INLINE_ATTACHMENT_MAX_BYTES = 4 * 1024 * 1024

/** Safe SubmitPrompt payload ceiling well under the Protocol 627 12 MiB relay ciphertext limit. */
export const PROMPT_INLINE_PAYLOAD_LIMIT_BYTES = 10 * 1024 * 1024

const utf8Encoder = new TextEncoder()

export interface PreparedPromptFiles {
  readonly attachments: readonly PromptAttachment[]
  readonly uploadFiles: ReadonlyMap<string, File>
  readonly sizes: Readonly<Record<string, number>>
}

function readSinglePromptFile(file: File, name: string): Promise<PromptAttachment> {
  return new Promise<PromptAttachment>((resolve, reject) => {
    const reader = new FileReader()
    reader.onload = () => {
      if (typeof reader.result !== "string") {
        reject(new Error(`Could not read ${name}. Select it again.`))
        return
      }
      resolve({
        url: `chariox-terminal://prompt-attachment/${crypto.randomUUID()}/${encodeURIComponent(name)}`,
        filename: name,
        mime: file.type || "application/octet-stream",
        contents_base64: reader.result.slice(reader.result.indexOf(",") + 1),
      })
    }
    reader.onerror = () => reject(new Error(`Could not read ${name}. Select it again.`))
    reader.readAsDataURL(file)
  })
}

export async function readPromptFiles(files: readonly File[]): Promise<readonly PromptAttachment[]> {
  return Promise.all(files.map(file => {
    const name = sanitizeExternalFileName(file.name) ?? "attachment"
    return readSinglePromptFile(file, name)
  }))
}

/**
 * Prepares attached files for a draft: small files stay inline base64 (preserving previews and reload
 * persistence); large files keep a zero-copy `File` handle so the browser never base64-encodes tens or
 * hundreds of megabytes into memory and transfers them via kernel file upload on send.
 */
export async function preparePromptFiles(files: readonly File[]): Promise<PreparedPromptFiles> {
  const uploadFiles = new Map<string, File>()
  const sizes: Record<string, number> = {}
  const attachments = await Promise.all(files.map(async file => {
    const name = sanitizeExternalFileName(file.name) ?? "attachment"
    if (file.size > INLINE_ATTACHMENT_MAX_BYTES) {
      const url = `${PROMPT_UPLOAD_ATTACHMENT_PREFIX}${crypto.randomUUID()}/${encodeURIComponent(name)}`
      uploadFiles.set(url, file)
      sizes[url] = file.size
      return {
        url,
        filename: name,
        mime: file.type || "application/octet-stream",
      } satisfies PromptAttachment
    }
    const attachment = await readSinglePromptFile(file, name)
    sizes[attachment.url] = file.size
    return attachment
  }))
  return { attachments, uploadFiles, sizes }
}

/** Conservative UTF-8 byte estimate of the prompt text and inline attachments inside a SubmitPrompt frame. */
export function estimatedInlinePromptBytes(text: string, attachments: readonly PromptAttachment[]): number {
  let bytes = utf8Encoder.encode(text).byteLength + 512
  for (const attachment of attachments) {
    bytes += 128 + attachment.url.length + attachment.mime.length + (attachment.filename?.length ?? 0)
    if (attachment.contents_base64) bytes += attachment.contents_base64.length
  }
  return bytes
}

/** True when any attachment must be transferred to the kernel via `WriteKernelFile` before `SubmitPrompt`. */
export function promptNeedsFileTransfer(
  text: string,
  attachments: readonly PromptAttachment[],
  uploadFiles: ReadonlyMap<string, File>,
): boolean {
  if (attachments.length === 0) return false
  if (attachments.some(attachment => isPendingUploadAttachment(attachment) || uploadFiles.has(attachment.url))) return true
  if (estimatedInlinePromptBytes(text, attachments) <= PROMPT_INLINE_PAYLOAD_LIMIT_BYTES) return false
  return attachments.some(attachment => Boolean(attachment.contents_base64) && attachment.mime !== noteMime)
}
