// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { Rect } from "../screenshot/geometry.js"
import type { NoteSource } from "@chariox/terminal-domain"

export type NoteComposerRequest = {
  quote: string
  comment: string
  source: NoteSource
  /** Who gets the note now, when that is not simply who the Prompt bar shows. Read again while the note is written. */
  recipient?(): string | null
  /** Where the composer sits: the selection or the chip being edited. */
  anchor: Rect
  submit(comment: string): Promise<void> | void
  cancel(): void
}
/** One composer at a time, shared by the selection bubble and the prompt chips. */
class NoteComposerStore {
  current: NoteComposerRequest | null = null
  /** Words of closed fields, by the marked text they belong to. Only sending and Escape drop them; they go with the person's page. */
  readonly unsent = new Map<string, string>()
  private readonly listeners = new Set<() => void>()
  subscribe = (fn: () => void) => { this.listeners.add(fn); return () => { this.listeners.delete(fn) } }
  open(request: NoteComposerRequest) {
    const previous = this.current
    this.current = request
    if (previous && previous !== request) {
      try { previous.cancel() } finally { this.emit() }
      return
    }
    this.emit()
  }
  /** Cancel and close. */
  close() {
    const previous = this.current
    if (!previous) return
    this.current = null
    try { previous.cancel() } finally { this.emit() }
  }
  /** Close after a successful send. */
  finish() {
    if (!this.current) return
    this.current = null
    this.emit()
  }
  private emit() { for (const fn of this.listeners) fn() }
}
export const noteComposer = new NoteComposerStore()
