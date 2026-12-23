// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// An agent's appearance preview (`chariox.appearance_preview`) as this page paints it. Each kernel's `person_doc` resource names the
// preview shown on its open clients; the newest one heard is painted over the document's look until its kernel ends it, its seconds have
// passed here (a kernel whose end never arrives), or its kernel is no longer synced. Tokens only, and never written to the document.
// Loaded with the person-doc client, after the first render.
import type { KernelId } from "@chariox/terminal-domain"
import type { PersonDocPreview } from "@chariox/kernel-client/person-doc"

export interface PersonDocPreviews {
  /** What a kernel's resource says now: its preview, or null. */
  heard(kernel: KernelId, preview: PersonDocPreview | null): void
  /** The token values to paint over the document now, or null when no preview is shown. */
  current(): Readonly<Record<string, string>> | null
}

const same = (left: PersonDocPreview, right: PersonDocPreview) => left.ends_at_ms === right.ends_at_ms && left.by === right.by && JSON.stringify(left.tokens) === JSON.stringify(right.tokens)

export function personDocPreviews(options: {
  /** The preview to paint changed. */
  readonly changed: () => void
  readonly schedule?: (run: () => void, delayMs: number) => () => void
}): PersonDocPreviews {
  const schedule = options.schedule ?? ((run, delayMs) => { const timer = setTimeout(run, delayMs); return () => clearTimeout(timer) })
  const shown = new Map<KernelId, { readonly preview: PersonDocPreview; readonly order: number; readonly cancel: () => void }>()
  let order = 0
  const end = (kernel: KernelId) => {
    const held = shown.get(kernel)
    held?.cancel()
    shown.delete(kernel)
    return held !== undefined
  }
  return {
    heard(kernel, preview) {
      const validPreview = preview && Number.isFinite(preview.seconds) && preview.seconds > 0 ? preview : null
      const held = shown.get(kernel)
      // The resource moved for another reason (a new entry): the same preview goes on, on its first clock.
      if (validPreview && held && same(held.preview, validPreview)) return
      const ended = end(kernel)
      if (validPreview) {
        const entryOrder = ++order
        const entry = {
          preview: validPreview,
          order: entryOrder,
          cancel: schedule(() => {
            if (shown.get(kernel)?.order !== entryOrder) return
            shown.delete(kernel)
            options.changed()
          }, validPreview.seconds * 1000),
        }
        shown.set(kernel, entry)
      }
      if (validPreview || ended) options.changed()
    },
    current() {
      let newest: { readonly preview: PersonDocPreview; readonly order: number } | null = null
      for (const held of shown.values()) if (!newest || held.order > newest.order) newest = held
      return newest?.preview.tokens ?? null
    },
  }
}
