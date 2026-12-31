// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Deferred prompt attachment reading, editing, upload reload-note, and queued-send-behind-reads pipeline.
// Never needed on a cold Room first paint or plain text typing/sending.
import {
  assistantKey,
  holdUnsentPrompt,
  isKernelAwayMessage,
  isPendingUploadAttachment,
  isPromptTooLargeError,
  noteFile,
  noteMime,
  plainFailureText,
  PROMPT_TOO_LARGE_MESSAGE,
  promptDraftId,
  readNote,
  readPromptDraft,
  releaseUnsentPrompt,
  sanitizeExternalFileName,
  type AgentRef,
  type ClientStorage,
  type KernelId,
  type Navigator,
  type PersonAssistantRow,
  type PromptAttachment,
  type PromptDraft,
  type PromptFailureCause,
  type PromptNotesHost,
  type PromptTarget,
} from "@chariox/terminal-domain"
import { promptFailureCauseForKernel } from "./data/prompt-connectivity.js"
import type { PromptCaptureHost } from "../platform/prompt-capture.js"
import type { ScreenshotVersion, ScreenshotVersions } from "../screenshot/editor/version.js"
import type { RecipientState } from "./composer-recipient.js"
import type { PromptAttachmentLoads } from "./prompt-attachment-loads.js"
import { preparePromptFiles, promptNeedsFileTransfer, readPromptFiles } from "./prompt-attachments.js"
import type { SkillPicker } from "./skill-picker.js"
import { reportUiError } from "./ui-error.js"

export { noteFile, preparePromptFiles, promptNeedsFileTransfer, readPromptFiles }

export function attachmentReadFailureMessage(error: unknown): string {
  return plainFailureText(error, "Could not read the attached file. Select it again.")
}

export async function workflowSendFailureNotice(kernelName: string, cause: PromptFailureCause): Promise<string> {
  const { promptFailureText } = await import("@chariox/terminal-domain/dist/prompt/prompt-failure-text.js")
  const name = kernelName || "This machine"
  const cleanCause: PromptFailureCause = cause.kind === "refused" && isKernelAwayMessage(cause.reason) ? { kind: "refused", reason: "" } : cause
  const text = promptFailureText({ agent: { kernelId: "" as KernelId, sessionId: "", agentId: "" }, action: "send", cause: cleanCause, kernelName: name })
  const what = cleanCause.kind === "refused" && text.what.startsWith(`${name} `)
    ? `This prompt was not sent${text.what.slice(name.length).replace(/^ did not take this prompt/, "")}`
    : text.what
  return `${what} ${text.todo}`
}

export async function notifyPromptSendFailure(params: {
  readonly error: unknown
  readonly uploadPhaseFailed: boolean
  readonly uploader: typeof import("./prompt-file-upload.js") | null
  readonly target: PromptTarget
  readonly navigator: Navigator
  readonly dispatchFailed: boolean
  readonly submittedAssistant: PersonAssistantRow | null
  readonly notify: (message: string) => void
}): Promise<void> {
  const { error, uploadPhaseFailed, uploader, target, navigator, dispatchFailed, submittedAssistant, notify } = params
  if (uploadPhaseFailed) {
    notify(uploader ? uploader.uploadFailureMessage(error) : plainFailureText(error, "Could not send the attached file. Your message and file are kept; try again."))
  } else if (target.kind === "workflowNode") {
    const kernel = navigator.kernels.get().byId[target.node.kernelId]
    const cause = dispatchFailed ? { kind: "unsaved" as const } : promptFailureCauseForKernel(kernel, error)
    notify(await workflowSendFailureNotice(kernel?.name ?? target.node.kernelId, cause))
  } else if (submittedAssistant) {
    const actions = await import("./assistants/assistant-actions.js").catch(() => null)
    notify(actions ? actions.assistantSendFailureMessage(error) : "Could not send to the assistant. Your words are kept; try again.")
  } else if (isPromptTooLargeError(error)) {
    notify(PROMPT_TOO_LARGE_MESSAGE)
  }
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

export function uploadReloadNoteText(
  attachments: readonly PromptAttachment[],
  uploadFiles: ReadonlyMap<string, File>,
): string | null {
  const uploadingNames = attachments
    .filter(attachment => isPendingUploadAttachment(attachment) || uploadFiles.has(attachment.url))
    .map(attachment => attachment.filename?.trim() || "Attached file")
  if (uploadingNames.length === 0) return null
  return uploadingNames.length === 1
    ? `${uploadingNames[0]} did not finish sending before the page reloaded. Attach it again to send.`
    : `${uploadingNames.join(", ")} did not finish sending before the page reloaded. Attach them again to send.`
}

export async function editPromptAttachment(params: {
  readonly attachment: PromptAttachment
  readonly key: string
  readonly tile: DOMRect
  readonly capture: PromptCaptureHost | undefined
  readonly notes: PromptNotesHost | undefined
  readonly draftKeyNow: (key: string) => string
  readonly readDraft: (key: string) => PromptDraft
  readonly put: (key: string, draft: PromptDraft) => void
  readonly editedVersions: { current: ScreenshotVersions | null }
}): Promise<void> {
  const { attachment, key, tile, capture, notes, draftKeyNow, readDraft, put, editedVersions } = params
  if (!attachment.contents_base64) return
  const latest = () => readDraft(draftKeyNow(key))
  const check = () => { if (!latest().attachments.some(candidate => candidate.url === attachment.url)) throw new Error("The attachment was removed from the draft") }
  const replace = async (file: File, edited?: ScreenshotVersion) => {
    check()
    const [prepared] = await readPromptFiles([file])
    check()
    if (edited) {
      editedVersions.current ??= new (await import("../screenshot/editor/version.js")).ScreenshotVersions()
      editedVersions.current.move(attachment.url, prepared!.url, edited)
    }
    put(draftKeyNow(key), { ...latest(), attachments: latest().attachments.map(candidate => candidate.url === attachment.url ? prepared! : candidate) })
    return prepared!
  }
  const note = attachment.mime === noteMime ? readNote(attachment.contents_base64) : null
  if (note) {
    notes?.edit({ note, anchor: { x: tile.x, y: tile.y, width: tile.width, height: tile.height }, submit: async comment => { await replace(noteFile({ ...note, comment })) } })
    return
  }
  if (!capture || !attachment.mime.startsWith("image/")) return
  const name = attachment.filename ?? "screenshot.png"
  const version = editedVersions.current?.get(attachment.url) ?? await capture.original(
    new File([Uint8Array.from(atob(attachment.contents_base64), character => character.charCodeAt(0))], name, { type: attachment.mime }),
    `chariox-web-native://prompt/${encodeURIComponent(name)}`,
  )
  await capture.edit(version, check, async edited => {
    await replace(edited.file, edited)
  })
}

export interface QueuedSendBehindReadsDeps {
  readonly sourceKey: string
  readonly sourceWindowKey: string
  readonly snapshotDraft: PromptDraft
  readonly liveTarget: PromptTarget
  readonly liveAssistant: PersonAssistantRow | null
  readonly currentRecipient: RecipientState["recipient"]
  readonly startedWithAssistantFocus: boolean
  readonly initialAssistantDraftId: string
  readonly latestPanel: string | null
  readonly latestPending: unknown
  readonly latestFrontAssistant: unknown
  readonly latestId: string
  readonly deskMachineId: KernelId | null
  readonly deskDefault: PersonAssistantRow | null
  readonly unfocusedDeskSend: boolean
  readonly useDeskDefault: boolean
  readonly useFirstAssistant: boolean
  readonly firstDefaultAssistantMode: boolean
  readonly claimed: NonNullable<ReturnType<PromptAttachmentLoads["claim"]>>
  readonly preHoldKey: string
  readonly capturedSelections: ReturnType<SkillPicker["selections"]>
  readonly capturedChips: ReturnType<SkillPicker["take"]>
  readonly firstAhead: Promise<unknown> | null | undefined
  readonly orderEntry: Promise<unknown> | undefined
  readonly releaseOrder: () => void
  readonly assistantHold: { readonly before: Promise<unknown> | null; readonly release: () => void } | undefined
  readonly storage: ClientStorage
  readonly principal: string
  readonly navigator: Navigator
  readonly drafts: Map<string, PromptDraft>
  readonly restored: Map<string, Set<string>>
  readonly skills: SkillPicker
  readonly draftKeyNow: (key: string) => string
  readonly cancelPendingPersist: (key: string) => void
  readonly setStorageUnavailable: (value: boolean) => void
  readonly sendLatest: () => Promise<void>
  readonly notify: (message: string) => void
  readonly workflowSendFailureNotice: (kernelName: string, cause: { readonly kind: "unsaved" }) => Promise<string>
  readonly sizesForAttachments: (attachments: readonly PromptAttachment[]) => Record<string, number>
  readonly onAssistantPromptSubmitted: ((assistant: PersonAssistantRow) => void) | undefined
  readonly addUnanchoredPending: (text: string, attachments: readonly PromptAttachment[], sizes?: Readonly<Record<string, number>>) => string
  readonly clearUnanchoredPending: (pendingId: string) => void
  readonly put: (key: string, draft: PromptDraft, persistDraft?: boolean) => boolean
  readonly syncAttachmentLoads: () => void
  readonly removedNow: (agentRef: AgentRef) => boolean
  readonly onStorageFullRefusal?: () => void
  readonly dispatchPreparedSend: (params: {
    readonly sourceKey: string
    readonly sourceWindowKey: string
    readonly draft: PromptDraft
    readonly liveTarget: PromptTarget
    readonly liveAssistant: PersonAssistantRow | null
    readonly currentRecipient: RecipientState["recipient"]
    readonly startedWithAssistantFocus: boolean
    readonly preserveDraft: boolean
    readonly firstAhead?: Promise<unknown> | null
    readonly orderEntry?: Promise<unknown>
    readonly replacedSendIds?: readonly string[]
    readonly preHoldKey?: string
    readonly capturedSelections?: ReturnType<SkillPicker["selections"]>
    readonly capturedChips?: ReturnType<SkillPicker["take"]>
    readonly stagedPending?: { readonly id: string; readonly claim: () => void }
    readonly unanchoredPendingId?: string
    readonly assistantHold?: { readonly before: Promise<unknown> | null; readonly release: () => void }
    readonly deskMode?: {
      readonly unfocusedDeskSend: boolean
      readonly deskMachineId: KernelId | null
      readonly deskDefault: PersonAssistantRow | null
      readonly firstDefaultAssistantMode: boolean
    }
  }) => Promise<void>
}

export async function runQueuedSendBehindReads(deps: QueuedSendBehindReadsDeps): Promise<void> {
  const {
    sourceKey, sourceWindowKey, snapshotDraft, liveTarget, liveAssistant, currentRecipient, startedWithAssistantFocus,
    latestPanel, latestPending, latestFrontAssistant,
    deskMachineId, deskDefault, unfocusedDeskSend, useDeskDefault, useFirstAssistant, firstDefaultAssistantMode,
    claimed, preHoldKey, capturedSelections, capturedChips, firstAhead, orderEntry, releaseOrder, assistantHold,
    storage, principal, navigator, drafts, restored, skills,
    draftKeyNow, cancelPendingPersist,
    setStorageUnavailable, sendLatest, notify, workflowSendFailureNotice, sizesForAttachments,
    onAssistantPromptSubmitted, addUnanchoredPending, clearUnanchoredPending, put,
    syncAttachmentLoads, removedNow, onStorageFullRefusal, dispatchPreparedSend,
  } = deps
  const restoreDraft = (extraAttachments: readonly PromptAttachment[], preHoldSendId: string | null, preHoldKeepsCopy: boolean) => {
    const restoreKey = draftKeyNow(preHoldKey)
    const restoredDraft: PromptDraft = { text: snapshotDraft.text, attachments: [...snapshotDraft.attachments, ...extraAttachments] }
    if (preHoldSendId && preHoldKeepsCopy && restoreKey === preHoldKey) {
      const copies = restored.get(restoreKey) ?? new Set<string>()
      copies.add(preHoldSendId)
      restored.set(restoreKey, copies)
    }
    const now = drafts.get(restoreKey) ?? readPromptDraft(storage, principal, restoreKey)
    const empty = !now.text && now.attachments.length === 0
    if (empty && capturedChips.length) skills.restore(restoreKey, capturedChips)
    put(restoreKey, empty ? restoredDraft : { text: [restoredDraft.text, now.text].filter(Boolean).join("\n\n"), attachments: [...restoredDraft.attachments, ...now.attachments] })
    if (preHoldSendId && preHoldKeepsCopy && restoreKey !== preHoldKey) releaseUnsentPrompt(storage, principal, preHoldSendId)
  }

  let stagedPending: ReturnType<NonNullable<Navigator["prompts"]["stagePending"]>> | null = null
  let unanchoredPendingId: string | undefined
  let handedPendingToSubmit = false
  try {
    // Reserve reload recovery copy for typed words / prior attachments.
    let preHoldSendId: string | null = null
    let preHoldKeepsCopy = false
    if (snapshotDraft.text || snapshotDraft.attachments.length > 0) {
      cancelPendingPersist(preHoldKey)
      const candidateSendId = crypto.randomUUID()
      const restoredSends = [...restored.get(preHoldKey) ?? []]
      let held = holdUnsentPrompt(storage, principal, { sendId: candidateSendId, draftId: preHoldKey, draft: snapshotDraft }, restoredSends)
      if (!held.saved && !held.unavailable && snapshotDraft.attachments.length > 0) {
        const textOnly = holdUnsentPrompt(storage, principal, { sendId: candidateSendId, draftId: preHoldKey, draft: { text: snapshotDraft.text, attachments: [] } }, restoredSends)
        if (textOnly.saved) held = textOnly
      }
      if (!held.saved) {
        reportUiError("prompt-bar.unsent-save", held.reason)
        if (!held.unavailable) {
          claimed.unclaim()
          restoreDraft([], null, false)
          onStorageFullRefusal?.()
          const targetAgent = liveTarget.kind === "agent" || liveTarget.kind === "roomDefault" ? liveTarget.agent : null
          const targetKernelId = targetAgent?.kernelId ?? (liveTarget.kind === "workflowNode" ? liveTarget.node.kernelId : null)
          const targetKernel = targetKernelId ? navigator.kernels.get().byId[targetKernelId] : undefined
          if (targetAgent && targetKernel) navigator.prompts.fail({ agent: targetAgent, action: "send", cause: { kind: "unsaved" }, kernelName: targetKernel.name, retry: () => { void sendLatest() } })
          else notify(await workflowSendFailureNotice(targetKernel?.name ?? "", { kind: "unsaved" }))
          return
        }
        setStorageUnavailable(true)
      } else {
        preHoldSendId = candidateSendId
        preHoldKeepsCopy = true
        restored.delete(preHoldKey)
      }
    }

    // Place the prompt and its file tiles in the transcript's pending list immediately so a large file read never looks vanished.
    const stagedAgent: AgentRef | null = liveTarget.kind === "agent" || liveTarget.kind === "roomDefault"
      ? liveTarget.agent
      : useDeskDefault && deskDefault?.session_id && deskDefault.agent_id
        ? { kernelId: deskDefault.kernel_id, sessionId: deskDefault.session_id, agentId: deskDefault.agent_id }
        : null
    const stagedAttachments = [...snapshotDraft.attachments, ...claimed.pendingAttachments]
    const stagedSizes = { ...sizesForAttachments(snapshotDraft.attachments), ...claimed.pendingAttachmentSizes }
    stagedPending = stagedAgent
      ? navigator.prompts.stagePending?.(stagedAgent, snapshotDraft.text, stagedAttachments, stagedSizes) ?? null
      : null
    const stagedAssistantRow = liveAssistant ?? (useDeskDefault ? deskDefault : null)
    if (stagedPending && stagedAssistantRow && latestPanel !== "newRoom" && !latestPending && (!startedWithAssistantFocus || latestFrontAssistant)) {
      if (useDeskDefault || (currentRecipient.kind === "assistant" && currentRecipient.key === assistantKey(stagedAssistantRow))) {
        onAssistantPromptSubmitted?.(stagedAssistantRow)
      }
    }
    unanchoredPendingId = !stagedPending && useFirstAssistant
      ? addUnanchoredPending(snapshotDraft.text, stagedAttachments, stagedSizes)
      : undefined

    const outcomes = await Promise.all(claimed.loads.map(item => item.promise))
    const loadedAttachments: PromptAttachment[] = []
    let firstError: unknown = null
    let failed = false
    for (const outcome of outcomes) {
      if (outcome.kind === "ok") loadedAttachments.push(...outcome.attachments)
      else if (outcome.kind === "failed" && !failed) { failed = true; firstError = outcome.error }
    }
    if (failed) {
      restoreDraft(loadedAttachments, preHoldSendId, preHoldKeepsCopy)
      notify(attachmentReadFailureMessage(firstError))
      return
    }
    const combined: PromptDraft = { text: snapshotDraft.text, attachments: [...snapshotDraft.attachments, ...loadedAttachments] }
    if (!combined.text.trim() && combined.attachments.length === 0) {
      if (preHoldSendId && preHoldKeepsCopy) releaseUnsentPrompt(storage, principal, preHoldSendId)
      return
    }
    // If a Room agent was deleted (including pending Undo) while its file was reading, do not send to it; restore the full draft so Undo recovers it intact.
    if ((liveTarget.kind === "agent" || liveTarget.kind === "roomDefault") && !liveAssistant && removedNow(liveTarget.agent)) {
      restoreDraft(loadedAttachments, preHoldSendId, preHoldKeepsCopy)
      return
    }
    await dispatchPreparedSend({
      sourceKey,
      sourceWindowKey,
      draft: combined,
      liveTarget,
      liveAssistant,
      currentRecipient,
      startedWithAssistantFocus,
      preserveDraft: true,
      firstAhead,
      orderEntry,
      replacedSendIds: preHoldSendId && preHoldKeepsCopy ? [preHoldSendId] : undefined,
      preHoldKey,
      capturedSelections,
      capturedChips,
      stagedPending: stagedPending ? { id: stagedPending.id, claim: () => { handedPendingToSubmit = true } } : undefined,
      unanchoredPendingId,
      assistantHold,
      deskMode: liveTarget.kind === "newRoom" ? { unfocusedDeskSend, deskMachineId, deskDefault, firstDefaultAssistantMode } : undefined,
    })
  } finally {
    if (stagedPending && !handedPendingToSubmit) stagedPending.release()
    if (unanchoredPendingId) clearUnanchoredPending(unanchoredPendingId)
    claimed.finish()
    releaseOrder()
    syncAttachmentLoads()
  }
}
