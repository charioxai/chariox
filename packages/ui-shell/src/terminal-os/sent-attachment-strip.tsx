// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { noteMime, sanitizeExternalFileName, type PromptAttachment } from "@chariox/terminal-domain"
import { memo } from "react"

type AttachmentKind = "image" | "pdf" | "text" | "note" | "file"

function pendingAttachmentKind(filename: string, mime: string): AttachmentKind {
  const lower = (sanitizeExternalFileName(filename) ?? "").toLowerCase()
  if (mime === noteMime) return "note"
  if (mime.startsWith("image/")) return "image"
  if (mime === "application/pdf" || lower.endsWith(".pdf")) return "pdf"
  if (mime.startsWith("text/") || /\.(c|cc|conf|cpp|css|csv|go|h|hpp|html|ini|java|js|json|jsx|log|md|mjs|py|rb|rs|scss|sh|sql|toml|ts|tsx|txt|xml|ya?ml|zsh)$/.test(lower)) return "text"
  return "file"
}

function attachmentBadgeLabel(kind: AttachmentKind, filename: string): string {
  if (kind === "pdf") return "PDF"
  if (kind === "text") return "TXT"
  if (kind === "note") return "Note"
  const extension = filename.includes(".") ? filename.split(".").pop()?.slice(0, 4).toUpperCase() : ""
  return extension || "FILE"
}

const noteCaption = (filename: string) => filename.replace(/^note(?::\s*|\s+)?/i, "").trim()

function formatSize(size: number): string {
  if (size < 1024) return `${size} B`
  if (size < 1024 * 1024) return `${(size / 1024).toFixed(size < 10 * 1024 ? 1 : 0)} KB`
  return `${(size / (1024 * 1024)).toFixed(size < 10 * 1024 * 1024 ? 1 : 0)} MB`
}

function decodedBase64Bytes(base64: string): number {
  const trimmed = base64.trim()
  if (!trimmed) return 0
  const padding = trimmed.endsWith("==") ? 2 : trimmed.endsWith("=") ? 1 : 0
  return Math.max(0, Math.floor((trimmed.length * 3) / 4) - padding)
}

/**
 * Draws non-image attachments with the exact `.freeform-attachment-strip[data-context="sent"]` tile
 * markup used by settled user turns, so a pending prompt never jumps when the kernel's turn arrives.
 */
export const SentAttachmentStrip = memo(function SentAttachmentStrip({
  attachments,
  sizes,
}: {
  readonly attachments: readonly PromptAttachment[]
  readonly sizes?: Readonly<Record<string, number>>
}) {
  const nonImages = attachments.filter(file => !(file.mime.startsWith("image/") && file.contents_base64))
  if (nonImages.length === 0) return null
  return (
    <div className="freeform-attachment-strip" data-context="sent">
      {nonImages.map(file => {
        const filename = file.filename ?? "Attachment"
        const kind = pendingAttachmentKind(filename, file.mime)
        const caption = kind === "note" ? noteCaption(filename) : filename
        const size = sizes?.[file.url] ?? (file.contents_base64 ? decodedBase64Bytes(file.contents_base64) : undefined)
        return (
          <span key={file.url} className="freeform-attachment-chip" data-kind={kind} data-status="ready">
            <span className="freeform-attachment-thumb">
              <span className="freeform-attachment-file">{attachmentBadgeLabel(kind, filename)}</span>
            </span>
            {caption ? (
              <span className="freeform-attachment-meta">
                <span>{caption}</span>
                {kind === "note" || size === undefined ? null : <em>{formatSize(size)}</em>}
              </span>
            ) : null}
          </span>
        )
      })}
    </div>
  )
})
