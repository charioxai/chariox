// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { plainFailureText, sanitizeExternalFileName, type PromptAttachment } from "@chariox/terminal-domain"

export type AttachmentLoadOutcome =
  | { readonly kind: "ok"; readonly attachments: readonly PromptAttachment[] }
  | { readonly kind: "cancelled" }
  | { readonly kind: "failed"; readonly error: unknown }

export interface AttachmentLoadHandle {
  readonly id: number
  readonly resolve: (outcome: AttachmentLoadOutcome) => void
  readonly isClaimed: () => boolean
}

export interface ClaimedAttachmentLoads {
  readonly waitId: number
  readonly loads: readonly { readonly id: number; readonly promise: Promise<AttachmentLoadOutcome> }[]
  readonly pendingAttachments: readonly PromptAttachment[]
  readonly pendingAttachmentSizes: Readonly<Record<string, number>>
  readonly finish: () => void
  readonly unclaim: () => void
}

interface ActiveLoad {
  readonly id: number
  key: string
  claimed: boolean
  settled: boolean
  readonly pendingAttachments: readonly PromptAttachment[]
  readonly pendingAttachmentSizes: Readonly<Record<string, number>>
  readonly promise: Promise<AttachmentLoadOutcome>
  readonly resolve: (outcome: AttachmentLoadOutcome) => void
}

/** Lightweight attachment descriptors and byte sizes available synchronously before FileReader finishes. */
export function pendingAttachmentsForFiles(files: readonly File[], prefix: string): {
  readonly attachments: readonly PromptAttachment[]
  readonly sizes: Readonly<Record<string, number>>
} {
  const sizes: Record<string, number> = {}
  const attachments = files.map((file, index) => {
    const url = `pending-attachment://${prefix}/${index}`
    sizes[url] = file.size
    return {
      url,
      filename: sanitizeExternalFileName(file.name) ?? "attachment",
      mime: file.type || "application/octet-stream",
    }
  })
  return { attachments, sizes }
}

/**
 * Tracks in-flight attachment reads and screenshot captures per composer draft so an Enter or Send
 * pressed while files are still being read claims those reads, clears the composer for follow-up
 * typing, and dispatches the message once reading finishes (Row 3026).
 */
export class PromptAttachmentLoads {
  private nextId = 0
  private readonly loads = new Map<number, ActiveLoad>()
  private readonly waitingSends = new Map<number, { key: string }>()

  start(draftKey: string, pendingAttachments: readonly PromptAttachment[] = [], pendingAttachmentSizes: Readonly<Record<string, number>> = {}): AttachmentLoadHandle {
    const id = ++this.nextId
    let resolveOutcome!: (outcome: AttachmentLoadOutcome) => void
    const promise = new Promise<AttachmentLoadOutcome>(resolve => { resolveOutcome = resolve })
    const entry: ActiveLoad = {
      id,
      key: draftKey,
      claimed: false,
      settled: false,
      pendingAttachments,
      pendingAttachmentSizes,
      promise,
      resolve: outcome => {
        if (entry.settled) return
        entry.settled = true
        this.loads.delete(id)
        resolveOutcome(outcome)
      },
    }
    this.loads.set(id, entry)
    return {
      id,
      resolve: entry.resolve,
      isClaimed: () => entry.claimed,
    }
  }

  hasUnclaimed(draftKey: string, resolveKey: (key: string) => string): boolean {
    for (const entry of this.loads.values()) {
      if (!entry.settled && !entry.claimed && resolveKey(entry.key) === draftKey) return true
    }
    return false
  }

  hasWaitingSend(draftKey: string, resolveKey: (key: string) => string): boolean {
    for (const waiting of this.waitingSends.values()) {
      if (resolveKey(waiting.key) === draftKey) return true
    }
    return false
  }

  hasAny(draftKey: string, resolveKey: (key: string) => string): boolean {
    for (const entry of this.loads.values()) {
      if (!entry.settled && resolveKey(entry.key) === draftKey) return true
    }
    for (const waiting of this.waitingSends.values()) {
      if (resolveKey(waiting.key) === draftKey) return true
    }
    return false
  }

  isClaimed(loadId: number): boolean {
    return this.loads.get(loadId)?.claimed === true
  }

  move(fromKey: string, toKey: string): void {
    if (fromKey === toKey) return
    for (const entry of this.loads.values()) {
      if (entry.key === fromKey) entry.key = toKey
    }
    for (const waiting of this.waitingSends.values()) {
      if (waiting.key === fromKey) waiting.key = toKey
    }
  }

  claim(draftKey: string, resolveKey: (key: string) => string): ClaimedAttachmentLoads | null {
    const matched: { readonly id: number; readonly promise: Promise<AttachmentLoadOutcome> }[] = []
    const pendingAttachments: PromptAttachment[] = []
    const pendingAttachmentSizes: Record<string, number> = {}
    for (const entry of this.loads.values()) {
      if (!entry.settled && !entry.claimed && resolveKey(entry.key) === draftKey) {
        entry.claimed = true
        matched.push({ id: entry.id, promise: entry.promise })
        pendingAttachments.push(...entry.pendingAttachments)
        Object.assign(pendingAttachmentSizes, entry.pendingAttachmentSizes)
      }
    }
    if (matched.length === 0) return null
    const waitId = ++this.nextId
    this.waitingSends.set(waitId, { key: draftKey })
    return {
      waitId,
      loads: matched,
      pendingAttachments,
      pendingAttachmentSizes,
      finish: () => { this.waitingSends.delete(waitId) },
      unclaim: () => {
        this.waitingSends.delete(waitId)
        for (const item of matched) {
          const entry = this.loads.get(item.id)
          if (entry && !entry.settled) entry.claimed = false
        }
      },
    }
  }

  /** Keeps the shared `loading` set and `moved` forwarding map aligned with active reads and waits. */
  syncLoadingSet(loading: Set<string>, moved: Map<string, string>, resolveKey: (key: string) => string): void {
    const activeDestinations = new Set<string>()
    const keepKeys = new Set<string>()
    for (const entry of this.loads.values()) {
      if (entry.settled) continue
      const destination = resolveKey(entry.key)
      activeDestinations.add(destination)
      keepKeys.add(entry.key)
      keepKeys.add(destination)
    }
    for (const waiting of this.waitingSends.values()) {
      const destination = resolveKey(waiting.key)
      activeDestinations.add(destination)
      keepKeys.add(waiting.key)
      keepKeys.add(destination)
    }
    for (const [source] of [...moved.entries()]) {
      const destination = resolveKey(source)
      if (activeDestinations.has(destination)) keepKeys.add(source)
      else moved.delete(source)
    }
    loading.clear()
    for (const key of keepKeys) loading.add(key)
  }
}

export function attachmentReadFailureMessage(error: unknown): string {
  return plainFailureText(error, "Could not read the attached file. Select it again.")
}
