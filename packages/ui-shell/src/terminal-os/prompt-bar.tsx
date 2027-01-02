// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionControl } from "./action-control.js"
import { workflowNodeAgentName as humanTargetName, workflowNodeDisplayName } from "./workflows/workflow-node-name.js"
import { AgentUsageMenu, DictationBanner, DictationModelMenu, DictationWaveform, LazySentAttachmentStrip, NewRoomPromptSettings, PromptAttachmentTiles, PromptPlusMenu, PromptSound, PromptVoiceConversation } from "./lazy-surfaces.js"
import { useKernelRestarted } from "./kernel-unreachable.js"
import { assistantStatusDot, createWorktreeValue, promptSchedule, promptStarting, defaultKernel, kernelEntrySupportsUsageAlert, launchOf, localSessionRestarted, kernelIsListed, listedKernelIds, shownKernelIds, readNewRoomPicks, rememberPromptPicks, type FilesRegistryApi, type LaunchState, type NewRoomPicks, type PromptFailureCause } from "@chariox/terminal-domain"
import { isUnlockedTalkRunning, UnlockedTalkGlassMark, unlockedTalkLabel, unlockedTalkLevels, unlockedTalkProblemText, useAutoClearNothingHeardTalk, type UnlockedTalk } from "./unlocked-talk-state.js"
import { sendDeviceLockAction } from "./data/use-lock-enforcement.js"
import { flushSync } from "react-dom"
import { reportUiError } from "./ui-error.js"
import { notifyPromptDraftChanged, subscribeHydratedPromptDrafts } from "./data/prompt-draft-events.js"
import { memo, startTransition, Suspense, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type CSSProperties, type Dispatch, type KeyboardEvent as ReactKeyboardEvent, type MutableRefObject, type PointerEvent as ReactPointerEvent, type RefObject, type SetStateAction } from "react"
import type { VoicePlayer } from "@chariox/ui-web-platform/browser-voice-player"
import type { LiveAudioDriver } from "./data/browser-live-audio.js"
import { keyboardWasLast, watchInputModality } from "../kernel-browser/input-modality.js"
import { cachedViewMarks } from "../platform/os-view-cache-window.js"
import { claimEarlyPromptTyping } from "../platform/early-prompt-typing.js"

let loadedDraftBlobs: typeof import("./prompt-draft-blobs.js") | null = null
const loadDraftBlobs = () => loadedDraftBlobs ? Promise.resolve(loadedDraftBlobs) : import("./prompt-draft-blobs.js").then(m => (loadedDraftBlobs = m))

const emptyLaunchState: LaunchState = { byKernel: {} }

const PromptFileInput = memo(function PromptFileInput({ inputRef, onFiles }: {
  readonly inputRef: RefObject<HTMLInputElement | null>
  readonly onFiles: (files: File[]) => void
}) {
  return <input ref={inputRef} type="file" multiple hidden aria-label="Attach files" className="prompt-file-input" onChange={event => { onFiles(Array.from(event.target.files ?? [])); event.target.value = "" }} />
})

import type { MachineContributions, MachineRoomDraft, NewMachineSetup, MachineRoomLaunchProps, MachineRoomLaunchState } from "./machine-contributions.js"

const idleMachineRoom: MachineRoomLaunchState = {
  busy: false,
  moveSheetMemory: () => {},
  pendingMachineFor: () => null,
  refusalFor: () => null,
  unfinishedMachineFor: () => null,
  leaveUnfinishedFor: async () => false,
  ambiguousSavedImagesFor: () => [],
  clearPendingMachine: () => {},
  moveDraftState: () => {},
  clearDraftState: () => {},
  beginMachineRoom: () => {},
  cancelMachineRoom: async () => false,
}
import {
  assistantKey, defaultAssistantOf, dictationSetupKey, isKernelAwayMessage, isCreationDraftId, newRoomDraftId, rememberCreationDraft, forgetCreationDraft, recoverCreationDrafts, agentsOfRoom, agentContextView, insertDictatedWords, promptTargetKernel, roomsOf, promptHistoryKey, promptDraftId, readPromptDraft, resolvePromptTarget, savePromptDraft, holdUnsentPrompt, markUnsentPromptDispatched, refuseUnsentPrompt, releaseUnsentPrompt, recoverUnsentPrompts, hasLargeDraftAttachments, isExternalDraftAttachment, withoutExternalDraftAttachments,
  type KernelId, type OutlineKernel, type NewRoomOptions, type AgentRef, type ClientStorage, type ClientStorageKey, type DictationRecorder, type KernelLink, type Navigator, type PersonAssistantRow, type PromptAttachment, type PromptDraft, type PromptTarget,
} from "@chariox/terminal-domain"
import { focusKey, type PromptFocus } from "./prompt-focus.js"
import { activeDesk, activeTabForFrame, isPrintableAltChar, tabsForFrame, shouldFocusPromptForKey, shouldSelectPromptForKey, shellCreatingRoom, shellPromptContext, type CreatingRoom, type ShellState } from "@chariox/terminal-os-model"
import type { PromptCaptureHost } from "../platform/prompt-capture.js"
import type { ScreenshotVersion, ScreenshotVersions } from "../screenshot/editor/version.js"
import { useCarryAgent } from "./carry-state.js"
import type { PromptNotesHost } from "@chariox/terminal-domain"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { kernelLinkClient } from "@chariox/ui-web-platform/kernel-link-client"
import {
  footerNewRoomReadiness,
  promptKernelChangeToken,
  promptKernelsSignature,
  promptSendBlockCause,
} from "./data/prompt-connectivity.js"
export { promptKernelsSignature } from "./data/prompt-connectivity.js"
import { Icon } from "./icon.js"
import { SkillChips, SkillPickerMenu, useSkillPicker } from "./skill-picker.js"
import { usePhoneFocus, useTalkWhileLocked } from "./talk-while-locked.js"
import { type NewRoomPromptSelection } from "./new-room-prompt-settings.js"
import type { NewRoomDraft, NewRoomRetry } from "./new-room.js"
import { NewRoomDialog } from "./new-room-dialog.js"
import { PromptAttachmentLoads, type AttachmentLoadHandle } from "./prompt-attachment-loads.js"
import {
  attachmentReadFailureMessage,
  editPromptAttachment,
  noteFile,
  notifyPromptSendFailure,
  pendingAttachmentsForFiles,
  preparePromptFiles,
  promptNeedsFileTransfer,
  runQueuedSendBehindReads,
  uploadReloadNoteText,
  workflowSendFailureNotice,
} from "./prompt-attachment-actions.js"
import {
  beginNewRoomCreation,
  closeReturnedNewRoomDraft,
  handleMachineRoomCreated,
  runDispatchNewRoomSend,
  syncRetryServiceTierPicks,
} from "./prompt-new-room-actions.js"
import { drainPromptRecalls, promptRecalls } from "./prompt-recall.js"

function interruptedOfferKey(principal: string, draftKey: string): ClientStorageKey<string> {
  return {
    name: `chariox.os.v1.interrupted-offer:${encodeURIComponent(principal)}:${encodeURIComponent(draftKey)}`,
    parse(stored) {
      try {
        const value = JSON.parse(stored) as { principal?: unknown; turnId?: unknown }
        return value.principal === principal && typeof value.turnId === "string" ? value.turnId : undefined
      } catch { return undefined }
    },
    serialize: turnId => JSON.stringify({ principal, turnId }),
  }
}

function interruptedNoteKey(principal: string, draftKey: string): ClientStorageKey<string> {
  return {
    name: `chariox.os.v1.interrupted-note:${encodeURIComponent(principal)}:${encodeURIComponent(draftKey)}`,
    parse(stored) {
      try {
        const value = JSON.parse(stored) as { principal?: unknown; note?: unknown }
        return value.principal === principal && typeof value.note === "string" && value.note.length > 0 ? value.note : undefined
      } catch { return undefined }
    },
    serialize: note => JSON.stringify({ principal, note }),
  }
}
import { PromptSettings } from "./prompt-settings.js"
import { useCompact } from "./use-compact.js"
import { getFloatingPromptChunkSnapshot, loadFloatingPromptRuntime, useFloatingPromptChunk } from "./floating-prompt-pref.js"
import type { DesktopFloatingPromptApi } from "./floating-prompt-runtime.js"
import { startTalkEvent, unfoldPromptEvent, usePhonePrompt } from "./use-phone-prompt.js"
import { DESKTOP_AUTO_MAX_ROWS, measureComposerDragBounds, PHONE_AUTO_MAX_ROWS, useComposerSize } from "./use-composer-size.js"
import { isDictationLive, useDictation, useDictationKernel, type VoicePlaybackBridge } from "./use-dictation.js"
import { useProviderRegistry } from "./use-provider-registry.js"
import { useAgentUsage } from "./use-usage-reference.js"

import { useDeferredChunk } from "./deferred-chunk.js"
import { phonePromptLayoutChunk } from "./phone-prompt-layout-chunk.js"

const PhonePromptLayoutSlot = memo(function PhonePromptLayoutSlot(props: import("./phone-prompt-layout.js").PhonePromptLayoutProps) {
  const state = useDeferredChunk(phonePromptLayoutChunk)
  if (state === "loading" || state === "failed") return null
  const PhonePromptLayout = state.default
  return <PhonePromptLayout {...props} />
})
import { useStopTurn } from "./use-stop-turn.js"
import { useStopConfirmation } from "./stop-confirmation.js"
import { REMOVED_ASSISTANT_LINE, UNAVAILABLE_ASSISTANT_LINE, assistantKeyKernelId, noRecipient, pendingAssistantState, recipientLabel, recipientView, stepRecipient, type PendingAssistantState, type RecipientFocus, type RecipientLive, type RecipientState } from "./composer-recipient.js"
import { useStillLoading } from "./loading-patience.js"
import { useKeyPlatform } from "./key-platform.js"
import { useSelectedMachine } from "./selected-machine.js"
import { canStartFooterNewRoom, isFooterNewRoomWarming, listedRoomSelection, resolveFooterNewRoom } from "./new-room-selection.js"


const noteRetryFirstMs = 3_000, noteRetryMaxMs = 30_000
const noopSubscribe = () => () => {}

const INITIAL_ASSISTANT_DRAFT_ID = JSON.stringify(["assistant", "initial"])

const workflowNodeTargetName = (
  node: { readonly id: string; readonly name: string; readonly agentId: string | null } | null,
  agentName: string | null | undefined,
): string => (node ? workflowNodeDisplayName(node, agentName, "selected node") : "selected node")
const matchesAssistantAgent = (row: Pick<PersonAssistantRow, "kernel_id" | "session_id" | "agent_id">, agent: AgentRef): boolean =>
  row.kernel_id === agent.kernelId && row.session_id === agent.sessionId && row.agent_id === agent.agentId

function assistantDraftId(assistant: Pick<PersonAssistantRow, "kernel_id" | "id" | "session_id" | "agent_id">): string {
  return assistant.session_id && assistant.agent_id
    ? promptDraftId({ kind: "agent", agent: { kernelId: assistant.kernel_id, sessionId: assistant.session_id, agentId: assistant.agent_id }, source: "explicit" })
    : JSON.stringify(["assistant", assistantKey(assistant)])
}

function composerDraftId(view: {
  readonly panel: string | null
  readonly dialogDraftKey: string
  readonly pendingCreatingId: string | null
  readonly activeAssistant: Pick<PersonAssistantRow, "kernel_id" | "id" | "session_id" | "agent_id"> | null
  readonly heldAssistant?: { readonly key: string; readonly row: Pick<PersonAssistantRow, "kernel_id" | "id" | "session_id" | "agent_id"> | null } | null
  readonly firstDefaultAssistantMode: boolean
  readonly target: PromptTarget
}): string {
  if (view.panel === "newRoom") return view.dialogDraftKey
  if (view.pendingCreatingId) return JSON.stringify([null, "creatingRoom", view.pendingCreatingId])
  if (view.activeAssistant) return assistantDraftId(view.activeAssistant)
  if (view.heldAssistant) return view.heldAssistant.row ? assistantDraftId(view.heldAssistant.row) : JSON.stringify(["assistant", view.heldAssistant.key])
  if (view.firstDefaultAssistantMode) return INITIAL_ASSISTANT_DRAFT_ID
  return promptDraftId(view.target)
}

/** How the shell opens, names and closes the window of a Room while the kernel creates it. */
export interface CreatingRooms {
  begin(kernelId: KernelId, creating: CreatingRoom, title: string): void
  update(creatingId: string, progress: { readonly progress?: string | null; readonly failure?: string; readonly machine?: CreatingRoom["machine"] }): void
  resolve(creatingId: string, agent: AgentRef & { readonly title: string }): void
  drop(creatingId: string): void
}

/** How long Stop stays at least once it shows. */
export const stopHoldMs = 400

export interface EnsureDefaultAssistantInput {
  readonly kernelId: KernelId
  readonly provider: string
  readonly model?: string
  readonly accountProfile?: string | null
  readonly effort?: string | null
}

const SENTINEL_REMEMBERED: AgentRef = { kernelId: "" as KernelId, sessionId: "", agentId: "" }

export function promptStateSignature(state: ShellState): string {
  const ctx = shellPromptContext(state, SENTINEL_REMEMBERED)
  if (ctx.remembered === SENTINEL_REMEMBERED) return "browser"
  const win = ctx.window
  if (!win || win.kind === "program") return "desk"
  if (win.kind === "workflow") return `workflow:${win.room.kernelId}:${win.room.sessionId}:${win.workflowId ?? ""}:${win.selectedNodeId ?? ""}`
  return `room:${win.room.kernelId}:${win.room.sessionId}:${win.activeAgentId ?? ""}`
}

function creatingRoomSignature(pending: CreatingRoom | null): string {
  if (!pending) return ""
  return `${pending.id}\0${pending.progress ?? ""}\0${pending.failure ?? ""}\0${pending.machine ? JSON.stringify(pending.machine) : ""}`
}

type PromptBarProps = {
  readonly machineContributions?: MachineContributions | undefined
  readonly assistants?: readonly PersonAssistantRow[] | undefined
  readonly assistantFocus?: { readonly key: string; readonly row: PersonAssistantRow | null } | null | undefined
  readonly exposed: boolean
  readonly lockKernel?: OutlineKernel | undefined
  readonly shellPerson: { readonly current: { readonly acting: boolean; readonly picks: number } }
  readonly canEnsureDefaultAssistant?: boolean | undefined
  readonly onEnsureDefaultAssistant?: ((draft: EnsureDefaultAssistantInput) => Promise<PersonAssistantRow | null>) | undefined
  readonly onAssistantPromptSubmitted?: ((assistant: PersonAssistantRow) => void) | undefined
  readonly selectedMachine?: KernelId | null | undefined
  readonly onSelectMachine?: ((kernel: KernelId) => void) | undefined
  readonly registerCancelMachine?: (cancel: ((creatingId: string) => Promise<boolean>) | null) => void
  readonly openAccounts: (kernelId: KernelId) => void
  readonly openMachines?: (() => void) | undefined
  readonly openDictationSettings: (kernelId: KernelId | null) => void
  readonly creation: CreatingRooms
  readonly dictationRecorder: DictationRecorder | undefined
  readonly voicePlayer?: VoicePlayer | undefined
  readonly voiceAudioDriver?: LiveAudioDriver | undefined
  readonly capture: PromptCaptureHost | undefined
  readonly notes: PromptNotesHost | undefined
  readonly request: { readonly kind: "newRoom"; readonly sequence: number } | null
  readonly navigator: Navigator
  readonly state: ShellState
  readonly storage: ClientStorage
  readonly principal: string
  readonly openRoom: (agent: AgentRef & { readonly title: string }) => Promise<void>
  readonly notify: (message: string) => void
  readonly getFiles?: (() => Promise<FilesRegistryApi>) | undefined
  readonly unlockedTalk?: UnlockedTalk | null | undefined
  readonly unlockedTalkSurfaceKey?: string | undefined
  readonly desktopPromptHidden?: boolean | undefined
  readonly desktopPromptHidePending?: boolean | undefined
  readonly desktopPromptWantsHidden?: boolean | undefined
  readonly onDesktopPromptKeptShownChange?: ((kept: boolean) => void) | undefined
  readonly promptActiveForWidenRef?: MutableRefObject<() => boolean> | undefined
  readonly onDesktopPromptHiddenChange?: ((hidden: boolean) => void) | undefined
  readonly desktopPromptControlRef?: MutableRefObject<((hidden: boolean) => void) | null> | undefined
  readonly desktopQuestionSignal?: string | undefined
  readonly shellRevealed?: boolean | undefined
}

type PromptBarInnerProps = PromptBarProps & {
  readonly contextKey: string
  readonly creatingKey: string
  readonly carriedKey: string
  readonly shellPersonPicks: number
  /** The focused window's dragged-height key once any window has a dragged height, else "": plain window switches keep the composer as it is. */
  readonly heightWindowKey: string
  readonly currentShell: { readonly current: ShellState }
  readonly deskWindowKey: { readonly current: string }
  readonly manualHeights: ReadonlyMap<string, number>
  readonly setManualHeights: Dispatch<SetStateAction<ReadonlyMap<string, number>>>
}

function samePromptBarInnerProps(prev: PromptBarInnerProps, next: PromptBarInnerProps): boolean {
  // Skip re-rendering the full composer when only ShellState changed between Desk and non-Room/non-Browser
  // program windows (e.g. Settings or Notifications), where resolved prompt target and carried state are unchanged.
  return prev.contextKey === next.contextKey
    && prev.creatingKey === next.creatingKey
    && prev.carriedKey === next.carriedKey
    && prev.shellPersonPicks === next.shellPersonPicks
    && prev.heightWindowKey === next.heightWindowKey
    && prev.manualHeights === next.manualHeights
    && prev.machineContributions === next.machineContributions
    && prev.assistants === next.assistants
    && prev.assistantFocus === next.assistantFocus
    && prev.exposed === next.exposed
    && prev.lockKernel === next.lockKernel
    && prev.shellPerson === next.shellPerson
    && prev.canEnsureDefaultAssistant === next.canEnsureDefaultAssistant
    && prev.onEnsureDefaultAssistant === next.onEnsureDefaultAssistant
    && prev.onAssistantPromptSubmitted === next.onAssistantPromptSubmitted
    && prev.selectedMachine === next.selectedMachine
    && prev.onSelectMachine === next.onSelectMachine
    && prev.registerCancelMachine === next.registerCancelMachine
    && prev.openAccounts === next.openAccounts
    && prev.openMachines === next.openMachines
    && prev.openDictationSettings === next.openDictationSettings
    && prev.creation === next.creation
    && prev.dictationRecorder === next.dictationRecorder
    && prev.voicePlayer === next.voicePlayer
    && prev.voiceAudioDriver === next.voiceAudioDriver
    && prev.capture === next.capture
    && prev.notes === next.notes
    && prev.request === next.request
    && prev.navigator === next.navigator
    && prev.storage === next.storage
    && prev.principal === next.principal
    && prev.openRoom === next.openRoom
    && prev.notify === next.notify
    && prev.getFiles === next.getFiles
    && prev.unlockedTalk === next.unlockedTalk
    && prev.unlockedTalkSurfaceKey === next.unlockedTalkSurfaceKey
    && prev.desktopPromptHidden === next.desktopPromptHidden
    && prev.desktopPromptHidePending === next.desktopPromptHidePending
    && prev.desktopPromptWantsHidden === next.desktopPromptWantsHidden
    && prev.onDesktopPromptKeptShownChange === next.onDesktopPromptKeptShownChange
    && prev.promptActiveForWidenRef === next.promptActiveForWidenRef
    && prev.onDesktopPromptHiddenChange === next.onDesktopPromptHiddenChange
    && prev.desktopPromptControlRef === next.desktopPromptControlRef
    && prev.desktopQuestionSignal === next.desktopQuestionSignal
    && prev.shellRevealed === next.shellRevealed
}

export function PromptBar(props: PromptBarProps) {
  const carry = useCarryAgent()
  const compact = useCompact()
  const desk = activeDesk(props.state)
  const phoneHome = compact && !desk.windows.some(frame => frame.id === desk.focusedWindowId && !frame.minimized)
  const carried = !phoneHome && carry?.carried?.focused ? carry.carried.target : null
  const carriedKey = carried ? `${carried.kernelId}\0${carried.sessionId}\0${carried.agentId}` : ""
  const contextKey = promptStateSignature(props.state)
  const creatingKey = creatingRoomSignature(shellCreatingRoom(props.state))
  const [manualHeights, setManualHeights] = useState<ReadonlyMap<string, number>>(() => new Map())
  const windowKey = desk.focusedWindowId ? `window:${desk.id}:${desk.focusedWindowId}` : `desk:${desk.id}`
  const currentShell = useRef(props.state)
  currentShell.current = props.state
  const deskWindowKey = useRef(windowKey)
  deskWindowKey.current = windowKey
  return (
    <PromptBarInner
      {...props}
      key={props.principal}
      currentShell={currentShell}
      contextKey={contextKey}
      creatingKey={creatingKey}
      carriedKey={carriedKey}
      shellPersonPicks={props.shellPerson.current.picks}
      heightWindowKey={manualHeights.size > 0 ? windowKey : ""}
      deskWindowKey={deskWindowKey}
      manualHeights={manualHeights}
      setManualHeights={setManualHeights}
    />
  )
}

export interface PromptWatchedRoom {
  readonly kernelId: KernelId
  readonly sessionId: string
}

/** Narrow signature of only the rooms watched by `PromptBarInner` (phase, existence, title, projectId). */
export function promptRoomsSignature(rooms: ReturnType<Navigator["rooms"]["get"]>, watched: readonly PromptWatchedRoom[]): string {
  if (watched.length === 0) return ""
  const parts: string[] = []
  for (let i = 0; i < watched.length; i++) {
    const scope = watched[i]!
    const listed = roomsOf(rooms, scope.kernelId)
    const match = listed.rooms.find(candidate => candidate.id === scope.sessionId)
    parts.push(
      match
        ? `${scope.kernelId}\x1f${scope.sessionId}\x1f${listed.phase.state}\x1f1\x1f${match.title}\x1f${match.projectId ?? ""}`
        : `${scope.kernelId}\x1f${scope.sessionId}\x1f${listed.phase.state}\x1f0`,
    )
  }
  return parts.join("\x1e")
}

/** Narrow signature of only the room agent slices watched by `PromptBarInner`. */
export function promptAgentsSignature(agents: ReturnType<Navigator["agents"]["get"]>, watched: readonly PromptWatchedRoom[]): string {
  if (watched.length === 0) return ""
  const parts: string[] = []
  for (let i = 0; i < watched.length; i++) {
    const scope = watched[i]!
    const list = agents[scope.kernelId]?.[scope.sessionId]
    if (!list) {
      parts.push(`${scope.kernelId}\x1f${scope.sessionId}\x1f-`)
      continue
    }
    const items: string[] = []
    for (let j = 0; j < list.length; j++) {
      const a = list[j]!
      const loc = a.location ? `${a.location.kind}:${a.location.label}` : ""
      items.push(`${a.id}\x1d${a.hidden ? 1 : 0}\x1d${a.working ? 1 : 0}\x1d${a.name}\x1d${a.provider ?? ""}\x1d${loc}`)
    }
    parts.push(`${scope.kernelId}\x1f${scope.sessionId}\x1f${items.join("\x1c")}`)
  }
  return parts.join("\x1e")
}

const PromptBarInner = memo(function PromptBarInner({ machineContributions, assistants = [], assistantFocus: frontAssistant, exposed, lockKernel, shellPerson, shellPersonPicks, canEnsureDefaultAssistant, onEnsureDefaultAssistant, onAssistantPromptSubmitted, navigator, state, storage, principal, openRoom, creation, registerCancelMachine, request, capture, notes, notify, getFiles, dictationRecorder, voicePlayer, voiceAudioDriver, openDictationSettings, openAccounts, openMachines, unlockedTalk = null, unlockedTalkSurfaceKey, desktopPromptHidden = false, desktopPromptHidePending = false, desktopPromptWantsHidden = false, onDesktopPromptKeptShownChange, promptActiveForWidenRef, onDesktopPromptHiddenChange, desktopPromptControlRef, desktopQuestionSignal = "", shellRevealed = true, currentShell, deskWindowKey, manualHeights, setManualHeights }: PromptBarInnerProps) {
  const [panel, setPanel] = useState<"newRoom" | "plus" | "dictation" | "usage" | null>(null)
  // The Room just created and its first agent are known before the Navigator lists them.
  const [opening, setOpening] = useState<(AgentRef & { readonly title: string }) | null>(null)
  // Row 3026: prompts sent to the very first Assistant before ensure_default creates an agent id stay visible from millisecond 0.
  const [unanchoredPending, setUnanchoredPending] = useState<readonly { readonly id: string; readonly text: string; readonly attachments: readonly PromptAttachment[]; readonly attachmentSizes?: Readonly<Record<string, number>> }[]>([])
  const addUnanchoredPending = (text: string, attachments: readonly PromptAttachment[], attachmentSizes?: Readonly<Record<string, number>>): string => {
    const id = `starting-${crypto.randomUUID()}`
    setUnanchoredPending(rows => [...rows, { id, text, attachments, ...(attachmentSizes ? { attachmentSizes } : {}) }])
    return id
  }
  const clearUnanchoredPending = (pendingId: string) => {
    setUnanchoredPending(rows => rows.some(row => row.id === pendingId) ? rows.filter(row => row.id !== pendingId) : rows)
  }
  const carry = useCarryAgent()
  const compact = useCompact()
  const desk = activeDesk(state)
  const pending = shellCreatingRoom(state)
  const selectedMachine = useSelectedMachine().kernel?.id ?? null
  const prevSelectedMachine = useRef<KernelId | null>(selectedMachine)
  const [promptFocused, setPromptFocused] = useState(false)
  // Row 2437: keep the phone prompt bar expanded after dictating into a closed bar so the whole sentence stays readable without popping up the keyboard.
  const [dictatedDraftId, setDictatedDraftId] = useState<string | null>(null)
  const composerId = useId()
  const [resizingPrompt, setResizingPrompt] = useState(false)
  const drafts = useRef(new Map<string, PromptDraft>())
  // Row 3036: client-side File handles for large attachments waiting to upload via WriteKernelFile on send.
  const uploadFiles = useRef(new Map<string, File>())
  useEffect(() => () => { uploadFiles.current.clear() }, [])
  const sizesForAttachments = (attachments: readonly PromptAttachment[]): Record<string, number> => {
    const sizes: Record<string, number> = {}
    for (const attachment of attachments) {
      const file = uploadFiles.current.get(attachment.url)
      if (file) sizes[attachment.url] = file.size
    }
    return sizes
  }
  const releaseUploadFileIfUnused = (url: string) => {
    for (const draft of drafts.current.values()) {
      if (draft.attachments.some(attachment => attachment.url === url)) return
    }
    uploadFiles.current.delete(url)
  }
  const loading = useRef(new Set<string>())
  const attachmentLoads = useRef<PromptAttachmentLoads | null>(null)
  attachmentLoads.current ??= new PromptAttachmentLoads()
  // A New Room created while files are still being read takes the draft with it; the files follow it there.
  const moved = useRef(new Map<string, string>())
  const draftKeyNow = (key: string) => { let at = key; while (moved.current.has(at)) at = moved.current.get(at)!; return at }
  // Follow-ups keep their order within a destination; another kernel or agent never waits for that link.
  const sends = useRef(new Map<string, Promise<unknown>>())
  const dictationActiveRef = useRef(false)
  const recipientState = useRef<RecipientState>({ ...noRecipient, fixed: false })
  const directoryState = useSyncExternalStore(navigator.directoryPhase.subscribe, () => navigator.directoryPhase.get().state)
  const directory = useMemo(() => ({ state: directoryState }), [directoryState])
  const kernelsSig = useSyncExternalStore(navigator.kernels.subscribe, () => promptKernelsSignature(navigator.kernels.get()))
  const kernels = useMemo(() => { void kernelsSig; return navigator.kernels.get() }, [navigator, kernelsSig])
  const supportsInitialAssistant = (canEnsureDefaultAssistant ?? (onEnsureDefaultAssistant !== undefined)) && onEnsureDefaultAssistant !== undefined
  const deskMachine = selectedMachine ?? listedKernelIds(kernels)[0] ?? null
  const recipientLive: RecipientLive = {
    defaultOn: () => defaultAssistantOf(assistants),
    canEnsure: supportsInitialAssistant,
  }
  const phoneHome = compact && !desk.windows.some(frame => frame.id === desk.focusedWindowId && !frame.minimized)
  const phoneFocus = usePhoneFocus(lockKernel)
  const [savedFocus, setFocus] = useState(() => storage.read(focusKey(principal)))
  // A new page has made no choice. Adopt the phone's focus once its own list arrives.
  const reported = savedFocus === undefined && phoneFocus.unlocked && phoneFocus.phone && phoneFocus.reported && !phoneFocus.reported.follows_default
    ? { kernelId: (phoneFocus.reported.kernel_id as KernelId | undefined) ?? phoneFocus.phone, sessionId: phoneFocus.reported.session_id, agentId: phoneFocus.reported.agent_id } : null
  const phoneAssistant = reported && assistants.find(row => matchesAssistantAgent(row, reported))
  const focus: PromptFocus | null = savedFocus ?? (phoneAssistant ? { kind: "assistant", key: assistantKey(phoneAssistant) }
    : reported ? { kind: "room", agent: reported } : null)
  const front = exposed ? { window: null, carried: null, explicit: null } : shellPromptContext(state)
  const frontRoom = front.window?.kind === "room" ? front.window : null
  const roomFocus = focus?.kind === "room" ? focus.agent : null
  const assistantKeyToWatch = frontAssistant?.key ?? (focus?.kind === "assistant" ? focus.key : null)
  const focusedRow = assistantKeyToWatch ? assistants.find(row => assistantKey(row) === assistantKeyToWatch) : null
  const carriedTarget = !phoneHome && carry?.carried?.focused ? carry.carried.target : null
  const watchedRooms: PromptWatchedRoom[] = []
  const addWatchedRoom = (kernelId: KernelId | null | undefined, sessionId: string | null | undefined) => {
    if (!kernelId || !sessionId) return
    if (!watchedRooms.some(item => item.kernelId === kernelId && item.sessionId === sessionId)) watchedRooms.push({ kernelId, sessionId })
  }
  if (front.window?.kind === "room" || front.window?.kind === "workflow") addWatchedRoom(front.window.room.kernelId, front.window.room.sessionId)
  if (roomFocus) addWatchedRoom(roomFocus.kernelId, roomFocus.sessionId)
  if (carriedTarget) addWatchedRoom(carriedTarget.kernelId, carriedTarget.sessionId)
  if (opening) addWatchedRoom(opening.kernelId, opening.sessionId)
  const priorRecipient = recipientState.current.recipient
  if (priorRecipient.kind === "shell" && priorRecipient.pin && (priorRecipient.pin.kind === "agent" || priorRecipient.pin.kind === "roomDefault")) {
    addWatchedRoom(priorRecipient.pin.agent.kernelId, priorRecipient.pin.agent.sessionId)
  } else if (priorRecipient.kind === "shell" && priorRecipient.pin?.kind === "workflowNode") {
    addWatchedRoom(priorRecipient.pin.node.kernelId, priorRecipient.pin.node.sessionId)
  } else if (priorRecipient.kind === "assistant") {
    const priorRow = assistants.find(candidate => assistantKey(candidate) === priorRecipient.key)
    addWatchedRoom(priorRow?.kernel_id, priorRow?.session_id)
  }
  if (focusedRow) addWatchedRoom(focusedRow.kernel_id, focusedRow.session_id)
  const deskDefaultAssistant = recipientLive.defaultOn(deskMachine)
  if (deskDefaultAssistant) addWatchedRoom(deskDefaultAssistant.kernel_id, deskDefaultAssistant.session_id)
  const unresolvedAssistantKey = assistantKeyToWatch && !focusedRow
    ? assistantKeyToWatch
    : priorRecipient.kind === "assistant" && !assistants.some(candidate => assistantKey(candidate) === priorRecipient.key)
      ? priorRecipient.key
      : null
  const unresolvedAssistantKernelId = unresolvedAssistantKey ? assistantKeyKernelId(unresolvedAssistantKey) : null
  const unresolvedAssistantRoomsPhase = useSyncExternalStore(
    unresolvedAssistantKernelId ? navigator.rooms.subscribe : noopSubscribe,
    () => unresolvedAssistantKernelId ? roomsOf(navigator.rooms.get(), unresolvedAssistantKernelId).phase.state : "",
  )
  const roomsSig = useSyncExternalStore(navigator.rooms.subscribe, () => promptRoomsSignature(navigator.rooms.get(), watchedRooms))
  const rooms = useMemo(() => { void roomsSig; void unresolvedAssistantRoomsPhase; return navigator.rooms.get() }, [navigator, roomsSig, unresolvedAssistantRoomsPhase])
  const agentsSig = useSyncExternalStore(navigator.agents.subscribe, () => promptAgentsSignature(navigator.agents.get(), watchedRooms))
  const agents = useMemo(() => { void agentsSig; return navigator.agents.get() }, [navigator, agentsSig])
  const deletesSig = useSyncExternalStore(
    navigator.prompts?.pendingDeletes?.subscribe ?? noopSubscribe,
    () => (navigator.prompts?.pendingDeletes?.get() ?? []).map(row => `${row.agent.kernelId}\0${row.agent.sessionId}\0${row.agent.agentId}\0${row.sent ? 1 : 0}`).join("\n"),
  )
  void deletesSig
  // Every row this composer has seen listed: a listed key that goes missing was removed, and keeps its draft's identity.
  const listedRows = useRef(new Map<string, PersonAssistantRow>())
  for (const row of assistants) listedRows.current.set(assistantKey(row), row)
  const hasAssistantDraft = (key: string): boolean => {
    const row = listedRows.current.get(key)
    if (!row) return false
    const id = assistantDraftId(row)
    const held = drafts.current.get(id) ?? readPromptDraft(storage, principal, id)
    return Boolean(held.text.trim() || held.attachments.length || loading.current.has(id) || sends.current.has(id))
  }
  const removedNow = (agentRef: AgentRef) => Boolean(navigator.prompts?.removedNow?.(agentRef))
  const visibleAgents = frontRoom && roomAgentsOf(frontRoom.room)
  // An empty Room has no selection of its own. Loading and hidden agents still explain why Send must wait.
  const emptyRoom = Array.isArray(visibleAgents) && visibleAgents.length === 0
  const assistantKeyInFocus = !frontRoom || emptyRoom || frontAssistant ? assistantKeyToWatch : null
  const assistantGone = assistantKeyInFocus && !focusedRow && pendingAssistantState(assistantKeyInFocus, directory.state, kernels, rooms) === "gone"
  // Keep a removed assistant in front when its unsent draft still waits there; an empty composer clears to the default.
  const keepRemovedFrontAssistant = Boolean(frontAssistant && assistantGone && hasAssistantDraft(frontAssistant.key))
  const assistantFocus = assistantKeyInFocus && (!assistantGone || keepRemovedFrontAssistant) ? { key: assistantKeyInFocus, row: focusedRow ?? null } : null
  const focusedAgents = roomFocus ? roomAgentsOf(roomFocus) : undefined
  const roomGoneNow = roomFocus && (removedNow(roomFocus) || focusedAgents === "gone" ||
    Array.isArray(focusedAgents) && !focusedAgents.includes(roomFocus.agentId))
  // Stop addressing a pending deletion immediately, but allow Undo to restore focus even behind another window.
  const canUndoFocus = roomGoneNow && navigator.prompts.pendingDeletes.get().some(({ agent, sent }) =>
    !sent && agent.kernelId === roomFocus.kernelId && agent.sessionId === roomFocus.sessionId && agent.agentId === roomFocus.agentId)
  const keptAgent = !pending && !frontAssistant && (!frontRoom || emptyRoom) && front.window?.kind !== "workflow" && !roomGoneNow ? roomFocus : null
  let targetWindow = front.window
  if (keptAgent || (frontAssistant && assistantGone && !keepRemovedFrontAssistant)) targetWindow = null
  else if (frontRoom) {
    const { room, activeAgentId } = frontRoom
    if (emptyRoom) {
      targetWindow = supportsInitialAssistant || deskDefaultAssistant ? null : { ...frontRoom, activeAgentId: null }
    } else if (activeAgentId && removedNow({ ...room, agentId: activeAgentId })) {
      targetWindow = { ...frontRoom, activeAgentId: null }
    } else if ((activeAgentId && Array.isArray(visibleAgents) && !visibleAgents.includes(activeAgentId) && !opening)
      || (roomGoneNow && room.kernelId === roomFocus.kernelId && room.sessionId === roomFocus.sessionId)) {
      targetWindow = null
    }
  }
  const resolvedTarget = resolvePromptTarget({ ...front, carried: carriedTarget, window: targetWindow, remembered: keptAgent }, roomAgentsOf)
  function roomAgentsOf(room: { readonly kernelId: KernelId; readonly sessionId: string }) {
      const present = agents[room.kernelId]?.[room.sessionId]
        ?.filter(agent => !removedNow({ kernelId: room.kernelId, sessionId: room.sessionId, agentId: agent.id }))
      const listed = present?.filter(agent => !agent.hidden).map(agent => agent.id)
      if (listed) return !present?.length || listed.length ? listed : present.length === 1 ? "one hidden" : "hidden"
    const kernel = kernels.byId[room.kernelId]
    const reachable = kernel ? kernelIsListed(kernel) : false
    if (opening && opening.kernelId === room.kernelId && opening.sessionId === room.sessionId) return reachable ? [opening.agentId] : undefined
    // Until the kernel list and the kernel's first Room list arrive, a restored Room is loading, not offline.
    if (directory.state === "loading" || (reachable && roomsOf(rooms, room.kernelId).phase.state === "loading")) return "loading"
    // A kernel that listed its Rooms without this one no longer has it (deleted or archived).
    return reachable && roomsOf(rooms, room.kernelId).phase.state === "ready" ? "gone" : undefined
  }
  // Row 1135: the draft owns its recipient (composer-recipient.ts). What is in front changes when the person moves (a
  // window, tab, pane, node, desk, the floating assistant, Start, the machine chip) or when the shell takes away the windows
  // of a Room removed elsewhere. The second never chooses: the pinned Room's draft holds, said removed, until what is in
  // front changes with the person's own input in the shell, or the person picks a Room or an assistant (`shellPerson`). So
  // does a touched desk draft when only the desk's machine changes: without a pick, a reconnect changes the machine the
  // desk falls back to. The New Room dialog shows its own draft and leaves the recipient alone.
  const newRoomPanel = panel === "newRoom"
  const recipientFocus: RecipientFocus = pending === null && assistantFocus
    ? { kind: "assistant", key: assistantFocus.key, row: assistantFocus.row }
    : { kind: "shell", target: resolvedTarget, unfocusedDesk: pending === null && resolvedTarget.kind === "newRoom", machine: deskMachine }
  // Gone: its machine listed it before and lists its Rooms without it now (a Room just created, not listed yet, is not).
  const seenRooms = useRef(new Set<string>())
  const roomGone = (pin: PromptTarget) => {
    if (pin.kind !== "agent" && pin.kind !== "roomDefault") return false
    if (pin.kind === "agent" && removedNow(pin.agent)) return true
    const key = `${pin.agent.kernelId}/${pin.agent.sessionId}`, listed = roomsOf(rooms, pin.agent.kernelId)
    if (listed.rooms.some(room => room.id === pin.agent.sessionId)) { seenRooms.current.add(key); return false }
    return seenRooms.current.has(key) && listed.phase.state === "ready"
  }
  const hasPinnedRoomDraft = (pin: PromptTarget): boolean => {
    if (dictationActiveRef.current) return true
    const key = promptDraftId(pin)
    // A file still being read or a prompt on its way is a draft too: the file, or the refused prompt, comes back into it.
    if (loading.current.has(key) || sends.current.has(key)) return true
    const draft = drafts.current.get(key) ?? readPromptDraft(storage, principal, key)
    return draft.text.trim().length > 0 || draft.attachments.length > 0
  }
  const inFront = `${recipientFocus.kind === "assistant" ? recipientFocus.key : recipientFocus.unfocusedDesk ? `desk:${deskMachine}` : promptDraftId(resolvedTarget)}/${pending?.id}`
  const lastInFront = useRef<string | null>(null), holding = useRef(false), seenPicks = useRef(0), seenCreating = useRef(new Set<string>())
  if (!newRoomPanel) {
    const { recipient: before, fixed } = recipientState.current, last = lastInFront.current, person = shellPerson.current
    // A Room the person just started making here comes in front as their own move. A creating Room brought forward again
    // (by a removal closing the window over it) is not, nor is its landing.
    const changed = last !== null && last !== inFront, picked = person.picks !== seenPicks.current || !!pending && !seenCreating.current.has(pending.id)
    seenPicks.current = person.picks
    if (pending) seenCreating.current.add(pending.id)
    // Only hold a removed Room when it has an unsent draft (Row 1135); an empty composer follows the closed window back to the desk (Row 1657).
    if (changed && fixed && before.kind === "assistant" && before.row && assistantGone && hasAssistantDraft(before.key)) holding.current = true
    if (changed && fixed && before.kind === "shell" && before.pin && roomGone(before.pin) && hasPinnedRoomDraft(before.pin)) holding.current = true
    const keepTouchedDraft = fixed && last !== null && inFront.startsWith("desk:") && (last.startsWith("desk:") || before.kind === "shell" && before.pin?.kind === "agent" && before.pin.source === "remembered" && (!roomGone(before.pin) || hasPinnedRoomDraft(before.pin)))
    const moved = picked || changed && (person.acting || !holding.current && !keepTouchedDraft)
    if (moved) holding.current = false
    recipientState.current = stepRecipient(recipientState.current, { kind: moved ? "navigated" : "listsChanged", focus: recipientFocus, live: recipientLive })
    lastInFront.current = inFront
  }
  const touchRecipient = () => { recipientState.current = stepRecipient(recipientState.current, { kind: "touched" }) }
  const recipient = recipientState.current.recipient
  // The machine the first-assistant draft was last written for: its words belong to that machine's default assistant.
  const initialMachine = useRef<KernelId | null>(null)
  if (recipient.kind === "initialAssistant") initialMachine.current = recipient.kernelId
  // The New Room dialog and a Room being created show their own draft; the recipient waits behind them. Not while a removed
  // Room's draft holds: a creating Room in front then is what the removal left, and the held draft stays.
  const creating = holding.current ? null : pending
  const pendingAssistantKey = !newRoomPanel && !creating && recipient.kind === "assistant" && !recipient.row
    && !listedRows.current.has(recipient.key)
    && !assistants.some(candidate => assistantKey(candidate) === recipient.key)
    ? recipient.key
    : null
  const rawPendingAssistantState = pendingAssistantKey
    ? pendingAssistantState(pendingAssistantKey, directory.state, kernels, rooms)
    : null
  const pendingAssistantStillLoading = useStillLoading(rawPendingAssistantState === "loading", pendingAssistantKey ?? "")
  const assistantStatus = (key: string): PendingAssistantState => {
    const raw = key === pendingAssistantKey && rawPendingAssistantState !== null
      ? rawPendingAssistantState
      : pendingAssistantState(key, directory.state, kernels, rooms)
    return raw === "loading" && key === pendingAssistantKey && !pendingAssistantStillLoading ? "offline" : raw
  }
  const recipientShown = newRoomPanel || creating ? null : recipientView(recipient, assistants, listedRows.current,
    roomGone, resolvedTarget, assistantStatus)
  const activeAssistant = recipientShown?.kind === "assistant" ? recipientShown.row : null
  // Removed, unavailable, or not listed yet by its machine (pending): the recipient holds its draft, and Send waits.
  const heldAssistant = recipientShown?.kind === "removed" || recipientShown?.kind === "pending" || recipientShown?.kind === "unavailable" ? recipientShown : null
  const removedRoom = recipientShown?.kind === "shell" && recipientShown.gone
  const firstDefaultAssistantMode = recipientShown?.kind === "initialAssistant" && onEnsureDefaultAssistant !== undefined
  const promptWindowKeyNow = () => panel === "newRoom"
    ? "panel:newRoom"
    : assistantFocus ? `assistant:${assistantFocus.key}` : deskWindowKey.current
  // Read when used: the composer does not re-render for every window switch.
  const promptWindowKeyRef = useRef(promptWindowKeyNow)
  promptWindowKeyRef.current = promptWindowKeyNow
  const manualHeight = manualHeights.get(promptWindowKeyNow()) ?? null
  const setPromptManualHeight = useCallback((key: string, nextHeight: number | null) => {
    setManualHeights(prev => {
      if (nextHeight === null) {
        if (!prev.has(key)) return prev
        const next = new Map(prev)
        next.delete(key)
        return next
      }
      if (prev.get(key) === nextHeight) return prev
      const next = new Map(prev)
      next.set(key, nextHeight)
      return next
    })
  }, [])
  const resetPromptHeight = useCallback((key = promptWindowKeyRef.current()) => {
    setPromptManualHeight(key, null)
  }, [setPromptManualHeight])
  const resizeCleanupRef = useRef<(() => void) | null>(null)
  useEffect(() => () => { resizeCleanupRef.current?.(); resizeCleanupRef.current = null }, [])
  const target: PromptTarget = activeAssistant
    ? activeAssistant.session_id && activeAssistant.agent_id
      ? { kind: "agent", agent: { kernelId: activeAssistant.kernel_id, sessionId: activeAssistant.session_id, agentId: activeAssistant.agent_id }, source: "explicit" }
      : { kind: "none", reason: `Ask ${activeAssistant.name}…` }
    : heldAssistant ? { kind: "none", reason: heldAssistant.kind === "removed" ? REMOVED_ASSISTANT_LINE : heldAssistant.kind === "unavailable" ? UNAVAILABLE_ASSISTANT_LINE : "Loading…" }
    : recipientShown?.kind === "initialAssistant" ? { kind: "newRoom", kernelId: recipientShown.kernelId }
    : recipientShown?.kind === "shell" ? recipientShown.target : resolvedTarget
  const composerTargetId = activeAssistant
    ? `assistant:${assistantKey(activeAssistant)}`
    : recipient.kind === "assistant"
      ? `assistant:${recipient.key}`
      : target.kind === "agent" || target.kind === "roomDefault"
        ? `agent:${target.agent.kernelId}/${target.agent.sessionId}/${target.agent.agentId}`
        : target.kind === "workflowNode"
          ? `workflow:${target.node.kernelId}/${target.node.sessionId}/${target.node.workflowId}/${target.node.nodeId}`
          : ""
  const deskAssistantFallback = !newRoomPanel && !creating && recipient.kind === "shell" && recipient.pin === null && target.kind === "newRoom" && (supportsInitialAssistant || recipientLive.defaultOn(target.kernelId ?? selectedMachine ?? listedKernelIds(kernels)[0] ?? null) !== null)
  // A removed Room keeps its draft under the Room's own id.
  const draftTarget = recipientShown?.kind === "shell" && recipientShown.pin || target
  const assistantForAgent = (candidate: AgentRef): PersonAssistantRow | null =>
    assistants.find(row => matchesAssistantAgent(row, candidate))
    ?? [...listedRows.current.values()].find(row => matchesAssistantAgent(row, candidate))
    ?? null
  const roomAgent = !frontAssistant && frontRoom && (resolvedTarget.kind === "agent" || resolvedTarget.kind === "roomDefault") ? resolvedTarget.agent : null
  useLayoutEffect(() => {
    const next: PromptFocus | null = frontAssistant && !assistantGone ? { kind: "assistant", key: frontAssistant.key }
      : roomAgent ? { kind: "room", agent: roomAgent }
      : (roomGoneNow && !canUndoFocus) || assistantGone ? null : focus
    if (next === savedFocus || !next && !focus || next?.kind === "assistant" && savedFocus?.kind === "assistant" && next.key === savedFocus.key
      || next?.kind === "room" && savedFocus?.kind === "room" && next.agent.kernelId === savedFocus.agent.kernelId &&
      next.agent.sessionId === savedFocus.agent.sessionId && next.agent.agentId === savedFocus.agent.agentId) return
    setFocus(next)
    const result = storage.write(focusKey(principal), next)
    if (!result.saved) reportUiError("prompt.focus", result.reason)
  }, [storage, principal, frontAssistant, assistantGone, roomAgent, roomGoneNow, canUndoFocus, focus, savedFocus])
  // A New Room starts on the selected machine in the top-bar chip; switching the chip retargets the prompt bar to it.
  const [savedRoomSelection, setNewRoomSelection] = useState<NewRoomPromptSelection>(() => ({ kernel: null, picks: readNewRoomPicks(storage, principal).picks ?? {} }))
  useEffect(() => {
    if (selectedMachine === prevSelectedMachine.current) return
    const previous = prevSelectedMachine.current
    prevSelectedMachine.current = selectedMachine
    if (!selectedMachine || previous === null) return
    const remembered = readNewRoomPicks(storage, principal)
    setNewRoomSelection({ kernel: selectedMachine, picks: remembered.on === selectedMachine ? remembered.picks ?? {} : {} })
  }, [selectedMachine, storage, principal])
  const newRoomTargetKernel = target.kind === "newRoom" ? target.kernelId : null
  const [picksRevision, bumpPicksRevision] = useState(0)
  const newRoomSelection = useMemo(() => {
    if (directory.state !== "ready") return savedRoomSelection
    const picksOn = readNewRoomPicks(storage, principal).on
    return listedRoomSelection(savedRoomSelection, listedKernelIds(kernels), newRoomTargetKernel ?? selectedMachine, picksOn)
  }, [directory.state, savedRoomSelection, kernels, newRoomTargetKernel, selectedMachine, storage, principal, picksRevision])
  // New Room has one machine (row 283): the Create Room dialog reports the machine it shows, and the chips follow it.
  // Opened over a focused Room, a refused create is retried on the machine it was set up on, not on the Room's.
  const shownRoomSelection = useRef(newRoomSelection)
  shownRoomSelection.current = newRoomSelection
  const chooseNewRoomMachine = useCallback((kernel: KernelId) => {
    if (shownRoomSelection.current.kernel !== kernel) setNewRoomSelection({ kernel, picks: {} })
  }, [])
  const [triggerMenu, setTriggerMenu] = useState<{ readonly kind: "http" | "schedule" | "notifications"; readonly anchor: HTMLButtonElement } | null>(null)
  // Restored choices when returning to New Room after failed or cancelled managed-machine launches, keyed by draftId so multiple returned drafts stay independently resumable.
  const [returnedMachineDrafts, setReturnedMachineDrafts] = useState<readonly (MachineRoomDraft & { readonly draftId: string })[]>([])
  const returnedMachineDraftsRef = useRef(returnedMachineDrafts)
  returnedMachineDraftsRef.current = returnedMachineDrafts
  const [activeReturnedDraftId, setActiveReturnedDraftId] = useState<string | null>(null)
  // Cloud's offer is read when a machine menu is first needed (the chip pressed, Create Room opened), and refreshed on each re-entry so newly launchable images or capacity appear without reloading.
  const [offerWanted, setOfferWanted] = useState(false)
  const [offerRefresh, setOfferRefresh] = useState(0)
  // An owner with no machine yet has nothing else to start a Room on, so the offer is read at once for them.
  const noMachines = directory.state === "ready" && shownKernelIds(kernels).length === 0
  useEffect(() => {
    if (panel === "newRoom" || noMachines) {
      setOfferWanted(true)
      setOfferRefresh(n => n + 1)
    }
  }, [panel, noMachines])
  const [offer, setOffer] = useState(false)
  const MachinePrompt = machineContributions?.Prompt
  const [sheet, setSheet] = useState<(NewMachineSetup & { readonly draftKey: string }) | null>(null)
  const [retries, setRetries] = useState<readonly (NewRoomRetry & { readonly creatingId: string | null; readonly draftId: string; readonly sendFirstPrompt: boolean })[]>([])
  const retry = retries[0] ?? null
  const [pendingNewRoomSend, setPendingNewRoomSend] = useState<{ readonly key: string; readonly edits: number } | null>(null)
  const providerRegistry = useProviderRegistry()
  const footerLaunchKernel = useMemo(() => {
    if (target.kind !== "newRoom") return null
    const directoryReady = directory.state === "ready"
    let listedIds: readonly KernelId[] | null = null
    const listed = (id: KernelId | null) => {
      if (id === null) return null
      if (!directoryReady) return id
      if (listedIds === null) listedIds = listedKernelIds(kernels)
      return listedIds.includes(id) ? id : null
    }
    return listed(newRoomSelection.kernel) ?? listed(target.kernelId ?? selectedMachine) ?? defaultKernel(kernels)
  }, [target.kind, target.kind === "newRoom" ? target.kernelId : null, directory.state, kernels, newRoomSelection.kernel, selectedMachine])
  const footerKernelLaunch = useSyncExternalStore(
    navigator.launch.subscribe,
    () => (footerLaunchKernel ? launchOf(navigator.launch.get(), footerLaunchKernel) : null),
  )
  const launches = useMemo<LaunchState>(
    () => (footerLaunchKernel && footerKernelLaunch ? { byKernel: { [footerLaunchKernel]: footerKernelLaunch } } : emptyLaunchState),
    [footerLaunchKernel, footerKernelLaunch],
  )
  const footerNewRoom = useMemo(
    () => target.kind === "newRoom" ? resolveFooterNewRoom({ kernels, launches, directoryReady: directory.state === "ready", selection: newRoomSelection, preferred: target.kernelId ?? selectedMachine, now: Date.now() }) : null,
    [target.kind, target.kind === "newRoom" ? target.kernelId : null, kernels, launches, directory.state, newRoomSelection, selectedMachine, providerRegistry],
  )
  const footerReadiness = footerNewRoomReadiness(footerNewRoom, directory.state === "ready", newRoomSelection.picks)
  const activeMachineDraft = activeReturnedDraftId ? returnedMachineDrafts.find(draft => draft.draftId === activeReturnedDraftId) ?? null : null
  const dialogRetry = activeMachineDraft ? null : retry
  const dialogDraftKey = activeMachineDraft?.draftId ?? dialogRetry?.draftId ?? newRoomDraftId
  const id = composerDraftId({ panel, dialogDraftKey, pendingCreatingId: creating?.id ?? null, activeAssistant, heldAssistant, firstDefaultAssistantMode, target: draftTarget })
  const initialAssistantAlias = useRef<string | null>(null)
  const partialAnchor = useRef<{ id: string; start: number; end: number } | null>(null)
  const dictationAnchor = useRef<{ id: string; start: number; end: number } | null>(null)
  const dictatedSelection = useRef<{ id: string; cursor: number; focus?: boolean } | null>(null)
  // The first-assistant draft's alias (its assistant's draft, after the handoff) lasts while the composer shows it.
  if (initialAssistantAlias.current && id !== INITIAL_ASSISTANT_DRAFT_ID && id !== initialAssistantAlias.current) initialAssistantAlias.current = null
  const dictationTarget = initialAssistantAlias.current && id === initialAssistantAlias.current ? INITIAL_ASSISTANT_DRAFT_ID : id
  const agent = target.kind === "agent" || target.kind === "roomDefault" ? target.agent : null
  // Only a local default can be resolved by the phone without the person's other machines.
  const explicitFocus = !!assistantFocus || (recipient.kind === "shell" && !!recipient.pin)
  const followsDefault = !explicitFocus && !!activeAssistant && !!phoneFocus.phone && activeAssistant.kernel_id !== phoneFocus.phone
  const reportedDefault = phoneFocus.reported?.follows_default ? phoneFocus.reported.kernel_id as KernelId | undefined : undefined
  // A provisional first assistant has timestamp zero. It cannot displace an offline default.
  const markedElsewhere = activeAssistant?.is_default && (activeAssistant.default_since_ms ?? 0) > 0 &&
    activeAssistant.kernel_id !== reportedDefault && roomsOf(rooms, activeAssistant.kernel_id).phase.state === "ready"
  const awaitingDefault = !explicitFocus && reportedDefault &&
    (directory.state === "loading" || (!markedElsewhere && roomsOf(rooms, reportedDefault).phase.state !== "ready"))
  const talkFocus = pending || heldAssistant || target.kind === "none" || awaitingDefault ? undefined
    : explicitFocus || followsDefault ? agent ?? undefined : null
  const targetKernelForRestart = agent?.kernelId ?? (target.kind === "workflowNode" ? target.node.kernelId : target.kind === "newRoom" ? target.kernelId ?? selectedMachine : selectedMachine)
  const targetKernelRestarted = useKernelRestarted(navigator, targetKernelForRestart)
  const targetRestarted = targetKernelForRestart ? targetKernelRestarted : localSessionRestarted(Object.values(kernels.byId))
  const { snapshot: usage, refresh: refreshUsage } = useAgentUsage(navigator, agent)
  const context = agentContextView(usage?.context)
  const hasUsage = Boolean(context || usage?.consumption || usage?.alert)
  const room = agent ?? (target.kind === "workflowNode" ? target.node : null)
  const listedKernel = room ? kernels.byId[room.kernelId] : undefined
  // A kernel that is certainly out of reach fails a send at once, with the reason, and keeps the draft. While its link is unknown, opening or being reopened the prompt
  // leaves the Prompt bar and waits in the pane, and goes once the link is up. Connection state is shown by the indicator alone.
  const kernelChangeToken = promptKernelChangeToken(listedKernel)
  const isOpening = opening !== null && room !== null && opening.kernelId === room.kernelId && opening.sessionId === room.sessionId
  const matchedAssistant = activeAssistant ?? (agent ? assistantForAgent(agent) : null)
  const matchedAssistantName = matchedAssistant ? (humanTargetName(matchedAssistant.name) || "Assistant") : ""
  const listedAgent = agent ? agentsOfRoom(agents, agent.kernelId, agent.sessionId).find(a => a.id === agent.agentId) : undefined
  const listedRoom = agent ? roomsOf(rooms, agent.kernelId).rooms.find(candidate => candidate.id === agent.sessionId) : undefined
  const agentDisplayName = matchedAssistant
    ? matchedAssistantName
    : agent
      ? isOpening
        ? humanTargetName(listedAgent?.name)
        : humanTargetName(listedAgent?.name) || humanTargetName(listedRoom?.title) || humanTargetName(agent.agentId)
      : ""
  useTalkWhileLocked(navigator, phoneFocus, talkFocus, agentDisplayName, followsDefault)
  const stopTurn = useStopTurn(navigator, agent)
  const [machineNote, setMachineNote] = useState<string | null>(null)
  // A prompt this client sent makes the agent work at once: the kernel answers it only when the agent's program runs, and its Room list names the turn later still.
  const started = useSyncExternalStore(
    navigator.prompts.pending.subscribe,
    () => agent !== null && navigator.prompts.pending.get().some(row => (row.state === "accepted" || promptStarting([row], agent)) && row.agent.kernelId === agent.kernelId && row.agent.sessionId === agent.sessionId && row.agent.agentId === agent.agentId),
  )
  // Assistant threads are absent from the Room list. Use the same activity as their spinner in every window.
  const reportedWorking = matchedAssistant ? assistantStatusDot(matchedAssistant) === "working" : listedAgent?.working === true
  const working = reportedWorking || started
  const stopSince = useRef<number | null>(null)
  const stopAndReleaseHold = useCallback<typeof stopTurn.stop>((stopTarget, scope, rescoped) => {
    stopSince.current = null
    stopTurn.stop(stopTarget, scope, rescoped)
  }, [stopTurn.stop])
  const stopAsked = useStopConfirmation(storage, agent, agentDisplayName || "this agent", working, stopTurn.ends, stopAndReleaseHold)
  const [, releaseStop] = useState(0)
  const node = target.kind === "workflowNode" ? target.node : null
  const nodeKey = node ? JSON.stringify([node.kernelId, node.sessionId, node.workflowId, node.nodeId]) : null
  const nodeConfiguration = useSyncExternalStore(
    navigator.prompts.configurationChanges.subscribe,
    () => {
      if (!node) return null
      const current = navigator.prompts.configurationChanges.get()
      return current?.kernelId === node.kernelId && current.sessionId === node.sessionId ? current : null
    },
  )
  const nodeRoomPhase = node ? roomsOf(rooms, node.kernelId).phase.state : null
  const [nodeLabel, setNodeLabel] = useState<{ readonly key: string; readonly id: string; readonly name: string; readonly agentId: string | null } | null>(null)
  useEffect(() => {
    if (!node || !node.workflowId || !nodeKey) return
    let current = true
    void navigator.prompts.workflowNodes(node, node.workflowId).then(nodes => {
      const chosen = nodes.find(candidate => candidate.id === node.nodeId)
      if (current && chosen) setNodeLabel({ key: nodeKey, id: chosen.id, name: chosen.name, agentId: chosen.agentId })
    }, error => { if (current && !isKernelAwayMessage(error instanceof Error ? error.message : String(error))) reportUiError("prompt-bar.workflow-nodes", error) })
    return () => { current = false }
  }, [navigator, nodeKey, nodeRoomPhase, kernelChangeToken, nodeConfiguration])
  const nodeAgent = node && nodeLabel?.key === nodeKey && nodeLabel.agentId
    ? agentsOfRoom(agents, node.kernelId, node.sessionId).find(a => a.id === nodeLabel.agentId)
    : undefined
  const name = agentDisplayName || (node ? workflowNodeTargetName(nodeLabel?.key === nodeKey ? nodeLabel : null, nodeAgent?.name) : "")
  useEffect(() => { if (panel !== "plus") setTriggerMenu(null) }, [panel])
  useEffect(() => { if (opening && agents[opening.kernelId]?.[opening.sessionId]) setOpening(null) }, [agents, opening])
  const sendFirstPrompt = useRef(false)
  // Send intent captured per creation draft when Create is pressed so closing an unrelated popup later cannot cancel first-prompt delivery for an already-launching Room.
  const sendFirstPromptByDraft = useRef(new Map<string, boolean>())
  const moveDraftToCreatingRef = useRef<(creatingId: string) => string>(() => "")
  const restoreCreatingDraftRef = useRef<(draftId: string) => void>(() => {})
  const deliverRef = useRef<((target: PromptTarget, prompt: PromptDraft) => Promise<void>) | null>(null)
  const queueRoomCreatedSendRef = useRef<((key: string, agent: AgentRef) => void) | null>(null)
  const [liveMachineRoom, setLiveMachineRoom] = useState<MachineRoomLaunchState | null>(null)
  const machineRoom = liveMachineRoom ?? idleMachineRoom
  const machineRoomOptions: MachineRoomLaunchProps = {
    navigator,
    creation,
    notify,
    onMoveDraftToCreating: creatingId => moveDraftToCreatingRef.current(creatingId),
    onRestoreCreatingDraft: draftId => restoreCreatingDraftRef.current(draftId),
    onOpenNewRoom: (draft, draftKey) => {
      if (draft?.draftId) {
        const retained = { ...draft, draftId: draft.draftId }
        const nextReturned = [...returnedMachineDraftsRef.current.filter(item => item.draftId !== retained.draftId), retained]
        returnedMachineDraftsRef.current = nextReturned
        setReturnedMachineDrafts(nextReturned)
        setActiveReturnedDraftId(retained.draftId)
      } else if (draftKey !== undefined) {
        setActiveReturnedDraftId(returnedMachineDraftsRef.current.some(item => item.draftId === draftKey) ? draftKey : null)
      } else if (returnedMachineDraftsRef.current.length === 0) {
        setActiveReturnedDraftId(null)
      }
      setPanel("newRoom")
    },
    onCloseNewRoom: () => { setPanel(null); setSheet(null) },
    onOpenSheetForVault: draft => { setSheet({ draftKey: draft.draftId ?? newRoomDraftId, kernel: draft.kernel, projectId: draft.picks.project?.startsWith("existing:") ? draft.picks.project.slice("existing:".length) : null, alias: draft.alias, agentName: draft.agentName, picks: draft.picks }) },
    onRoomCreated: (kernelId, options, agent, _draft, draftId, creatingId, loginsStaying) => {
      handleMachineRoomCreated({
        kernelId, options, agent, draftId, creatingId, loginsStaying,
        storage, principal, drafts: drafts.current, loading: loading.current, moved: moved.current,
        rememberedCreations: rememberedCreations.current, attachmentLoads: attachmentLoads.current!,
        draftKeyNow, returnedMachineDraftsRef, setReturnedMachineDrafts, setActiveReturnedDraftId,
        setNewRoomSelection, setOpening, creation, kernels, notify,
        sendFirstPromptByDraft: sendFirstPromptByDraft.current, put,
        queueRoomCreatedSend: queueRoomCreatedSendRef.current, deliver: deliverRef.current,
      })
    },
  }
  useEffect(() => {
    registerCancelMachine?.(machineRoom.cancelMachineRoom)
    return () => registerCancelMachine?.(null)
  }, [registerCancelMachine, machineRoom.cancelMachineRoom])
  const sendLatest = useRef<(options?: { readonly onDraftCaptured?: () => void; readonly overrideDraft?: PromptDraft; readonly preserveDraft?: boolean }) => Promise<void>>(async () => {})
  const draftEdits = useRef(new Map<string, number>())
  // Refused sends already visible in the draft keep a separate copy until a draft write succeeds.
  const restored = useRef(new Map<string, Set<string>>())
  // The draft's edit count right after a refused send was put back, so a second refusal can tell that text from the person's.
  const restoredAt = useRef(new Map<string, number>())
  // An edited picture keeps its undo history while its tile is in some draft; the history holds full-size canvases.
  const editedVersions = useRef<ScreenshotVersions | null>(null)
  useEffect(() => () => editedVersions.current?.clear(), [])
  // Sends that had not left for their kernel when the page went away are drafts again, before any draft is read.
  const [recovering] = useState(() => new Set(recoverUnsentPrompts(storage, principal)))
  // Synchronous target reads avoid copying the previous target's draft into the new one during an effect.
  const current = drafts.current.get(id) ?? readPromptDraft(storage, principal, id)
  const [revision, redraw] = useState(0)
  const input = useRef<HTMLTextAreaElement | null>(null)
  const [phoneSheetOpen, setPhoneSheetOpen] = useState(false)
  const promptBox = useRef<HTMLDivElement | null>(null)
  const pointerInPromptBox = useRef(false)
  const pointerReleaseTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const clearPointerRelease = useCallback(() => {
    if (pointerReleaseTimer.current !== null) { clearTimeout(pointerReleaseTimer.current); pointerReleaseTimer.current = null }
  }, [])
  const releasePromptPointer = useCallback(() => {
    clearPointerRelease()
    if (!pointerInPromptBox.current) return
    pointerInPromptBox.current = false
    const box = promptBox.current
    if (box && !box.contains(box.ownerDocument.activeElement)) setPromptFocused(false)
  }, [clearPointerRelease])
  useEffect(() => {
    const doc = promptBox.current?.ownerDocument
    if (!doc) return
    const onPointerEnd = (event: Event) => {
      if (!pointerInPromptBox.current) return
      const box = promptBox.current
      if (event.type === "pointercancel" || !box?.contains(event.target as Node | null)) { releasePromptPointer(); return }
      clearPointerRelease()
      pointerReleaseTimer.current = setTimeout(releasePromptPointer, 0)
    }
    doc.addEventListener("pointerup", onPointerEnd, { capture: true, passive: true })
    doc.addEventListener("mouseup", onPointerEnd, { capture: true, passive: true })
    doc.addEventListener("pointercancel", onPointerEnd, { capture: true, passive: true })
    return () => {
      clearPointerRelease()
      doc.removeEventListener("pointerup", onPointerEnd, true)
      doc.removeEventListener("mouseup", onPointerEnd, true)
      doc.removeEventListener("pointercancel", onPointerEnd, true)
    }
  }, [clearPointerRelease, releasePromptPointer])
  const [keyboardFocus, setKeyboardFocus] = useState(false)
  useEffect(() => { if (input.current) watchInputModality(input.current.ownerDocument) }, [])
  const microphone = useRef<HTMLButtonElement | null>(null)
  const plus = useRef<HTMLButtonElement>(null)
  const plusMenu = useRef<HTMLDivElement>(null)
  // A slash opens the menu while the person is typing: the keys that follow still belong to the field, and Escape returns focus there.
  const [plusOrigin, setPlusOrigin] = useState<"button" | "slash">("button")
  useEffect(() => { if (panel !== "plus") setPlusOrigin("button") }, [panel])
  const unlockedTalkRunning = Boolean(unlockedTalk && isUnlockedTalkRunning(unlockedTalk.talk.state))
  const [stoppingUnlockedTalk, setStoppingUnlockedTalk] = useState(false)
  const stoppingUnlockedTalkRef = useRef(false)
  const unlockedTalkProblem = unlockedTalk && !(unlockedTalk.talk.state === "nothing_heard" && stoppingUnlockedTalk)
    && !(unlockedTalk.talk.state === "failed" && unlockedTalk.talk.answer?.trim())
    ? unlockedTalkProblemText(unlockedTalk.talk.state)
    : null
  const fileInput = useRef<HTMLInputElement | null>(null)
  const phone = usePhonePrompt(storage, principal, unlockedTalkRunning || unlockedTalkProblem !== null)
  const focusWhenShown = useRef(false)
  const talkWhenShown = useRef(false)
  const startTalkRef = useRef<() => void>(() => {})
  const desktopHiddenPendingRef = useRef(false)
  useEffect(() => {
    const bar = phone.bar.current
    if (!bar) return
    const unfold = () => {
      flushSync(() => {
        phone.fold(false)
        if (desktopHiddenPendingRef.current) markPromptUsedRef.current()
      })
      input.current?.focus()
    }
    const startTalk = () => {
      if (desktopHiddenPendingRef.current) flushSync(() => markPromptUsedRef.current())
      if (phone.folded) {
        if (!phone.active) focusWhenShown.current = true
        talkWhenShown.current = true
        phone.fold(false)
      } else {
        if (phone.active) input.current?.blur()
        else input.current?.focus()
        startTalkRef.current()
      }
    }
    bar.addEventListener(unfoldPromptEvent, unfold)
    bar.addEventListener(startTalkEvent, startTalk)
    return () => {
      bar.removeEventListener(unfoldPromptEvent, unfold)
      bar.removeEventListener(startTalkEvent, startTalk)
    }
  }, [phone])
  useLayoutEffect(() => {
    if (phone.folded) return
    if (focusWhenShown.current) {
      focusWhenShown.current = false
      input.current?.focus()
    }
    if (talkWhenShown.current) {
      talkWhenShown.current = false
      if (phone.active) input.current?.blur()
      startTalkRef.current()
    }
  }, [phone.folded, phone.active])
  const [history, setHistory] = useState<readonly string[]>(() => storage.read(promptHistoryKey(principal)) ?? [])
  const [storageUnavailable, setStorageUnavailable] = useState(false)
  // Sends finish one after another, each after renders that may not have happened yet: each adds to the latest list, not to its own.
  const latestHistory = useRef(history)
  const historyIndex = useRef(-1)
  const historyDraft = useRef("")
  // Row 3024 + Row 3036: keep only the check "is there a big file in this draft?" on cold load; IndexedDB code loads lazily.
  const blobOwner = useRef({})
  const sendingBlobs = useRef(new Set<string>())
  const hasIdb = () => typeof indexedDB !== "undefined"
  const withBlobs = (fn: (m: typeof import("./prompt-draft-blobs.js")) => unknown) => { void loadDraftBlobs().then(fn).catch(() => {}) }
  const blobCtx = (key: string) => ({
    owner: blobOwner.current, storage, principal, key, activeDraftId: id, drafts: drafts.current, uploadFiles: uploadFiles.current, restored: restored.current,
    redraw, put, notify,
  })
  const hydrateDraft = (key: string) => {
    if (hasIdb() && (drafts.current.get(key) ?? readPromptDraft(storage, principal, key)).attachments.some(isExternalDraftAttachment)) {
      withBlobs(m => m.hydrateDraftBlobs(blobCtx(key)))
    }
  }
  const persist = (key: string, draft: PromptDraft, prev?: readonly PromptAttachment[]) => {
    const large = hasLargeDraftAttachments(draft)
    const saveFallback = () => {
      const result = savePromptDraft(storage, principal, key, large ? withoutExternalDraftAttachments(draft) : draft, [...restored.current.get(key) ?? []])
      if (result.saved) { restored.current.delete(key); notifyPromptDraftChanged(principal, key, draft) }
      else reportUiError("prompt-bar.draft-save", result.reason)
      return result.saved
    }
    if (hasIdb() && (large || prev?.some(isExternalDraftAttachment) || (prev?.length && loadedDraftBlobs))) {
      if (loadedDraftBlobs) return loadedDraftBlobs.persistDraftWithBlobs(blobCtx(key), draft, prev)
      void loadDraftBlobs().then(m => m.persistDraftWithBlobs(blobCtx(key), draft, prev)).catch(saveFallback)
      return true
    }
    return saveFallback()
  }
  const pendingPersist = useRef<{ key: string; draft: PromptDraft; timer: ReturnType<typeof setTimeout> | null } | null>(null)
  const flushPersist = () => {
    const pending = pendingPersist.current
    if (!pending) return
    pendingPersist.current = null
    if (pending.timer !== null) clearTimeout(pending.timer)
    persist(pending.key, pending.draft)
  }
  const flushPersistRef = useRef(flushPersist)
  flushPersistRef.current = flushPersist
  useEffect(() => {
    const flush = () => flushPersistRef.current()
    const doc = phone.bar.current?.ownerDocument
    const view = doc?.defaultView
    view?.addEventListener("pagehide", flush)
    doc?.addEventListener("visibilitychange", flush)
    return () => {
      view?.removeEventListener("pagehide", flush)
      doc?.removeEventListener("visibilitychange", flush)
      flush()
    }
  }, [storage, principal])
  const schedulePersist = (key: string, draft: PromptDraft) => {
    const prev = pendingPersist.current
    if (prev && prev.key !== key) flushPersist()
    else if (prev?.timer !== null && prev?.timer !== undefined) clearTimeout(prev.timer)
    const timer = setTimeout(() => {
      if (pendingPersist.current?.key === key) {
        pendingPersist.current = null
        persist(key, draft)
      }
    }, 180)
    pendingPersist.current = { key, draft, timer }
  }
  const cancelPendingPersist = (key: string) => {
    if (pendingPersist.current?.key !== key) return
    if (pendingPersist.current.timer !== null) clearTimeout(pendingPersist.current.timer)
    pendingPersist.current = null
  }
  const rememberedCreations = useRef(new Set<string>())
  const offeredInterruptedTurns = useRef(new Map<string, string>())
  const interruptedDraftNotes = useRef(new Map<string, string | null>())
  const mounted = useRef(true)
  const pageUnloading = useRef(false)
  useEffect(() => {
    mounted.current = true
    pageUnloading.current = false
    const onUnload = () => { pageUnloading.current = true }
    if (typeof window !== "undefined") {
      window.addEventListener("beforeunload", onUnload)
      window.addEventListener("pagehide", onUnload)
    }
    return () => {
      mounted.current = false
      if (typeof window !== "undefined") {
        window.removeEventListener("beforeunload", onUnload)
        window.removeEventListener("pagehide", onUnload)
      }
    }
  }, [])
  useEffect(() => {
    rememberedCreations.current.clear()
    offeredInterruptedTurns.current.clear()
    interruptedDraftNotes.current.clear()
  }, [storage, principal])
  const readInterruptedNote = (key: string): string | null => {
    const cached = interruptedDraftNotes.current.get(key)
    if (cached !== undefined) return cached
    const stored = storage.read(interruptedNoteKey(principal, key)) ?? null
    interruptedDraftNotes.current.set(key, stored)
    return stored
  }
  const setInterruptedNote = (key: string, note: string | null) => {
    const normalized = note?.trim() || null
    if (interruptedDraftNotes.current.get(key) === normalized) return
    interruptedDraftNotes.current.set(key, normalized)
    storage.write(interruptedNoteKey(principal, key), normalized ?? "")
  }
  const put = (key: string, draft: PromptDraft, persistDraft = true, deferRender = false) => {
    const previous = drafts.current.get(key)
    drafts.current.set(key, draft)
    draftEdits.current.set(key, (draftEdits.current.get(key) ?? 0) + 1)
    if (!draft.text && draft.attachments.length === 0) setInterruptedNote(key, null)
    if (previous?.attachments !== draft.attachments && ((previous?.attachments.length ?? 0) > 0 || draft.attachments.length > 0)) {
      editedVersions.current?.retain([...drafts.current.values()].flatMap(held => held.attachments.map(attachment => attachment.url)))
    }
    if (isCreationDraftId(key) && (draft.text || draft.attachments.length > 0)) {
      if (!rememberedCreations.current.has(key)) {
        const indexed = rememberCreationDraft(storage, principal, key)
        if (indexed.saved) rememberedCreations.current.add(key)
        else reportUiError("prompt-bar.draft-index", indexed.reason)
      }
    }
    let saved = true
    if (persistDraft && deferRender) {
      schedulePersist(key, draft)
    } else {
      // Cancel any pending debounced write whenever this draft is replaced or cleared, including
      // non-persisting send clears (deliver() calls put(key, emptyDraft, false) after holdUnsentPrompt).
      cancelPendingPersist(key)
      if (persistDraft) saved = persist(key, draft, previous?.attachments)
    }
    if (deferRender) startTransition(() => redraw(value => value + 1))
    else redraw(value => value + 1)
    return saved
  }
  useEffect(() => {
    return subscribeHydratedPromptDrafts((hydratedPrincipal, draftIds) => {
      if (hydratedPrincipal !== principal) return
      let changed = false
      for (const draftId of draftIds) {
        const existing = drafts.current.get(draftId)
        if (existing && (existing.text.length > 0 || existing.attachments.length > 0)) continue
        const hydrated = readPromptDraft(storage, principal, draftId)
        if (!hydrated.text && hydrated.attachments.length === 0) continue
        drafts.current.set(draftId, hydrated)
        draftEdits.current.set(draftId, (draftEdits.current.get(draftId) ?? 0) + 1)
        changed = true
      }
      if (changed) redraw(value => value + 1)
    })
  }, [storage, principal])
  const recoverDraft = (key: string) => {
    if (!recovering.size) return
    const current = drafts.current.get(key) ?? readPromptDraft(storage, principal, key)
    if (current.text || current.attachments.length) return
    const remaining = recoverUnsentPrompts(storage, principal, recovering, key)
    recovering.clear()
    for (const sendId of remaining) recovering.add(sendId)
    const recovered = readPromptDraft(storage, principal, key)
    if (recovered.text || recovered.attachments.length) {
      put(key, recovered, false)
      notifyPromptDraftChanged(principal, key, recovered)
      hydrateDraft(key)
    }
  }
  useEffect(() => {
    if (!recovering.size) return
    let retry: ReturnType<typeof setInterval> | undefined
    const stop = () => {
      if (!retry) return
      clearInterval(retry)
      retry = undefined
    }
    const start = () => {
      if (retry || !recovering.size || (typeof document !== "undefined" && document.hidden)) return
      retry = setInterval(() => { if (recovering.size) recoverDraft(id); else stop() }, 500)
    }
    const onVisibility = () => {
      if (typeof document !== "undefined" && document.hidden) stop()
      else { if (recovering.size) recoverDraft(id); start() }
    }
    if (typeof document !== "undefined") document.addEventListener("visibilitychange", onVisibility)
    start()
    return () => {
      if (typeof document !== "undefined") document.removeEventListener("visibilitychange", onVisibility)
      stop()
    }
  }, [storage, principal, id, recovering])
  // A refusal belongs to the draft that was sent; with that draft gone there is nothing left to say.
  const draftEmpty = !current.text && current.attachments.length === 0
  useEffect(() => { if (!current.text.trim()) setDictatedDraftId(null) }, [current.text])
  useEffect(() => { if (agent && draftEmpty) navigator.prompts.dismissFailure(agent, "send") }, [navigator, agent?.kernelId, agent?.sessionId, agent?.agentId, draftEmpty])
  useEffect(() => {
    uploadFiles.current.clear()
    sendingBlobs.current.clear()
    loadedDraftBlobs?.resetDraftBlobs(blobOwner.current, principal)
    const recovered = recoverCreationDrafts(storage, principal)
    if (!recovered.saved) reportUiError("prompt-bar.draft-restore", recovered.reason)
    else if (recovered.recovered > 0) redraw(value => value + 1)
    if (hasIdb() && storage.read({ name: `chariox.os.v1.prompt-blob-drafts:${encodeURIComponent(principal)}`, parse: r => r, serialize: r => r })) {
      withBlobs(m => m.pruneOrphanDraftBlobs(blobCtx(id)))
    }
  }, [storage, principal])
  useEffect(() => { hydrateDraft(id) }, [storage, principal, id])
  // `$` lists the focused agent's skills; the text field keeps the focus and its cursor.
  const [cursor, setCursor] = useState(0)
  const skills = useSkillPicker({
    navigator, agent, listed: listedAgent ? { id: listedAgent.id, provider: listedAgent.provider } : null,
    projectId: agent ? roomsOf(rooms, agent.kernelId).rooms.find(candidate => candidate.id === agent.sessionId)?.projectId ?? null : null,
    draftId: id, text: current.text, cursor,
    write: (text, position) => { dictatedSelection.current = { id, cursor: position, focus: true }; put(id, { ...current, text }); setCursor(position) },
  })
  const cancelPartialRef = useRef<(() => void) | null>(null)
  const change = (value: string, position = value.length) => {
    touchRecipient()
    if (partialAnchor.current || cancelPartialRef.current) {
      partialAnchor.current = null
      dictationBaseDraft.current = null
      cancelPartialRef.current?.()
    }
    dictationAnchor.current = null
    setDictationProblem(null)
    const latestDraft = drafts.current.get(id) ?? current
    const hasSkillContext = latestDraft.text.includes("$") || value.includes("$") || skills.chips.length > 0
    if (hasSkillContext) {
      skills.edited(latestDraft.text, value)
      setCursor(position)
    }
    const prevEmpty = latestDraft.text.trim().length === 0
    const nextEmpty = value.trim().length === 0
    // On mid-word phone typing where sendability and skill context are unchanged, avoid blocking key-to-echo paint on a synchronous PromptBar re-render and localStorage write.
    const deferTyping = phone.active && !prevEmpty && !nextEmpty && !hasSkillContext && !value.includes("\n")
    put(id, { ...latestDraft, text: value }, true, deferTyping)
    historyIndex.current = -1
    if (value === "/" && !phone.active) { setPlusOrigin("slash"); setPanel("plus") }
    else if (panel === "plus" && plusOrigin === "slash") setPanel(null)
  }
  // The New Room popup is the person's choice in progress: the target changing under it while the kernels load does not close it.
  // Moving to another target closes the + menu; the first render is no move, so a request that opened a panel with it keeps it.
  const targeted = useRef(id)
  useEffect(() => { if (targeted.current === id) return; targeted.current = id; setDictatedDraftId(null); setPanel(open => open === "newRoom" ? open : null); setDictationProblem(null); historyIndex.current = -1 }, [id])
  // Edit and resend (row 1763) and interrupted worker-restart draft offers (row 2159).
  useEffect(() => {
    const applyRecalls = () => {
      const queued = drainPromptRecalls()
      if (queued.length === 0) return
      for (const recall of queued) {
        const key = promptDraftId({ kind: "agent", agent: recall.agent, source: "explicit" })
        const draft = drafts.current.get(key) ?? readPromptDraft(storage, principal, key)
        if (recall.mode === "if-empty") {
          if (
            offeredInterruptedTurns.current.get(key) === recall.turnId ||
            storage.read(interruptedOfferKey(principal, key)) === recall.turnId
          ) {
            offeredInterruptedTurns.current.set(key, recall.turnId)
            continue
          }
          offeredInterruptedTurns.current.set(key, recall.turnId)
          storage.write(interruptedOfferKey(principal, key), recall.turnId)
          if (draft.text.length > 0 || draft.attachments.length > 0 || loading.current.has(key) || sends.current.has(key)) {
            continue
          }
          setInterruptedNote(key, recall.note)
          put(key, { text: recall.text, attachments: [...recall.attachments] })
          continue
        }
        const text = [draft.text, recall.text].filter(Boolean).join("\n\n")
        dictatedSelection.current = { id: key, cursor: text.length }
        put(key, { text, attachments: [...draft.attachments, ...recall.attachments] })
        input.current?.focus()
      }
    }
    applyRecalls()
    return promptRecalls.subscribe(applyRecalls)
  }, [storage, principal])
  const latest = useRef({ id, current, target, panel, pending: creating, activeAssistant, frontAssistant })
  latest.current = { id, current, target, panel, pending: creating, activeAssistant, frontAssistant }
  const targetKernel = target.kind === "newRoom" ? newRoomSelection.kernel ?? promptTargetKernel(target) : promptTargetKernel(target)
  const dictationKernel = useDictationKernel(targetKernel)
  const voiceSpeaker = useRef<VoicePlaybackBridge | null>(null)
  const voiceConversationEndRef = useRef<(() => void) | null>(null)
  const voiceConversationSpeakerControlRef = useRef<((speaker: boolean) => void) | null>(null)
  const voiceConversationMicMuteControlRef = useRef<((muted: boolean) => void) | null>(null)
  const [voiceConversationActive, setVoiceConversationActive] = useState(false)
  const [voiceConversationState, setVoiceConversationState] = useState<"connecting" | "listening" | "thinking" | "speaking" | "reconnecting" | null>(null)
  const [voiceConversationSpeaker, setVoiceConversationSpeaker] = useState<boolean | null>(null)
  const [voiceConversationMicMuted, setVoiceConversationMicMuted] = useState<boolean | null>(null)
  const [voiceConversationProblem, setVoiceConversationProblem] = useState<string | null>(null)
  const [dictationProblem, setDictationProblem] = useState<string | null>(null)
  const [voiceQuestionNonce, setVoiceQuestionNonce] = useState(0)
  const [deferReadAloudAfterDoublePress, setDeferReadAloudAfterDoublePress] = useState(false)
  const markVoiceQuestion = useCallback(() => {
    setVoiceQuestionNonce(n => n + 1)
  }, [])
  const acknowledgeVoiceQuestion = useCallback((nonce: number) => {
    setVoiceQuestionNonce(current => (current === nonce ? 0 : current))
  }, [])
  const clearDoublePressReadAloudDefer = useCallback(() => {
    setDeferReadAloudAfterDoublePress(false)
  }, [])
  const wasUnlockedTalkRunningRef = useRef(false)
  useEffect(() => {
    const wasRunning = wasUnlockedTalkRunningRef.current
    wasUnlockedTalkRunningRef.current = unlockedTalkRunning
    if (!wasRunning && unlockedTalkRunning) {
      setDeferReadAloudAfterDoublePress(true)
      markVoiceQuestion()
    }
  }, [unlockedTalkRunning, markVoiceQuestion])
  const unlockedTalkWaveLevels = useMemo(() => unlockedTalkLevels(unlockedTalk?.talk.levels), [unlockedTalk?.talk.levels])
  useLayoutEffect(() => {
    stoppingUnlockedTalkRef.current = false
    setStoppingUnlockedTalk(false)
  }, [unlockedTalk?.kernelId, unlockedTalk?.talk.state])
  const stopUnlockedTalk = useCallback(() => {
    if (!unlockedTalk || stoppingUnlockedTalkRef.current) return
    stoppingUnlockedTalkRef.current = true
    setStoppingUnlockedTalk(true)
    void sendDeviceLockAction(navigator, unlockedTalk.kernelId, { action: "talk", on: false })
      .catch(error => {
        stoppingUnlockedTalkRef.current = false
        setStoppingUnlockedTalk(false)
        reportUiError("device.lock.talk", error)
      })
  }, [navigator, unlockedTalk])
  useAutoClearNothingHeardTalk({
    active: unlockedTalk?.talk.state === "nothing_heard" && !stoppingUnlockedTalk,
    surfaceKey: unlockedTalkSurfaceKey,
    onDismiss: stopUnlockedTalk,
    rootRef: phone.bar,
  })
  const selectedSetup = useRef(new Set<KernelId>())
  const dictationNotice = (message: string | null) => {
    setDictationProblem(message)
    if (message) reportUiError("dictation", message)
  }
  const chooseDictationSetup = () => {
    if (!dictationKernel) return
    selectedSetup.current.add(dictationKernel)
    const saved = storage.write(dictationSetupKey(principal, dictationKernel), "chosen")
    if (!saved.saved) reportUiError("dictation.setup-choice", saved.reason)
  }
  const needsDictationSetup = () => {
    if (!dictationKernel) { openDictationSettings(null); return }
    const key = dictationKernel, draftId = id
    void navigator.dictation.status(key).then(status => {
      if (latest.current.id !== draftId) return
      if (!status.configured && !selectedSetup.current.has(key) && storage.read(dictationSetupKey(principal, key)) !== "chosen") setPanel("dictation")
      else openDictationSettings(key)
    }, error => { if (latest.current.id === draftId) reportUiError("dictation", error) })
  }
  const selectionRange = (key: string, fallback: number) => {
    const pending = dictatedSelection.current
    if (pending?.id === key) return { start: pending.cursor, end: pending.cursor }
    const field = input.current
    return { start: field ? field.selectionStart : fallback, end: field ? field.selectionEnd : fallback }
  }
  const dictation = useDictation({
    recorder: dictationRecorder,
    navigator,
    kernelId: dictationKernel,
    ...(agent && dictationKernel === targetKernel ? { context: { sessionId: agent.sessionId, agentId: agent.agentId } } : {}),
    speakerBridgeRef: voiceSpeaker,
  }, words => {
    const { id: key } = latest.current, draft = drafts.current.get(key) ?? latest.current.current
    if (!input.current) return
    const savedAnchor = partialAnchor.current?.id === key ? partialAnchor.current : dictationAnchor.current?.id === key ? dictationAnchor.current : null
    const rawAnchor = savedAnchor ?? selectionRange(key, draft.text.length)
    const anchor = { start: Math.min(rawAnchor.start, draft.text.length), end: Math.min(rawAnchor.end, draft.text.length) }
    partialAnchor.current = null
    dictationAnchor.current = null
    const inserted = insertDictatedWords(draft.text, anchor, words)
    dictatedSelection.current = { id: key, cursor: inserted.cursor }
    put(key, { ...draft, text: inserted.text })
    if (inserted.text.trim().length > 0) setDictatedDraftId(key)
    historyIndex.current = -1
  }, dictationNotice, dictationTarget, needsDictationSetup)
  const dictationLivePhase = isDictationLive(dictation.phase) ? dictation.phase : null
  const dictationLive = dictationLivePhase !== null
  dictationActiveRef.current = dictation.phase !== "idle"
  startTalkRef.current = () => {
    touchRecipient()
    if (dictation.phase === "idle") {
      dictationBaseDraft.current = { id, text: current.text }
      const range = { id, ...selectionRange(id, current.text.length) }
      dictationAnchor.current = range
      partialAnchor.current = range
      dictation.toggle()
    }
  }
  const dictationBaseDraft = useRef<{ readonly id: string; readonly text: string } | null>(null)
  cancelPartialRef.current = dictation.phase !== "idle" ? dictation.cancel : null
  if (dictation.partialText && partialAnchor.current?.id !== id) {
    partialAnchor.current = dictationAnchor.current?.id === id
      ? dictationAnchor.current
      : { id, ...selectionRange(id, current.text.length) }
  } else if (dictation.phase === "idle") {
    partialAnchor.current = null
    dictationAnchor.current = null
    dictationBaseDraft.current = null
  } else {
    if (!dictationAnchor.current || dictationAnchor.current.id !== id) dictationAnchor.current = { id, ...selectionRange(id, current.text.length) }
    if (!dictationBaseDraft.current || dictationBaseDraft.current.id !== id) dictationBaseDraft.current = { id, text: current.text }
  }
  const partialInsertion = dictation.partialText && partialAnchor.current?.id === id ? insertDictatedWords(current.text, partialAnchor.current, dictation.partialText) : null
  const displayedText = partialInsertion ? partialInsertion.text : current.text
  const partialCursor = partialInsertion?.cursor ?? null
  const microphoneLabel = dictation.phase === "listening" ? "Stop microphone" : dictation.phase === "transcribing" ? "Transcribing" : "Use microphone"
  useLayoutEffect(() => { if (request) { setPendingNewRoomSend(null); sendFirstPrompt.current = false; setActiveReturnedDraftId(null); setSheet(null); setPanel(request.kind) } }, [request])
  const changeRef = useRef(change)
  changeRef.current = change
  const phoneRouteRef = useRef(phone)
  phoneRouteRef.current = phone
  const floatingChunk = useFloatingPromptChunk()
  const desktopHidden = !compact && desktopPromptHidden && floatingChunk.status === "ready"
  const [floatingOpen, setFloatingOpen] = useState(false)
  const [floatingBudgetKey, setFloatingBudgetKey] = useState<string | null>(null)
  const [sendRefusalNote, setSendRefusalNote] = useState<string | null>(null)
  const desktopHiddenRef = useRef(desktopHidden)
  desktopHiddenRef.current = desktopHidden
  const floatingOpenRef = useRef(floatingOpen)
  floatingOpenRef.current = floatingOpen
  const shellRevealedRef = useRef(shellRevealed)
  shellRevealedRef.current = shellRevealed
  const lastHiddenSentAgentRef = useRef<AgentRef | null>(null)
  const turnAwaySinceEnterRef = useRef(false)
  const stopEscapeStateRef = useRef<{
    agent: AgentRef | null
    targetRestarted: boolean
    stoppable: boolean
    stopAccepted: boolean
    stopStopping: boolean
    stopPress: () => void
  }>({ agent: null, targetRestarted: false, stoppable: false, stopAccepted: false, stopStopping: false, stopPress: () => {} })
  const floatingApiRef = useRef<DesktopFloatingPromptApi | null>(null)
  const voiceOrDictationActiveRef = useRef(false)
  voiceOrDictationActiveRef.current = dictationLive || voiceConversationActive || Boolean(unlockedTalkRunning)
  const unlockedTalkProblemRef = useRef(unlockedTalkProblem)
  unlockedTalkProblemRef.current = unlockedTalkProblem
  const stopUnlockedTalkRef = useRef(stopUnlockedTalk)
  stopUnlockedTalkRef.current = stopUnlockedTalk
  useLayoutEffect(() => { setSendRefusalNote(null) }, [id])
  const clearFloatingNotices = useCallback(() => {
    setSendRefusalNote(null)
    setDictationProblem(null)
    setVoiceConversationProblem(null)
    if (unlockedTalkProblemRef.current) stopUnlockedTalkRef.current()
  }, [])
  const openDesktopFloating = useCallback(() => {
    if (!desktopHiddenRef.current) return
    floatingApiRef.current?.open()
  }, [])
  const openDesktopFloatingRef = useRef(openDesktopFloating)
  openDesktopFloatingRef.current = openDesktopFloating
  const closeDesktopFloating = useCallback((restoreFocus = true) => {
    if (floatingApiRef.current) floatingApiRef.current.close(restoreFocus)
    else { floatingOpenRef.current = false; setFloatingOpen(false); clearFloatingNotices() }
  }, [clearFloatingNotices])
  const restoringFloatingFocusRef = useRef(false)
  const closeFloatingAfterSend = useCallback(() => {
    if (!desktopHiddenRef.current || !floatingOpenRef.current) return
    restoringFloatingFocusRef.current = true
    try {
      closeDesktopFloating()
    } finally {
      restoringFloatingFocusRef.current = false
    }
  }, [closeDesktopFloating])
  const hidingExplicitlyRef = useRef(false)
  // Shared desktop hide/show action for both the person's Hide/Show buttons and an agent's `prompt.hide` call.
  const setDesktopPromptHidden = useCallback((hidden: boolean) => {
    if (hidden) {
      hidingExplicitlyRef.current = true
      try {
        latest.current.panel = null
        flushSync(() => setPanel(null))
        input.current?.blur()
        const active = phoneRouteRef.current.bar.current?.ownerDocument.activeElement as HTMLElement | null
        if (active && promptBox.current?.contains(active)) active.blur()
        onDesktopPromptKeptShownChange?.(false)
        void loadFloatingPromptRuntime()
      } finally {
        hidingExplicitlyRef.current = false
      }
    } else {
      closeDesktopFloating()
    }
    onDesktopPromptHiddenChange?.(hidden)
  }, [closeDesktopFloating, onDesktopPromptHiddenChange, onDesktopPromptKeptShownChange])
  const restoreDesktopPrompt = useCallback(() => { setDesktopPromptHidden(false) }, [setDesktopPromptHidden])
  useLayoutEffect(() => {
    if (!desktopPromptControlRef) return
    desktopPromptControlRef.current = setDesktopPromptHidden
    return () => { if (desktopPromptControlRef.current === setDesktopPromptHidden) desktopPromptControlRef.current = null }
  }, [desktopPromptControlRef, setDesktopPromptHidden])
  // Row 2924: preload immediately when desktop preference is hidden, or quietly on idle when shown (never on phone).
  useEffect(() => {
    if (compact) return
    if (desktopPromptWantsHidden || desktopPromptHidden) {
      if (getFloatingPromptChunkSnapshot().status === "idle") void loadFloatingPromptRuntime()
      return
    }
    const view = phoneRouteRef.current.bar.current?.ownerDocument.defaultView
    if (!view) return
    const ric = typeof view.requestIdleCallback === "function" ? view.requestIdleCallback : null
    const start = () => { if (getFloatingPromptChunkSnapshot().status === "idle") void loadFloatingPromptRuntime() }
    const handle = ric ? ric.call(view, start) : view.setTimeout(start, 200)
    return () => { if (handle !== undefined) (ric ? view.cancelIdleCallback : view.clearTimeout).call(view, handle) }
  }, [compact, desktopPromptWantsHidden, desktopPromptHidden])
  const markPromptUsedRef = useRef<() => void>(() => {})
  markPromptUsedRef.current = () => {
    if (hidingExplicitlyRef.current) return
    if (!compact && desktopPromptWantsHidden && !desktopHiddenRef.current) onDesktopPromptKeptShownChange?.(true)
  }
  if (promptActiveForWidenRef) {
    promptActiveForWidenRef.current = () => {
      const active = phoneRouteRef.current.bar.current?.ownerDocument.activeElement as HTMLElement | null
      return pointerInPromptBox.current || Boolean(active && promptBox.current?.contains(active) && !active.closest("[data-action='hide-prompt-bar']"))
    }
  }
  useEffect(() => {
    if (!desktopHidden) { setFloatingOpen(false); setFloatingBudgetKey(null) }
  }, [desktopHidden])
  useEffect(() => {
    const sent = lastHiddenSentAgentRef.current
    if (!sent) return
    if (!desktopHidden || floatingOpen) { lastHiddenSentAgentRef.current = null; return }
    if (agent && (agent.kernelId !== sent.kernelId || agent.sessionId !== sent.sessionId || agent.agentId !== sent.agentId)) {
      lastHiddenSentAgentRef.current = null
    }
  }, [desktopHidden, floatingOpen, agent?.kernelId, agent?.sessionId, agent?.agentId])
  const activeFactsOf = (active: HTMLElement | null) => ({
    tagName: active?.tagName,
    inputType: active?.getAttribute("type") ?? undefined,
    isContentEditable: active?.isContentEditable,
    inTextRole: !!active?.closest("[role=textbox], [role=searchbox], [role=combobox], [role=spinbutton], [contenteditable]:not([contenteditable='false'])"),
    role: active?.getAttribute("role") ?? undefined,
    hasHref: active?.hasAttribute("href") ?? false,
    inProtectedSurface: Boolean(
      active?.closest(
        "[data-room-browser], [data-room-browser-pages], .kernel-browser-window, [data-room-bound-page], [data-room-terminal], [data-room-terminal-screen], .terminal-screen, .xterm, [data-notes-overlay], .notes-overlay, [data-note-editor], [data-screenshot-overlay], .screenshot-capture-overlay, dialog[open], [role=dialog], [role=alertdialog], [role=menu], [role=listbox], [role=grid], [role=slider], [role=separator], [role=spinbutton]",
      )
      || active?.matches?.('canvas[aria-label="Screenshot editing canvas"]'),
    ),
  })
  const showFloatingSendRefusal = useCallback((reason: string) => {
    if (!desktopHiddenRef.current) return
    const doc = phoneRouteRef.current.bar.current?.ownerDocument
    const active = doc?.activeElement as HTMLElement | null
    const modalOpen = Boolean(doc?.querySelector("[aria-modal=true]"))
    const keepOtherFocus = Boolean(active && active !== input.current && !shouldFocusPromptForKey({ key: "a" }, activeFactsOf(active), { modalOpen }))
    flushSync(() => {
      setSendRefusalNote(reason)
      openDesktopFloatingRef.current()
    })
    if (!keepOtherFocus) input.current?.focus()
  }, [])
  useLayoutEffect(() => {
    const route = (event: KeyboardEvent) => {
      if (!shellRevealedRef.current) return
      const active = document.activeElement as HTMLElement | null
      const activeFacts = activeFactsOf(active)
      const hiddenClosed = (desktopHiddenRef.current && !floatingOpenRef.current) || desktopHiddenPendingRef.current
      const context = { modalOpen: document.querySelector("[aria-modal=true]") !== null, hiddenEmpty: hiddenClosed }
      const element = input.current
      if (shouldSelectPromptForKey(event, activeFacts, context)) {
        event.preventDefault()
        document.defaultView?.getSelection()?.removeAllRanges()
        if (!element) return
        if (phoneRouteRef.current.active && phoneRouteRef.current.folded) flushSync(() => phoneRouteRef.current.fold(false))
        if (desktopHiddenRef.current && !floatingOpenRef.current) flushSync(() => openDesktopFloatingRef.current())
        if (desktopHiddenPendingRef.current) flushSync(() => markPromptUsedRef.current())
        else markPromptUsedRef.current()
        element.focus()
        element.select()
        return
      }
      if (!shouldFocusPromptForKey(event, activeFacts, context) || !element) return
      if (phoneRouteRef.current.active && phoneRouteRef.current.folded) flushSync(() => phoneRouteRef.current.fold(false))
      if (desktopHiddenRef.current && !floatingOpenRef.current) flushSync(() => openDesktopFloatingRef.current())
      if (desktopHiddenPendingRef.current) flushSync(() => markPromptUsedRef.current())
      else markPromptUsedRef.current()
      if (element.readOnly) { element.focus(); return }
      const key = event.key || ""
      // Dead keys / IME composition: focus synchronously without preventDefault so OS IME composes into the textarea.
      if (event.isComposing || key === "Dead" || key === "Process" || event.keyCode === 229) {
        element.focus()
        return
      }
      // Insert the first typed character synchronously through native execCommand("insertText") so browser Undo (Ctrl/Cmd+Z)
      // tracks it cleanly and never resurrects a previously cleared draft (fallback to direct assignment if unsupported).
      if (!event.ctrlKey && !event.metaKey && (!event.altKey || isPrintableAltChar(key)) && !event.isComposing && key.length === 1) {
        event.preventDefault()
        element.focus()
        const start = element.selectionStart ?? element.value.length
        const end = element.selectionEnd ?? start
        element.setSelectionRange(start, end)
        const doc = element.ownerDocument
        const inserted = typeof doc.execCommand === "function" && doc.execCommand("insertText", false, key)
        if (!inserted) {
          const next = element.value.slice(0, start) + key + element.value.slice(end)
          const caret = start + key.length
          element.value = next
          element.setSelectionRange(caret, caret)
          changeRef.current(next, caret)
        } else {
          changeRef.current(element.value, element.selectionStart ?? element.value.length)
        }
        return
      }
      if (!event.ctrlKey && !event.metaKey && !event.altKey && !event.isComposing && (key === "Backspace" || key === "Delete")) {
        event.preventDefault()
        element.focus()
        const start = element.selectionStart ?? element.value.length
        const end = element.selectionEnd ?? start
        element.setSelectionRange(start, end)
        const doc = element.ownerDocument
        const deleted = typeof doc.execCommand === "function" && doc.execCommand(key === "Backspace" ? "delete" : "forwardDelete", false)
        if (!deleted) {
          let from = start
          let to = end
          if (from === to) {
            if (key === "Backspace") from = Math.max(0, from - 1)
            else to = Math.min(element.value.length, to + 1)
          }
          if (from !== to) {
            const next = element.value.slice(0, from) + element.value.slice(to)
            element.value = next
            element.setSelectionRange(from, from)
            changeRef.current(next, from)
          }
        } else {
          changeRef.current(element.value, element.selectionStart ?? element.value.length)
        }
        return
      }
      element.focus()
    }
    document.addEventListener("keydown", route)
    const view = phoneRouteRef.current.bar.current?.ownerDocument.defaultView ?? (typeof window !== "undefined" ? window : null)
    let escapeBlockedByStart = false
    const escapeFirst = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return
      const doc = view?.document ?? document
      const active = doc.activeElement as HTMLElement | null
      const modalOpen = doc.querySelector("[aria-modal=true]") !== null
      escapeBlockedByStart = modalOpen || !shouldFocusPromptForKey({ key: "a" }, activeFactsOf(active), { modalOpen })
    }
    const escapeLast = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.repeat || event.defaultPrevented || event.isComposing || event.metaKey || event.ctrlKey || event.altKey) return
      if (escapeBlockedByStart || !desktopHiddenRef.current || floatingOpenRef.current) return
      const sent = lastHiddenSentAgentRef.current
      const live = stopEscapeStateRef.current
      if (!sent || !live.agent || live.agent.kernelId !== sent.kernelId || live.agent.sessionId !== sent.sessionId || live.agent.agentId !== sent.agentId) return
      if (live.targetRestarted || !live.stoppable || live.stopAccepted || live.stopStopping) return
      event.preventDefault()
      live.stopPress()
    }
    const turnAwayPointer = (event: Event) => {
      if (!phoneRouteRef.current.bar.current?.contains(event.target as Node | null)) {
        turnAwaySinceEnterRef.current = true
        lastHiddenSentAgentRef.current = null
      }
    }
    const turnAwayFocus = (event: FocusEvent) => {
      if (restoringFloatingFocusRef.current) return
      const targetEl = event.target as Element | null
      if (targetEl && !phoneRouteRef.current.bar.current?.contains(targetEl) && targetEl.matches?.("button, a[href], input, textarea, select, summary, [role=button], [role=menuitem], [role=menuitemcheckbox], [role=menuitemradio], [role=option], [role=tab], [role=switch], [role=checkbox], [role=radio], [role=combobox], [role=textbox], [role=searchbox], [role=dialog], [role=alertdialog], [role=menu], [contenteditable]:not([contenteditable='false'])")) {
        turnAwaySinceEnterRef.current = true
        lastHiddenSentAgentRef.current = null
      }
    }
    view?.addEventListener("keydown", escapeFirst, true)
    view?.addEventListener("keydown", escapeLast, false)
    view?.addEventListener("pointerdown", turnAwayPointer, true)
    view?.addEventListener("focusin", turnAwayFocus, true)
    return () => {
      document.removeEventListener("keydown", route)
      view?.removeEventListener("keydown", escapeFirst, true)
      view?.removeEventListener("keydown", escapeLast, false)
      view?.removeEventListener("pointerdown", turnAwayPointer, true)
      view?.removeEventListener("focusin", turnAwayFocus, true)
    }
  }, [])
  const pendingEarlyFocusRef = useRef<{ readonly id: string; readonly start: number; readonly end: number; readonly focus: boolean } | null>(null)
  const [earlyFocusSeq, setEarlyFocusSeq] = useState(0)
  const pendingEarlyEnterRef = useRef<{
    readonly expectedRecipient: string | null
    draftId: string
    unresolved: boolean
    text: string
    attachments: PromptDraft["attachments"]
    readonly hadFocus: boolean
    readonly initialPicks: number
  } | null>(null)
  const [earlyEnterSeq, setEarlyEnterSeq] = useState(0)
  const earlyUnresolvedDraftRef = useRef<{ readonly fromId: string; readonly earlyText: string; readonly initialPicks: number } | null>(null)
  const revealPromptForEarlyTyping = () => {
    if (phoneRouteRef.current.active && phoneRouteRef.current.folded) phoneRouteRef.current.fold(false)
    if (desktopHiddenRef.current && !floatingOpenRef.current) openDesktopFloatingRef.current()
    else markPromptUsedRef.current()
  }
  useLayoutEffect(() => {
    if (!shellRevealed) return
    const doc = phoneRouteRef.current.bar.current?.ownerDocument
    if (!doc) return
    return claimEarlyPromptTyping(doc, principal, handoff => {
      if (!handoff) return
      const targetKey = latest.current.id
      const existing = drafts.current.get(targetKey) ?? readPromptDraft(storage, principal, targetKey)
      if (handoff.enterPressed && handoff.enterText !== null) {
        const combinedSendText = existing.text + handoff.enterText
        const unresolved = latest.current.target.kind === "none"
        touchRecipient()
        // Keep follow-up text typed after early Enter directly in the live draft so continued typing
        // while the agent loads appends to it in order and is never trapped in a transient ref.
        put(targetKey, { text: handoff.text, attachments: [] })
        if (unresolved) {
          earlyUnresolvedDraftRef.current = { fromId: targetKey, earlyText: handoff.text, initialPicks: shellPerson.current.picks }
        }
        if (handoff.text) {
          revealPromptForEarlyTyping()
          if (handoff.hadFocus) {
            pendingEarlyFocusRef.current = { id: targetKey, start: handoff.selectionStart, end: handoff.selectionEnd, focus: true }
            setEarlyFocusSeq(n => n + 1)
          }
        } else if (
          handoff.hadFocus
          && !desktopHiddenPendingRef.current
          && !desktopHiddenRef.current
          && !(phoneRouteRef.current.active && phoneRouteRef.current.folded)
        ) {
          pendingEarlyFocusRef.current = { id: targetKey, start: 0, end: 0, focus: true }
          setEarlyFocusSeq(n => n + 1)
        }
        pendingEarlyEnterRef.current = {
          expectedRecipient: handoff.expectedRecipient,
          draftId: targetKey,
          unresolved,
          text: combinedSendText,
          attachments: existing.attachments,
          hadFocus: handoff.hadFocus,
          initialPicks: shellPerson.current.picks,
        }
        setEarlyEnterSeq(n => n + 1)
        return
      }
      const combinedText = existing.text + handoff.text
      const start = existing.text.length + handoff.selectionStart
      const end = existing.text.length + handoff.selectionEnd
      touchRecipient()
      put(targetKey, { ...existing, text: combinedText })
      if (latest.current.target.kind === "none") {
        earlyUnresolvedDraftRef.current = { fromId: targetKey, earlyText: handoff.text, initialPicks: shellPerson.current.picks }
      }
      revealPromptForEarlyTyping()
      if (handoff.hadFocus) {
        pendingEarlyFocusRef.current = { id: targetKey, start, end, focus: true }
        setEarlyFocusSeq(n => n + 1)
      }
    })
  }, [principal, shellRevealed])
  // If early typing arrived while the initial room/agent target was still "none" (loading), migrate it into
  // the resolved agent's draft behind any stored draft once the target loads.
  useLayoutEffect(() => {
    const unresolved = earlyUnresolvedDraftRef.current
    if (!unresolved || target.kind === "none" || id === unresolved.fromId) return
    earlyUnresolvedDraftRef.current = null
    const pending = pendingEarlyEnterRef.current?.draftId === unresolved.fromId ? pendingEarlyEnterRef.current : null
    const tempDraft = drafts.current.get(unresolved.fromId) ?? readPromptDraft(storage, principal, unresolved.fromId)
    const hadFocus = Boolean(input.current && phoneRouteRef.current.bar.current?.ownerDocument.activeElement === input.current)
    const pendingFocus = pendingEarlyFocusRef.current?.id === unresolved.fromId ? pendingEarlyFocusRef.current : null
    if (pending) {
      const followUpText = tempDraft.text || unresolved.earlyText
      const selStart = hadFocus
        ? (input.current?.selectionStart ?? followUpText.length)
        : (pendingFocus?.start ?? input.current?.selectionStart ?? followUpText.length)
      const selEnd = hadFocus
        ? (input.current?.selectionEnd ?? selStart)
        : (pendingFocus?.end ?? input.current?.selectionEnd ?? selStart)
      put(unresolved.fromId, { text: "", attachments: [] }, false)
      const realExisting = drafts.current.get(id) ?? readPromptDraft(storage, principal, id)
      if (shellPerson.current.picks !== unresolved.initialPicks) {
        pendingEarlyEnterRef.current = null
        const merged = [realExisting.text, pending.text, followUpText].filter(Boolean).join("\n")
        put(id, { text: merged, attachments: [...realExisting.attachments, ...pending.attachments, ...tempDraft.attachments] })
        return
      }
      pending.draftId = id
      pending.unresolved = false
      pending.text = realExisting.text + pending.text
      pending.attachments = [...realExisting.attachments, ...pending.attachments]
      put(id, { text: followUpText, attachments: tempDraft.attachments })
      setEarlyEnterSeq(n => n + 1)
      if (hadFocus || pendingFocus !== null) {
        pendingEarlyFocusRef.current = { id, start: selStart, end: selEnd, focus: true }
        setEarlyFocusSeq(n => n + 1)
      }
      return
    }
    if (shellPerson.current.picks !== unresolved.initialPicks) return
    const typedText = tempDraft.text || unresolved.earlyText
    if (!typedText) return
    const selStart = hadFocus
      ? (input.current?.selectionStart ?? typedText.length)
      : (pendingFocus?.start ?? input.current?.selectionStart ?? typedText.length)
    const selEnd = hadFocus
      ? (input.current?.selectionEnd ?? selStart)
      : (pendingFocus?.end ?? input.current?.selectionEnd ?? selStart)
    put(unresolved.fromId, { text: "", attachments: [] }, false)
    const realExisting = drafts.current.get(id) ?? readPromptDraft(storage, principal, id)
    const combined = realExisting.text + typedText
    put(id, { ...realExisting, text: combined })
    if (hadFocus || pendingFocus !== null) {
      const start = realExisting.text.length + selStart
      const end = realExisting.text.length + selEnd
      pendingEarlyFocusRef.current = { id, start, end, focus: true }
      setEarlyFocusSeq(n => n + 1)
    }
  }, [id, target.kind, storage, principal])
  const earlyEnterStorageRef = useRef({ storage, principal })
  earlyEnterStorageRef.current = { storage, principal }
  useEffect(() => () => {
    const pending = pendingEarlyEnterRef.current
    if (!pending) return
    pendingEarlyEnterRef.current = null
    const { storage: activeStorage, principal: activePrincipal } = earlyEnterStorageRef.current
    const currentDraft = drafts.current.get(pending.draftId) ?? readPromptDraft(activeStorage, activePrincipal, pending.draftId)
    const mergedText = [pending.text, currentDraft.text].filter(Boolean).join("\n")
    const merged: PromptDraft = { text: mergedText, attachments: [...pending.attachments, ...currentDraft.attachments] }
    drafts.current.set(pending.draftId, merged)
    savePromptDraft(activeStorage, activePrincipal, pending.draftId, merged)
  }, [])
  useEffect(() => {
    const pending = pendingEarlyEnterRef.current
    if (!pending) return
    const leaveInBox = () => {
      pendingEarlyEnterRef.current = null
      const liveId = latest.current.id
      const sourceDraft = drafts.current.get(pending.draftId) ?? readPromptDraft(storage, principal, pending.draftId)
      const destId = pending.unresolved && liveId !== pending.draftId ? liveId : pending.draftId
      if (destId !== pending.draftId) {
        put(pending.draftId, { text: "", attachments: [] }, false)
        const destDraft = drafts.current.get(destId) ?? readPromptDraft(storage, principal, destId)
        const merged = [destDraft.text, pending.text, sourceDraft.text].filter(Boolean).join("\n")
        put(destId, { text: merged, attachments: [...destDraft.attachments, ...pending.attachments, ...sourceDraft.attachments] })
      } else {
        const merged = [pending.text, sourceDraft.text].filter(Boolean).join("\n")
        put(pending.draftId, { text: merged, attachments: [...pending.attachments, ...sourceDraft.attachments] })
      }
      if (destId === liveId) {
        revealPromptForEarlyTyping()
        const finalLen = (drafts.current.get(liveId)?.text ?? pending.text).length
        pendingEarlyFocusRef.current = { id: liveId, start: finalLen, end: finalLen, focus: true }
        setEarlyFocusSeq(n => n + 1)
      }
    }
    if (shellPerson.current.picks !== pending.initialPicks) {
      leaveInBox()
      return
    }
    if (!pending.expectedRecipient) {
      leaveInBox()
      return
    }
    const sendable = target.kind === "agent" || target.kind === "roomDefault" || target.kind === "workflowNode"
    const matchesExpected = composerTargetId === pending.expectedRecipient
      || (target.kind === "roomDefault" && pending.expectedRecipient === `roomDefault:${target.agent.kernelId}/${target.agent.sessionId}`)
    if (sendable) {
      if (matchesExpected) {
        pendingEarlyEnterRef.current = null
        const restoreShownFocusIfEmpty = () => {
          const after = drafts.current.get(pending.draftId) ?? readPromptDraft(storage, principal, pending.draftId)
          if (
            !after.text
            && pending.hadFocus
            && latest.current.id === pending.draftId
            && !desktopHiddenPendingRef.current
            && !desktopHiddenRef.current
            && !(phoneRouteRef.current.active && phoneRouteRef.current.folded)
          ) {
            const doc = phoneRouteRef.current.bar.current?.ownerDocument
            const active = doc?.activeElement
            if (!active || active === doc?.body || active === doc?.documentElement || active === input.current) {
              pendingEarlyFocusRef.current = { id: pending.draftId, start: 0, end: 0, focus: true }
              setEarlyFocusSeq(n => n + 1)
            }
          }
        }
        void sendLatest.current({
          overrideDraft: { text: pending.text, attachments: pending.attachments },
          preserveDraft: true,
          onDraftCaptured: restoreShownFocusIfEmpty,
        })
      } else {
        leaveInBox()
      }
      return
    }
    const stillLoading = heldAssistant?.kind === "pending"
      || directory.state === "loading"
      || (frontRoom !== null && roomAgentsOf(frontRoom.room) === "loading")
      || focusedAgents === "loading"
    if (stillLoading && (matchesExpected || composerTargetId === "")) return
    leaveInBox()
  }, [earlyEnterSeq, composerTargetId, target.kind, heldAssistant?.kind, directory.state, roomsSig, kernelsSig, id, storage, principal, shellPersonPicks])
  const syncAttachmentLoads = () => {
    attachmentLoads.current!.syncLoadingSet(loading.current, moved.current, draftKeyNow)
    redraw(value => value + 1)
  }
  const addFiles = async (
    files: readonly File[],
    key = id,
    options?: { readonly shouldCommit?: () => boolean; readonly onCommitted?: () => void; readonly existingLoad?: AttachmentLoadHandle },
  ): Promise<boolean> => {
    if (!files.length) return true
    if (desktopHiddenPendingRef.current) flushSync(() => markPromptUsedRef.current())
    else markPromptUsedRef.current()
    if (desktopHiddenRef.current && !floatingOpenRef.current) {
      flushSync(() => openDesktopFloatingRef.current())
      input.current?.focus()
    }
    if (key === id) touchRecipient()
    let load: AttachmentLoadHandle
    if (options?.existingLoad) {
      load = options.existingLoad
    } else {
      const pendingDescriptor = pendingAttachmentsForFiles(files, crypto.randomUUID())
      load = attachmentLoads.current!.start(key, pendingDescriptor.attachments, pendingDescriptor.sizes)
    }
    syncAttachmentLoads()
    try {
      const prepared = await preparePromptFiles(files)
      const attachments = prepared.attachments
      if (options?.shouldCommit && !options.shouldCommit()) { load.resolve({ kind: "cancelled" }); return false }
      for (const [url, file] of prepared.uploadFiles) uploadFiles.current.set(url, file)
      options?.onCommitted?.()
      if (load.isClaimed()) {
        if (hasIdb()) void loadDraftBlobs().then(m => m.recordSourceBlobs(blobOwner.current, principal, attachments, files, prepared.uploadFiles)).catch(() => {})
        load.resolve({ kind: "ok", attachments })
        return true
      }
      const destination = draftKeyNow(key)
      setInterruptedNote(destination, null)
      const draft = drafts.current.get(destination) ?? readPromptDraft(storage, principal, destination)
      const combined: PromptDraft = { ...draft, attachments: [...draft.attachments, ...attachments] }
      if (hasLargeDraftAttachments(combined) && hasIdb()) {
        const blobs = await loadDraftBlobs().catch(() => null)
        if (blobs) {
          if (!(await blobs.commitAttachedBlobs(blobCtx(destination), attachments, files, prepared.uploadFiles, combined, () => draftKeyNow(key), options?.shouldCommit))) {
            load.resolve({ kind: "cancelled" }); return false
          }
        } else {
          put(destination, combined)
        }
      } else {
        put(destination, combined)
      }
      load.resolve({ kind: "ok", attachments })
      return true
    } catch (error) {
      reportUiError("prompt-bar.attachments", error)
      if (!load.isClaimed()) notify(attachmentReadFailureMessage(error))
      load.resolve({ kind: "failed", error })
      return false
    } finally {
      syncAttachmentLoads()
    }
  }
  // Row 1135: per machine (the kernel id's own place in `sends`), the line a first prompt holds until its own send has left;
  // an assistant send on that machine queues after it. Room sends never wait here.
  const holdAssistantOrder = (kernelId: string): { readonly before: Promise<unknown> | null; readonly release: () => void } => {
    const before = sends.current.get(kernelId) ?? null
    let releaseHeld!: () => void
    const held = new Promise<void>(resolve => { releaseHeld = resolve })
    const entry = before ? before.then(() => held) : held
    sends.current.set(kernelId, entry)
    const cleanup = () => { if (sends.current.get(kernelId) === entry) sends.current.delete(kernelId) }
    void entry.then(cleanup)
    const release = () => {
      releaseHeld()
      if (!before) cleanup()
    }
    return { before, release }
  }
  const deliver = async (
    target: PromptTarget,
    sent: PromptDraft,
    submittedAssistant: PersonAssistantRow | null = null,
    preserveDraft = false,
    shouldFocusSubmitted: () => boolean = () => false,
    // Given: this send already holds its order barrier (`null` when nothing was ahead, or the promise ahead of it).
    firstAhead?: Promise<unknown> | null,
    sourceWindowKey: string = promptWindowKeyRef.current(),
    options?: {
      readonly orderEntry?: Promise<unknown>
      readonly replacedSendIds?: readonly string[]
      readonly preHoldKey?: string
      readonly capturedSelections?: ReturnType<typeof skills.selections>
      readonly capturedChips?: ReturnType<typeof skills.take>
      readonly stagedPending?: { readonly id: string; readonly claim: () => void }
      readonly onSubmitted?: () => void
      readonly onDraftCaptured?: () => void
    },
  ) => {
    const key = submittedAssistant ? assistantDraftId(submittedAssistant) : promptDraftId(target)
    if (!preserveDraft && sendingBlobs.current.has(key)) return
    const edits = draftEdits.current.get(key) ?? 0
    const sameKeyReplaced = options?.replacedSendIds && (!options.preHoldKey || options.preHoldKey === key) ? options.replacedSendIds : []
    const releaseForeignPreHold = () => {
      if (!options?.replacedSendIds?.length || !options.preHoldKey || options.preHoldKey === key) return
      for (const oldId of options.replacedSendIds) releaseUnsentPrompt(storage, principal, oldId)
    }
    const targetAgent = target.kind === "agent" || target.kind === "roomDefault" ? target.agent : null
    const targetKernelId = targetAgent?.kernelId ?? (target.kind === "workflowNode" ? target.node.kernelId : null)
    const targetKernel = targetKernelId ? navigator.kernels.get().byId[targetKernelId] : undefined
    const blockCause = promptSendBlockCause(targetKernel)
    let readySent = sent
    let draftToHold = sent
    let storedInIdb = true
    let releaseInFlight: (() => void) | undefined
    if (hasLargeDraftAttachments(sent)) {
      const blobs = hasIdb() ? await loadDraftBlobs().catch(() => null) : null
      if (blobs) {
        if (!preserveDraft) sendingBlobs.current.add(key)
        try {
          const prep = await blobs.prepareAndStoreSend(blobCtx(key), sent, preserveDraft)
          if (!prep) return
          ;({ readySent, draftToHold, storedInIdb, releaseInFlight } = prep)
        } finally {
          if (!preserveDraft) sendingBlobs.current.delete(key)
        }
      } else {
        storedInIdb = false
        draftToHold = withoutExternalDraftAttachments(sent)
      }
    }
    const restoredSends = [...restored.current.get(key) ?? [], ...sameKeyReplaced]
    const restoreEarly = () => {
      if (sameKeyReplaced.length > 0) {
        const copies = restored.current.get(key) ?? new Set<string>()
        for (const oldId of sameKeyReplaced) copies.add(oldId)
        restored.current.set(key, copies)
      }
      if (!preserveDraft) {
        const current = drafts.current.get(key)
        if (current && (current.text || current.attachments.length > 0)) persist(key, current)
        releaseForeignPreHold()
        options?.onDraftCaptured?.()
        return
      }
      const now = drafts.current.get(key) ?? readPromptDraft(storage, principal, key)
      const empty = !now.text && now.attachments.length === 0
      if (empty && options?.capturedChips?.length) skills.restore(key, options.capturedChips)
      put(key, empty ? readySent : { text: [readySent.text, now.text].filter(Boolean).join("\n\n"), attachments: [...readySent.attachments, ...now.attachments] })
      releaseForeignPreHold()
      options?.onDraftCaptured?.()
    }
    if (targetKernel && blockCause) {
      restoreEarly()
      releaseInFlight?.()
      const awayMessage = blockCause.kind === "offline"
        ? `${targetKernel.name} is offline. Your draft is kept; try again when it reconnects.`
        : blockCause.kind === "signed-out"
          ? `Access to ${targetKernel.name} expired. Renew access and try again.`
          : blockCause.kind === "needs-update"
            ? `${targetKernel.name} needs an update before sending.`
            : `${targetKernel.name} could not receive this prompt. Your draft is kept; try again.`
      showFloatingSendRefusal(awayMessage)
      if (targetAgent) navigator.prompts.fail({ agent: targetAgent, action: "send", cause: blockCause, kernelName: targetKernel.name })
      else if (target.kind === "workflowNode") notify(await workflowSendFailureNotice(targetKernel.name, blockCause))
      return
    }
    // Until it leaves for the kernel the send is kept in storage too, so a reload while it waits behind another puts it back in the Prompt bar.
    if (!preserveDraft) cancelPendingPersist(key)
    const preservedDraft = preserveDraft ? (drafts.current.get(key) ?? readPromptDraft(storage, principal, key)) : null
    const sendId = crypto.randomUUID()
    let held = holdUnsentPrompt(storage, principal, { sendId, draftId: key, draft: draftToHold }, restoredSends)
    // Row 3026: browser localStorage (~5 MB) cannot store large files (e.g. 20 MB) that the kernel accepts (up to 64 MiB).
    // If saving fails only because of attachments, keep a text-only reload-recovery copy and still deliver the full prompt.
    if (!held.saved && !held.unavailable && draftToHold.attachments.length > 0) {
      const textOnly = holdUnsentPrompt(storage, principal, { sendId, draftId: key, draft: { text: readySent.text, attachments: [] } }, restoredSends)
      if (textOnly.saved) held = textOnly
    }
    // Row 302 (decided 11-21, UX first): a browser that denies storage outright still sends; only the reload-recovery copy is skipped,
    // and the Prompt bar says once that drafts do not survive a reload here. A reachable storage that refuses (full) keeps the not-sent state.
    const keepsCopy = held.saved
    if (!held.saved) {
      reportUiError("prompt-bar.unsent-save", held.reason)
      if (!held.unavailable) {
        // Nothing was sent, so the draft stays; the pane says so, like any prompt that did not go, and Try again sends it as it is now.
        restoreEarly()
        releaseInFlight?.()
        showFloatingSendRefusal("Browser storage is full. Your draft is kept; free space and try again.")
        if (targetAgent && targetKernel) navigator.prompts.fail({ agent: targetAgent, action: "send", cause: { kind: "unsaved" }, kernelName: targetKernel.name, retry: () => { void sendLatest.current() } })
        else notify(await workflowSendFailureNotice(targetKernel?.name ?? "", { kind: "unsaved" }))
        return
      }
      setStorageUnavailable(true)
    } else {
      releaseForeignPreHold()
    }
    restored.current.delete(key)
    let dispatchFailed = false
    const dispatch = () => {
      if (!keepsCopy) return
      const marked = markUnsentPromptDispatched(storage, principal, sendId)
      if (!marked.saved) { dispatchFailed = true; throw new Error(marked.reason) }
    }
    // The Prompt bar empties at once, as in any chat; a refused send puts the message back unless the person has typed since.
    if (!preserveDraft && partialAnchor.current?.id === key) partialAnchor.current = null
    if (!preserveDraft && dictationAnchor.current?.id === key) dictationAnchor.current = null
    const shouldClearDraft = !preserveDraft && (draftEdits.current.get(key) ?? 0) === edits
    const clearedSaved = shouldClearDraft && put(key, { text: "", attachments: [] }, false)
    setSendRefusalNote(null)
    if (shouldClearDraft) {
      if (key === latest.current.id && input.current) input.current.value = ""
      resetPromptHeight(sourceWindowKey)
      closeFloatingAfterSend()
    }
    // Capture the cleared edit count BEFORE onDraftCaptured restores any follow-up text typed after Enter,
    // so a refused send combines rather than overwriting that follow-up text.
    const cleared = draftEdits.current.get(key) ?? 0
    options?.onDraftCaptured?.()
    if (desktopHiddenRef.current && targetAgent && !turnAwaySinceEnterRef.current) {
      lastHiddenSentAgentRef.current = { kernelId: targetAgent.kernelId, sessionId: targetAgent.sessionId, agentId: targetAgent.agentId }
    }
    if (preserveDraft) {
      const kept = drafts.current.get(key) ?? preservedDraft
      if (kept && (kept.text || kept.attachments.length > 0)) {
        drafts.current.set(key, kept)
        persist(key, kept)
      }
    } else if (!shouldClearDraft && readySent.attachments.length > 0 && loadedDraftBlobs) {
      loadedDraftBlobs.reconcileConcurrentDraft(blobCtx(key), readySent.attachments)
    }
    const selections = options?.capturedSelections ?? skills.selections(key)
    const sentChips = options?.capturedChips ?? skills.take(key)
    // A typed question follows the single speaker button: if double-press deferred idle read_aloud so the kernel's
    // press_to_talk watcher stays unblocked between presses, release that defer as the typed prompt is submitted.
    setDeferReadAloudAfterDoublePress(false)
    // An assistant's sends leave after that machine's first prompt still waiting for its assistant: the person's order.
    const ahead = (firstAhead !== undefined
      ? [firstAhead]
      : [sends.current.get(key), submittedAssistant && sends.current.get(submittedAssistant.kernel_id)]
    ).filter((entry): entry is Promise<unknown> => Boolean(entry))
    const aheadPending = ahead.length > 0
    const roomTarget = !submittedAssistant && (target.kind === "agent" || target.kind === "roomDefault") ? target.agent : null
    const matchingRoom = (tab: ReturnType<typeof activeTabForFrame>) =>
      tab.kind === "room" && !!roomTarget && tab.kernel === roomTarget.kernelId && tab.roomId === roomTarget.sessionId
    const hasWindow = () => currentShell.current.desks.some(desk => desk.windows.some(frame => tabsForFrame(frame).some(matchingRoom)))
    const hadWindow = roomTarget && hasWindow()
    const revealRoomIfHidden = () => {
      if (!roomTarget || latest.current.id !== key || (hadWindow && !hasWindow())) return
      const desk = activeDesk(currentShell.current)
      const shown = desk.windows.some(frame => !frame.minimized && frame.id === desk.focusedWindowId && matchingRoom(activeTabForFrame(frame)))
      const room = roomsOf(navigator.rooms.get(), roomTarget.kernelId).rooms.find(row => row.id === roomTarget.sessionId)
      if (!shown && room) void openRoom({ ...roomTarget, title: room.title }).catch(error => reportUiError("room.open", error))
    }
    const needsTransfer = readySent.attachments.length > 0 && !promptSchedule(readySent.text)
      && promptNeedsFileTransfer(readySent.text, readySent.attachments, uploadFiles.current)
    let uploadReloadNoteWritten = false
    const clearUploadReloadNote = () => {
      if (!uploadReloadNoteWritten) return
      uploadReloadNoteWritten = false
      interruptedDraftNotes.current.set(key, null)
      storage.write(interruptedNoteKey(principal, key), "")
    }
    if (needsTransfer && !storedInIdb) {
      const noteText = uploadReloadNoteText(readySent.attachments, uploadFiles.current)
      if (noteText) {
        // Persist a reload-only note without populating the live tab cache so the active composer stays quiet while uploading.
        interruptedDraftNotes.current.set(key, null)
        storage.write(interruptedNoteKey(principal, key), noteText)
        uploadReloadNoteWritten = true
      }
    }
    const uploadAbort = needsTransfer ? new AbortController() : null
    let ownStagedPending: { readonly id: string; readonly release: () => void } | null = null
    let ownStagedClaimed = false
    let uploadCancelled = false
    const restoreDraftIntoComposer = () => {
      const now = drafts.current.get(key) ?? readPromptDraft(storage, principal, key)
      const editsNow = draftEdits.current.get(key) ?? 0
      const empty = !now.text && now.attachments.length === 0
      const [first, second] = editsNow === restoredAt.current.get(key) ? [now, readySent] : [readySent, now]
      const replaceDraft = (shouldClearDraft && editsNow === cleared) || empty
      if (replaceDraft) skills.restore(key, sentChips)
      put(key, replaceDraft ? readySent : { text: [first.text, second.text].filter(Boolean).join("\n\n"), attachments: [...first.attachments, ...second.attachments] })
      restoredAt.current.set(key, draftEdits.current.get(key) ?? 0)
    }
    const cancelPendingUpload = needsTransfer ? () => {
      if (uploadCancelled || ownStagedClaimed) return
      uploadCancelled = true
      uploadAbort?.abort()
      ownStagedPending?.release()
      clearUploadReloadNote()
      if (keepsCopy) {
        const released = releaseUnsentPrompt(storage, principal, sendId)
        if (!released.saved) reportUiError("prompt-bar.cancel-upload-release", released.reason)
      }
      restoreDraftIntoComposer()
    } : undefined
    if (!options?.stagedPending && targetAgent && (needsTransfer || aheadPending)) {
      ownStagedPending = navigator.prompts.stagePending?.(targetAgent, readySent.text, readySent.attachments, sizesForAttachments(readySent.attachments), cancelPendingUpload) ?? null
      if (ownStagedPending) options?.onSubmitted?.()
    }
    // Open the Assistant sheet or hidden Room immediately on Enter when uploading or queued behind an active send so the sending bubble is visible from ms 0 on phone and slow links (plain text waits for SubmitPrompt acceptance so refused/unfocused sends never open an empty window).
    if ((needsTransfer || ownStagedPending || options?.stagedPending) && submittedAssistant && shouldFocusSubmitted()) onAssistantPromptSubmitted?.(submittedAssistant)
    if (needsTransfer || ownStagedPending) revealRoomIfHidden()
    let uploadedSourceUrls: readonly string[] = []
    let uploadPhaseFailed = false
    const uploaderRef: { current: typeof import("./prompt-file-upload.js") | null } = { current: null }
    const submitted = Promise.all(ahead).then(async () => {
      if (uploadCancelled || uploadAbort?.signal.aborted) {
        throw Object.assign(new Error("The upload was canceled."), { name: "AbortError" })
      }
      let readyAttachments = readySent.attachments
      let readySizes: Readonly<Record<string, number>> | undefined
      if (needsTransfer) {
        try {
          if (!targetKernelId) throw new Error("Choose a machine before sending this file.")
          const uploader = await import("./prompt-file-upload.js")
          uploaderRef.current = uploader
          const transferred = await uploader.uploadPromptAttachments({
            kernelId: targetKernelId,
            text: readySent.text,
            attachments: readySent.attachments,
            uploadFiles: uploadFiles.current,
            getFiles,
            navigator,
            signal: uploadAbort?.signal,
          })
          readyAttachments = transferred.attachments
          readySizes = transferred.sizes
          uploadedSourceUrls = transferred.uploadedSourceUrls
        } catch (error) {
          uploadPhaseFailed = true
          throw error
        }
      }
      if (uploadCancelled || uploadAbort?.signal.aborted) {
        throw Object.assign(new Error("The upload was canceled."), { name: "AbortError" })
      }
      options?.stagedPending?.claim()
      ownStagedClaimed = true
      const stagedId = options?.stagedPending?.id ?? ownStagedPending?.id
      return navigator.prompts.submit(target, readySent.text, readyAttachments, dispatch, selections, stagedId, readySizes)
    })
    const settled = submitted.catch(() => {})
    if (!options?.orderEntry) {
      sends.current.set(key, settled)
      void settled.then(() => { if (sends.current.get(key) === settled) sends.current.delete(key) })
    }
    try {
      await submitted
      clearUploadReloadNote()
      // First let go of the waiting text: the machine keeps it as a draft for as long as it stands here.
      if (keepsCopy) {
        const released = releaseUnsentPrompt(storage, principal, sendId)
        if (!released.saved) reportUiError("prompt-bar.admitted-save", released.reason)
      }
      releaseInFlight?.()
      for (const url of uploadedSourceUrls) releaseUploadFileIfUnused(url)
      if (readySent.attachments.length > 0 && hasIdb()) {
        withBlobs(m => m.deleteUnusedDraftBlobs(blobCtx(key), readySent.attachments.map(a => a.url)))
      }
      options?.onSubmitted?.()
      if (submittedAssistant && shouldFocusSubmitted()) onAssistantPromptSubmitted?.(submittedAssistant)
      revealRoomIfHidden()
      if (clearedSaved || preserveDraft) recoverDraft(key)
      // Clear (or immediately replace) the machine-local continuity draft only once the machine accepted this send
      // and no newer unaccepted send for this target has already taken over the slot.
      const latestSend = sends.current.get(key)
      if (latestSend === undefined || latestSend === settled || latestSend === options?.orderEntry) {
        if (pendingPersist.current?.key === key) flushPersist()
        const currentDraft = drafts.current.get(key) ?? readPromptDraft(storage, principal, key)
        notifyPromptDraftChanged(principal, key, currentDraft, true)
      }
      if (options?.preHoldKey && options.preHoldKey !== key) {
        if (pendingPersist.current?.key === options.preHoldKey) flushPersist()
        const sourceDraft = drafts.current.get(options.preHoldKey) ?? readPromptDraft(storage, principal, options.preHoldKey)
        notifyPromptDraftChanged(principal, options.preHoldKey, sourceDraft, true)
      }
      const nextHistory = [readySent.text, ...latestHistory.current.filter(value => value !== readySent.text)].slice(0, 50)
      latestHistory.current = nextHistory
      setHistory(nextHistory)
      const savedHistory = storage.write(promptHistoryKey(principal), nextHistory)
      if (!savedHistory.saved) { reportUiError("prompt-bar.history-save", savedHistory.reason); return }
    } catch (error) {
      if (ownStagedPending && !ownStagedClaimed) ownStagedPending.release()
      if (uploadCancelled) return
      // Keep the persisted recovery copy and reload-interrupted note intact if the upload failed during page reload/unmount.
      if (!mounted.current || pageUnloading.current) return
      clearUploadReloadNote()
      const held = keepsCopy ? refuseUnsentPrompt(storage, principal, sendId) : { saved: true as const }
      if (!held.saved) reportUiError("prompt-bar.refused-save", held.reason)
      const copies = restored.current.get(key) ?? new Set<string>()
      copies.add(sendId)
      restored.current.set(key, copies)
      // A refused send is never lost: it comes back to the Prompt bar. Words typed since stay after it; an earlier refused send put back stays before it.
      restoreDraftIntoComposer()
      const reasonText = error instanceof Error && error.message.trim() ? error.message.trim() : "Could not send. Your draft is kept; try again."
      showFloatingSendRefusal(reasonText)
      reportUiError("prompt-bar.send", error)
      // A Workflow node has no agent pane notice of its own, so a refused send reports once here instead of returning silently.
      await notifyPromptSendFailure({
        error, uploadPhaseFailed, uploader: uploaderRef.current, target, navigator, dispatchFailed, submittedAssistant, notify,
      })
    } finally {
      releaseInFlight?.()
    }
  }
  const startFromFooter = (explicitPrompt?: PromptDraft): "started" | "warming" | "blocked" => {
    if (!footerNewRoom) return "blocked"
    if (footerReadiness.canStart && footerNewRoom.kernel !== null && footerNewRoom.form.create.ready) {
      begin(footerNewRoom.kernel, footerNewRoom.form.create.options, footerNewRoom.form.create.projectName, { kernel: footerNewRoom.kernel, picks: newRoomSelection.picks, alias: "", agentName: "", ...(footerNewRoom.directory ? { directory: footerNewRoom.directory } : {}) }, true, explicitPrompt)
      return "started"
    }
    if (footerReadiness.warming) {
      if (footerNewRoom.kernel) {
        const provider = footerNewRoom.form.rows.find(row => row.key === "provider")?.value ?? ""
        const account = footerNewRoom.form.rows.find(row => row.key === "account")?.value ?? ""
        const scope = provider && account && newRoomSelection.picks.account ? { provider, account } : undefined
        const workspace = footerNewRoom.workspaceChanged && footerNewRoom.workspaceId ? footerNewRoom.workspaceId : undefined
        navigator.warmLaunch(footerNewRoom.kernel, scope, workspace)
      }
      return "warming"
    }
    return "blocked"
  }
  useEffect(() => {
    if (!pendingNewRoomSend) return
    if (target.kind !== "newRoom" || panel !== null || creating || id !== pendingNewRoomSend.key || (draftEdits.current.get(id) ?? 0) !== pendingNewRoomSend.edits || (!current.text.trim() && current.attachments.length === 0)) {
      setPendingNewRoomSend(null)
      return
    }
    const outcome = startFromFooter()
    if (outcome === "started") { setPendingNewRoomSend(null); return }
    if (outcome === "blocked") { setPendingNewRoomSend(null); sendFirstPrompt.current = true; setPanel("newRoom") }
  }, [pendingNewRoomSend, target.kind, panel, creating, id, current.text, current.attachments.length, footerNewRoom, footerReadiness.key, directory.state])
  const recallPrompt = (text: string) => {
    partialAnchor.current = null
    if (dictation.phase === "starting" || dictation.phase === "listening") {
      // The next words belong after the recalled text, even before the first sound.
      dictationAnchor.current = { id, start: text.length, end: text.length }
      dictationBaseDraft.current = { id, text }
    } else if (dictation.phase === "transcribing") {
      dictation.cancel()
      dictationAnchor.current = null
      dictationBaseDraft.current = null
    }
    put(id, { ...current, text })
  }
  const flushingDictation = useRef(false)
  const ensuringAssistant = useRef(false)
  // Cache the loaded assistant-actions module once imported so recipient handoff runs synchronously without dropping mid-word typing.
  const assistantActionsRef = useRef<typeof import("./assistants/assistant-actions.js") | null>(null)
  // The first prompt on its way: its machine, and the first-assistant draft's edit count when it left.
  const firstPromptInFlight = useRef<{ readonly kernelId: KernelId; readonly edits: number } | null>(null)
  const [flushingSend, setFlushingSend] = useState(false)
  const draftAccess = { read: (key: string) => drafts.current.get(key) ?? readPromptDraft(storage, principal, key), put, edits: (key: string) => draftEdits.current.get(key) ?? 0 }
  // Loads with the assistant actions: a cold Room never runs it.
  const runHandoffDraftToAssistant = (actions: typeof import("./assistants/assistant-actions.js"), source: string, assistant: PersonAssistantRow, pendingSend?: { readonly preEnsureEdits: number; readonly sent: PromptDraft }) =>
    actions.handoffInitialDraft({
      source, target: assistantDraftId(assistant), latestId: latest.current.id,
      alias: id => { initialAssistantAlias.current = id }, anchors: [partialAnchor, dictationAnchor, dictatedSelection],
      loading: loading.current, moved: moved.current, ...draftAccess,
    }, pendingSend)
  const handoffDraftToAssistant = async (source: string, assistant: PersonAssistantRow, pendingSend?: { readonly preEnsureEdits: number; readonly sent: PromptDraft }) => {
    const actions = assistantActionsRef.current ?? (assistantActionsRef.current = await import("./assistants/assistant-actions.js"))
    return runHandoffDraftToAssistant(actions, source, assistant, pendingSend)
  }
  const handoffInitialAssistantDraft = (assistant: PersonAssistantRow, pendingSend?: { readonly preEnsureEdits: number; readonly sent: PromptDraft }) =>
    handoffDraftToAssistant(INITIAL_ASSISTANT_DRAFT_ID, assistant, pendingSend)
  // Words written for the first assistant before there was one belong to that machine's default assistant: they move to it
  // when the person addresses it (opening it, even while their first prompt still waits; or that prompt making it). A
  // default that changes without the person moves nothing.
  const recipientKey = recipient.kind === "assistant" ? recipient.key : null
  useLayoutEffect(() => {
    if (!activeAssistant?.is_default || initialMachine.current !== activeAssistant.kernel_id) return
    // Opened while that machine's first prompt is still on its way: untouched words left with it, and are not a draft.
    const inFlight = firstPromptInFlight.current
    if (inFlight?.kernelId === activeAssistant.kernel_id && draftAccess.edits(INITIAL_ASSISTANT_DRAFT_ID) === inFlight.edits) put(INITIAL_ASSISTANT_DRAFT_ID, { text: "", attachments: [] })
    else if (assistantActionsRef.current) runHandoffDraftToAssistant(assistantActionsRef.current, INITIAL_ASSISTANT_DRAFT_ID, activeAssistant)
    else void handoffInitialAssistantDraft(activeAssistant)
  }, [recipientKey])
  const sendText = dictation.partialText ? displayedText : current.text
  const readLiveDraft = (draftKey: string): PromptDraft => {
    const stored = drafts.current.get(draftKey) ?? readPromptDraft(storage, principal, draftKey)
    const element = input.current
    if (draftKey === latest.current.id && element && !dictation.partialText && !isDictationLive(dictation.phase) && element.value !== stored.text) {
      const synced = { ...stored, text: element.value }
      put(draftKey, synced, false)
      return synced
    }
    return stored
  }
  const dispatchPreparedSend = async (params: {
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
    readonly capturedSelections?: ReturnType<typeof skills.selections>
    readonly capturedChips?: ReturnType<typeof skills.take>
    readonly stagedPending?: { readonly id: string; readonly claim: () => void }
    readonly unanchoredPendingId?: string
    readonly assistantHold?: { readonly before: Promise<unknown> | null; readonly release: () => void }
    readonly onDraftCaptured?: () => void
    readonly deskMode?: {
      readonly unfocusedDeskSend: boolean
      readonly deskMachineId: KernelId | null
      readonly deskDefault: PersonAssistantRow | null
      readonly firstDefaultAssistantMode: boolean
    }
  }) => {
    const {
      sourceKey, sourceWindowKey, draft, liveTarget, liveAssistant, currentRecipient,
      startedWithAssistantFocus, preserveDraft, firstAhead, orderEntry,
      replacedSendIds, preHoldKey, capturedSelections, capturedChips, stagedPending, unanchoredPendingId, assistantHold, onDraftCaptured, deskMode,
    } = params
    const shouldFocusAssistant = (assistant: PersonAssistantRow) => {
      if (startedWithAssistantFocus && !latest.current.frontAssistant) return false
      const now = recipientState.current.recipient
      return latest.current.panel !== "newRoom" && !latest.current.pending && now.kind === "assistant" && now.key === assistantKey(assistant)
    }
    const deliverOptions = {
      orderEntry,
      replacedSendIds,
      preHoldKey,
      capturedSelections,
      capturedChips,
      stagedPending,
      onSubmitted: unanchoredPendingId ? () => clearUnanchoredPending(unanchoredPendingId) : undefined,
      onDraftCaptured,
    }
    if (liveTarget.kind === "newRoom") {
      const needsTransferForNewRoom = !stagedPending && draft.attachments.length > 0 && !promptSchedule(draft.text)
        && promptNeedsFileTransfer(draft.text, draft.attachments, uploadFiles.current)
      await runDispatchNewRoomSend({
        sourceKey, sourceWindowKey, draft, currentRecipient, startedWithAssistantFocus, preserveDraft,
        replacedSendIds, preHoldKey, capturedChips, unanchoredPendingId, assistantHold, deskMode,
        deliverOptions,
        earlyOpenAssistant: Boolean(stagedPending) || needsTransferForNewRoom,
        shouldFocusAssistant, latest,
        footerNewRoomKernel: footerNewRoom?.kernel ?? null,
        newRoomSelection, selectedMachine, kernels, recipientLive,
        firstDefaultAssistantMode, supportsInitialAssistant,
        onEnsureDefaultAssistant, onAssistantPromptSubmitted, ensuringAssistant,
        assistantActionsRef, recipientState,
        initialAssistantDraftId: INITIAL_ASSISTANT_DRAFT_ID,
        initialAssistantAlias, partialAnchor, dictationAnchor, dictatedSelection,
        loading: loading.current, moved: moved.current, draftAccess, assistantDraftId,
        put, inputEl: input.current, redraw: () => redraw(value => value + 1),
        resetPromptHeight, holdAssistantOrder, firstPromptInFlight,
        addUnanchoredPending, clearUnanchoredPending, sizesForAttachments,
        navigator, notify, runHandoffDraftToAssistant,
        deliver: (t, s, a, keep, focus, after, winKey, opts) => deliver(t, s, a, keep, focus, after, winKey, opts),
        draftKeyNow, restored: restored.current, drafts: drafts.current, storage, principal,
        restoreSkills: (k, chips) => skills.restore(k, chips as ReturnType<typeof skills.take>),
        startFromFooter, setPendingNewRoomSend, draftEdits: draftEdits.current,
        setActiveReturnedDraftId, setSheet, sendFirstPrompt, setPanel,
      })
      return
    }
    if (liveTarget.kind === "none") return
    await deliver(liveTarget, draft, liveAssistant, preserveDraft, liveAssistant ? () => shouldFocusAssistant(liveAssistant) : () => false, firstAhead, sourceWindowKey, deliverOptions)
  }
  const queueSendBehindReads = async (params: {
    readonly sourceKey: string
    readonly sourceWindowKey: string
    readonly snapshotDraft: PromptDraft
    readonly liveTarget: PromptTarget
    readonly liveAssistant: PersonAssistantRow | null
    readonly currentRecipient: RecipientState["recipient"]
    readonly startedWithAssistantFocus: boolean
    readonly onDraftCaptured?: () => void
  }) => {
    const { sourceKey, sourceWindowKey, snapshotDraft, liveTarget, liveAssistant, currentRecipient, startedWithAssistantFocus, onDraftCaptured } = params
    if (liveTarget.kind === "none") return
    const unfocusedDeskSend = liveTarget.kind === "newRoom" && latest.current.panel !== "newRoom" && currentRecipient.kind === "shell" && currentRecipient.pin === null
    const deskMachineId = liveTarget.kind === "newRoom"
      ? (currentRecipient.kind === "initialAssistant" ? currentRecipient.kernelId : null) ?? footerNewRoom?.kernel ?? newRoomSelection.kernel ?? selectedMachine ?? listedKernelIds(kernels)[0] ?? null
      : null
    const deskDefault = unfocusedDeskSend ? recipientLive.defaultOn(deskMachineId) : null
    const useDeskDefault = Boolean(unfocusedDeskSend && deskDefault?.session_id && deskDefault.agent_id)
    const useFirstAssistant = Boolean(liveTarget.kind === "newRoom" && !useDeskDefault && (firstDefaultAssistantMode || (unfocusedDeskSend && supportsInitialAssistant)) && onEnsureDefaultAssistant !== undefined && deskMachineId)
    const preHoldKey = useFirstAssistant && currentRecipient.kind === "initialAssistant" ? INITIAL_ASSISTANT_DRAFT_ID : sourceKey
    // Claim pending reads, place the FIFO barrier, and clear the composer synchronously before awaiting the deferred chunk,
    // so a double-Enter never submits twice and follow-up typing starts the next message cleanly.
    const claimed = attachmentLoads.current!.claim(sourceKey, draftKeyNow)
    if (!claimed) return
    const capturedSelections = skills.selections(sourceKey)
    const capturedChips = skills.take(sourceKey)
    let releaseOrder: () => void = () => {}
    let firstAhead: Promise<unknown> | null | undefined
    let orderEntry: Promise<unknown> | undefined
    let assistantHold: { readonly before: Promise<unknown> | null; readonly release: () => void } | undefined
    if (useDeskDefault && deskDefault) {
      assistantHold = holdAssistantOrder(deskDefault.kernel_id)
      releaseOrder = assistantHold.release
    } else if (useFirstAssistant && deskMachineId) {
      assistantHold = holdAssistantOrder(deskMachineId)
      releaseOrder = assistantHold.release
    } else if (liveTarget.kind !== "newRoom") {
      const sendOrderKey = liveAssistant ? assistantDraftId(liveAssistant) : promptDraftId(liveTarget)
      const priorAhead = [sends.current.get(sendOrderKey), liveAssistant && sends.current.get(liveAssistant.kernel_id)].filter((entry): entry is Promise<unknown> => Boolean(entry))
      firstAhead = priorAhead.length > 0 ? Promise.all(priorAhead) : null
      let releaseBarrier!: () => void
      const barrier = new Promise<void>(resolve => { releaseBarrier = resolve })
      const barrierChain = firstAhead ? firstAhead.then(() => barrier) : barrier
      orderEntry = barrierChain
      sends.current.set(sendOrderKey, barrierChain)
      void barrierChain.then(() => { if (sends.current.get(sendOrderKey) === barrierChain) sends.current.delete(sendOrderKey) })
      releaseOrder = releaseBarrier
    }
    if (partialAnchor.current?.id === preHoldKey) partialAnchor.current = null
    if (dictationAnchor.current?.id === preHoldKey) dictationAnchor.current = null
    put(preHoldKey, { text: "", attachments: [] }, false)
    if (preHoldKey === latest.current.id && input.current) input.current.value = ""
    resetPromptHeight(sourceWindowKey)
    closeFloatingAfterSend()
    syncAttachmentLoads()
    onDraftCaptured?.()
    await runQueuedSendBehindReads({
      sourceKey, sourceWindowKey, snapshotDraft, liveTarget, liveAssistant, currentRecipient, startedWithAssistantFocus,
      initialAssistantDraftId: INITIAL_ASSISTANT_DRAFT_ID,
      latestPanel: latest.current.panel, latestPending: latest.current.pending, latestFrontAssistant: latest.current.frontAssistant, latestId: latest.current.id,
      deskMachineId, deskDefault, unfocusedDeskSend, useDeskDefault, useFirstAssistant, firstDefaultAssistantMode,
      claimed, preHoldKey, capturedSelections, capturedChips, firstAhead, orderEntry, releaseOrder, assistantHold,
      storage, principal, navigator, drafts: drafts.current, restored: restored.current,
      skills, draftKeyNow, cancelPendingPersist, setStorageUnavailable,
      sendLatest: () => sendLatest.current(), notify, workflowSendFailureNotice, sizesForAttachments,
      onAssistantPromptSubmitted, addUnanchoredPending, clearUnanchoredPending, put,
      syncAttachmentLoads, removedNow,
      onStorageFullRefusal: () => showFloatingSendRefusal("Browser storage is full. Your draft is kept; free space and try again."),
      dispatchPreparedSend,
    })
  }
  queueRoomCreatedSendRef.current = (key, agent) => {
    const prompt = drafts.current.get(key) ?? readPromptDraft(storage, principal, key)
    void queueSendBehindReads({
      sourceKey: key,
      sourceWindowKey: promptWindowKeyRef.current(),
      snapshotDraft: prompt,
      liveTarget: { kind: "agent", source: "window", agent },
      liveAssistant: null,
      currentRecipient: recipientState.current.recipient,
      startedWithAssistantFocus: false,
    })
  }
  const launchLoadingForNewRoom = (liveTarget: PromptTarget, currentRecipient: RecipientState["recipient"]): boolean => {
    if (liveTarget.kind !== "newRoom") return false
    const unfocusedDesk = latest.current.panel !== "newRoom" && currentRecipient.kind === "shell" && currentRecipient.pin === null
    const machineId = (currentRecipient.kind === "initialAssistant" ? currentRecipient.kernelId : null) ?? footerNewRoom?.kernel ?? newRoomSelection.kernel ?? selectedMachine ?? listedKernelIds(kernels)[0] ?? null
    if (unfocusedDesk && recipientLive.defaultOn(machineId)?.session_id && recipientLive.defaultOn(machineId)?.agent_id) return false
    if (!machineId) return true
    const launch = launchOf(navigator.launch.get(), machineId)
    return launch.catalog === null || launch.defaults === null
  }
  const submitPromptDraft = async (sendOptions?: {
    readonly onDraftCaptured?: () => void
    readonly overrideDraft?: PromptDraft
    readonly preserveDraft?: boolean
  }) => {
    if (targetRestarted || creating || flushingDictation.current) return
    turnAwaySinceEnterRef.current = false
    touchRecipient()
    const startedWithAssistantFocus = !!frontAssistant
    let resolvedDraftId = id
    let draft = sendOptions?.overrideDraft ?? readLiveDraft(resolvedDraftId)
    const preserveDraft = sendOptions?.preserveDraft === true
    if (!sendOptions?.overrideDraft) {
      if (dictation.phase === "starting") {
        dictationBaseDraft.current = null
        partialAnchor.current = null
        dictationAnchor.current = null
        setDictationProblem(null)
        dictation.cancel()
      } else if (isDictationLive(dictation.phase)) {
        // Row 998: stop and flush active dictation before submitting so buffered speech not yet on screen is never dropped.
        const sendDraftId = id
        const visiblePartial = dictation.partialText
        const anchor = partialAnchor.current?.id === sendDraftId ? partialAnchor.current : null
        flushingDictation.current = true
        setFlushingSend(true)
        let finished: { readonly words: string; readonly cancelled: boolean }
        try {
          finished = await dictation.finish()
        } finally {
          flushingDictation.current = false
          setFlushingSend(false)
        }
        const sameConversation = latest.current.id === sendDraftId || (sendDraftId === INITIAL_ASSISTANT_DRAFT_ID && latest.current.id === initialAssistantAlias.current)
        if (finished.cancelled || !sameConversation) return
        resolvedDraftId = latest.current.id
        const latestDraft = drafts.current.get(resolvedDraftId) ?? latest.current.current
        if (!finished.words && visiblePartial) {
          const fallbackAnchor = anchor ?? selectionRange(resolvedDraftId, latestDraft.text.length)
          const inserted = insertDictatedWords(latestDraft.text, fallbackAnchor, visiblePartial)
          draft = { ...latestDraft, text: inserted.text }
          put(resolvedDraftId, draft)
        } else {
          draft = latestDraft
        }
      }
    }
    const sourceWindowKey = promptWindowKeyRef.current()
    const liveTarget = latest.current.target
    if (liveTarget.kind === "none") return
    if (!sendOptions?.overrideDraft && attachmentLoads.current!.hasUnclaimed(resolvedDraftId, draftKeyNow)) {
      if (launchLoadingForNewRoom(liveTarget, recipientState.current.recipient)) return
      await queueSendBehindReads({
        sourceKey: resolvedDraftId,
        sourceWindowKey,
        snapshotDraft: draft,
        liveTarget,
        liveAssistant: latest.current.activeAssistant,
        currentRecipient: recipientState.current.recipient,
        startedWithAssistantFocus,
        onDraftCaptured: sendOptions?.onDraftCaptured,
      })
      return
    }
    if (!draft.text.trim() && draft.attachments.length === 0) return
    await dispatchPreparedSend({
      sourceKey: resolvedDraftId,
      sourceWindowKey,
      draft,
      liveTarget,
      liveAssistant: latest.current.activeAssistant,
      currentRecipient: recipientState.current.recipient,
      startedWithAssistantFocus,
      preserveDraft,
      onDraftCaptured: sendOptions?.onDraftCaptured,
    })
  }
  sendLatest.current = submitPromptDraft
  // The capture overlay outlives renders, so it reads the prompt's current target through this ref.
  const [pendingCaptures, setPendingCaptures] = useState<readonly { readonly id: string; readonly loadId: number; readonly draftKey: string; readonly width: number; readonly height: number; readonly abort: () => void }[]>([])
  const pendingCaptureSeq = useRef(0)
  const captureTarget = useRef({ id, addFiles, client: null as UserAppKernelClient | null, attachmentId: null as string | null })
  captureTarget.current.id = id; captureTarget.current.addFiles = addFiles
  const carryControls = useRef(carry); carryControls.current = carry
  useEffect(() => capture?.mount({
    client: () => captureTarget.current.client, attachmentId: () => captureTarget.current.attachmentId, binding: () => captureTarget.current.id,
    begin: (region, abort) => {
      const captureKey = `capture-${++pendingCaptureSeq.current}`
      const targetDraftKey = captureTarget.current.id
      const captureLoad = attachmentLoads.current!.start(targetDraftKey, [{
        url: `pending-attachment://${captureKey}`,
        filename: "screenshot.png",
        mime: "image/png",
      }])
      let cancelled = false
      const removePending = () => setPendingCaptures(prev => prev.some(item => item.id === captureKey) ? prev.filter(item => item.id !== captureKey) : prev)
      const cancelPending = () => { cancelled = true; captureLoad.resolve({ kind: "cancelled" }); removePending(); syncAttachmentLoads() }
      const abortCapture = () => { cancelPending(); abort() }
      flushSync(() => {
        attachmentLoads.current!.syncLoadingSet(loading.current, moved.current, draftKeyNow)
        setPendingCaptures(prev => [...prev, { id: captureKey, loadId: captureLoad.id, draftKey: targetDraftKey, width: region.width, height: region.height, abort: abortCapture }])
      })
      return {
        finish: async (file, _sourceUrl, check) => {
          try {
            if (cancelled) { captureLoad.resolve({ kind: "cancelled" }); return false }
            check()
            const attached = await captureTarget.current.addFiles([file], targetDraftKey, {
              existingLoad: captureLoad,
              shouldCommit: () => {
                if (cancelled) return false
                try { check(); return true } catch { return false }
              },
              onCommitted: removePending,
            })
            if (!attached) removePending()
            return attached
          } catch (error) {
            captureLoad.resolve(cancelled ? { kind: "cancelled" } : { kind: "failed", error })
            removePending()
            syncAttachmentLoads()
            throw error
          }
        },
        cancel: cancelPending,
      }
    },
    attach: async (file, _sourceUrl, check) => { check(); return captureTarget.current.addFiles([file], captureTarget.current.id) },
    report: message => reportUiError("prompt-bar.overlay", message),
  }), [capture])
  // Files dropped on the Prompt bar or on an agent's pane join the draft as plus would add them; a pane first becomes the prompt's target.
  useEffect(() => {
    const accepts = (event: DragEvent) => Array.from(event.dataTransfer?.types ?? []).includes("Files") && Boolean((event.target as Element | null)?.closest?.(".prompt-bar, [data-room-pane], [data-carried-agent]"))
    // The pane under the dragged files shows that it takes them, with the prototype's pane drop-target border.
    let marked: Element | null = null
    const mark = (pane: Element | null) => { if (pane === marked) return; marked?.classList.remove("drop-target"); pane?.classList.add("drop-target"); marked = pane }
    const over = (event: DragEvent) => {
      if (!accepts(event)) { mark(null); return }
      event.preventDefault(); if (event.dataTransfer) event.dataTransfer.dropEffect = "copy"
      mark((event.target as Element).closest("[data-room-pane], [data-carried-agent]"))
    }
    const leave = (event: DragEvent) => { if (!marked?.contains(event.relatedTarget as Node | null)) mark(null) }
    const end = () => mark(null)
    const drop = (event: DragEvent) => {
      mark(null)
      if (!accepts(event)) return
      event.preventDefault()
      const files = Array.from(event.dataTransfer?.files ?? [])
      if (!files.length) return
      const pane = (event.target as Element).closest("[data-room-pane], [data-carried-agent]")
      // An external file drop dispatches no pointerdown, so the pane the file landed on takes the prompt here: the carried pane keeps or regains it, any other pane releases it.
      flushSync(() => {
        if (!pane) return
        if (pane.hasAttribute("data-carried-agent")) carryControls.current?.focus()
        else {
          carryControls.current?.releaseFocus()
          if (!pane.contains(document.activeElement)) pane.querySelector<HTMLElement>(".agent-terminal")?.focus({ preventScroll: true })
        }
      })
      // That pane's agent is now the prompt's target; start reading synchronously so an immediate Enter never outraces the drop.
      void captureTarget.current.addFiles(files, captureTarget.current.id)
    }
    document.addEventListener("dragover", over)
    document.addEventListener("dragleave", leave)
    document.addEventListener("dragend", end)
    document.addEventListener("drop", drop)
    return () => { mark(null); document.removeEventListener("dragover", over); document.removeEventListener("dragleave", leave); document.removeEventListener("dragend", end); document.removeEventListener("drop", drop) }
  }, [])
  // Like the capture overlay, the notes overlay outlives renders; it reads the draft and the kernel link of the current target.
  const noteTarget = useRef({ id, addFiles, client: null as KernelLink | null, sessionId: null as string | null, scope: "" })
  noteTarget.current.id = id; noteTarget.current.addFiles = addFiles; noteTarget.current.sessionId = room?.sessionId ?? null
  noteTarget.current.scope = JSON.stringify([principal, room?.kernelId ?? null])
  useEffect(() => notes?.mount({
    client: () => noteTarget.current.client, binding: () => noteTarget.current.id, scope: () => noteTarget.current.scope, sessionId: () => noteTarget.current.sessionId,
    // A refused addition must reach the composer, which keeps the typed comment for another try.
    attach: async note => {
      if (!await noteTarget.current.addFiles([noteFile(note)], noteTarget.current.id)) throw new Error("The note was not added to the draft. Wait for any file still being attached, then send the note again.")
    },
    report: message => reportUiError("prompt-bar.overlay", message),
  }), [notes])
  // A selection is noted through the target's kernel link, so it is prepared whenever the target changes,
  // and again at growing intervals while the kernel is unreachable: the Room recovers on its own and this link must follow.
  useEffect(() => {
    noteTarget.current.client = null
    if (!notes) return
    let current = true, delay = noteRetryFirstMs, timer: ReturnType<typeof setTimeout> | undefined, pendingRetry = false
    const schedule = () => {
      if (!current) return
      if (typeof document !== "undefined" && document.hidden) { pendingRetry = true; return }
      pendingRetry = false
      timer = setTimeout(prepare, delay); delay = Math.min(delay * 2, noteRetryMaxMs)
    }
    const prepare = () => {
      timer = undefined
      navigator.prompts.prepare(target)
        .then(prepared => { if (current) noteTarget.current.client = prepared?.link ?? null })
        .catch(() => { schedule() })
    }
    const onVisibility = () => {
      if (typeof document === "undefined" || document.hidden) {
        if (timer !== undefined) { clearTimeout(timer); timer = undefined; pendingRetry = true }
      } else if (pendingRetry) {
        pendingRetry = false
        prepare()
      }
    }
    if (typeof document !== "undefined") document.addEventListener("visibilitychange", onVisibility)
    prepare()
    return () => { current = false; if (typeof document !== "undefined") document.removeEventListener("visibilitychange", onVisibility); clearTimeout(timer) }
  }, [notes, id])
  const captureRegion = async (event: Event) => {
    if (!capture) return
    setPanel(null)
    // Get the floating composer cleanly out of the way before region selection starts; addFiles re-opens it with the captured tile.
    if (desktopHiddenRef.current && floatingOpenRef.current) flushSync(() => closeDesktopFloating(false))
    try {
      const prepared = await navigator.prompts.prepare(target)
      captureTarget.current.client = prepared ? kernelLinkClient(prepared.link) : null; captureTarget.current.attachmentId = prepared?.attachmentId ?? null
      if (!capture.start(event)) reportUiError("prompt-bar.capture", "Capture region did not start")
    } catch (error) { reportUiError("prompt-bar.capture", error) }
  }
  // A picture tile opens the editor and a note tile reopens its composer; Done replaces the tile in place, and a picture keeps its undo history while its tile lives.
  const editAttachment = async (index: number, tile: DOMRect) => {
    const attachment = current.attachments[index], key = id
    if (!attachment?.contents_base64) return
    await editPromptAttachment({
      attachment, key, tile, capture, notes, draftKeyNow,
      readDraft: draftKey => drafts.current.get(draftKey) ?? readPromptDraft(storage, principal, draftKey),
      put, editedVersions,
    })
  }
  const hasUnclaimedLoad = attachmentLoads.current!.hasUnclaimed(id, draftKeyNow)
  const hasWaitingSend = attachmentLoads.current!.hasWaitingSend(id, draftKeyNow)
  const readingBlocksSend = hasUnclaimedLoad && launchLoadingForNewRoom(target, recipient)
  const hasDraftOrDictation = Boolean(sendText.trim() || current.attachments.length || dictationLive || hasUnclaimedLoad)
  // A working agent, or one the kernel says a Stop ends waits of: the Stop button and Escape both offer it.
  const stoppable = !targetRestarted && (working || stopTurn.ends.length > 0)
  stopEscapeStateRef.current = { agent, targetRestarted, stoppable, stopAccepted: stopTurn.accepted, stopStopping: stopTurn.stopping, stopPress: stopAsked.press }
  // On the phone there is no Escape key: keep a one-press Stop button beside Send while a draft or active dictation stands in the field.
  const phoneStopBesideSend = phone.active && stoppable && !stopTurn.accepted && hasDraftOrDictation
  // Nothing to queue: the button is Stop. A draft or active dictation keeps it Send, which queues the draft behind the turn.
  const stopNow = stoppable && !stopTurn.accepted && !phoneStopBesideSend && (stopTurn.stopping || !hasDraftOrDictation)
  // Once shown, Stop stays a moment: a turn that ends by itself within it does not flash the button between Stop and Send.
  // A Stop the person pressed hands back to Send as soon as the kernel takes it.
  if (stopTurn.stopping || stopTurn.accepted) stopSince.current = null
  else if (stopNow && stopSince.current === null) stopSince.current = Date.now()
  const stopHeld = !targetRestarted && !stopNow && !stopTurn.accepted && !stopTurn.stopping && stopSince.current !== null && Date.now() - stopSince.current < stopHoldMs && !hasDraftOrDictation
  if (!stopNow && !stopHeld) stopSince.current = null
  const stopMode = stopNow || stopHeld
  useEffect(() => {
    if (!stopHeld || stopSince.current === null) return
    const timer = setTimeout(() => releaseStop(value => value + 1), Math.max(0, stopSince.current + stopHoldMs - Date.now()))
    return () => clearTimeout(timer)
  }, [stopHeld])
  const keyPlatform = useKeyPlatform()
  const sendTooltip = phone.active ? "Send prompt" : `Enter for queuing\n${keyPlatform === "mac" ? "Command" : "Ctrl"}+Enter for queuing\nShift+Enter for new line`
  const stopLabel = stopTurn.stopping ? "Stopping…" : "Stop turn"
  const sendLabel = stopMode ? stopLabel : "Send prompt"
  const newRoomHint = phone.active ? "Start a Room…" : "Ask to start a new Room…"
  const placeholder = matchedAssistant ? `Ask ${matchedAssistantName}…` : firstDefaultAssistantMode ? "Ask an assistant…" : target.kind === "newRoom" ? newRoomHint : target.kind === "none" ? target.reason : `Message ${name || "an agent"}…`
  const newRoomSourceDraftId = (retryDraftId: string | undefined) =>
    activeMachineDraft?.draftId ?? retryDraftId ?? (panel === "newRoom" ? dialogDraftKey : target.kind === "newRoom" && !firstDefaultAssistantMode && !creating ? newRoomDraftId : null)
  deliverRef.current = deliver
  moveDraftToCreatingRef.current = creatingId => {
    const draftId = JSON.stringify([null, "creatingRoom", creatingId])
    const source = newRoomSourceDraftId(dialogRetry?.draftId)
    const prompt = source ? (drafts.current.get(source) ?? readPromptDraft(storage, principal, source)) : current
    const sourceReading = source ? attachmentLoads.current!.hasAny(source, draftKeyNow) : false
    const shouldSend = sendFirstPrompt.current || dialogRetry?.sendFirstPrompt === true || Boolean(prompt.text.trim() || prompt.attachments.length > 0 || sourceReading)
    sendFirstPrompt.current = false
    sendFirstPromptByDraft.current.set(draftId, shouldSend)
    const remembered = rememberCreationDraft(storage, principal, draftId)
    if (!remembered.saved) reportUiError("prompt-bar.draft-index", remembered.reason)
    if (source) {
      if (put(draftId, prompt) && remembered.saved) {
        put(source, { text: "", attachments: [] }); forgetCreationDraft(storage, principal, source); rememberedCreations.current.delete(source)
      }
      if (sourceReading) { moved.current.set(source, draftId); attachmentLoads.current!.move(source, draftId); attachmentLoads.current!.syncLoadingSet(loading.current, moved.current, draftKeyNow) }
      machineRoom.moveSheetMemory(source, draftId)
    }
    if (activeMachineDraft && source === activeMachineDraft.draftId) {
      const nextReturned = returnedMachineDraftsRef.current.filter(item => item.draftId !== source)
      returnedMachineDraftsRef.current = nextReturned
      setReturnedMachineDrafts(nextReturned)
      setActiveReturnedDraftId(null)
    }
    if (dialogRetry && source === dialogRetry.draftId) {
      if (dialogRetry.creatingId) creation.drop(dialogRetry.creatingId)
      setRetries(previous => previous.filter(item => item !== dialogRetry))
    }
    return draftId
  }
  restoreCreatingDraftRef.current = draftId => {
    // Keep the returned launch's prompt and any in-flight attachments in its own creation draft key (`returnedMachineDrafts[i].draftId`) so reopening New Room never overwrites another draft.
    sendFirstPromptByDraft.current.delete(draftId)
  }
  // The window of the new Room opens in the frame of the click; the kernel's answer names the Room, and a refusal closes the window and reopens the popup with the choices and the reason.
  const begin = (kernelId: KernelId, options: NewRoomOptions, projectName: string | null, draft: NewRoomDraft, sendOnCreate?: boolean, explicitPrompt?: PromptDraft) => {
    const activeRetry = panel === "newRoom" ? dialogRetry : null
    if (panel === "newRoom") {
      if (latest.current.panel !== "newRoom") return
      latest.current.panel = activeRetry && retries.length > 1 ? "newRoom" : null
    }
    const source = newRoomSourceDraftId(activeRetry?.draftId)
    beginNewRoomCreation({
      kernelId, options, projectName, draft, sendOnCreate, explicitPrompt,
      panel, dialogRetry, retriesLength: retries.length, sendFirstPrompt, source,
      storage, principal, drafts: drafts.current, rememberedCreations: rememberedCreations.current,
      latestId: latest.current.id, inputEl: input.current, attachmentLoads: attachmentLoads.current!,
      loading: loading.current, moved: moved.current, draftKeyNow, machineRoom,
      activeMachineDraft, returnedMachineDraftsRef, setReturnedMachineDrafts, setActiveReturnedDraftId,
      creation, setPanel, setRetries, navigator, setNewRoomSelection, setOpening, put,
      queueRoomCreatedSend: queueRoomCreatedSendRef.current,
      deliver: (target, prompt) => deliver(target, prompt),
    })
  }
  const beginDictation = () => {
    voiceConversationEndRef.current?.()
    if (dictation.phase === "idle") {
      dictationBaseDraft.current = { id, text: current.text }
      const range = { id, ...selectionRange(id, current.text.length) }
      dictationAnchor.current = range
      partialAnchor.current = range
    }
    if (phone.active) input.current?.blur()
    else input.current?.focus()
    dictation.toggle()
  }
  const cancelDictationSession = () => {
    const saved = dictationBaseDraft.current
    dictationBaseDraft.current = null
    partialAnchor.current = null
    dictationAnchor.current = null
    setDictatedDraftId(null)
    dictation.cancel()
    setDictationProblem(null)
    if (saved && saved.id === id) {
      const latestDraft = drafts.current.get(id) ?? readPromptDraft(storage, principal, id)
      if (latestDraft.text !== saved.text) put(id, { ...latestDraft, text: saved.text })
    }
  }
  // On phone, opening the + bottom sheet covers the screen, and dictation errors float above the composer without
  // changing its height; expanding the prompt bar for either would resize --phone-prompt-height on .shell and shift controls.
  const visiblePendingCaptures = pendingCaptures.filter(item => draftKeyNow(item.draftKey) === id && !attachmentLoads.current!.isClaimed(item.loadId))
  const hasAttachments = current.attachments.length > 0 || visiblePendingCaptures.length > 0
  const dictatedOpen = dictatedDraftId === id && current.text.trim().length > 0
  const recipientRemovedNote = target.kind === "none" && (heldAssistant?.kind === "removed" || removedRoom)
  const expanded = phone.active && !phone.folded && (phone.focused || promptFocused || dictatedOpen || hasAttachments || skills.chips.length > 0 || storageUnavailable || phoneStopBesideSend || recipientRemovedNote || (panel !== null && panel !== "plus") || phoneSheetOpen || dictationLive)
  const phoneExpanded = !compact || expanded || dictationLive
  // Row 2219: tapping a collapsed phone prompt expands it upward so the bottom controls row (including
  // "Select model") slides directly under the finger. Guard against both single-tap tap-through and a rapid
  // same-spot follow-up tap landing on the control that just slid under the collapsed composer's coordinates.
  const composerTapGuardRef = useRef<{
    startedInComposer: boolean
    sawControlPointerDown: boolean
    expandGuardUntil: number
    collapsedTap: { x: number; y: number; until: number } | null
  }>({
    startedInComposer: false,
    sawControlPointerDown: false,
    expandGuardUntil: 0,
    collapsedTap: null,
  })
  const prevPhoneExpandedRef = useRef(phoneExpanded)
  useLayoutEffect(() => {
    if (compact && !prevPhoneExpandedRef.current && phoneExpanded) {
      composerTapGuardRef.current.expandGuardUntil = Date.now() + 450
      composerTapGuardRef.current.sawControlPointerDown = false
    } else if (compact && !phoneExpanded) {
      composerTapGuardRef.current.collapsedTap = null
    }
    prevPhoneExpandedRef.current = phoneExpanded
  }, [compact, phoneExpanded])
  const openNewRoomSettings = useCallback(() => { setSheet(null); setActiveReturnedDraftId(null); setPanel("newRoom") }, [])
  const onNewRoomPickedRef = useRef<(kernel: KernelId, picks: NewRoomPicks, field?: "workspace" | "worktree" | "model" | "account" | "variant" | "access" | "serviceTier") => void>(() => {})
  onNewRoomPickedRef.current = (kernel, picks, field) => {
    rememberPromptPicks(storage, principal, kernel, picks)
    bumpPicksRevision(value => value + 1)
    if (field === "serviceTier") {
      setRetries(current => [...syncRetryServiceTierPicks({ retries: current, kernel, picks, kernels, navigator })])
    }
  }
  const onNewRoomPicked = useCallback((kernel: KernelId, picks: NewRoomPicks, field?: "workspace" | "worktree" | "model" | "account" | "variant" | "access" | "serviceTier") => { onNewRoomPickedRef.current(kernel, picks, field) }, [])

  const addFilesRef = useRef<(files: File[]) => void>(() => {})
  addFilesRef.current = files => { void addFiles(files) }
  const onFileInput = useCallback((files: File[]) => { addFilesRef.current(files) }, [])

  // Sync the textarea value imperatively so React 19 does not rewrite defaultValue (a childList DOM mutation that invalidates Blink :has() ancestors) on every keystroke.
  // Must run before restoring programmatic selection so setSelectionRange is not reset to the end.
  useLayoutEffect(() => {
    const element = input.current
    if (!element) return
    const liveDisplayed = partialInsertion ? partialInsertion.text : (drafts.current.get(id)?.text ?? displayedText)
    if (element.value !== liveDisplayed) element.value = liveDisplayed
    if (partialCursor !== null) {
      if (!phone.active || element.ownerDocument.activeElement === element) element.setSelectionRange(partialCursor, partialCursor)
      if (partialCursor === liveDisplayed.length && element.scrollHeight > element.clientHeight) element.scrollTop = element.scrollHeight
    }
  }, [id, displayedText, partialCursor, phone.active, revision])
  useLayoutEffect(() => {
    const selection = dictatedSelection.current
    dictatedSelection.current = null
    if (selection?.id === id && input.current) {
      if (selection.focus) input.current.focus()
      if (!phone.active || selection.focus || input.current.ownerDocument.activeElement === input.current) {
        input.current.setSelectionRange(selection.cursor, selection.cursor)
      }
    }
  }, [id, current.text, revision, phone.active])
  useLayoutEffect(() => {
    const pending = pendingEarlyFocusRef.current
    if (!pending) return
    if (!shellRevealed || (phone.active && phone.folded) || desktopHiddenPendingRef.current || (desktopHiddenRef.current && !floatingOpenRef.current)) return
    pendingEarlyFocusRef.current = null
    const element = input.current
    if (!element || latest.current.id !== pending.id) return
    if (pending.focus) {
      element.focus()
      element.setSelectionRange(pending.start, pending.end)
    }
  }, [earlyFocusSeq, shellRevealed, phone.active, phone.folded, desktopHidden, desktopPromptHidePending, floatingOpen, id, revision])
  const onResizePointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.button !== 0 && event.pointerType !== "touch") return
    const element = input.current
    const view = element?.ownerDocument.defaultView
    if (!element || !view) return
    event.preventDefault()
    event.stopPropagation()
    const key = promptWindowKeyRef.current()
    const bounds = measureComposerDragBounds(element, phone.active, hasAttachments)
    const startHeight = Number.parseFloat(element.style.height) || element.getBoundingClientRect().height || bounds.lineHeight
    const startY = event.clientY
    const handleEl = event.currentTarget
    try { handleEl.setPointerCapture?.(event.pointerId) } catch { /* synthetic/JSDOM pointer events have no active pointer id */ }
    setResizingPrompt(true)
    const onMove = (moveEvent: PointerEvent) => {
      if (moveEvent.pointerId !== event.pointerId) return
      const raw = startHeight + (startY - moveEvent.clientY)
      const clamped = Math.round(Math.max(bounds.minHeight, Math.min(bounds.maxHeight, raw)))
      setPromptManualHeight(key, clamped)
    }
    const finish = (endEvent?: PointerEvent) => {
      if (endEvent && endEvent.pointerId !== event.pointerId) return
      view.removeEventListener("pointermove", onMove)
      view.removeEventListener("pointerup", finish)
      view.removeEventListener("pointercancel", finish)
      resizeCleanupRef.current = null
      setResizingPrompt(false)
    }
    resizeCleanupRef.current?.()
    resizeCleanupRef.current = () => finish()
    view.addEventListener("pointermove", onMove)
    view.addEventListener("pointerup", finish)
    view.addEventListener("pointercancel", finish)
  }
  const onResizeKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    const element = input.current
    if (!element) return
    const key = promptWindowKeyRef.current()
    const bounds = measureComposerDragBounds(element, phone.active, hasAttachments)
    const currentHeight = manualHeight ?? (Number.parseFloat(element.style.height) || bounds.lineHeight)
    let next: number | null | undefined
    if (event.key === "ArrowUp") next = Math.min(bounds.maxHeight, currentHeight + bounds.lineHeight)
    else if (event.key === "ArrowDown") next = Math.max(bounds.minHeight, currentHeight - bounds.lineHeight)
    else if (event.key === "PageUp") next = Math.min(bounds.maxHeight, currentHeight + bounds.lineHeight * 3)
    else if (event.key === "PageDown") next = Math.max(bounds.minHeight, currentHeight - bounds.lineHeight * 3)
    else if (event.key === "Home") next = bounds.minHeight
    else if (event.key === "End") next = bounds.maxHeight
    else if (event.key === "Escape" || event.key === "0") next = null
    if (next === undefined) return
    event.preventDefault()
    event.stopPropagation()
    setPromptManualHeight(key, next === null ? null : Math.round(next))
  }
  const showResizeHandle = (!phone.active || phoneExpanded) && !dictationLive && !unlockedTalkRunning && !desktopHidden
  const hasPromptSettings = target.kind === "newRoom" || Boolean(agent)
  const promptBannerProblem = dictationProblem ?? voiceConversationProblem ?? unlockedTalkProblem
  const forceDesktopFloat = dictationLive || voiceConversationActive || Boolean(promptBannerProblem) || Boolean(sendRefusalNote) || Boolean(unlockedTalkRunning)
  const desktopFloating = desktopHidden && (floatingOpen || forceDesktopFloat)
  const desktopHiddenPending = !compact && !desktopHidden && desktopPromptHidePending && !promptFocused && displayedText.length === 0 && !hasAttachments && skills.chips.length === 0 && !forceDesktopFloat && panel === null
  desktopHiddenPendingRef.current = desktopHiddenPending
  const promptBoxHidden = desktopHidden && !desktopFloating
  const promptBoxConcealed = promptBoxHidden || desktopHiddenPending
  const prevPromptBoxHiddenRef = useRef(promptBoxConcealed)
  const showHiddenStop = desktopHidden && !desktopFloating && stoppable && !stopTurn.accepted
  const handleFloatingOpenChange = useCallback((open: boolean) => {
    setFloatingOpen(open)
    if (!open) setPanel(current => current === "newRoom" ? current : null)
  }, [])
  // Single transition point: whenever the prompt enters "hidden and no floating box" (from shown bar or from open floating box, even before the floating chunk loads), clear non-dialog panels and notify every menu anchored to this bar once. Never fires on initial mount with a hidden bar.
  useLayoutEffect(() => {
    const wasHidden = prevPromptBoxHiddenRef.current
    prevPromptBoxHiddenRef.current = promptBoxConcealed
    if (!wasHidden && promptBoxConcealed) {
      setPanel(current => current === "newRoom" ? current : null)
      const barEl = phone.bar.current
      if (barEl && barEl.closest<HTMLElement>("[data-terminal-os]")?.style.visibility !== "hidden") {
        const EventCtor = barEl.ownerDocument.defaultView?.Event ?? Event
        barEl.dispatchEvent(new EventCtor("chariox:floating-prompt-closed"))
      }
    }
  }, [promptBoxConcealed])
  // Run after floating origin layout writes --fp-max-height so manual heights and growing drafts clamp to the anchor's remaining space.
  useComposerSize(input, displayedText, hasAttachments, phone.active, expanded, skills.chips.length > 0, storageUnavailable, manualHeight, revision, floatingBudgetKey)
  return <div ref={phone.bar} role="region" onKeyDown={event => { if (event.key === "Escape") { event.stopPropagation(); setPendingNewRoomSend(null); if (panel) { setPanel(null); if (!desktopHidden || desktopFloating) input.current?.focus() } else if (desktopFloating) { closeDesktopFloating(true) } else if (!desktopHidden) { setPanel(null); input.current?.focus() } } }} data-prompt-bar data-desktop-hidden={desktopHidden ? "true" : undefined} data-desktop-hidden-pending={desktopHiddenPending ? "true" : undefined} data-desktop-floating={desktopHidden ? String(desktopFloating) : undefined} inert={desktopHiddenPending ? true : undefined} aria-hidden={desktopHiddenPending ? "true" : undefined} data-has-prompt-settings={hasPromptSettings ? "true" : undefined} data-composer-recipient={recipientShown ? recipientLabel(recipientShown) : "room"} data-composer-target={composerTargetId || undefined} data-dictating={dictationLive ? "true" : undefined} data-unlocked-talk={unlockedTalkRunning && unlockedTalk ? unlockedTalk.talk.state : undefined} data-draft-revision={revision} data-phone-expanded={compact ? String(phoneExpanded) : undefined} data-phone-folded={phone.active && phone.folded && !unlockedTalkRunning && !unlockedTalkProblem} data-phone-typing={phone.typing} className="prompt-bar" aria-label="Prompt bar" {...cachedViewMarks("prompt-bar", true)}
    onTouchStartCapture={event => {
      if (!compact) return
      const targetEl = event.target as Element | null
      if (targetEl?.closest("[data-prompt-input]")) {
        composerTapGuardRef.current.startedInComposer = true
        if (!phoneExpanded) {
          const now = Date.now()
          composerTapGuardRef.current.expandGuardUntil = now + 450
          const touch = event.touches[0]
          if (touch && (touch.clientX !== 0 || touch.clientY !== 0)) {
            composerTapGuardRef.current.collapsedTap = { x: touch.clientX, y: touch.clientY, until: now + 350 }
          }
        }
      } else if (targetEl?.closest(".prompt-controls button")) {
        composerTapGuardRef.current.startedInComposer = false
        if (phoneExpanded) composerTapGuardRef.current.sawControlPointerDown = true
      } else {
        composerTapGuardRef.current.startedInComposer = false
      }
    }}
    onPointerDownCapture={event => {
      // Keep the keyboard and the tapped control in place until its click opens the picker or sends; mic taps collapse the phone keyboard.
      const targetEl = event.target as Element
      if (compact) {
        if (targetEl.closest("[data-prompt-input]")) {
          composerTapGuardRef.current.startedInComposer = true
          if (!phoneExpanded) {
            const now = Date.now()
            composerTapGuardRef.current.expandGuardUntil = now + 450
            if (event.clientX !== 0 || event.clientY !== 0) {
              composerTapGuardRef.current.collapsedTap = { x: event.clientX, y: event.clientY, until: now + 350 }
            }
          }
        } else if (targetEl.closest(".prompt-controls button")) {
          composerTapGuardRef.current.startedInComposer = false
          if (phoneExpanded) composerTapGuardRef.current.sawControlPointerDown = true
        } else {
          composerTapGuardRef.current.startedInComposer = false
        }
      }
      if (phone.active && phone.focused && targetEl.closest(".prompt-box button, .prompt-settings button") && !targetEl.closest("[data-action='toggle-microphone'], [data-action='cancel-dictation'], [data-action='toggle-voice-conversation']")) event.preventDefault()
    }}
    onClickCapture={event => {
      if (!compact) return
      const targetEl = event.target as Element | null
      const controlButton = targetEl?.closest(".prompt-controls button")
      if (!controlButton) {
        composerTapGuardRef.current.startedInComposer = false
        return
      }
      const guard = composerTapGuardRef.current
      const now = Date.now()
      const blockedByComposerGesture = guard.startedInComposer
      const blockedByRecentExpand = !guard.sawControlPointerDown && event.detail > 0 && now < guard.expandGuardUntil
      const blockedBySameSpotAfterExpand =
        event.detail > 0
        && guard.collapsedTap !== null
        && now < guard.collapsedTap.until
        && (event.clientX !== 0 || event.clientY !== 0)
        && Math.hypot(event.clientX - guard.collapsedTap.x, event.clientY - guard.collapsedTap.y) <= 28
      guard.startedInComposer = false
      guard.sawControlPointerDown = false
      if (blockedByComposerGesture || blockedByRecentExpand || blockedBySameSpotAfterExpand) {
        event.preventDefault()
        event.stopPropagation()
        input.current?.focus()
      }
    }}>
    {unlockedTalkRunning ? <UnlockedTalkGlassMark /> : null}
    {desktopHidden && floatingChunk.module ? (
      <floatingChunk.module.DesktopFloatingPromptRuntime
        barRef={phone.bar}
        promptBoxRef={promptBox}
        inputRef={input}
        apiRef={floatingApiRef}
        voiceOrDictationActiveRef={voiceOrDictationActiveRef}
        floatingOpen={floatingOpen}
        onFloatingOpenChange={handleFloatingOpenChange}
        onClearSendRefusal={clearFloatingNotices}
        onRestorePrompt={restoreDesktopPrompt}
        onBudgetKeyChange={setFloatingBudgetKey}
        desktopFloating={desktopFloating}
        forceOpen={forceDesktopFloat}
        showHiddenStop={showHiddenStop}
        stopLabel={stopLabel}
        stopBusy={stopTurn.stopping}
        stopDisabled={targetRestarted}
        onStopTurn={() => { if (!targetRestarted) stopAsked.press() }}
        displayedText={displayedText}
        hasAttachments={hasAttachments}
        desktopQuestionSignal={desktopQuestionSignal}
        layoutDepsKey={`${Number(dictationLive)}:${Number(voiceConversationActive)}:${promptBannerProblem ?? ""}:${sendRefusalNote ?? ""}:${panel ?? ""}:${Number(skills.open)}:${returnedMachineDrafts.length}`}
      />
    ) : null}
    {phone.active && phone.folded && !unlockedTalkRunning && !unlockedTalkProblem ? (
      <>
        {voiceConversationState ? (() => {
          const stateText = voiceConversationState === "connecting" ? "Connecting" : voiceConversationState === "reconnecting" ? "Reconnecting" : voiceConversationState === "listening" ? "Listening" : voiceConversationState === "thinking" ? "Thinking" : "Speaking"
          return (
            <button
              type="button"
              className="phone-folded-voice"
              data-action="end-voice-conversation"
              data-voice-state={voiceConversationState}
              data-voice-speaker={voiceConversationSpeaker === null ? undefined : voiceConversationSpeaker ? "on" : "muted"}
              aria-label={`End live voice conversation (${stateText})`}
              onMouseDown={event => { event.preventDefault() }}
              onPointerDown={event => { event.preventDefault() }}
              onClick={() => { voiceConversationEndRef.current?.() }}
            >
              <svg className="icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" aria-hidden="true">
                <line className="voice-bar voice-bar-1" x1="4" y1="10" x2="4" y2="14" />
                <line className="voice-bar voice-bar-2" x1="8" y1="6" x2="8" y2="18" />
                <line className="voice-bar voice-bar-3" x1="12" y1="4" x2="12" y2="20" />
                <line className="voice-bar voice-bar-4" x1="16" y1="7" x2="16" y2="17" />
                <line className="voice-bar voice-bar-5" x1="20" y1="10" x2="20" y2="14" />
              </svg>
              <span className="phone-folded-voice-state">{stateText}</span>
              <span className="phone-folded-voice-end">End</span>
            </button>
          )
        })() : null}
        <button type="button" className="phone-show-prompt" data-action="show-prompt" onClick={() => { flushSync(() => phone.fold(false)); input.current?.focus() }}>Show prompt</button>
      </>
    ) : null}
    {!desktopHidden || desktopFloating ? <SkillPickerMenu key={`skills:${id}`} phone={phone.active} picker={skills} /> : null}
    {promptBannerProblem ? <DictationBanner problem={promptBannerProblem} actionLabel={dictationProblem && dictation.canUnmuteMic ? "Unmute" : undefined} actionBusy={dictationProblem ? dictation.unmuting : undefined} onAction={dictationProblem && dictation.canUnmuteMic ? () => { void dictation.unmuteAndRetry() } : undefined} onDismiss={() => { setDictationProblem(null); setVoiceConversationProblem(null); if (unlockedTalkProblem) stopUnlockedTalk() }} /> : null}
    {unanchoredPending.length > 0 ? (
      <div className="prompt-bar-pending ap" data-unanchored-pending>
        {unanchoredPending.map(row => (
          <article key={row.id} className="terminal-os-turn ap-turn live" data-pending-prompt={row.id} data-prompt-state="waiting" aria-busy="true">
            <div className="pane-transcript-prompt">
              <div data-entry-key={`pending:${row.id}`}>
                <section className="freeform-message freeform-user-prompt">
                  <LazySentAttachmentStrip attachments={row.attachments} sizes={row.attachmentSizes} />
                  {row.text.trim() ? <p>{row.text.trim()}</p> : null}
                </section>
              </div>
            </div>
            <div className="ap-info"><div className="ap-meta"><span className="ap-meta-text">sending…</span></div></div>
          </article>
        ))}
      </div>
    ) : null}
    <div
      ref={promptBox}
      className={`prompt-box${keyboardFocus ? " keyboard-focus" : ""}`}
      inert={desktopHidden && !desktopFloating ? true : undefined}
      onPointerDown={event => {
        if (!event.currentTarget.contains(event.target as Node | null)) return
        if (!(event.target as Element | null)?.closest("[data-action='hide-prompt-bar']")) markPromptUsedRef.current()
        if ((event.target as Element | null)?.closest("textarea, input, [data-prompt-resize-handle]")) return
        clearPointerRelease()
        pointerInPromptBox.current = true
      }}
      onMouseDown={event => {
        if (!event.currentTarget.contains(event.target as Node | null)) return
        if ((event.target as Element | null)?.closest("textarea, input, [data-prompt-resize-handle]")) return
        clearPointerRelease()
        pointerInPromptBox.current = true
        // Keep the phone card expanded while WebKit/Safari resolves a tap on a non-focusable button.
        if (compact) event.preventDefault()
      }}
      onClick={event => {
        if (!event.currentTarget.contains(event.target as Node | null)) return
        if (pointerInPromptBox.current) releasePromptPointer()
      }}
      onFocus={event => {
        if (!event.currentTarget.contains(event.target as Node | null)) return
        if (!(event.target as Element | null)?.closest("[data-action='hide-prompt-bar']")) markPromptUsedRef.current()
        touchRecipient()
        if (phone.active && (event.target as Element | null)?.closest?.(".prompt-plus") && !keyboardWasLast(event.currentTarget.ownerDocument)) return
        setPromptFocused(true)
      }}
      onBlur={event => { flushPersist(); if (!pointerInPromptBox.current && !event.currentTarget.contains(event.relatedTarget as Node | null)) setPromptFocused(false) }}
    >
      {!compact && !desktopHidden && onDesktopPromptHiddenChange ? (
        <ActionControl action="prompt.hide"><button type="button" className="prompt-hide-toggle" data-action="hide-prompt-bar" data-tooltip="Hide prompt area" aria-label="Hide prompt area" onPointerEnter={() => { void loadFloatingPromptRuntime() }} onFocus={() => { void loadFloatingPromptRuntime() }} onClick={() => { setDesktopPromptHidden(true) }}>
          <Icon name="chevrons-down" />
        </button></ActionControl>
      ) : null}
      {showResizeHandle ? <div role="separator" aria-orientation="horizontal" aria-label="Resize prompt input" aria-controls={composerId} aria-valuemin={1} aria-valuemax={phone.active ? PHONE_AUTO_MAX_ROWS : DESKTOP_AUTO_MAX_ROWS} aria-valuenow={1} aria-valuetext="1 line" tabIndex={0} className="prompt-resize-handle" data-prompt-resize-handle data-dragging={resizingPrompt ? "true" : undefined} onPointerDown={onResizePointerDown} onKeyDown={onResizeKeyDown} onDoubleClick={() => resetPromptHeight()} /> : null}
      {hasAttachments ? <PromptAttachmentTiles attachments={current.attachments} pendingCaptures={visiblePendingCaptures} onEdit={capture || notes ? (index, tile) => { void editAttachment(index, tile).catch(error => reportUiError("prompt-bar.edit-attachment", error)) } : undefined} onRemove={index => { const removed = current.attachments[index]; put(id, { ...current, attachments: current.attachments.filter((_, i) => i !== index) }); if (removed) releaseUploadFileIfUnused(removed.url) }} onCancelPending={pendingId => { const item = pendingCaptures.find(candidate => candidate.id === pendingId); setPendingCaptures(prev => prev.filter(candidate => candidate.id !== pendingId)); item?.abort() }} /> : null}
      <SkillChips chips={skills.chips} />
      {recipientRemovedNote ? <p className="prompt-bar-note" role="status" data-recipient-removed>{target.reason}. Choose another.</p> : null}
      {sendRefusalNote ? <p className="prompt-bar-note prompt-bar-error" role="alert" data-prompt-send-error>{sendRefusalNote}</p> : null}
      {storageUnavailable ? <p className="prompt-bar-note" role="status" data-prompt-unsaved-note>This browser does not allow saving, so drafts are lost if the page reloads.</p> : null}
      {(() => {
        const note = readInterruptedNote(id)
        return note ? <p className="prompt-bar-note" role="status" data-interrupted-draft-note>{note}</p> : null
      })()}
      <textarea id={composerId} ref={input} data-prompt-input data-composer-collapsed={compact && !phoneExpanded ? "true" : undefined} data-dictation-partial={dictation.partialText ? "true" : undefined} className="prompt-composer" aria-label="Prompt" enterKeyHint={(!phone.active || activeAssistant !== null || firstDefaultAssistantMode || deskAssistantFallback) ? "send" : "enter"} readOnly={heldAssistant?.kind === "pending"} rows={1} placeholder={dictationLive || recipientRemovedNote ? "" : placeholder} onFocus={event => { touchRecipient(); setKeyboardFocus(keyboardWasLast(event.currentTarget.ownerDocument)) }} onBlur={() => { setKeyboardFocus(false) }} onPointerDown={() => setKeyboardFocus(false)} onInput={event => { markPromptUsedRef.current(); if (sendRefusalNote) setSendRefusalNote(null); change(event.currentTarget.value, event.currentTarget.selectionStart) }} onKeyUp={event => { if (current.text.includes("$") || skills.chips.length > 0) setCursor(event.currentTarget.selectionStart) }} onClick={event => { if (current.text.includes("$") || skills.chips.length > 0) setCursor(event.currentTarget.selectionStart) }}
        onPaste={event => { const files = Array.from(event.clipboardData.files); if (files.length) { event.preventDefault(); void addFiles(files) } }}
        onKeyDown={event => {
          if ((!phone.active || event.key === "Escape") && skills.key(event)) return
          if (event.key === "Escape") {
            setPendingNewRoomSend(null)
            // An open panel closes first; when floating on desktop, Escape dismisses the float and keeps the draft.
            if (panel) setPanel(null)
            else if (desktopFloating) { closeDesktopFloating() }
            else if (!targetRestarted && stoppable && !stopTurn.accepted && !stopTurn.stopping && !event.nativeEvent.isComposing) stopAsked.press()
            return
          }
          if (event.key === "Enter" && (!phone.active || activeAssistant !== null || firstDefaultAssistantMode || deskAssistantFallback || event.ctrlKey || event.metaKey) && !event.shiftKey && !event.nativeEvent.isComposing && event.keyCode !== 229) { event.preventDefault(); void submitPromptDraft() }
          if (panel === "plus" && !triggerMenu && !event.shiftKey && !event.ctrlKey && !event.metaKey && !event.altKey && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
            const items = plusMenu.current ? [...plusMenu.current.querySelectorAll<HTMLElement>('button:not(:disabled), [role="menuitem"][href]')] : []
            const destination = event.key === "ArrowDown" ? items[0] : items.at(-1)
            if (destination) { event.preventDefault(); event.stopPropagation(); destination.focus(); return }
          }
          if (dictation.partialText) return
          if (event.key === "ArrowUp" && !event.shiftKey && (displayedText === "" || historyIndex.current >= 0) && history.length) {
            event.preventDefault()
            if (historyIndex.current < 0) historyDraft.current = current.text
            historyIndex.current = Math.min(historyIndex.current + 1, history.length - 1)
            recallPrompt(history[historyIndex.current]!)
          }
          if (event.key === "ArrowDown" && historyIndex.current >= 0) {
            event.preventDefault()
            historyIndex.current--
            recallPrompt(historyIndex.current < 0 ? historyDraft.current : history[historyIndex.current]!)
          }
        }} />
      <div className="prompt-controls">
        {dictationLive
          ? <button type="button" className="prompt-icon-button prompt-plus" data-action="cancel-dictation" data-tooltip="Cancel dictation" aria-label="Cancel dictation" onMouseDown={event => { if (phone.active) event.preventDefault() }} onPointerDown={event => { if (phone.active) event.preventDefault() }} onClick={cancelDictationSession}><Icon name="close" /></button>
          : <button type="button" ref={plus} className="prompt-icon-button prompt-plus" data-action="prompt-plus" data-tooltip="Add to the prompt" aria-label="Add to the prompt" aria-haspopup="menu" aria-expanded={panel === "plus"} onClick={() => { setPlusOrigin("button"); setPanel(panel === "plus" ? null : "plus") }}><Icon name="plus" /></button>}
        <div className="prompt-controls-settings">
          {matchedAssistant ? <span className="prompt-recipient" data-prompt-recipient={matchedAssistantName} data-tooltip={`Talking to ${matchedAssistantName}`} data-tooltip-overflow>{matchedAssistantName}</span> : desktopFloating && name ? <span className="prompt-recipient" data-prompt-recipient={name} data-tooltip={`Message ${name}`} data-tooltip-overflow>{name}</span> : null}
          {target.kind === "newRoom" ? <NewRoomPromptSettings assistantMode={firstDefaultAssistantMode} phone={compact} onPhoneSheetChange={setPhoneSheetOpen} openNewRoom={openNewRoomSettings} navigator={navigator} preferred={target.kernelId ?? selectedMachine} selection={newRoomSelection} change={setNewRoomSelection} picked={onNewRoomPicked} /> : null}
          {agent ? <PromptSettings key={JSON.stringify(agent)} assistantMode={activeAssistant !== null} phone={compact} onPhoneSheetChange={setPhoneSheetOpen} machineNote={machineNote} navigator={navigator} agent={agent} route={usage?.route} workspaceLocation={listedAgent?.location ?? undefined} working={reportedWorking} kernelName={listedKernel?.name ?? agent.kernelId} /> : null}
        </div>
        {unlockedTalkRunning && unlockedTalk ? (
          <div className="prompt-unlocked-talk-lead">
            <span className="prompt-unlocked-talk-status" role="status" data-unlocked-talk-status>
              {stoppingUnlockedTalk ? (unlockedTalk.talk.state === "listening" ? "Understanding…" : "Stopping…") : unlockedTalkLabel(unlockedTalk.talk.state)}
            </span>
            {unlockedTalk.talk.state === "listening" ? <DictationWaveform phase="listening" levels={unlockedTalkWaveLevels} /> : null}
          </div>
        ) : dictationLivePhase ? <DictationWaveform phase={dictationLivePhase} levels={dictation.levels} levelFeed={dictation.levelFeed} /> : null}
        <span className="prompt-toolbar">
          <PromptFileInput inputRef={fileInput} onFiles={onFileInput} />
          <PromptSound navigator={navigator} storage={storage} principal={principal} focusedAgent={agent} kernelId={targetKernel} openVoiceSettings={openDictationSettings} notify={notify} player={voicePlayer} dictationRecorder={dictationRecorder} speakerBridgeRef={voiceSpeaker} isDictating={dictation.phase !== "idle"} suspended={voiceConversationActive || unlockedTalkRunning || deferReadAloudAfterDoublePress} liveTalkSpeaker={voiceConversationSpeaker} liveTalkSpeakerControlRef={voiceConversationSpeakerControlRef} voiceQuestionNonce={voiceQuestionNonce} onVoiceQuestionHandled={acknowledgeVoiceQuestion} onUserToggle={clearDoublePressReadAloudDefer} onSilenceUnlockedTalk={unlockedTalkRunning ? stopUnlockedTalk : undefined} onBargeIn={handoff => { if (phone.active) input.current?.blur(); else input.current?.focus(); dictation.startFromBargeIn(handoff) }} />
          <PromptVoiceConversation navigator={navigator} target={agent ?? (() => { const fallback = recipientLive.defaultOn(deskMachine); return fallback?.session_id && fallback.agent_id ? { kernelId: fallback.kernel_id, sessionId: fallback.session_id, agentId: fallback.agent_id } : null })()} targetName={matchedAssistantName || agentDisplayName || undefined} phone={phone.active} onBeforeStart={() => { if (phone.active) input.current?.blur(); setDeferReadAloudAfterDoublePress(false); markVoiceQuestion(); setVoiceConversationActive(true); setVoiceConversationState("connecting"); setVoiceConversationProblem(null); voiceSpeaker.current?.stopNow(); if (dictation.phase !== "idle") cancelDictationSession() }} onActiveChange={setVoiceConversationActive} onStateChange={setVoiceConversationState} onSpeakerChange={setVoiceConversationSpeaker} speakerControlRef={voiceConversationSpeakerControlRef} onMicMutedChange={setVoiceConversationMicMuted} micMuteControlRef={voiceConversationMicMuteControlRef} onProblem={setVoiceConversationProblem} endRef={voiceConversationEndRef} notify={notify} audioDriver={voiceAudioDriver} />
          {phone.active ? <PhonePromptLayoutSlot bar={phone.bar} navigator={navigator} kernelId={dictationKernel} dictationRecorder={dictationRecorder} openDictationSettings={openDictationSettings} /> : null}
          {voiceConversationMicMuted !== null ? (
            <button ref={microphone} type="button" className={`prompt-icon-button${voiceConversationMicMuted ? " muted" : ""}`} data-action="toggle-microphone" data-voice-mic-muted={voiceConversationMicMuted ? "true" : "false"} data-tooltip={voiceConversationMicMuted ? "Unmute microphone" : "Mute microphone"} aria-label={voiceConversationMicMuted ? "Unmute microphone" : "Mute microphone"} aria-pressed={voiceConversationMicMuted} onMouseDown={event => { if (phone.active) event.preventDefault() }} onPointerDown={event => { if (phone.active) event.preventDefault() }} onClick={() => { voiceConversationMicMuteControlRef.current?.(!voiceConversationMicMuted) }}>
              <svg className="icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" aria-hidden="true">
                <rect x="9" y="3" width="6" height="11" rx="3" />
                <path d="M5 11a7 7 0 0 0 14 0M12 18v3" />
                {voiceConversationMicMuted ? <path d="m4 4 16 16" /> : null}
              </svg>
            </button>
          ) : (
            <button ref={microphone} type="button" className={`prompt-icon-button${dictationLive ? " active" : ""}`} data-action="toggle-microphone" data-dictation-phase={dictation.phase} data-tooltip={microphoneLabel} aria-label={microphoneLabel} aria-pressed={dictation.phase === "listening"} aria-busy={dictation.phase === "transcribing" || undefined} onMouseDown={event => { if (phone.active) event.preventDefault() }} onPointerDown={event => { if (phone.active) event.preventDefault() }} onClick={beginDictation}><Icon name={dictation.phase === "listening" ? "stop" : "mic"} /></button>
          )}
          {unlockedTalkRunning ? (
            <button type="button" className="send-button" data-action="unlocked-talk-stop" data-tooltip={unlockedTalk?.talk.state === "listening" ? "Done speaking" : "Stop"} aria-label={unlockedTalk?.talk.state === "listening" ? "Done speaking" : "Stop"} disabled={stoppingUnlockedTalk} onMouseDown={event => { if (phone.active) event.preventDefault() }} onPointerDown={event => { if (phone.active) event.preventDefault() }} onClick={stopUnlockedTalk}><Icon name="stop" /></button>
          ) : <>
            {phoneStopBesideSend ? (
              <button type="button" className="prompt-icon-button prompt-stop-button" data-action="stop-turn" data-tooltip={stopLabel} aria-label={stopLabel} aria-busy={stopTurn.stopping || undefined} disabled={targetRestarted} onClick={() => { if (targetRestarted) return; stopAsked.press() }}><Icon name="stop" /></button>
            ) : null}
            <button type="button" className="send-button" data-action={stopMode ? "stop-turn" : "send-prompt"} data-tooltip={stopMode ? sendLabel : sendTooltip} aria-label={sendLabel} aria-busy={(stopMode ? stopTurn.stopping : flushingSend || hasWaitingSend) || undefined} disabled={targetRestarted || (stopMode ? false : flushingSend || target.kind === "none" || !hasDraftOrDictation || readingBlocksSend)} onClick={() => { if (targetRestarted) return; if (stopMode) stopAsked.press(); else void submitPromptDraft() }}><Icon name={stopMode ? "stop" : "send"} /></button>
          </>}
        </span>
      </div>
    </div>
    {stopAsked.confirmation}
    {(() => {
      const resumable = returnedMachineDrafts.filter(draft => panel !== "newRoom" || activeReturnedDraftId !== draft.draftId)
      if (resumable.length === 0) return null
      return <p className="prompt-bar-note" role="status">{resumable.map((draft, index) => {
        const plan = machineRoom.pendingMachineFor(draft.draftId)
        const promptText = (drafts.current.get(draft.draftId) ?? readPromptDraft(storage, principal, draft.draftId)).text.trim()
        const detail = draft.alias.trim() || (promptText ? promptText.slice(0, 32) : "") || plan?.label || `Draft ${index + 1}`
        const label = resumable.length === 1 ? "Resume returned draft" : `Resume returned draft: ${detail}`
        return <button key={draft.draftId} type="button" className="link-button" data-action="reopen-returned-draft" data-draft-id={draft.draftId} onClick={() => { sendFirstPrompt.current = false; setSheet(null); setActiveReturnedDraftId(draft.draftId); setPanel("newRoom") }}>{label}</button>
      })}</p>
    })()}
    {panel === "plus" && plus.current ? <PromptPlusMenu
      anchor={plus.current}
      menuRef={plusMenu}
      inputRef={input}
      phoneActive={phone.active}
      plusOrigin={plusOrigin}
      triggerMenu={triggerMenu}
      setTriggerMenu={setTriggerMenu}
      loading={hasUnclaimedLoad}
      hasCapture={Boolean(capture)}
      hasUsage={hasUsage}
      context={context}
      agent={agent}
      navigator={navigator}
      desktopPromptHidden={desktopHidden}
      desktopFloating={desktopFloating}
      onReadAloud={() => { setPanel(null); phone.bar.current?.querySelector<HTMLButtonElement>("[data-action='toggle-mute']")?.click() }}
      onLiveTalk={() => { setPanel(null); phone.bar.current?.querySelector<HTMLButtonElement>("[data-action='toggle-voice-conversation']")?.click() }}
      onClose={() => setPanel(null)}
      onHidePrompt={() => { setPanel(null); input.current?.blur(); phone.fold(true); phone.bar.current?.ownerDocument.defaultView?.requestAnimationFrame(() => phone.bar.current?.querySelector<HTMLButtonElement>(".phone-show-prompt")?.focus()) }}
      onAttachFile={() => { setPanel(null); fileInput.current?.click() }}
      onCaptureRegion={event => { void captureRegion(event) }}
      onOpenUsage={() => { setPanel("usage"); refreshUsage() }}
    /> : null}
    {panel === "usage" && plus.current && hasUsage ? <AgentUsageMenu key={agent ? `${agent.kernelId}:${agent.sessionId}:${agent.agentId}` : "none"} anchor={plus.current} context={context} consumption={usage?.consumption} alert={usage?.alert} navigator={navigator} agent={agent} alertsSupported={kernelEntrySupportsUsageAlert(agent ? kernels.byId[agent.kernelId] : undefined)} onSaved={refreshUsage} onClose={() => { setPanel(null); if (phone.bar.current?.dataset.desktopFloating !== "false") plus.current?.focus() }} /> : null}
    {panel === "dictation" && dictationKernel && microphone.current ? <DictationModelMenu trigger={microphone.current} ready={() => notify("Dictation on this machine is ready.")} dictation={navigator.dictation} kernelId={dictationKernel} close={() => { setPanel(null); if (phone.bar.current?.dataset.desktopFloating !== "false") input.current?.focus() }} chosen={chooseDictationSetup} settings={() => { setPanel(null); openDictationSettings(dictationKernel) }} /> : null}
    {panel === "newRoom" ? (() => {
      const dialogPendingMachine = machineRoom.pendingMachineFor(dialogDraftKey)
      const dialogRefusal = machineRoom.refusalFor(dialogDraftKey)
      const dialogUnfinished = machineRoom.unfinishedMachineFor(dialogDraftKey)
      const dialogAmbiguousSaved = machineRoom.ambiguousSavedImagesFor(dialogDraftKey)
      return <NewRoomDialog key={activeMachineDraft?.draftId ?? dialogRetry?.draftId ?? "new"} chooseMachine={chooseNewRoomMachine} initialNames={activeMachineDraft ? { alias: activeMachineDraft.alias, agentName: activeMachineDraft.agentName } : undefined} setupActions={offer || dialogPendingMachine || dialogRefusal || dialogUnfinished !== null || dialogAmbiguousSaved.length > 0 || machineRoom.busy ? { keepQuestion: machineContributions?.keepQuestion, openSheet: offer ? setup => setSheet({ ...setup, draftKey: dialogDraftKey }) : undefined, pendingMachine: dialogPendingMachine, clearPendingMachine: () => machineRoom.clearPendingMachine(dialogDraftKey), refusal: dialogRefusal, busy: machineRoom.busy, unfinishedMachine: () => machineRoom.unfinishedMachineFor(dialogDraftKey), leaveUnfinished: action => machineRoom.leaveUnfinishedFor(dialogDraftKey, action), ambiguousSavedImages: dialogAmbiguousSaved, beginMachineRoom: (plan, draft) => machineRoom.beginMachineRoom(dialogDraftKey, plan, draft) } : undefined} navigator={navigator} storage={storage} principal={principal} preferred={activeMachineDraft?.kernel ?? (target.kind === "newRoom" ? newRoomSelection.kernel ?? target.kernelId : dialogRetry?.kernel ?? room?.kernelId ?? null)} initialPicks={activeMachineDraft ? activeMachineDraft.picks : target.kind === "newRoom" ? newRoomSelection.picks : undefined} restored={dialogRetry} close={() => {
      const returning = activeMachineDraft?.draftId
      const finishClose = (keepReturnedDraft: boolean) => {
        sendFirstPrompt.current = false
        setPanel(null)
        if (returning && !keepReturnedDraft) {
          const nextReturned = returnedMachineDraftsRef.current.filter(item => item.draftId !== returning)
          returnedMachineDraftsRef.current = nextReturned
          setReturnedMachineDrafts(nextReturned)
        }
        setActiveReturnedDraftId(null)
      }
      if (!returning) { finishClose(false); return }
      finishClose(closeReturnedNewRoomDraft({
        returning, storage, principal, drafts: drafts.current, loading: loading.current, moved: moved.current,
        rememberedCreations: rememberedCreations.current, attachmentLoads: attachmentLoads.current!, draftKeyNow, machineRoom, put,
      }))
    }} begin={begin} openAccounts={openAccounts} openMachines={openMachines} />
    })() : null}
    {MachinePrompt ? <Suspense fallback={null}><MachinePrompt options={machineRoomOptions}
      kernelId={agent?.kernelId ?? null} connection={kernelChangeToken} onNote={setMachineNote}
      wanted={offerWanted} active={panel === "newRoom" || noMachines} refresh={offerRefresh}
      onOffer={setOffer} onChange={setLiveMachineRoom} sheet={sheet} close={() => setSheet(null)} /></Suspense> : null}
  </div>
}, samePromptBarInnerProps)
