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
interface DraftVersion { readonly id: string; readonly edit: number }
/** Which draft a tab holds, and the drafts of other tabs its words were added to. */
interface DraftCopy extends DraftVersion { readonly from: readonly (DraftVersion & { readonly text: string })[] }
interface StoredPromptDraft {
  readonly draft: PromptDraft
  readonly recovery: readonly RecoveryPart[]
  readonly copy: DraftCopy | null
  /** The drafts still unsent in some tab, each with the last edit of it that another tab sent. Ids only, never sent text. */
  readonly live: Readonly<Record<string, number>>
}
const draftLimit = 2 * 1024 * 1024
/** Client-side file handles waiting to be uploaded via kernel file transfer; kept in tab memory and backed by IndexedDB across reload when available. */
export const PROMPT_UPLOAD_ATTACHMENT_PREFIX = "chariox-terminal://prompt-upload/"
export const isPendingUploadAttachment = (attachment: Pick<PromptAttachment, "url">): boolean =>
  attachment.url.startsWith(PROMPT_UPLOAD_ATTACHMENT_PREFIX)
/** Client-side attachment whose bytes are kept outside localStorage (IndexedDB or in-memory file handle). */
export const isExternalDraftAttachment = (attachment: Pick<PromptAttachment, "url" | "contents_base64">): boolean =>
  attachment.contents_base64 == null && attachment.url.startsWith("chariox-terminal://")
export const withoutExternalDraftAttachments = (draft: PromptDraft): PromptDraft =>
  draft.attachments.some(isExternalDraftAttachment)
    ? { ...draft, attachments: draft.attachments.filter(attachment => !isExternalDraftAttachment(attachment)) }
    : draft
const singleAttachmentBytes = (attachment: PromptAttachment) => Math.ceil((attachment.contents_base64?.length ?? 0) * 3 / 4)
const attachmentBytes = (draft: PromptDraft) => draft.attachments.reduce((sum, attachment) => sum + singleAttachmentBytes(attachment), 0)
/** True when a draft carries an external stub, pending-upload handle, or inline attachments exceeding the 2 MB localStorage cap. */
export const hasLargeDraftAttachments = (draft: PromptDraft): boolean =>
  draft.attachments.length > 0 && (draft.attachments.some(isExternalDraftAttachment) || attachmentBytes(draft) > draftLimit)
function isDraft(value: unknown): value is PromptDraft {
  if (!value || typeof value !== "object") return false
  const draft = value as PromptDraft
  return typeof draft.text === "string" && Array.isArray(draft.attachments) && draft.attachments.every(a => a && typeof a.url === "string" && typeof a.mime === "string" && (a.filename === null || typeof a.filename === "string") && (a.contents_base64 == null || typeof a.contents_base64 === "string"))
}
const isEmpty = (draft: PromptDraft): boolean => !draft.text && draft.attachments.length === 0
const sameDraft = (a: PromptDraft, b: PromptDraft): boolean =>
  a.text === b.text && a.attachments.length === b.attachments.length && a.attachments.every((file, index) => file.url === b.attachments[index]!.url)
/** The record of this tab, or with `last` the one all tabs share, which a newly opened tab starts from. */
function draftKey(principal: string, id: string, last = false): ClientStorageKey<StoredPromptDraft> {
  return {
    name: `chariox.os.v1.prompt:${encodeURIComponent(principal)}:${encodeURIComponent(id)}`,
    ...(last ? {} : { perTab: true as const }),
    parse(stored) {
      try {
        const value = JSON.parse(stored) as { principal?: unknown; draft?: unknown; recovery?: unknown; copy?: unknown; live?: unknown }
        if (value.principal !== principal || !isDraft(value.draft) || !Array.isArray(value.recovery)) return undefined
        if (!value.recovery.every((part: RecoveryPart) => part && typeof part.id === "string" && typeof part.sendId === "string" && (part.state === "waiting" || part.state === "sending") && isDraft(part.draft))) return undefined
        if (value.copy === undefined || !value.live) return undefined
        return { draft: value.draft, recovery: value.recovery, copy: value.copy as DraftCopy | null, live: value.live as Record<string, number> }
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
// A tab starts with a copy of the last draft. Its first change makes that a draft of its own; the draft it came from stays with its tab.
// Sending retires the sent draft in every tab, asleep or closed too: a tab finds out when it reads its copy.
const liveLimit = 500, fromLimit = 4, fromTextLimit = 10_000
/** The draft of this destination that the tab began itself, also before its reload. No other tab changes it: a duplicate of this tab starts without the entry. */
const ownKey = (principal: string, id: string): ClientStorageKey<string> => ({
  name: `chariox.os.v1.prompt-own:${encodeURIComponent(principal)}:${encodeURIComponent(id)}`,
  perTab: "only",
  parse: draft => draft,
  serialize: draft => draft,
})
/** The same for a page whose browser keeps nothing for a tab. */
const written = new WeakMap<ClientStorage, Set<string>>()
function setOwn(storage: ClientStorage, principal: string, id: string, draft: string): void {
  written.set(storage, (written.get(storage) ?? new Set<string>()).add(draft))
  storage.write(ownKey(principal, id), draft)
}
const isOwn = (storage: ClientStorage, principal: string, id: string, draft: string): boolean =>
  written.get(storage)?.has(draft) === true || storage.read(ownKey(principal, id)) === draft
const sharedDraft = (storage: ClientStorage, principal: string, id: string) => storage.read(draftKey(principal, id, true))
const readRecovery = (storage: ClientStorage, principal: string, id: string) => sharedDraft(storage, principal, id)?.recovery ?? []
const isLive = (copy: DraftVersion | null, live: StoredPromptDraft["live"]): boolean => copy !== null && copy.edit > (live[copy.id] ?? Infinity)

function readStored(storage: ClientStorage, principal: string, id: string): StoredPromptDraft {
  const tab = storage.read(draftKey(principal, id))
  const shared = sharedDraft(storage, principal, id)
  const live = shared?.live ?? {}
  const unsent = tab && isLive(tab.copy, live) ? tab : null
  return { copy: unsent?.copy ?? null, draft: unsent?.draft ?? emptyPromptDraft, live, recovery: shared?.recovery ?? [] }
}

/** This tab's copy of a draft that another tab has sent since, or null. */
export function sentPromptDraft(storage: ClientStorage, principal: string, id: string): PromptDraft | null {
  const tab = storage.read(draftKey(principal, id))
  return tab?.copy && !isLive(tab.copy, sharedDraft(storage, principal, id)?.live ?? {}) ? tab.draft : null
}

function writeDraft(storage: ClientStorage, principal: string, id: string, draft: PromptDraft, recovery: readonly RecoveryPart[], current: StoredPromptDraft, sent: PromptDraft | null = null, origin: DraftCopy | null = null, newId?: string): ClientStorageWrite {
  const before = current.copy
  const mine = before !== null && isOwn(storage, principal, id, before.id)
  const live: Record<string, number> = { ...current.live }
  let copy: DraftCopy | null
  if (isEmpty(draft)) {
    copy = null
    if (before && mine) delete live[before.id]
    if (before && sent) {
      // Words that another tab still holds are sent only when all of them are in this prompt.
      for (const from of [...before.from, ...mine ? [] : originOf(current)]) {
        if (from.id in live && sent.text.includes(from.text)) live[from.id] = Math.max(live[from.id]!, from.edit)
      }
      if (!mine && sameDraft(current.draft, sent)) live[before.id] = Math.max(live[before.id]!, before.edit)
    }
  } else if (before && sameDraft(draft, current.draft)) copy = before
  else if (before && mine) copy = { ...before, edit: before.edit + 1 }
  else if (origin) copy = origin
  else {
    copy = { id: newId ?? crypto.randomUUID(), edit: 1, from: originOf(current) }
    live[copy.id] = 0
  }
  const result = storage.write(draftKey(principal, id), { draft, recovery, copy, live: Object.fromEntries(Object.entries(live).slice(-liveLimit)) })
  if (result.saved && copy && copy !== origin && copy.id !== before?.id) setOwn(storage, principal, id, copy.id)
  return result
}
/** What a change of this copy starts from. Files do not count: a draft with files stays until it is sent itself. */
const originOf = ({ copy, draft }: StoredPromptDraft): DraftCopy["from"] =>
  !copy ? [] : draft.attachments.length || draft.text.length > fromTextLimit ? copy.from : [...copy.from, { id: copy.id, edit: copy.edit, text: draft.text }].slice(-fromLimit)
/** Whether text of this destination is on its way, or came back from there: the kernel still has it as a draft, and this page has it already. */
export const holdsUnsentPrompt = (storage: ClientStorage, principal: string, id: string): boolean => readRecovery(storage, principal, id).length > 0
/** What a crash now must not lose: the text on its way to this destination, then the draft written since. */
export function readUnacceptedPrompt(storage: ClientStorage, principal: string, id: string): PromptDraft {
  const { draft, recovery } = readStored(storage, principal, id)
  const all = [...recovery.map(part => part.draft), draft]
  const joined: PromptDraft = { text: all.map(part => part.text).filter(Boolean).join("\n\n"), attachments: all.flatMap(part => part.attachments) }
  // Files over the limit would make the kernel refuse the words as well.
  return attachmentBytes(joined) > draftLimit ? { ...joined, attachments: draft.attachments } : joined
}
export function readPromptDraft(storage: ClientStorage, principal: string, id: string): PromptDraft {
  const tab = storage.read(draftKey(principal, id))
  return tab?.copy && isLive(tab.copy, sharedDraft(storage, principal, id)?.live ?? {}) ? tab.draft : emptyPromptDraft
}
/** The draft saved last in this browser, whichever tab saved it. */
export function readLastPromptDraft(storage: ClientStorage, principal: string, id: string): PromptDraft {
  const last = sharedDraft(storage, principal, id)
  return last && isLive(last.copy, last.live) ? last.draft : emptyPromptDraft
}
export function savePromptDraft(storage: ClientStorage, principal: string, id: string, draft: PromptDraft, restoredSendIds: readonly string[] = []): ClientStorageWrite {
  if (attachmentBytes(draft) > draftLimit) return { saved: false, reason: "Draft attachments exceed the 2 MB browser storage limit." }
  const current = readStored(storage, principal, id)
  const restored = restoredSendIds.length > 0 ? new Set(restoredSendIds) : null
  const recovery = restored ? current.recovery.filter(part => !restored.has(part.sendId)) : current.recovery
  return writeDraft(storage, principal, id, draft, recovery, current)
}

/** Shows words that the machine holds. When they are the last ones saved in this browser, they are that same draft and go when it is sent. */
export function takeOverPromptDraft(storage: ClientStorage, principal: string, id: string, draft: PromptDraft): ClientStorageWrite {
  if (attachmentBytes(draft) > draftLimit) return { saved: false, reason: "Draft attachments exceed the 2 MB browser storage limit." }
  const current = readStored(storage, principal, id), last = sharedDraft(storage, principal, id)
  const origin = last && isLive(last.copy, last.live) && sameDraft(last.draft, draft) ? last.copy : null
  return writeDraft(storage, principal, id, draft, current.recovery, current, null, origin)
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
/** Reserve admission and refusal bytes by moving the composer, rather than copying it. With `keepsDraft` other words are sent, and the draft stays what it was. */
export function holdUnsentPrompt(storage: ClientStorage, principal: string, entry: UnsentPrompt, restoredSendIds: readonly string[] = [], keepsDraft = false): ClientStorageWrite {
  const destinations = storage.read(destinationKey(principal)) ?? []
  if (!destinations.includes(entry.draftId)) {
    const indexed = storage.write(destinationKey(principal), [...destinations, entry.draftId])
    if (!indexed.saved) return indexed
  }
  const restored = restoredSendIds.length > 0 ? new Set(restoredSendIds) : null
  const current = readStored(storage, principal, entry.draftId)
  const recovery = current.recovery.filter(part => part.sendId !== entry.sendId && !restored?.has(part.sendId))
  const parts = splitDraft(entry.draft).map((draft, index): RecoveryPart => ({ id: `${entry.sendId}:${index}`, sendId: entry.sendId, draft, state: "waiting" }))
  if (keepsDraft) {
    const record = { ...current, recovery: [...recovery, ...parts] }
    const kept = storage.write(draftKey(principal, entry.draftId), record)
    // Without room for both, the words on their way come first: the page still holds the draft and saves it again after.
    return kept.saved || kept.unavailable ? kept : storage.write(draftKey(principal, entry.draftId), { ...record, draft: emptyPromptDraft, copy: null })
  }
  return writeDraft(storage, principal, entry.draftId, emptyPromptDraft, [...recovery, ...parts], current, entry.draft)
}
function updateSend(storage: ClientStorage, principal: string, sendId: string, update: (part: RecoveryPart) => RecoveryPart | null): ClientStorageWrite {
  for (const id of storage.read(destinationKey(principal)) ?? []) {
    const current = readStored(storage, principal, id)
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
    const current = readStored(storage, principal, id)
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
      // The draft takes over the id of its first part: with the storage full, a recovered record must not be longer than before.
      const saved = writeDraft(storage, principal, id, draft, current.recovery.filter(part => !recovered.has(part.id)), current, null, null, [...recovered][0])
      if (!saved.saved) recovered.clear()
    }
    remaining.push(...current.recovery.filter(part => !recovered.has(part.id) && (!only || only.has(part.id) || only.has(part.sendId))).map(part => part.id))
  }
  return remaining
}
