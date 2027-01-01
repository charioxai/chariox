// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Deferred New Room creation & returned-draft helpers for PromptBar: loaded only when creating or closing a New Room flow.
import {
  assistantKey,
  forgetCreationDraft,
  kernelEntrySupportsServiceTier,
  launchOf,
  listedKernelIds,
  newRoomDraftId,
  PreparedRoomCreationError,
  promptDraftId,
  readNewRoomPicks,
  readPromptDraft,
  releaseUnsentPrompt,
  rememberCreatedRoom,
  rememberCreationDraft,
  resolveNewRoom,
  type AgentRef,
  type ClientStorage,
  type KernelId,
  type Navigator,
  type NewRoomOptions,
  type NewRoomPicks,
  type PersonAssistantRow,
  type PromptDraft,
  type PromptTarget,
} from "@chariox/terminal-domain"
import type { CreatingRoom } from "@chariox/terminal-os-model"
import { stepRecipient, type RecipientLive, type RecipientState } from "./composer-recipient.js"
import type { MachineRoomDraft, MachineRoomLaunchState } from "./machine-contributions.js"
import type { NewRoomDraft, NewRoomRetry } from "./new-room.js"
import { resolveFooterNewRoom } from "./new-room-selection.js"
import { classifyNewRoomRefusal } from "./new-room-validation.js"
import type { PromptAttachmentLoads } from "./prompt-attachment-loads.js"
import type { CreatingRooms } from "./prompt-bar.js"
import { reportUiError } from "./ui-error.js"

export type TrackedNewRoomRetry = NewRoomRetry & { readonly creatingId: string | null; readonly draftId: string; readonly sendFirstPrompt: boolean }
export type ReturnedMachineRoomDraft = MachineRoomDraft & { readonly draftId: string }

export function syncRetryServiceTierPicks(params: {
  readonly retries: readonly TrackedNewRoomRetry[]
  readonly kernel: KernelId
  readonly picks: NewRoomPicks
  readonly kernels: ReturnType<Navigator["kernels"]["get"]>
  readonly navigator: Navigator
}): readonly TrackedNewRoomRetry[] {
  const { retries, kernel, picks, kernels, navigator } = params
  const legacyReset = !kernelEntrySupportsServiceTier(kernels.byId[kernel]) && picks.serviceTier === undefined
  const launch = launchOf(navigator.launch.get(), kernel)
  const targetKey = (candidate: NewRoomPicks) => {
    const rows = resolveNewRoom({ kernelId: kernel, kernelName: "", launch, alias: "", picks: candidate, now: 0 }).rows
    return `${rows.find(row => row.key === "provider")?.value ?? ""}\0${rows.find(row => row.key === "account")?.value ?? ""}\0${rows.find(row => row.key === "model")?.value ?? ""}`
  }
  const footerTarget = targetKey(picks)
  return retries.map((item, index) => {
    if (index !== 0 || item.kernel !== kernel) return item
    const retryTarget = targetKey(item.picks)
    return legacyReset || (retryTarget !== "\0\0" && retryTarget === footerTarget)
      ? { ...item, picks: { ...item.picks, serviceTier: picks.serviceTier } }
      : item
  })
}

export interface KnownCreatingProject {
  readonly name: string
  readonly kind?: string | null
  readonly status?: string | null
  readonly workspace_id?: string | null
  readonly workspace_ids?: readonly string[]
}

export interface KnownCreatingLaunchTarget {
  readonly workspace_id?: string | null
  readonly workspace_label?: string | null
  readonly directory?: string | null
}

const MAX_PROJECT_NAME_CHARS = 120

const normalizeWorkspacePath = (value: string | null | undefined): string => {
  const trimmed = value?.trim() ?? ""
  if (!trimmed) return ""
  const stripped = trimmed.replace(/[\\/]+$/, "")
  return stripped || (trimmed.startsWith("\\") ? "\\" : "/")
}

const projectOwnsWorkspace = (project: KnownCreatingProject, workspace: string): boolean => {
  if (normalizeWorkspacePath(project.workspace_id) === workspace) return true
  return (project.workspace_ids ?? []).some(entry => normalizeWorkspacePath(entry) === workspace)
}

const projectNameKey = (name: string): string => name.trim().toLowerCase()

const truncateProjectName = (name: string): string => Array.from(name.trim()).slice(0, MAX_PROJECT_NAME_CHARS).join("")

const folderLastSegment = (workspace: string): string => {
  const normalized = normalizeWorkspacePath(workspace)
  if (!normalized || normalized === "/" || normalized === "\\") return ""
  const parts = normalized.split(/[\\/]+/).filter(Boolean)
  return parts.at(-1) ?? ""
}

// Mirrors kernel ensure_default_project (workspace_label, else last part of workspace_id) when
// creating in the kernel's launch target and no known project collides with that name.
export function creatingProjectName(
  projectName: string | null,
  options: Pick<NewRoomOptions, "project" | "workspaceId" | "workspaceDirectory">,
  knownProjects: readonly KnownCreatingProject[] | null,
  launchTarget: KnownCreatingLaunchTarget | null = null,
): string | null {
  if (projectName !== null) return projectName
  if (options.project.kind !== "default" || knownProjects === null) return null
  const workspace = normalizeWorkspacePath(options.workspaceDirectory ?? options.workspaceId)
  if (!workspace || workspace === "/" || workspace === "\\") return null
  const defaultForFolder = knownProjects.find(project => project.kind === "default" && projectOwnsWorkspace(project, workspace))
  if (defaultForFolder) return defaultForFolder.name
  if (!launchTarget) return null
  const targetWorkspace = normalizeWorkspacePath(launchTarget.workspace_id)
  const targetDirectory = normalizeWorkspacePath(launchTarget.directory ?? launchTarget.workspace_id)
  if (!targetWorkspace || (workspace !== targetWorkspace && workspace !== targetDirectory)) return null
  const desired = truncateProjectName(launchTarget.workspace_label?.trim() || folderLastSegment(targetWorkspace))
  if (!desired) return null
  const desiredKey = projectNameKey(desired)
  if (knownProjects.some(project => projectNameKey(project.name) === desiredKey)) return null
  return desired
}

export function beginNewRoomCreation(params: {
  readonly kernelId: KernelId
  readonly options: NewRoomOptions
  readonly projectName: string | null
  readonly draft: NewRoomDraft
  readonly sendOnCreate?: boolean
  readonly explicitPrompt?: PromptDraft
  readonly panel: string | null
  readonly dialogRetry: TrackedNewRoomRetry | null
  readonly retriesLength: number
  readonly sendFirstPrompt: { current: boolean }
  readonly source: string | null
  readonly storage: ClientStorage
  readonly principal: string
  readonly drafts: Map<string, PromptDraft>
  readonly rememberedCreations: Set<string>
  readonly latestId: string
  readonly inputEl: HTMLTextAreaElement | null
  readonly attachmentLoads: PromptAttachmentLoads
  readonly loading: Set<string>
  readonly moved: Map<string, string>
  readonly draftKeyNow: (key: string) => string
  readonly machineRoom: MachineRoomLaunchState
  readonly activeMachineDraft: ReturnedMachineRoomDraft | null
  readonly returnedMachineDraftsRef: { current: readonly ReturnedMachineRoomDraft[] }
  readonly setReturnedMachineDrafts: (next: readonly ReturnedMachineRoomDraft[]) => void
  readonly setActiveReturnedDraftId: (next: string | null) => void
  readonly creation: CreatingRooms
  readonly setPanel: (next: "newRoom" | "plus" | "dictation" | "usage" | null) => void
  readonly setRetries: (updater: (previous: readonly TrackedNewRoomRetry[]) => readonly TrackedNewRoomRetry[]) => void
  readonly navigator: Navigator
  readonly setNewRoomSelection: (next: { readonly kernel: KernelId | null; readonly picks: NewRoomPicks }) => void
  readonly setOpening: (next: (AgentRef & { readonly title: string }) | null) => void
  readonly put: (key: string, draft: PromptDraft, persistDraft?: boolean) => boolean
  readonly queueRoomCreatedSend: ((key: string, agent: AgentRef) => void) | null
  readonly deliver: (target: PromptTarget, draft: PromptDraft) => Promise<void>
}): void {
  const {
    kernelId, options, projectName, draft, sendOnCreate, explicitPrompt,
    panel, dialogRetry, retriesLength, sendFirstPrompt, source,
    storage, principal, drafts, rememberedCreations, latestId, inputEl,
    attachmentLoads, loading, moved, draftKeyNow, machineRoom,
    activeMachineDraft, returnedMachineDraftsRef, setReturnedMachineDrafts, setActiveReturnedDraftId,
    creation, setPanel, setRetries, navigator, setNewRoomSelection, setOpening,
    put, queueRoomCreatedSend, deliver,
  } = params
  const activeRetry = panel === "newRoom" ? dialogRetry : null
  const shouldSend = sendOnCreate ?? (sendFirstPrompt.current || activeRetry?.sendFirstPrompt === true)
  sendFirstPrompt.current = false
  const preparation = activeRetry?.kernel === kernelId ? activeRetry.preparation : undefined
  const scope = (value: NewRoomOptions) => JSON.stringify([value.workspaceId, value.workspaceDirectory, value.worktree, value.slice])
  const chosen = preparation && scope(preparation.requested) === scope(options)
    ? { ...options, workspaceId: preparation.ready.workspaceId, workspaceDirectory: undefined, worktree: preparation.ready.worktree, slice: preparation.ready.slice }
    : options
  const launch = launchOf(navigator.launch.get(), kernelId)
  const creating: CreatingRoom = { id: `c${crypto.randomUUID()}`, provider: options.provider, model: options.model, effort: options.effort, mode: options.mode, permission: options.permission, project: creatingProjectName(projectName, chosen, launch.projects, launch.target) }
  const draftId = JSON.stringify([null, "creatingRoom", creating.id])
  const remembered = rememberCreationDraft(storage, principal, draftId)
  if (!remembered.saved) reportUiError("prompt-bar.draft-index", remembered.reason)
  if (explicitPrompt) {
    put(draftId, explicitPrompt)
  } else if (source) {
    if (put(draftId, drafts.get(source) ?? readPromptDraft(storage, principal, source)) && remembered.saved) {
      put(source, { text: "", attachments: [] }); forgetCreationDraft(storage, principal, source); rememberedCreations.delete(source)
      if (source === latestId && inputEl) inputEl.value = ""
    }
    if (attachmentLoads.hasAny(source, draftKeyNow)) {
      moved.set(source, draftId)
      attachmentLoads.move(source, draftId)
      attachmentLoads.syncLoadingSet(loading, moved, draftKeyNow)
    }
    machineRoom.moveDraftState(source, draftId)
    machineRoom.moveSheetMemory(source, draftId)
  }
  if (activeMachineDraft && source === activeMachineDraft.draftId) {
    const nextReturned = returnedMachineDraftsRef.current.filter(item => item.draftId !== source)
    returnedMachineDraftsRef.current = nextReturned
    setReturnedMachineDrafts(nextReturned)
    setActiveReturnedDraftId(null)
  }
  if (activeRetry?.creatingId) creation.drop(activeRetry.creatingId)
  creation.begin(kernelId, creating, options.alias.trim() || "New Room")
  setPanel(activeRetry && retriesLength > 1 ? "newRoom" : null)
  if (activeRetry) setRetries(previous => previous.filter(item => item !== activeRetry))
  void navigator.prompts.createRoom(kernelId, chosen, progress => creation.update(creating.id, { progress })).then(agent => {
    rememberCreatedRoom(storage, principal, kernelId, options, agent.projectId, options.workspaceDirectory !== undefined ? agent.options.workspaceId : draft.directory)
    setNewRoomSelection({ kernel: null, picks: readNewRoomPicks(storage, principal).picks ?? {} })
    setOpening(agent)
    const key = promptDraftId({ kind: "agent", source: "window", agent })
    const prompt = drafts.get(draftId) ?? readPromptDraft(storage, principal, draftId)
    if (put(key, prompt)) { forgetCreationDraft(storage, principal, draftId); rememberedCreations.delete(draftId); put(draftId, { text: "", attachments: [] }) }
    const reading = attachmentLoads.hasAny(draftId, draftKeyNow)
    if (reading) {
      moved.set(draftId, key)
      attachmentLoads.move(draftId, key)
      attachmentLoads.syncLoadingSet(loading, moved, draftKeyNow)
    }
    creation.resolve(creating.id, agent)
    machineRoom.clearDraftState(draftId)
    if (shouldSend) {
      if (reading && attachmentLoads.hasUnclaimed(key, draftKeyNow)) queueRoomCreatedSend?.(key, agent)
      else if (!reading && (prompt.text.trim() || prompt.attachments.length > 0)) void deliver({ kind: "agent", source: "window", agent }, prompt)
    }
  }, error => {
    reportUiError("prompt-bar.create-room", error)
    creation.drop(creating.id)
    setRetries(previous => [...previous, { ...draft, draftId, creatingId: null, sendFirstPrompt: shouldSend, refusal: classifyNewRoomRefusal(error), ...(error instanceof PreparedRoomCreationError ? { preparation: { requested: options, ready: error.prepared } } : {}) }])
    setPanel("newRoom")
  })
}

export function closeReturnedNewRoomDraft(params: {
  readonly returning: string | undefined
  readonly storage: ClientStorage
  readonly principal: string
  readonly drafts: Map<string, PromptDraft>
  readonly loading: Set<string>
  readonly moved: Map<string, string>
  readonly rememberedCreations: Set<string>
  readonly attachmentLoads: PromptAttachmentLoads
  readonly draftKeyNow: (key: string) => string
  readonly machineRoom: MachineRoomLaunchState
  readonly put: (key: string, draft: PromptDraft, persistDraft?: boolean) => boolean
}): boolean {
  const { returning, storage, principal, drafts, loading, moved, rememberedCreations, attachmentLoads, draftKeyNow, machineRoom, put } = params
  let keepReturnedDraft = false
  if (returning) {
    const currentNewRoom = drafts.get(newRoomDraftId) ?? readPromptDraft(storage, principal, newRoomDraftId)
    const returnedDraft = drafts.get(returning) ?? readPromptDraft(storage, principal, returning)
    const returnedLoading = loading.has(returning)
    const returnedHasContent = Boolean(returnedDraft.text) || returnedDraft.attachments.length > 0 || returnedLoading
    const returnedHasPlan = machineRoom.pendingMachineFor(returning) !== null
    const returnedHasUnfinished = machineRoom.unfinishedMachineFor(returning) !== null || machineRoom.ambiguousSavedImagesFor(returning).length > 0
    const newRoomFree = !currentNewRoom.text && currentNewRoom.attachments.length === 0 && !loading.has(newRoomDraftId) && machineRoom.pendingMachineFor(newRoomDraftId) === null && machineRoom.unfinishedMachineFor(newRoomDraftId) === null && machineRoom.ambiguousSavedImagesFor(newRoomDraftId).length === 0
    if (returnedHasContent || returnedHasPlan || returnedHasUnfinished) {
      if (newRoomFree) {
        if (!returnedHasContent || put(newRoomDraftId, returnedDraft)) {
          if (returnedHasContent) {
            forgetCreationDraft(storage, principal, returning)
            rememberedCreations.delete(returning)
            put(returning, { text: "", attachments: [] })
            if (returnedLoading) {
              moved.set(returning, newRoomDraftId)
              attachmentLoads.move(returning, newRoomDraftId)
              attachmentLoads.syncLoadingSet(loading, moved, draftKeyNow)
            }
          }
          machineRoom.moveDraftState(returning, newRoomDraftId)
          machineRoom.moveSheetMemory(returning, newRoomDraftId)
        } else {
          keepReturnedDraft = true
        }
      } else {
        keepReturnedDraft = true
      }
    }
  }
  return keepReturnedDraft
}

export function handleMachineRoomCreated(params: {
  readonly kernelId: KernelId
  readonly options: NewRoomOptions
  readonly agent: AgentRef & { readonly title: string; readonly projectId?: string | null; readonly options: { readonly workspaceId?: string } }
  readonly draftId: string
  readonly creatingId: string
  readonly loginsStaying: readonly string[]
  readonly storage: ClientStorage
  readonly principal: string
  readonly drafts: Map<string, PromptDraft>
  readonly loading: Set<string>
  readonly moved: Map<string, string>
  readonly rememberedCreations: Set<string>
  readonly attachmentLoads: PromptAttachmentLoads
  readonly draftKeyNow: (key: string) => string
  readonly returnedMachineDraftsRef: { current: readonly ReturnedMachineRoomDraft[] }
  readonly setReturnedMachineDrafts: (next: readonly ReturnedMachineRoomDraft[]) => void
  readonly setActiveReturnedDraftId: (updater: (prev: string | null) => string | null) => void
  readonly setNewRoomSelection: (next: { readonly kernel: KernelId | null; readonly picks: NewRoomPicks }) => void
  readonly setOpening: (next: (AgentRef & { readonly title: string }) | null) => void
  readonly creation: CreatingRooms
  readonly kernels: ReturnType<Navigator["kernels"]["get"]>
  readonly notify: (message: string) => void
  readonly sendFirstPromptByDraft: Map<string, boolean>
  readonly put: (key: string, draft: PromptDraft, persistDraft?: boolean) => boolean
  readonly queueRoomCreatedSend: ((key: string, agent: AgentRef) => void) | null
  readonly deliver: ((target: PromptTarget, draft: PromptDraft) => Promise<void>) | null
}): void {
  const {
    kernelId, options, agent, draftId, creatingId, loginsStaying,
    storage, principal, drafts, loading, moved, rememberedCreations,
    attachmentLoads, draftKeyNow, returnedMachineDraftsRef, setReturnedMachineDrafts,
    setActiveReturnedDraftId, setNewRoomSelection, setOpening, creation, kernels,
    notify, sendFirstPromptByDraft, put, queueRoomCreatedSend, deliver,
  } = params
  rememberCreatedRoom(storage, principal, kernelId, options, agent.projectId ?? undefined, options.workspaceDirectory !== undefined ? agent.options.workspaceId : undefined)
  setNewRoomSelection({ kernel: null, picks: readNewRoomPicks(storage, principal).picks ?? {} })
  const nextReturned = returnedMachineDraftsRef.current.filter(item => item.draftId !== draftId)
  returnedMachineDraftsRef.current = nextReturned
  setReturnedMachineDrafts(nextReturned)
  setActiveReturnedDraftId(prev => prev === draftId ? null : prev)
  setOpening(agent)
  const key = promptDraftId({ kind: "agent", source: "window", agent })
  const prompt = drafts.get(draftId) ?? readPromptDraft(storage, principal, draftId)
  if (put(key, prompt)) { forgetCreationDraft(storage, principal, draftId); rememberedCreations.delete(draftId); put(draftId, { text: "", attachments: [] }) }
  const reading = attachmentLoads.hasAny(draftId, draftKeyNow)
  if (reading) {
    moved.set(draftId, key)
    attachmentLoads.move(draftId, key)
    attachmentLoads.syncLoadingSet(loading, moved, draftKeyNow)
  }
  creation.resolve(creatingId, agent)
  const machineName = kernels.byId[kernelId]?.name ?? "the new machine"
  notify(`Room ${options.alias.trim() || "New Room"} is open on ${machineName}.${loginsStaying.length > 0 ? ` Your ${loginsStaying.join(" and ")} login can't go there: sign in on it from Settings.` : ""}`)
  const shouldSend = sendFirstPromptByDraft.get(draftId) === true
  sendFirstPromptByDraft.delete(draftId)
  if (shouldSend) {
    if (reading && attachmentLoads.hasUnclaimed(key, draftKeyNow)) queueRoomCreatedSend?.(key, agent)
    else if (!reading && (prompt.text.trim() || prompt.attachments.length > 0)) void deliver?.({ kind: "agent", source: "window", agent }, prompt)
  }
}

export interface DispatchNewRoomSendDeps {
  readonly sourceKey: string
  readonly sourceWindowKey: string
  readonly draft: PromptDraft
  readonly currentRecipient: RecipientState["recipient"]
  readonly startedWithAssistantFocus: boolean
  readonly preserveDraft: boolean
  readonly replacedSendIds?: readonly string[]
  readonly preHoldKey?: string
  readonly capturedChips?: readonly unknown[]
  readonly unanchoredPendingId?: string
  readonly assistantHold?: { readonly before: Promise<unknown> | null; readonly release: () => void }
  readonly deskMode?: {
    readonly unfocusedDeskSend: boolean
    readonly deskMachineId: KernelId | null
    readonly deskDefault: PersonAssistantRow | null
    readonly firstDefaultAssistantMode: boolean
  }
  readonly deliverOptions: Record<string, unknown>
  readonly earlyOpenAssistant: boolean
  readonly shouldFocusAssistant: (assistant: PersonAssistantRow) => boolean
  readonly latest: { readonly current: { readonly panel: string | null; readonly pending: unknown; readonly frontAssistant: unknown; readonly id: string } }
  readonly footerNewRoomKernel: KernelId | null
  readonly newRoomSelection: { readonly kernel: KernelId | null; readonly picks: NewRoomPicks }
  readonly selectedMachine: KernelId | null
  readonly kernels: ReturnType<Navigator["kernels"]["get"]>
  readonly recipientLive: RecipientLive
  readonly firstDefaultAssistantMode: boolean
  readonly supportsInitialAssistant: boolean
  readonly onEnsureDefaultAssistant?: (draft: import("./prompt-bar.js").EnsureDefaultAssistantInput) => Promise<PersonAssistantRow | null>
  readonly onAssistantPromptSubmitted?: (assistant: PersonAssistantRow) => void
  readonly ensuringAssistant: { current: boolean }
  readonly assistantActionsRef: { current: typeof import("./assistants/assistant-actions.js") | null }
  readonly recipientState: { current: RecipientState }
  readonly initialAssistantDraftId: string
  readonly initialAssistantAlias: { current: string | null }
  readonly partialAnchor: { current: unknown }
  readonly dictationAnchor: { current: unknown }
  readonly dictatedSelection: { current: unknown }
  readonly loading: Set<string>
  readonly moved: Map<string, string>
  readonly draftAccess: {
    readonly read: (key: string) => PromptDraft
    readonly put: (key: string, draft: PromptDraft, persistDraft?: boolean, deferRender?: boolean) => boolean
    readonly edits: (key: string) => number
  }
  readonly assistantDraftId: (row: PersonAssistantRow) => string
  readonly put: (key: string, next: PromptDraft) => boolean
  readonly inputEl: HTMLTextAreaElement | null
  readonly redraw: () => void
  readonly resetPromptHeight: (windowKey?: string) => void
  readonly holdAssistantOrder: (kernelId: KernelId) => { readonly before: Promise<unknown> | null; readonly release: () => void }
  readonly firstPromptInFlight: { current: { readonly kernelId: KernelId; readonly edits: number } | null }
  readonly addUnanchoredPending: (text: string, attachments: PromptDraft["attachments"], sizes: Readonly<Record<string, number>>) => string
  readonly clearUnanchoredPending: (id: string) => void
  readonly sizesForAttachments: (attachments: PromptDraft["attachments"]) => Readonly<Record<string, number>>
  readonly navigator: Navigator
  readonly notify: (message: string) => void
  readonly runHandoffDraftToAssistant: (actions: typeof import("./assistants/assistant-actions.js"), sourceDraftKey: string, row: PersonAssistantRow, pendingSend?: { readonly preEnsureEdits: number; readonly sent: PromptDraft }) => { readonly preserveDraft: boolean }
  readonly deliver: (target: PromptTarget, sent: PromptDraft, assistant: PersonAssistantRow | null, preserveDraft: boolean, shouldFocus: () => boolean, after: Promise<unknown> | null | undefined, sourceWindowKey: string, options: Record<string, unknown>) => Promise<void>
  readonly draftKeyNow: (key: string) => string
  readonly restored: Map<string, Set<string>>
  readonly drafts: Map<string, PromptDraft>
  readonly storage: ClientStorage
  readonly principal: string
  readonly restoreSkills: (key: string, chips: readonly unknown[]) => void
  readonly startFromFooter: (explicitPrompt?: PromptDraft) => "started" | "warming" | "blocked"
  readonly setPendingNewRoomSend: (value: { readonly key: string; readonly edits: number } | null) => void
  readonly draftEdits: Map<string, number>
  readonly setActiveReturnedDraftId: (value: string | null) => void
  readonly setSheet: (value: null) => void
  readonly sendFirstPrompt: { current: boolean }
  readonly setPanel: (value: "newRoom") => void
}

export async function runDispatchNewRoomSend(deps: DispatchNewRoomSendDeps): Promise<void> {
  const {
    sourceKey, sourceWindowKey, draft, currentRecipient, startedWithAssistantFocus, preserveDraft,
    replacedSendIds, preHoldKey, capturedChips, unanchoredPendingId, assistantHold, deskMode,
    deliverOptions, earlyOpenAssistant, shouldFocusAssistant, latest, footerNewRoomKernel, newRoomSelection,
    selectedMachine, kernels, recipientLive, firstDefaultAssistantMode, supportsInitialAssistant,
    onEnsureDefaultAssistant, onAssistantPromptSubmitted, ensuringAssistant, assistantActionsRef,
    recipientState, initialAssistantDraftId, initialAssistantAlias, partialAnchor, dictationAnchor,
    dictatedSelection, loading, moved, draftAccess, assistantDraftId, put, inputEl, redraw,
    resetPromptHeight, holdAssistantOrder, firstPromptInFlight, addUnanchoredPending,
    clearUnanchoredPending, sizesForAttachments, navigator, notify, runHandoffDraftToAssistant,
    deliver, draftKeyNow, restored, drafts, storage, principal, restoreSkills, startFromFooter,
    setPendingNewRoomSend, draftEdits, setActiveReturnedDraftId, setSheet, sendFirstPrompt, setPanel,
  } = deps
  const unfocusedDeskSend = deskMode?.unfocusedDeskSend ?? (latest.current.panel !== "newRoom" && currentRecipient.kind === "shell" && currentRecipient.pin === null)
  const deskMachineId = deskMode?.deskMachineId ?? ((currentRecipient.kind === "initialAssistant" ? currentRecipient.kernelId : null) ?? footerNewRoomKernel ?? newRoomSelection.kernel ?? selectedMachine ?? listedKernelIds(kernels)[0] ?? null)
  const deskDefault = deskMode ? deskMode.deskDefault : (unfocusedDeskSend ? recipientLive.defaultOn(deskMachineId) : null)
  const useFirstDefault = deskMode?.firstDefaultAssistantMode ?? firstDefaultAssistantMode
  if (unfocusedDeskSend && deskDefault?.session_id && deskDefault.agent_id) {
    if (!assistantHold && ensuringAssistant.current) return
    if (earlyOpenAssistant && latest.current.panel !== "newRoom" && !latest.current.pending && (!startedWithAssistantFocus || latest.current.frontAssistant)) {
      onAssistantPromptSubmitted?.(deskDefault)
    }
    const preHandoffEdits = draftAccess.edits(sourceKey)
    let keepDraft = true
    ensuringAssistant.current = true
    try {
      const actions = assistantActionsRef.current ?? (assistantActionsRef.current = await import("./assistants/assistant-actions.js"))
      const before = recipientState.current
      if (before.recipient === currentRecipient) {
        keepDraft = actions.handoffInitialDraft({
          source: sourceKey, target: assistantDraftId(deskDefault), latestId: latest.current.id,
          alias: aliasId => { initialAssistantAlias.current = aliasId }, anchors: [partialAnchor, dictationAnchor, dictatedSelection] as never,
          loading, moved, ...draftAccess,
        }, preserveDraft ? undefined : { preEnsureEdits: preHandoffEdits, sent: draft }).preserveDraft || preserveDraft
        recipientState.current = { recipient: { kind: "assistant", key: assistantKey(deskDefault), row: deskDefault }, fixed: true, requests: before.requests }
      } else if (!preserveDraft && draftAccess.edits(sourceKey) === preHandoffEdits) {
        put(sourceKey, { text: "", attachments: [] })
        if (sourceKey === latest.current.id && inputEl) inputEl.value = ""
      }
    } finally {
      ensuringAssistant.current = false
    }
    redraw()
    resetPromptHeight(sourceWindowKey)
    await deliver(
      { kind: "agent", agent: { kernelId: deskDefault.kernel_id, sessionId: deskDefault.session_id, agentId: deskDefault.agent_id }, source: "explicit" },
      draft, deskDefault, keepDraft, () => shouldFocusAssistant(deskDefault), assistantHold?.before, sourceWindowKey, deliverOptions,
    )
    return
  }
  if ((useFirstDefault || (unfocusedDeskSend && supportsInitialAssistant)) && onEnsureDefaultAssistant && deskMachineId) {
    if (!assistantHold && ensuringAssistant.current) return
    const initial = currentRecipient
    const machineId = deskMachineId
    const sourceDraftKey = initial.kind === "initialAssistant" ? initialAssistantDraftId : sourceKey
    const request = initial.kind === "initialAssistant" ? initial.request : 0
    const hold = assistantHold ?? holdAssistantOrder(machineId)
    const preEnsureEdits = draftAccess.edits(sourceDraftKey)
    ensuringAssistant.current = true
    const inFlight = preserveDraft ? null : { kernelId: machineId, edits: preEnsureEdits }
    if (inFlight) firstPromptInFlight.current = inFlight
    const ownUnanchoredId = unanchoredPendingId ? null : addUnanchoredPending(draft.text, draft.attachments, sizesForAttachments(draft.attachments))
    const firstDeliverOptions = ownUnanchoredId
      ? { ...deliverOptions, onSubmitted: () => clearUnanchoredPending(ownUnanchoredId) }
      : deliverOptions
    const actions = assistantActionsRef.current ?? (assistantActionsRef.current = await import("./assistants/assistant-actions.js").catch((error: unknown) => {
      ensuringAssistant.current = false
      firstPromptInFlight.current = null
      if (ownUnanchoredId) clearUnanchoredPending(ownUnanchoredId)
      if (!assistantHold) hold.release()
      throw error
    }))
    let deliveredFirstPrompt = false
    await actions.sendFirstAssistantPrompt({
      request, preEnsureEdits, draft,
      hold: { before: hold.before, release: assistantHold ? () => {} : hold.release },
      ensuring: on => { ensuringAssistant.current = on },
      ensure: async () => {
        const picks = footerNewRoomKernel === machineId ? newRoomSelection.picks : {}
        const currentLaunch = !picks.provider
          ? await actions.waitForLaunchReady(navigator, machineId)
          : launchOf(navigator.launch.get(), machineId)
        const resolvedFooter = resolveFooterNewRoom({
          kernels: navigator.kernels.get(),
          launches: { byKernel: { [machineId]: currentLaunch } },
          directoryReady: navigator.directoryPhase.get().state === "ready",
          selection: { kernel: machineId, picks },
          preferred: machineId,
          now: Date.now(),
        })
        return actions.resolveAndEnsureDefaultAssistant({
          machineId,
          launch: currentLaunch,
          formRows: resolvedFooter.kernel === machineId ? resolvedFooter.form.rows : undefined,
          picks,
          ensure: onEnsureDefaultAssistant,
          refuse: notify,
        })
      },
      adopt: (req, row) => {
        const before = recipientState.current
        recipientState.current = initial.kind === "initialAssistant"
          ? stepRecipient(before, { kind: "ensured", request: req, row })
          : before.recipient === initial
            ? { ...before, recipient: { kind: "assistant", key: assistantKey(row), row }, fixed: true }
            : before
        return recipientState.current !== before
      },
      clearIfUntouched: edits => {
        if (!preserveDraft && draftAccess.edits(sourceDraftKey) === edits) {
          put(sourceDraftKey, { text: "", attachments: [] })
          if (sourceDraftKey === latest.current.id && inputEl) inputEl.value = ""
          resetPromptHeight(sourceWindowKey)
        }
      },
      handoff: async (row, pendingSend) => runHandoffDraftToAssistant(actions, sourceDraftKey, row, preserveDraft ? undefined : pendingSend),
      redraw,
      deliver: (row, sent, keep, after) => {
        deliveredFirstPrompt = true
        return deliver(
          { kind: "agent", agent: { kernelId: row.kernel_id, sessionId: row.session_id!, agentId: row.agent_id! }, source: "explicit" },
          sent, row, preserveDraft || keep, () => shouldFocusAssistant(row), after, sourceWindowKey, firstDeliverOptions,
        )
      },
    }).finally(() => {
      if (ownUnanchoredId) clearUnanchoredPending(ownUnanchoredId)
      if (inFlight && firstPromptInFlight.current === inFlight) firstPromptInFlight.current = null
    })
    if (!deliveredFirstPrompt && preserveDraft) {
      const restoreKey = draftKeyNow(preHoldKey ?? sourceDraftKey)
      if (replacedSendIds?.length && (!preHoldKey || preHoldKey === restoreKey)) {
        const copies = restored.get(restoreKey) ?? new Set<string>()
        for (const oldId of replacedSendIds) copies.add(oldId)
        restored.set(restoreKey, copies)
      }
      const now = drafts.get(restoreKey) ?? readPromptDraft(storage, principal, restoreKey)
      const empty = !now.text && now.attachments.length === 0
      if (empty && capturedChips?.length) restoreSkills(restoreKey, capturedChips)
      put(restoreKey, empty ? draft : { text: [draft.text, now.text].filter(Boolean).join("\n\n"), attachments: [...draft.attachments, ...now.attachments] })
      if (replacedSendIds?.length && preHoldKey && preHoldKey !== restoreKey) {
        for (const oldId of replacedSendIds) releaseUnsentPrompt(storage, principal, oldId)
      }
    }
    return
  }
  if (replacedSendIds?.length) {
    for (const oldId of replacedSendIds) releaseUnsentPrompt(storage, principal, oldId)
  }
  const outcome = startFromFooter(preserveDraft ? draft : undefined)
  if (outcome === "started") {
    setPendingNewRoomSend(null)
    if (!preserveDraft && sourceKey === latest.current.id && inputEl) inputEl.value = ""
    resetPromptHeight(sourceWindowKey)
    return
  }
  if (preserveDraft) {
    const restoreKey = draftKeyNow(sourceKey)
    const now = drafts.get(restoreKey) ?? readPromptDraft(storage, principal, restoreKey)
    const empty = !now.text && now.attachments.length === 0
    put(restoreKey, empty ? draft : { text: [draft.text, now.text].filter(Boolean).join("\n\n"), attachments: [...draft.attachments, ...now.attachments] })
  }
  if (outcome === "warming") { setPendingNewRoomSend({ key: draftKeyNow(sourceKey), edits: draftEdits.get(draftKeyNow(sourceKey)) ?? 0 }); return }
  setPendingNewRoomSend(null)
  setActiveReturnedDraftId(null)
  setSheet(null)
  sendFirstPrompt.current = true
  setPanel("newRoom")
}
