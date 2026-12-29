// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { ClientStorage, ClientStorageKey, ClientStorageWrite } from "../platform/client-storage.js"
import type { PromptTarget } from "../prompt-target.js"
import type { PromptAttachment } from "./prompt-service.js"

export interface PromptDraft { readonly text: string; readonly attachments: readonly PromptAttachment[] }
export const emptyPromptDraft: PromptDraft = { text: "", attachments: [] }
export function promptDraftId(target: PromptTarget): string {
  switch (target.kind) {
    case "agent": case "roomDefault": return JSON.stringify([target.agent.kernelId, target.agent.sessionId, "agent", target.agent.agentId])
    case "workflowNode": return JSON.stringify([target.node.kernelId, target.node.sessionId, "node", target.node.workflowId ?? null, target.node.nodeId])
    case "newRoom": return JSON.stringify([target.kernelId, "newRoom"])
    case "none": return "none"
  }
}
export interface UnsentPrompt { readonly sendId: string; readonly draftId: string; readonly draft: PromptDraft }
interface RecoveryPart { readonly id: string; readonly sendId: string; readonly draft: PromptDraft; readonly state: "waiting" | "sending" }
interface StoredPromptDraft { readonly draft: PromptDraft; readonly recovery: readonly RecoveryPart[] }
const emptyStoredDraft: StoredPromptDraft = { draft: emptyPromptDraft, recovery: [] }
const draftLimit = 2 * 1024 * 1024
export const draftAttachmentLimitBytes = draftLimit
const singleAttachmentBytes = (attachment: PromptAttachment) => Math.ceil((attachment.contents_base64?.length ?? 0) * 3 / 4)
const attachmentBytes = (draft: PromptDraft) => draft.attachments.reduce((sum, attachment) => sum + singleAttachmentBytes(attachment), 0)
/** Client-side attachment whose bytes are kept outside localStorage (IndexedDB or in-memory file handle). */
export const isExternalDraftAttachment = (attachment: Pick<PromptAttachment, "url" | "contents_base64">): boolean =>
  attachment.contents_base64 == null && attachment.url.startsWith("chariox-terminal://")
export const withoutExternalDraftAttachments = (draft: PromptDraft): PromptDraft =>
  draft.attachments.some(isExternalDraftAttachment)
    ? { ...draft, attachments: draft.attachments.filter(attachment => !isExternalDraftAttachment(attachment)) }
    : draft
/** Splits attachments that exceed the localStorage cap into lightweight stubs (`contents_base64` omitted) plus the offloaded payloads to keep in IndexedDB. */
export function splitPromptDraftAttachments(draft: PromptDraft, limit = draftLimit): { readonly stored: PromptDraft; readonly offloaded: readonly PromptAttachment[] } {
  if (attachmentBytes(draft) <= limit) return { stored: draft, offloaded: [] }
  const storedAttachments: PromptAttachment[] = []
  const offloaded: PromptAttachment[] = []
  let inlineBytes = 0
  for (const attachment of draft.attachments) {
    if (isExternalDraftAttachment(attachment)) {
      storedAttachments.push(attachment)
      continue
    }
    const size = singleAttachmentBytes(attachment)
    if (inlineBytes + size <= limit) {
      storedAttachments.push(attachment)
      inlineBytes += size
    } else {
      storedAttachments.push({ url: attachment.url, mime: attachment.mime, filename: attachment.filename })
      offloaded.push(attachment)
    }
  }
  return { stored: { ...draft, attachments: storedAttachments }, offloaded }
}
function isDraft(value: unknown): value is PromptDraft {
  if (!value || typeof value !== "object") return false
  const draft = value as PromptDraft
  return typeof draft.text === "string" && Array.isArray(draft.attachments) && draft.attachments.every(a => a && typeof a.url === "string" && typeof a.mime === "string" && (a.filename === null || typeof a.filename === "string") && (a.contents_base64 == null || typeof a.contents_base64 === "string"))
}
function draftKey(principal: string, id: string): ClientStorageKey<StoredPromptDraft> {
  return {
    name: `chariox.os.v1.prompt:${encodeURIComponent(principal)}:${encodeURIComponent(id)}`,
    parse(stored) {
      try {
        const value = JSON.parse(stored) as { principal?: unknown; draft?: unknown; recovery?: unknown }
        if (value.principal !== principal || !isDraft(value.draft) || !Array.isArray(value.recovery)) return undefined
        if (!value.recovery.every((part: RecoveryPart) => part && typeof part.id === "string" && typeof part.sendId === "string" && (part.state === "waiting" || part.state === "sending") && isDraft(part.draft))) return undefined
        return { draft: value.draft, recovery: value.recovery }
      } catch { return undefined }
    },
    serialize: value => JSON.stringify({ principal, ...value }),
  }
}
// The index contains destinations only. Each destination owns its draft and every recovery byte in one atomic record.
function destinationKey(principal: string): ClientStorageKey<readonly string[]> {
  return {
    name: `chariox.os.v1.prompt-destinations:${encodeURIComponent(principal)}`,
    parse(stored) { try { const value = JSON.parse(stored); return value.principal === principal && Array.isArray(value.destinations) && value.destinations.every((id: unknown) => typeof id === "string") ? value.destinations : undefined } catch { return undefined } },
    serialize: destinations => JSON.stringify({ principal, destinations }),
  }
}
/** Whether text of this destination is on its way, or came back from there: the kernel still has it as a draft, and this page has it already. */
export const holdsUnsentPrompt = (storage: ClientStorage, principal: string, id: string): boolean => (storage.read(draftKey(principal, id))?.recovery.length ?? 0) > 0
/** What a crash now must not lose: the text on its way to this destination, then the draft written since. */
export function readUnacceptedPrompt(storage: ClientStorage, principal: string, id: string): PromptDraft {
  const { draft, recovery } = storage.read(draftKey(principal, id)) ?? emptyStoredDraft
  const all = [...recovery.map(part => part.draft), draft]
  const joined: PromptDraft = { text: all.map(part => part.text).filter(Boolean).join("\n\n"), attachments: all.flatMap(part => part.attachments) }
  // Files over the limit would make the kernel refuse the words as well.
  return attachmentBytes(joined) > draftLimit ? { ...joined, attachments: draft.attachments } : joined
}
export const readPromptDraft = (storage: ClientStorage, principal: string, id: string): PromptDraft => storage.read(draftKey(principal, id))?.draft ?? emptyPromptDraft
/** All attachment URLs currently referenced by a destination's stored draft or pending recovery parts. */
export function storedDraftAttachmentUrls(storage: ClientStorage, principal: string, id: string): readonly string[] {
  const stored = storage.read(draftKey(principal, id))
  if (!stored) return []
  return [
    ...stored.draft.attachments.map(attachment => attachment.url),
    ...stored.recovery.flatMap(part => part.draft.attachments.map(attachment => attachment.url)),
  ]
}
/** All destination ids currently indexed for recovery under this principal. */
export const storedDraftDestinations = (storage: ClientStorage, principal: string): readonly string[] =>
  storage.read(destinationKey(principal)) ?? []
export function savePromptDraft(storage: ClientStorage, principal: string, id: string, draft: PromptDraft, restoredSendIds: readonly string[] = []): ClientStorageWrite {
  if (attachmentBytes(draft) > draftLimit) return { saved: false, reason: "Draft attachments exceed the 2 MB browser storage limit." }
  const current = storage.read(draftKey(principal, id)) ?? emptyStoredDraft
  const restored = restoredSendIds.length > 0 ? new Set(restoredSendIds) : null
  const recovery = restored ? current.recovery.filter(part => !restored.has(part.sendId)) : current.recovery
  return storage.write(draftKey(principal, id), { draft, recovery })
}

/** Typed input history is private to the same person, across their prompt targets. */
export function promptHistoryKey(principal: string): ClientStorageKey<readonly string[]> {
  return {
    name: `chariox.os.v1.prompt-history:${encodeURIComponent(principal)}`,
    parse(stored) { try { const value = JSON.parse(stored) as { principal?: unknown; history?: unknown }; return value.principal === principal && Array.isArray(value.history) && value.history.length <= 50 && value.history.every(item => typeof item === "string") ? value.history : undefined } catch { return undefined } },
    serialize: history => JSON.stringify({ principal, history }),
  }
}

function splitDraft(draft: PromptDraft): readonly PromptDraft[] {
  const parts: PromptDraft[] = []
  // Text edits can cross old send boundaries; partition attachments without inventing text boundaries.
  let currentText = draft.text
  let currentAttachments: PromptAttachment[] = []
  let currentBytes = 0
  for (const attachment of draft.attachments) {
    const bytes = singleAttachmentBytes(attachment)
    if (currentAttachments.length > 0 && currentBytes + bytes > draftLimit) {
      parts.push({ text: currentText, attachments: currentAttachments })
      currentText = ""
      currentAttachments = [attachment]
      currentBytes = bytes
    } else {
      currentAttachments.push(attachment)
      currentBytes += bytes
    }
  }
  parts.push({ text: currentText, attachments: currentAttachments })
  return parts
}
/** Reserve admission and refusal bytes by moving the composer, rather than copying it. */
export function holdUnsentPrompt(storage: ClientStorage, principal: string, entry: UnsentPrompt, restoredSendIds: readonly string[] = []): ClientStorageWrite {
  const destinations = storage.read(destinationKey(principal)) ?? []
  if (!destinations.includes(entry.draftId)) {
    const indexed = storage.write(destinationKey(principal), [...destinations, entry.draftId])
    if (!indexed.saved) return indexed
  }
  const current = storage.read(draftKey(principal, entry.draftId)) ?? emptyStoredDraft
  const restored = restoredSendIds.length > 0 ? new Set(restoredSendIds) : null
  const recovery = current.recovery.filter(part => part.sendId !== entry.sendId && !restored?.has(part.sendId))
  const parts = splitDraft(entry.draft).map((draft, index): RecoveryPart => ({ id: `${entry.sendId}:${index}`, sendId: entry.sendId, draft, state: "waiting" }))
  return storage.write(draftKey(principal, entry.draftId), { draft: emptyPromptDraft, recovery: [...recovery, ...parts] })
}
function updateSend(storage: ClientStorage, principal: string, sendId: string, update: (part: RecoveryPart) => RecoveryPart | null): ClientStorageWrite {
  for (const id of storage.read(destinationKey(principal)) ?? []) {
    const current = storage.read(draftKey(principal, id)) ?? emptyStoredDraft
    if (!current.recovery.some(part => part.sendId === sendId)) continue
    const recovery = current.recovery.flatMap(part => {
      const next = part.sendId === sendId ? update(part) : part
      return next ? [next] : []
    })
    const saved = storage.write(draftKey(principal, id), { ...current, recovery })
    if (!saved.saved) return saved
  }
  return { saved: true }
}
export const markUnsentPromptDispatched = (storage: ClientStorage, principal: string, sendId: string): ClientStorageWrite => updateSend(storage, principal, sendId, part => ({ ...part, state: "sending" }))
export const refuseUnsentPrompt = (storage: ClientStorage, principal: string, sendId: string): ClientStorageWrite => updateSend(storage, principal, sendId, part => ({ ...part, state: "waiting" }))
export const releaseUnsentPrompt = (storage: ClientStorage, principal: string, sendId: string): ClientStorageWrite => updateSend(storage, principal, sendId, () => null)
/** Recovery only fills the composer; it never dispatches an uncertain send. */
export function recoverUnsentPrompts(storage: ClientStorage, principal: string, only?: ReadonlySet<string>, targetDraftId?: string): readonly string[] {
  const remaining: string[] = []
  for (const id of storage.read(destinationKey(principal)) ?? []) {
    const current = storage.read(draftKey(principal, id)) ?? emptyStoredDraft
    const recovered = new Set<string>()
    const recoveredTexts: string[] = []
    const recoveredAttachments: PromptAttachment[] = []
    if (targetDraftId === undefined || targetDraftId === id) {
      const currentDraftBytes = attachmentBytes(current.draft)
      let recoveredBytes = 0
      let hasDraft = Boolean(current.draft.text) || current.draft.attachments.length > 0
      for (const part of current.recovery) {
        if (only && !only.has(part.id) && !only.has(part.sendId)) continue
        const partBytes = attachmentBytes(part.draft)
        if (recoveredBytes + partBytes + currentDraftBytes > draftLimit && hasDraft) break
        recoveredBytes += partBytes
        if (part.draft.text) recoveredTexts.push(part.draft.text)
        if (part.draft.attachments.length > 0) recoveredAttachments.push(...part.draft.attachments)
        if (!hasDraft && (part.draft.text || part.draft.attachments.length > 0)) hasDraft = true
        recovered.add(part.id)
      }
    }
    if (recovered.size) {
      if (current.draft.text) recoveredTexts.push(current.draft.text)
      if (current.draft.attachments.length > 0) recoveredAttachments.push(...current.draft.attachments)
      const draft: PromptDraft = { text: recoveredTexts.join("\n\n"), attachments: recoveredAttachments }
      const saved = storage.write(draftKey(principal, id), { draft, recovery: current.recovery.filter(part => !recovered.has(part.id)) })
      if (!saved.saved) recovered.clear()
    }
    remaining.push(...current.recovery.filter(part => !recovered.has(part.id) && (!only || only.has(part.id) || only.has(part.sendId))).map(part => part.id))
  }
  return remaining
}
