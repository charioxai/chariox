// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The files on a prompt draft: one square tile each in a row above the Prompt box, with a thumbnail, the note mark or the extension, and a way to remove it.
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { memo } from "react"
import { noteMime, type PromptAttachment } from "@chariox/terminal-domain"

import { Icon } from "./icon.js"

/** The row's height in px: the tile and the gap under it. The Prompt area grows by it, so the styles keep these two sizes. */
export const attachmentRowHeight = 62

const nameOf = (attachment: PromptAttachment) => attachment.filename ?? "attachment"

/** The tile's glyph for a file that has no picture to show: its extension, as the classic tile did. */
export function extensionLabel(filename: string): string {
  const extension = filename.includes(".") ? filename.split(".").pop()?.slice(0, 4).toUpperCase() : ""
  return extension || "FILE"
}

/** A name that fits a chip: the start and the end are kept, so the extension stays readable. */
export function middleEllipsis(name: string, limit = 24): string {
  if (name.length <= limit) return name
  const tail = Math.min(name.length, (name.includes(".") ? name.length - name.lastIndexOf(".") : 0) + 4)
  return `${name.slice(0, limit - tail - 1)}…${name.slice(name.length - tail)}`
}

// A person has just drawn the frame of a capture, so this code is loaded: the tile is left out before the picture is taken.
const excludeFromCaptures = (tile: HTMLElement | null) => {
  if (tile) void import("../screenshot/capture-exclusions.js").then(({ excludeCaptureNode }) => { excludeCaptureNode(tile) }, () => {})
}

export type PendingPromptCapture = { readonly id: string; readonly width: number; readonly height: number }

export const PromptAttachmentTiles = memo(function PromptAttachmentTiles({ attachments, pendingCaptures = [], onRemove, onEdit, onCancelPending }: { readonly attachments: readonly PromptAttachment[]; readonly pendingCaptures?: readonly PendingPromptCapture[]; readonly onRemove: (index: number) => void; readonly onEdit?: (index: number, tile: DOMRect) => void; readonly onCancelPending?: (id: string) => void }) {
  return (
    <div className="prompt-files" data-prompt-attachments>
      {attachments.map((attachment, index) => {
        const name = nameOf(attachment)
        const picture = attachment.mime.startsWith("image/") && attachment.contents_base64 ? `data:${attachment.mime};base64,${attachment.contents_base64}` : null
        const kind = picture ? "image" : attachment.mime === noteMime ? "note" : "file"
        const displayName = kind === "note" ? name : middleEllipsis(name)
        const content = picture ? <img src={picture} alt="" /> : <span className="prompt-file-glyph">{kind === "note" ? "NOTE" : extensionLabel(name)}</span>
        const noteBody = (
          <>
            {content}
            <span className="prompt-file-name">{displayName}</span>
          </>
        )
        return (
          <span key={attachment.url} className="prompt-file-tile" data-attachment-tile data-kind={kind} title={kind === "note" || displayName !== name ? name : undefined}>
            {kind === "note"
              ? onEdit
                ? <button type="button" className="prompt-file-edit" data-action="edit-attachment" aria-label={`Edit note: ${name}`} onClick={event => onEdit(index, event.currentTarget.getBoundingClientRect())}>{noteBody}</button>
                : <span className="prompt-file-note-body">{noteBody}</span>
              : <>
                  {kind === "image" && onEdit
                    ? <button type="button" className="prompt-file-edit" data-action="edit-attachment" aria-label={`Edit ${name}`} onClick={event => onEdit(index, event.currentTarget.getBoundingClientRect())}>{content}</button>
                    : content}
                  <span className="prompt-file-name">{displayName}</span>
                </>}
            <ToolbarButton className="prompt-file-remove" data-action="remove-attachment" label={kind === "note" ? `Remove note: ${name}` : `Remove ${name}`} title={kind === "note" ? `Remove note: ${name}` : `Remove ${name}`} onClick={() => onRemove(index)}><Icon name="close" /></ToolbarButton>
          </span>
        )
      })}
      {pendingCaptures.map(capture => {
        const w = Math.max(1, Math.round(capture.width))
        const h = Math.max(1, Math.round(capture.height))
        const frameStyle = w >= h ? { width: "100%", aspectRatio: `${w} / ${h}` } : { height: "100%", aspectRatio: `${w} / ${h}` }
        return (
          <span key={capture.id} ref={excludeFromCaptures} className="prompt-file-tile" data-attachment-tile data-kind="capturing" role="status" aria-busy="true" aria-label="Capturing region" title="Capturing region">
            <span className="prompt-file-capturing" aria-hidden="true">
              <span className="prompt-file-capturing-frame" style={frameStyle} />
            </span>
            {onCancelPending ? <button type="button" className="prompt-file-remove" data-action="cancel-capture" aria-label="Cancel capture" title="Cancel capture" onClick={() => onCancelPending(capture.id)}><Icon name="close" /></button> : null}
          </span>
        )
      })}
    </div>
  )
})
