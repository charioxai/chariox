// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A person's note on a selection in a Room's browser becomes an attachment of the Prompt bar draft.
// The platform draws the selection overlay; the domain only names what it needs.
import type { PromptNote } from "../prompt/note-attachment.js"
import type { KernelLink } from "./kernel-link.js"

export type PromptNotesMount = {
  client(): KernelLink | null
  binding(): string
  scope?(): string
  report?(message: string): void
  sessionId?(): string | null
  focusAgent?(agentId: string): Promise<void>
  attach(note: PromptNote): Promise<void>
  /** True while the target's connection is being opened. */
  preparing?(): boolean
  /** Where a note goes when the Prompt bar has nobody to send to, in words for the person; null when it goes to who the Prompt bar shows. */
  recipient?(): string | null
  /** The name of who the Prompt bar shows now. A note that is being written says it when that changed. */
  shownName?(): string | null
  /** True while nobody can receive a note: nothing is offered then, and nothing is attached. */
  nobody?(): boolean
  /** Tells the overlay that the target, who gets the note, or the connection changed. */
  onTarget?(listener: () => void): () => void
}

/** A note already on the draft, reopened in the composer beside its tile; `submit` gets the new comment. */
export type PromptNoteEdit = { readonly note: PromptNote; readonly anchor: { readonly x: number; readonly y: number; readonly width: number; readonly height: number }; readonly submit: (comment: string) => Promise<void> }
export type PromptNotesHost = { readonly mount: (deps: PromptNotesMount) => (() => void) | undefined; readonly edit: (request: PromptNoteEdit) => void }
