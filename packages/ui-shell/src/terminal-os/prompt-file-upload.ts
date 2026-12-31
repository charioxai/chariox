// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy-loaded only when a prompt has large attachments, keeping Files transfer code out of the cold bundle (Row 3036).
import {
  isKernelAwayMessage,
  isPendingUploadAttachment,
  noteMime,
  plainFailureText,
  sanitizeExternalFileName,
  type FilesRegistryApi,
  type KernelId,
  type Navigator,
  type PromptAttachment,
} from "@chariox/terminal-domain"
import { decodeBase64, FilesRegistry, joinPath } from "@chariox/terminal-domain/files"
import { estimatedInlinePromptBytes, PROMPT_INLINE_PAYLOAD_LIMIT_BYTES } from "./prompt-attachments.js"

const ATTACHMENT_CACHE_FOLDER = ".cache"
const PROMPT_ATTACHMENTS_DIR = "chariox-prompt-attachments"

/** Matches kernel `sanitize_path_component`: keeps ASCII alphanumerics, `.`, `-`, `_` so file:// paths need no escaping. */
function sanitizeUploadDiskName(name: string): string {
  const clean = (sanitizeExternalFileName(name) ?? "attachment")
    .replace(/[^A-Za-z0-9._-]/g, "_")
    .replace(/^\.+/, "")
  return clean || "attachment"
}

export function kernelPathToFileUrl(path: string): string {
  const normalized = path.replaceAll("\\", "/")
  const prefixed = normalized.startsWith("/") ? normalized : `/${normalized}`
  return `file://${prefixed.split("/").map((segment, index) => (index === 1 && /^[A-Za-z]:$/.test(segment) ? segment : encodeURIComponent(segment))).join("/")}`
}

/** One plain user-facing sentence for a failed prompt file upload (no paths, OS error numbers, or internal codes). */
export function uploadFailureMessage(error: unknown): string {
  const raw = error instanceof Error ? error.message : typeof error === "string" ? error : ""
  const code = typeof error === "object" && error !== null && "code" in error && typeof error.code === "string" ? error.code : ""
  if (/\bno space left on device\b|\bENOSPC\b|\bdisk full\b/i.test(raw)) {
    return "Not enough free disk space on this machine to receive this file."
  }
  if (
    isKernelAwayMessage(raw)
    || /^(?:connection_closed|client_closed|write_failed|request_timeout|target_not_connected|socket_close|socket_error|heartbeat_missed|heartbeat_failed)$/.test(code)
    || /\b(?:kernel client closed|client closed|connection closed|websocket|socket closed|offline|connection lost|not connected|unreachable|network|disconnected|timed out|failed to fetch)\b/i.test(raw)
  ) {
    return "The file was not sent because the connection was lost."
  }
  return plainFailureText(error, "Could not send the attached file. Your message and file are kept; try again.")
}

export interface UploadedPromptAttachments {
  readonly attachments: readonly PromptAttachment[]
  readonly sizes: Readonly<Record<string, number>>
  readonly uploadedSourceUrls: readonly string[]
}

/**
 * Transfers pending large files (and any inline non-note attachments needed to stay under the 12 MiB
 * relay request limit) to the target kernel using the existing chunked `WriteKernelFile` transfer,
 * returning lightweight `file://` attachment references for `SubmitPrompt`.
 */
export async function uploadPromptAttachments(params: {
  readonly kernelId: KernelId
  readonly text: string
  readonly attachments: readonly PromptAttachment[]
  readonly uploadFiles: ReadonlyMap<string, File>
  readonly getFiles?: (() => Promise<FilesRegistryApi>) | undefined
  readonly navigator: Navigator
  readonly signal?: AbortSignal | undefined
}): Promise<UploadedPromptAttachments> {
  const { kernelId, text, attachments, uploadFiles, getFiles, navigator, signal } = params
  const toUpload = new Map<number, { readonly file: File; readonly displayName: string; readonly uploadId: string }>()

  attachments.forEach((attachment, index) => {
    if (!isPendingUploadAttachment(attachment) && !uploadFiles.has(attachment.url)) return
    const file = uploadFiles.get(attachment.url)
    if (!file) throw new Error("An attached file is no longer available. Select it again.")
    const displayName = sanitizeExternalFileName(attachment.filename ?? file.name) ?? "attachment"
    // Fresh upload folder per attempt so cancelling an in-flight upload never races an immediate resend.
    toUpload.set(index, { file, displayName, uploadId: crypto.randomUUID() })
  })

  // If the remaining inline payload still exceeds the safe budget (e.g. multiple 3 MB files),
  // offload the largest inline non-note attachments until SubmitPrompt fits comfortably under 12 MiB.
  const remainingDraft = attachments.map((attachment, index) =>
    toUpload.has(index) ? { url: attachment.url, filename: attachment.filename, mime: attachment.mime } : attachment,
  )
  let remainingBytes = estimatedInlinePromptBytes(text, remainingDraft)
  if (remainingBytes > PROMPT_INLINE_PAYLOAD_LIMIT_BYTES) {
    const candidates = attachments
      .map((attachment, index) => ({
        index,
        attachment,
        base64Length: attachment.contents_base64?.length ?? 0,
      }))
      .filter(item => !toUpload.has(item.index) && item.base64Length > 0 && item.attachment.mime !== noteMime)
      .sort((a, b) => b.base64Length - a.base64Length)

    for (const candidate of candidates) {
      if (remainingBytes <= PROMPT_INLINE_PAYLOAD_LIMIT_BYTES) break
      const displayName = sanitizeExternalFileName(candidate.attachment.filename ?? "attachment") ?? "attachment"
      const bytes = decodeBase64(candidate.attachment.contents_base64!)
      const file = new File([bytes], displayName, { type: candidate.attachment.mime })
      toUpload.set(candidate.index, { file, displayName, uploadId: crypto.randomUUID() })
      remainingBytes -= candidate.base64Length
    }
  }

  if (toUpload.size === 0) {
    return { attachments, sizes: {}, uploadedSourceUrls: [] }
  }

  if (signal?.aborted) {
    throw signal.reason ?? Object.assign(new Error("The upload was canceled."), { name: "AbortError" })
  }

  let transientRegistry: FilesRegistry | null = null
  const registry = getFiles
    ? await getFiles()
    : (transientRegistry = new FilesRegistry(navigator, { watch: () => () => {} }))

  const batchAbort = new AbortController()
  const onOuterAbort = () => batchAbort.abort(signal?.reason)
  signal?.addEventListener("abort", onOuterAbort, { once: true })

  try {
    const kernelFiles = registry.forKernel(kernelId)
    const home = await kernelFiles.home()
    const baseFolder = joinPath(joinPath(home, ATTACHMENT_CACHE_FOLDER), PROMPT_ATTACHMENTS_DIR)
    const ready = [...attachments]
    const sizes: Record<string, number> = {}
    const uploadedSourceUrls: string[] = []

    const entries = [...toUpload.entries()]
    let firstError: unknown = null
    let failed = false
    const settled = await Promise.allSettled(entries.map(async ([index, item]) => {
      const original = attachments[index]!
      const diskName = sanitizeUploadDiskName(item.displayName)
      const uploadFile = diskName === item.file.name
        ? item.file
        : new File([item.file], diskName, { type: item.file.type, lastModified: item.file.lastModified })
      const folder = joinPath(baseFolder, item.uploadId)
      try {
        const written = await kernelFiles.upload(uploadFile, folder, {
          conflict: "replace",
          signal: batchAbort.signal,
          discardPartialOnFailure: true,
        })
        const fileUrl = kernelPathToFileUrl(written.path)
        ready[index] = {
          url: fileUrl,
          filename: item.displayName,
          mime: original.mime,
        }
        sizes[fileUrl] = item.file.size
        if (uploadFiles.has(original.url)) uploadedSourceUrls.push(original.url)
      } catch (error) {
        if (!failed) {
          failed = true
          firstError = error
          batchAbort.abort(error)
        }
        throw error
      }
    }))
    if (failed) throw firstError
    const rejected = settled.find((item): item is PromiseRejectedResult => item.status === "rejected")
    if (rejected) throw rejected.reason

    return { attachments: ready, sizes, uploadedSourceUrls }
  } finally {
    signal?.removeEventListener("abort", onOuterAbort)
    transientRegistry?.close()
  }
}
