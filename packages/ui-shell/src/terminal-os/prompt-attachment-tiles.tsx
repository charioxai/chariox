// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row height shared with composer sizing; the attachment tile view itself loads lazily via lazy-surfaces.tsx.
export type { PendingPromptCapture } from "./prompt-attachment-tiles-view.js"
export { PromptAttachmentTiles } from "./lazy-surfaces.js"

/** The row's height in px: the tile and the gap under it. The Prompt area grows by it, so the styles keep these two sizes. */
export const attachmentRowHeight = 62
