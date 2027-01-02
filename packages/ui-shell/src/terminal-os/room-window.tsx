// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useDownloadAnnouncements } from "./download-announcement.js"
import { retireOsRoomPreview } from "../platform/os-view-cache-page.js"
// A Room window: the Room panel (its agents) beside the canvas of agent panes,
// and the footer with the Room's agent states and controls. The panes show the
// kernel's own transcripts; the window never talks to a provider.
import { useRoomKernelState } from "./data/use-room-kernels.js"
import { reportUiError } from "./ui-error.js"
import { useStillLoading } from "./loading-patience.js"
import { createPortal } from "react-dom"
import { usePanelResize, panelResizeKey } from "./use-panel-resize.js"
import { usePhoneScreenBack } from "./use-phone-screen-back.js"
import { useRoomNarrow } from "./use-room-narrow.js"
import { PhoneSheet } from "./phone-sheet.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { useCompact } from "./use-compact.js"
import { markPressed, useFastTouchTap } from "./use-fast-touch-tap.js"
import { useFirstPicture } from "./use-first-picture.js"
import { memo, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useReducer, useRef, useState, useSyncExternalStore, type ComponentProps, type CSSProperties } from "react"
import { RoomViewRegistryContext } from "./room-view-registry-context.js"
import { agentsOfRoom, promptStarting, plainFailureText, type AppWindowMode, type ClientStorage, type DictationRecorder, pendingRoom, paneDecisions, roomsOf, type FilesRegistryApi, type KernelId, type RoomChange, type Navigator, type RoomAgent, type RoomBanner, type RoomDecision, type RoomSession } from "@chariox/terminal-domain"
import { changeWorkflow } from "@chariox/terminal-domain/workflows"
import { filesSplitOf, widthFromDrag, shouldCollapseInnerPanel, subAgentsView, rememberedSubAgents, sameRememberedSubAgents, creatingRoomOf, roomCatalogViews, roomLayoutOf, roomOpenViews, loadRoomPaneFocus, saveRoomPaneFocus, type DropOptions, type RoomBrowserPage, type RoomCatalogView, type RememberedSubAgent, type WindowTab } from "@chariox/terminal-os-model"
import { stripPanes } from "@chariox/terminal-os-model/dist/pane-strip.js"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { useCompletionAnnouncement } from "./completion-announcement.js"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { ActionControl } from "./action-control.js"
import { AgentDot, AgentPane, CrossRoomSubAgentPane } from "./agent-pane.js"
import { useCarryAgent } from "./carry-state.js"
import { Icon } from "./icon.js"
import { FilesRoomView, RoomExtensions, SlicesWindowChunk } from "./lazy-surfaces.js"
import { RoomHidden } from "./room-hidden.js"
import { useOwnerRoomApps } from "./room-apps.js"
import { PlaceholderView } from "./programs/program-window.js"
import { useDeviceTransfers } from "./programs/files/files-device-transfers.js"
import { filesReducer, initialFilesState, type FilesView } from "./programs/files/files-state.js"
import { referencedLocation } from "./room-file-path.js"
import { PaneOpenFileContext, type PaneFileLocation } from "./pane-references.js"
import { RoomViewLayout, useRoomLayoutTerminal, type ViewHeading, type ViewLabel } from "./room-view-layout.js"
import { RoomAgentRows } from "./room-agent-rows.js"
import { ChunkLoadFailed } from "./chunk-load-failed.js"
import { useDeferredChunk } from "./deferred-chunk.js"
import { subAgentUiChunk } from "./sub-agent-ui-chunk.js"
import type { SubAgentFallbackItem, SubAgentTreeRootView } from "./sub-agent-ui.js"
import { agentMachine } from "./room-machine.js"
import { RoomSettings, type RoomFavorite } from "./room-settings.js"
import { usePasskeyHub } from "./passkey-context.js"
import { PaneStrip } from "./pane-strip.js"
import { PaneMinimap, PaneModeButtons } from "./pane-footer.js"
import { useRoomStrip } from "./use-room-strip.js"
import { standInId, useStandIns } from "./use-stand-ins.js"
import { useRoomPaneCommands } from "./strip-commands.js"
import { useKeyPlatform } from "./key-platform.js"
import { orderAgentsByActivity, subAgentIconState, subAgentPanelRows, subAgentRows, type SubAgentRow } from "./sub-agent-list.js"
import { subAgentPath } from "./sub-agent-path.js"
import { useSubAgentTrees, useSubAgentTreesRead } from "./sub-agent-trees.js"
import { useSubAgentFeed } from "./use-sub-agent-feed.js"
import { useKept, useSteadyActions } from "./use-kept.js"
import { useRoomState } from "./use-room-state.js"
import { useFilteredStore } from "./use-store.js"
import { shownOnKernel, useKernelUnreachable } from "./kernel-unreachable.js"
import { terminalLinkLine } from "./room-terminal-link-line.js"
import { workflowViewports } from "./workflows/workflow-viewports.js"
import { useWorkflows } from "./workflows/use-workflows.js"
import { RoomWorkflowRows, useShownWorkflow, WorkflowNavRow } from "./workflows/workflow-rows.js"
import { LoadingMark } from "./loading-mark.js"
import { roomNeedsWorkflowWorkbench, useWorkflowWorkbench } from "./use-room-desk-views.js"
import { loadRoomBrowser, roomBrowserChunk } from "./room-browser-chunk.js"
import { revealHitOf } from "./prepared-rooms.js"
import { loadRoomTerminal, roomTerminalChunk } from "./room-terminal-chunk.js"
import { RoomTaskHistoryChunk } from "./room-task-history-chunk.js"
import { RoomCollaboratorsChunk } from "./room-collaborators-chunk.js"
import type { WorkflowSession } from "./data/workflow-session.js"
import type { WorkflowActions } from "./workflows/workflow-workbench.js"

type RoomBrowserProps = ComponentProps<typeof import("./room-browser.js")["default"]>
type RoomTerminalProps = ComponentProps<typeof import("./room-terminal.js")["default"]>

const RoomBrowserSlot = memo(function RoomBrowserSlot(props: RoomBrowserProps) {
  const state = useDeferredChunk(roomBrowserChunk)
  if (state === "loading") return <LoadingMark />
  if (state === "failed") return <div className="workflow-settings" data-chunk-failed><ChunkLoadFailed message="This view did not load." /></div>
  const RoomBrowser = state.default
  return <RoomBrowser {...props} />
})

const OfflineRoomTerminal = memo(function OfflineRoomTerminal({ terminalLine }: { readonly terminalLine: string | null }) {
  const ref = useRef<HTMLElement>(null)
  useRoomLayoutTerminal(ref)
  return (
    <section ref={ref} className="workspace-surface workspace-terminal">
      {terminalLine ? <section className="agent-work-stack" aria-label="Terminal unavailable"><article className="agent-work-item"><span className="work-kind">Offline</span><span className="work-copy" data-terminal-unreachable><span>{terminalLine}</span></span></article></section> : null}
    </section>
  )
})

const RoomTerminalSlot = memo(function RoomTerminalSlot(props: RoomTerminalProps) {
  const state = useDeferredChunk(roomTerminalChunk)
  if (state === "loading") return null
  if (state === "failed") return <div className="workflow-settings" data-chunk-failed><ChunkLoadFailed message="This view did not load." /></div>
  const RoomTerminal = state.default
  return <RoomTerminal {...props} />
})
// The open Room's snapshot serves only a Delete confirmation, so its store loads after the Room paints; one shared import keeps publishes and clears in order.
let openRoomSnapshot: Promise<typeof import("./open-room-snapshot.js")> | undefined
const withOpenRoomSnapshot = (use: (module: typeof import("./open-room-snapshot.js")) => void) => { void (openRoomSnapshot ??= import("./open-room-snapshot.js")).then(use).catch(error => reportUiError("room.open-snapshot", error)) }
/** The pane and row of an agent the kernel is still creating. */
const isPendingSpawn = (id: string) => id.startsWith("pending-spawn:")

/** The views a Room opens beside its own: the prototype's Room "Open" menu, each with the title and icon of its program. */
// The Terminal is a Room view only, so it has no program of its own.
// A Room's own views; Extensions and Slices are views of the Room (their machine-wide lists live in Settings).
const catalogLabels: Readonly<Record<(typeof roomCatalogViews)[number], ViewLabel>> = {
  browser: { label: "Browser", icon: "browser" }, terminal: { label: "Terminal", icon: "code" }, files: { label: "Files", icon: "folder" },
  history: { label: "History", icon: "history" }, extensions: { label: "Extensions", icon: "extensions" }, slices: { label: "Slices", icon: "slices" },
}

/** The views the kernel leaves to the Room's owner. */
export function roomPhoneServiceLayout(shown: string, availability: {
  readonly workbench: boolean
  readonly terminal: boolean
  readonly browser: boolean
  readonly files: boolean
}): "workbench" | "menu" | undefined {
  if ((shown === "workflow" || shown === "workflows") && availability.workbench) return "workbench"
  if (
    (shown === "terminal" && availability.terminal)
    || (shown === "browser" && availability.browser)
    || (shown === "files" && availability.files)
    || shown === "history"
  ) return "menu"
  return undefined
}

const isOwnerView = (view: (typeof roomCatalogViews)[number]): boolean => view === "browser" || view === "terminal" || view === "files" || view === "extensions"

export type RoomViewActions = WorkflowActions & {
  readonly select: (view: string) => void
  /** The window has taken the page of its Browser a card asked it to show. */
  readonly takeBrowserPage: () => void
  /** Forgets the search hit this window revealed. */
  readonly takeRevealHit: () => void
  readonly selectSubAgent: (agentId: string) => void
  /** Opens a workflow's run in the Room's Workflows view, on its Runs surface. */
  readonly run: (workflowId: string, runId: string) => void
  /** Keeps the Sub-agents view and its list while the Room agent has sub-agents, live or finished, and takes the view out when the list is empty. */
  readonly subAgents: (agents: readonly RememberedSubAgent[]) => void
  /** Where the Files view puts the line between its list and its preview. */
  readonly filesSplit: (ratio: number) => void
  /** Opens a catalog view in the Room and shows it as a tab of the focused tile. */
  readonly open: (view: RoomCatalogView) => void
  /** Takes a catalog view out of the Room, from every window. */
  readonly remove: (view: RoomCatalogView) => void
  /** Closes a tile's active view; it stays in the Room's list. */
  readonly closeTile: (view: string) => void
  readonly arrange: () => void
  readonly move: (view: string, tile: number, options: DropOptions) => void
  readonly fullScreen: () => void
  readonly resize: (first: string, second: string, ratio: number) => void
  /** Shows the Room of a Workflow window in a window of its own. */
  readonly openRoom: (title: string) => void
  /** Opens an installed App's view in a window of its own. */
  readonly openApp: (installationId: string, name: string, windowMode?: AppWindowMode) => void
}

export const RoomWindow = memo(function RoomWindow({ favorite, prepared, navigator, tab, deskActive, focused, onTarget, onClose, onRenamed, roomBrowser, files, views, storage, principal, rememberedPrincipal = null, dictationRecorder, openDictationSettings }: { /** The Room's star, offered in the gear menu once the Room is listed. */ readonly favorite?: RoomFavorite; readonly files?: FilesRegistryApi; readonly storage: ClientStorage | null; readonly principal: string | null; readonly rememberedPrincipal?: string | null; readonly prepared?: { readonly room: RoomSession; readonly workflows: WorkflowSession }; readonly onClose: () => void; readonly onRenamed: (title: string) => void; readonly navigator: Navigator; readonly tab: WindowTab; readonly deskActive: boolean; readonly focused: boolean; readonly onTarget: (agentId: string | null) => void; readonly roomBrowser: RoomBrowserHost | undefined; readonly views: RoomViewActions; readonly dictationRecorder?: DictationRecorder | undefined; readonly openDictationSettings?: ((kernelId: KernelId | null) => void) | undefined }) {
  const kernelId = typeof tab.kernel === "string" ? tab.kernel as KernelId : null
  const roomId = typeof tab.roomId === "string" ? tab.roomId : null
  const creating = creatingRoomOf(tab)
  // The window of a Room still being created shows the Room's layout with the choices made; it follows the Room once the kernel names it.
  const [waiting] = useState(() => creating ? pendingRoom(typeof tab.title === "string" ? tab.title : "New Room", creating, kernelId!, roomId!) : null)
  const [session, setSession] = useState<RoomSession | null>(null)
  // The agent the window opens on: the kernel's attach brings that agent's history group (a later agent choice does not reopen the Room).
  const [openedOn] = useState(() => typeof tab.agentId === "string" ? tab.agentId : undefined)
  useEffect(() => {
    if (prepared || !kernelId || !roomId || creating) return
    const room = navigator.openRoom(kernelId, roomId, openedOn)
    setSession(room)
    return () => { retireOsRoomPreview(kernelId, roomId); void room.close() }
  }, [navigator, kernelId, roomId, prepared, creating !== null])
  // The shell hands these over anew with each drawing of its own (a tap, a read of the machine); the Room is drawn for what changed in it.
  const steady = useSteadyActions({ onTarget, onClose, onRenamed, toggleFavorite: () => favorite?.toggle() })
  const steadyViews = useSteadyActions(views)
  const favoriteOn = favorite?.on
  const steadyFavorite = useMemo(() => favoriteOn === undefined ? undefined : { on: favoriteOn, toggle: steady.toggleFavorite }, [favoriteOn, steady])
  // On the phone the window shows first and its Room, the largest single drawing there is, right after that picture: a tap is answered before the
  // Room is built. A wide screen builds it at once, so a Room moved to another window is not empty for a moment.
  const windowShown = useFirstPicture(useCompact())
  if (!kernelId || !roomId || !windowShown) return null
  const active = prepared?.room ?? (creating ? waiting : session ?? waiting)
  return active ? <ConnectedRoom {...(steadyFavorite ? { favorite: steadyFavorite } : {})} preparedWorkflows={prepared?.workflows} onClose={steady.onClose} onRenamed={steady.onRenamed} navigator={navigator} session={active} kernelId={kernelId} roomId={roomId} live={creating === null} tab={tab} deskActive={deskActive} focused={focused} onTarget={steady.onTarget} roomBrowser={roomBrowser} files={files} views={steadyViews} storage={storage} principal={principal} rememberedPrincipal={rememberedPrincipal} dictationRecorder={dictationRecorder} openDictationSettings={openDictationSettings} /> : null
})

const NO_DECISIONS: readonly RoomDecision[] = []

const ConnectedRoom = memo(function ConnectedRoom({ favorite, preparedWorkflows, navigator, session, kernelId, roomId, live, tab, deskActive, focused, onTarget, onClose, onRenamed, roomBrowser, files, views, storage, principal, rememberedPrincipal, dictationRecorder, openDictationSettings }: { /** A page another window asked this Room to show: the Room opens its Browser on it and reports the request taken. */ readonly favorite?: RoomFavorite; readonly files?: FilesRegistryApi; readonly storage: ClientStorage | null; readonly principal: string | null; readonly rememberedPrincipal: string | null; readonly onClose: () => void; readonly onRenamed: (title: string) => void; readonly navigator: Navigator; readonly preparedWorkflows?: WorkflowSession; readonly session: RoomSession; readonly kernelId: KernelId; readonly roomId: string; readonly live: boolean; readonly tab: WindowTab; readonly deskActive: boolean; readonly focused: boolean; readonly onTarget: (agentId: string | null) => void; readonly roomBrowser: RoomBrowserHost | undefined; readonly views: RoomViewActions; readonly dictationRecorder?: DictationRecorder | undefined; readonly openDictationSettings?: ((kernelId: KernelId | null) => void) | undefined }) {
  const viewports = useMemo(() => workflowViewports(storage, principal), [storage, principal])
  const state = useRoomState(session)
  // The kernel says whether this viewer owns the Room and refuses the owner's views to anyone else. Until it has answered they are not offered, so a collaborator whose Room is still loading is never shown them.
  // The Terminal travels over the shell's browser host, so a shell composed without one (the standalone self-hosted shell) does not offer it.
  const viewerOwnsRoom = state.viewerOwnsRoom
  const terminalAllowed = roomBrowser !== undefined && viewerOwnsRoom
  // The Browser and Extensions views read the kernel's own browser and extension registry, which the kernel leaves to its owner as it does the Terminal, so a collaborator is offered none of them and the kernel is not asked.
  const browserHost = viewerOwnsRoom ? roomBrowser : undefined
  const needsWorkflows = roomNeedsWorkflowWorkbench(tab)
  const workflows = useWorkflows(navigator, kernelId, roomId, preparedWorkflows, live && needsWorkflows)
  const Workbench = useWorkflowWorkbench(needsWorkflows)
  useEffect(() => {
    if (live && needsWorkflows && preparedWorkflows) void preparedWorkflows.refresh().catch(() => {})
  }, [live, needsWorkflows, preparedWorkflows])
  const roomAgentList = useSyncExternalStore(
    navigator.agents.subscribe,
    () => agentsOfRoom(navigator.agents.get(), kernelId, roomId),
  )
  const listedRooms = useSyncExternalStore(
    navigator.rooms.subscribe,
    () => roomsOf(navigator.rooms.get(), kernelId),
  )
  const creating = creatingRoomOf(tab)
  // A Room still being created shows the Project the popup named, or a blank for one the kernel has yet to name.
  const listedRoom = listedRooms.rooms.find(room => room.id === roomId)
  const listed = useMemo(() => new Map(roomAgentList.map(agent => [agent.id, agent])), [roomAgentList])
  const remoteKernelIds = useMemo(() => {
    const ids: KernelId[] = []
    for (const agent of listed.values()) {
      if (agent.runsOnKernelId && agent.runsOnKernelId !== kernelId) ids.push(agent.runsOnKernelId as KernelId)
    }
    return ids
  }, [listed, kernelId])
  // Subscribe only to this Room's kernel and any remote kernels hosting its agents so unrelated kernel heartbeats do not re-render the Room.
  const { kernel, connected, speaksBrowserDownloads, remoteKernel } = useRoomKernelState(navigator, kernelId, remoteKernelIds)
  // While the person's own machine has not answered, the "Open a view" menu keeps the places of the owner's views and says they are loading. On a machine someone shared with them it says nothing of these views.
  const ownerViewsPending = !viewerOwnsRoom && kernel !== undefined && !kernel.shared && state.phase !== "ready" && state.phase !== "archived"
  const ownerViewsLoading = useStillLoading(ownerViewsPending, `${kernelId}:${roomId}`)
  // A pane with nothing to show says why when the one shared link state is certain of it; a Room opened from remembered state while its kernel is gone is not an empty frame.
  const terminalLine = terminalLinkLine(kernel?.link)
  const reachable = !!creating || connected
  const listedOnce = useRef(Boolean(listedRoom))
  useEffect(() => {
    if (listedRoom) listedOnce.current = true
    else if (live && listedOnce.current && reachable && listedRooms.phase.state === "ready") {
      listedOnce.current = false
      onClose()
    }
  }, [live, listedRoom, reachable, listedRooms.phase.state, onClose])
  // The kernel's passkey prompts reach the person whichever Room they are in, so an open Room keeps its kernel's feed.
  const passkeys = usePasskeyHub()
  useEffect(() => { if (live) return passkeys?.retain(kernelId) }, [passkeys, kernelId, live])
  useEffect(() => { if (reachable && state.phase === "failed" && state.error) reportUiError("room.session", state.error) }, [reachable, state.phase, state.error])
  const titled = useRef<string | null>(null)
  useEffect(() => {
    // The arrangement edits address the active Desk, so apply a background rename when its Desk returns.
    if (tab.kind !== "room" || !deskActive || state.phase !== "ready" || titled.current === state.title) return
    titled.current = state.title
    if (tab.title !== state.title) onRenamed(state.title)
  }, [tab.kind, deskActive, state.phase, state.title, tab.title, onRenamed])
  // Archiving or unarchiving takes effect in the kernel's Room state, which this Room reads again at once rather than waiting for the kernel's announcement.
  const changed = useSyncExternalStore(
    navigator.prompts.configurationChanges.subscribe,
    () => {
      const current = navigator.prompts.configurationChanges.get()
      return current?.kernelId === kernelId && current.sessionId === roomId ? current : null
    },
  )
  useEffect(() => { if (changed?.kernelId === kernelId && changed.sessionId === roomId && live) void session.refresh() }, [changed])
  // A card bound to a browser Tab asks for exactly that Tab: the Browser view opens and shows it (the only way besides the person's own click).
  const [showTab, setShowTab] = useState<{ readonly tabId: string; readonly nonce: number } | null>(null)
  const showTabHandled = useCallback((nonce: number) => setShowTab(current => current?.nonce === nonce ? null : current), [])
  // A hidden agent is out of the panes while the kernel lets its work go on; the kernel brings it back when the work is over, for every client.
  // Hide and Unhide show at once; the kernel's answer settles them (UI-OPTIMISTIC-01).
  const pendingRoomPrefix = `${JSON.stringify([kernelId, roomId]).slice(0, -1)},`
  const pendingSettings = useSyncExternalStore(
    navigator.prompts.pendingSettings.subscribe,
    () => {
      const map = navigator.prompts.pendingSettings.get()
      if (!map || typeof map.forEach !== "function" || map.size === 0) return ""
      let sig = ""
      map.forEach((fields, entryKey) => {
        if (!entryKey.startsWith(pendingRoomPrefix)) return
        const hidden = fields.get("hidden")
        if (hidden) sig += `${entryKey}:${String(hidden.value)}:${hidden.seq};`
      })
      return sig
    },
  )
  // A deleted agent is gone from every view at once; ShellToasts offers Undo until the delete is sent.
  const deletes = useFilteredStore(
    navigator.prompts.pendingDeletes,
    `${kernelId}\0${roomId}`,
    row => row.agent.kernelId === kernelId && row.agent.sessionId === roomId,
  )
  const roomAgents = useMemo(() => state.agents.filter(agent => !navigator.prompts.removedNow({ kernelId, sessionId: roomId, agentId: agent.id })), [state.agents, deletes, navigator, kernelId, roomId])
  const isHidden = useCallback(
    (agent: RoomAgent) => navigator.prompts.hiddenNow({ kernelId, sessionId: roomId, agentId: agent.id }, agent.hidden),
    [navigator, kernelId, roomId, pendingSettings],
  )
  const hiddenNow = useMemo(() => new Set(roomAgents.filter(isHidden).map(agent => agent.id)), [roomAgents, isHidden])
  // An agent being added shows at once as both a pending row and a pending pane (UI-OPTIMISTIC-01); a refusal rolls both back with a plain alert.
  const spawns = useFilteredStore(
    navigator.prompts.pendingSpawns,
    `${kernelId}\0${roomId}`,
    row => row.room.kernelId === kernelId && row.room.sessionId === roomId,
  )
  const failedSpawn = spawns.find(row => row.failed)
  const observedSpawns = useRef<Map<string, string>>(new Map())
  useLayoutEffect(() => {
    const record = () => {
      for (const row of navigator.prompts.pendingSpawns.get()) {
        if (row.room.kernelId === kernelId && row.room.sessionId === roomId && row.agentId) {
          observedSpawns.current.set(standInId(row.seq), row.agentId)
        }
      }
    }
    record()
    return navigator.prompts.pendingSpawns.subscribe(record)
  }, [navigator, kernelId, roomId])
  const listedAgents = useMemo(() => roomAgents.map(agent => agent.id), [roomAgents])
  const standIns = useStandIns(spawns, listedAgents, state.phase === "ready", observedSpawns.current)
  // One answer for the panes, the list and the selection: an agent whose pane waits behind its stand-in cannot be chosen either.
  const isShown = useCallback((agent: RoomAgent) => !isHidden(agent) && !standIns.waiting.has(agent.id), [isHidden, standIns])
  const shownAgents = useMemo(() => roomAgents.filter(isShown), [roomAgents, isShown])
  const templateAgent = shownAgents[0] ?? roomAgents[0]
  const [selectedPending, setSelectedPending] = useState<string | null>(null)
  // Keep the selected stand-in alive across a render where prompt-service already pruned pendingSpawns after
  // recording agentId, while useRoomState's startTransition has not committed the new agent into shownAgents yet.
  const pendingAgents: readonly RoomAgent[] = useMemo(() => {
    const active = spawns
      .filter(row => !row.failed && !(row.agentId && shownAgents.some(agent => agent.id === row.agentId)))
      .map(row => ({ ...(templateAgent ?? { provider: "", model: "" }), id: standInId(row.seq), name: "", status: "idle" as const, unread: false, banners: [] }))
    if (selectedPending && !active.some(agent => agent.id === selectedPending)) {
      const targetId = standIns.became.get(selectedPending)
      if (targetId && !shownAgents.some(agent => agent.id === targetId)) {
        return [...active, { ...(templateAgent ?? { provider: "", model: "" }), id: selectedPending, name: "", status: "idle" as const, unread: false, banners: [] }]
      }
    }
    return active
  }, [spawns, shownAgents, templateAgent, selectedPending, standIns.became])
  const latestPendingId = pendingAgents.at(-1)?.id ?? null
  const lastPendingId = useRef<string | null>(null)
  // An agent that came back from hidden shows its done mark until the person touches its pane; the pane would otherwise clear it the moment it appears.
  const [unseen, setUnseen] = useState<ReadonlySet<string>>(new Set())
  const wasHidden = useRef<ReadonlySet<string>>(hiddenNow)
  useEffect(() => {
    const returned = [...wasHidden.current].filter(id => !hiddenNow.has(id) && roomAgents.some(agent => agent.id === id))
    wasHidden.current = hiddenNow
    if (returned.length) setUnseen(previous => new Set([...previous, ...returned]))
  }, [roomAgents, pendingSettings])
  const paneLayoutOwner = principal ?? rememberedPrincipal
  const rememberedAgent = useMemo(() => tab.kind === "room" && storage && paneLayoutOwner
    ? loadRoomPaneFocus(storage, paneLayoutOwner, kernelId, roomId) : undefined, [tab.kind, storage, paneLayoutOwner, kernelId, roomId])
  const requestedAgent = tab.promptAgentId === null || typeof tab.promptAgentId === "string" ? tab.promptAgentId : tab.agentId
  const preferredAgent = requestedAgent === undefined ? rememberedAgent : requestedAgent
  const realSelected = shownAgents.find(agent => agent.id === preferredAgent)?.id ?? shownAgents[0]?.id ?? null
  // A pending row whose agent the Room lists hands the selection to that agent, never back to the first one.
  const became = selectedPending === null ? undefined : standIns.became.get(selectedPending)
  const handedOff = became && shownAgents.some(agent => agent.id === became) ? became : undefined
  const selected = pendingAgents.find(agent => agent.id === selectedPending)?.id ?? handedOff ?? realSelected
  const undoSelection = useRef<{ id: string; replacement: string | null } | null>(null)
  useLayoutEffect(() => {
    if (!deskActive || state.phase !== "ready") return
    if (requestedAgent && unseen.has(String(requestedAgent))) setUnseen(previous => new Set([...previous].filter(id => id !== String(requestedAgent))))
    // Undo restores the selected pane only while the person has left its replacement in place.
    const undo = undoSelection.current
    if (undo && !deletes.some(row => row.agent.agentId === undo.id && !row.sent)) {
      undoSelection.current = null
      if (requestedAgent === undo.replacement && shownAgents.some(agent => agent.id === undo.id)) {
        onTarget(undo.id)
        return
      }
    }
    const deletion = deletes.find(row => row.agent.agentId === requestedAgent)
    if (requestedAgent && (hiddenNow.has(String(requestedAgent)) || deletion)) {
      if (deletion && !deletion.sent) undoSelection.current = { id: deletion.agent.agentId, replacement: realSelected }
      onTarget(realSelected)
    }
    // The Prompt bar uses the tab's target; restore the pane and its prompt together.
    if (requestedAgent === undefined && realSelected === rememberedAgent) onTarget(realSelected)
  }, [deskActive, state.phase, shownAgents, deletes, hiddenNow, requestedAgent, rememberedAgent, realSelected, unseen, onTarget])
  const target = (agentId: string) => {
    undoSelection.current = null
    // A Room can close immediately after a choice, before the strip's layout save runs.
    if (tab.kind === "room" && live && storage && principal) {
      const result = saveRoomPaneFocus(storage, principal, kernelId, roomId, agentId)
      if (!result.saved) reportUiError("room-layout.save-focus", result.reason)
    }
    onTarget(agentId)
  }
  const handedOffTarget = useRef<string | null>(null)
  useLayoutEffect(() => {
    if (latestPendingId && latestPendingId !== lastPendingId.current) {
      handedOffTarget.current = null
      setSelectedPending(latestPendingId)
    } else if (!latestPendingId && selectedPending !== null && (!handedOff || realSelected === handedOff)) {
      handedOffTarget.current = null
      setSelectedPending(null)
    }
    lastPendingId.current = latestPendingId
  }, [latestPendingId, selectedPending, handedOff, realSelected])
  useLayoutEffect(() => {
    if (!handedOff) { handedOffTarget.current = null; return }
    if (realSelected === handedOff) {
      handedOffTarget.current = null
      setSelectedPending(null)
    } else if (handedOffTarget.current !== handedOff) {
      handedOffTarget.current = handedOff
      target(handedOff)
    }
  }, [handedOff, realSelected])
  const chooseAgent = (agentId: string) => {
    if (isPendingSpawn(agentId)) { setSelectedPending(agentId); return }
    setSelectedPending(null)
    target(agentId)
  }
  const platform = useKeyPlatform()
  const stripAgents = useMemo(
    () => [...shownAgents.map(agent => agent.id), ...pendingAgents.map(agent => agent.id)],
    [shownAgents, pendingAgents],
  )
  const strip = useRoomStrip({ storage, principal, rememberedPrincipal, kernelId, roomId, agents: stripAgents, standIns: standIns.became, ready: state.phase === "ready", selected, select: chooseAgent })
  const subAgentCanvas = useRef<HTMLElement | null>(null)
  const roomShell = useRef<HTMLElement>(null)
  const [panelWidth, setPanelWidth] = useState(180)
  // A narrow window collapses the panel by itself until the person expands it; one they collapsed stays collapsed.
  const [panelChoice, setPanelChoice] = useState<"collapsed" | "expanded" | null>(null)
  const compact = useCompact()
  const narrowWindow = useRoomNarrow(roomShell)
  const narrow = compact || narrowWindow
  const panelCollapsed = shouldCollapseInnerPanel({ width: narrow ? 0 : Infinity, collapsedByUser: panelChoice === "collapsed", expandedByUser: panelChoice === "expanded" })
  const overlay = narrow && !panelCollapsed
  const panelToggle = useRef<HTMLButtonElement>(null)
  const footerToggle = useRef<HTMLButtonElement>(null)
  const keepOutsideFocus = useRef(false)
  const closePanel = () => setPanelChoice("collapsed")
  const closePanelKeepFocus = useCallback(() => { keepOutsideFocus.current = true; setPanelChoice("collapsed") }, [])
  const togglePanel = () => setPanelChoice(panelCollapsed ? "expanded" : "collapsed")
  const wasOpen = useRef(!panelCollapsed)
  useLayoutEffect(() => {
    if (wasOpen.current === !panelCollapsed) return
    wasOpen.current = !panelCollapsed
    if (!deskActive) return
    if (panelCollapsed && keepOutsideFocus.current) { keepOutsideFocus.current = false; return }
    keepOutsideFocus.current = false
    const opener = compact ? roomShell.current?.closest(".shell")?.querySelector<HTMLButtonElement>("[data-phone-window-menu]") : footerToggle.current
    const target = panelCollapsed ? opener : panelToggle.current
    target?.focus({ preventScroll: true })
  }, [compact, deskActive, panelCollapsed])
  const [creatingWorkflow, setCreatingWorkflow] = useState(false)
  const workflowCreationPending = useRef(false)
  const resizePanel = usePanelResize()
  const open = roomOpenViews(tab)
  const viewLayout = roomLayoutOf(tab)
  const shown = viewLayout.panelSection
  // The pager moves the agent panes, so it is there only while they are: a secondary view that fills the window covers them.
  const panesShown = !(viewLayout.fullScreen && viewLayout.groups.length > 0)
  const workflowView = tab.kind === "workflow" ? "workflow" : "workflows"
  // Every view on screen, whether its tab is active or not, carries the marker in the Room panel.
  const onScreen = new Set(viewLayout.groups.flatMap(group => group.ids).concat(viewLayout.groups.length && !viewLayout.fullScreen ? [viewLayout.main] : []))
  const rowClass = (id: string) => `nav-row nav-row-primary${shown === id ? " active" : ""}${onScreen.has(id) ? " view-visible" : ""}`
  const [browserTab, setBrowserTab] = useState<RoomBrowserPage | null>(null)
  const interactionBrowser = useMemo(() => browserHost ? { host: browserHost, kernelId, room: {roomId,attachment:()=>session.attachment()}, openFullTab: (tabId: string, generation: number, interactionId?: string, roomBrowser?: RoomBrowserPage["roomBrowser"]) => { setShowTab(null);setBrowserTab({ tabId, generation, ...(interactionId ? { interactionId } : {}), ...(roomBrowser ? {roomBrowser} : {}) }); views.open("browser") } } : undefined, [browserHost, kernelId, views, roomId, session])
  // A card asked this Room to show a page of its Browser; the Browser is offered once the Room's owner is known, so a request that arrives with the window waits for that.
  const requestedPage = tab.browserPage as RoomBrowserPage | undefined
  useEffect(() => {
    if (!requestedPage || !browserHost) return
    setShowTab(null)
    setBrowserTab({ ...requestedPage })
    views.open("browser")
    views.takeBrowserPage()
  }, [requestedPage, browserHost])
  // A search hit asked this Room for a conversation line: revealed here, in the document that shows the window (the browser tab that
  // owns it, a pop-out included), once the agent's pane holds it; then forgotten.
  // The hit names its own agent: the tab's agent is the one the Room was first opened on.
  const revealHit = revealHitOf(tab.revealHit)
  useEffect(() => {
    if (tab.revealHit === undefined) return
    if (revealHit) {
      const root = roomShell.current ?? document
      void import("./agents-panel/reveal-line.js").then(module => module.revealLine(root, revealHit.agentId, revealHit.line, revealHit.query, revealHit.sequence)).catch(error => reportUiError("room.reveal-hit", error))
    }
    views.takeRevealHit()
  }, [tab.revealHit])
  const [menu, setMenu] = useState(false)
  const showPage = browserHost ? (tabId: string, card?: { readonly interactionId: string; readonly generation: number }) => {
    // Row 323: a live-page card's Show page makes its Tab the card's input target, as its Open full tab does (no Take over).
    if (card) { const item = state.interactions.find(item=>item.id===card.interactionId) ?? state.decisions.find(item=>item.id===card.interactionId); setShowTab(null);setBrowserTab({ tabId, generation: card.generation, interactionId: card.interactionId, ...(item?.browserRoom && item.browserRegion ? {roomBrowser:{binding:item.browserRoom,region:item.browserRegion}} : {}) }); views.open("browser"); return }
    setBrowserTab(null)
    views.open("browser")
    setShowTab(previous => ({ tabId, nonce: (previous?.nonce ?? 0) + 1 }))
  } : undefined
  // A file a reply names opens in the Files view; the request survives the view mounting, and a newer one replaces it.
  // What the person did in the Files view lives as long as this window: another view of the tile takes it off the screen and it comes back as it was.
  const [filesState, dispatchFiles] = useReducer(filesReducer, initialFilesState)
  const filesDevice = useDeviceTransfers()
  const [fileRequest, setFileRequest] = useState<{ readonly path: string; readonly line: number | null; readonly nonce: number; readonly view?: FilesView } | null>(null)
  useDownloadAnnouncements(navigator, kernelId, roomId, files, !!browserHost && live && state.phase === "ready" && speaksBrowserDownloads, (path, view) => {
    views.open("files")
    setFileRequest(previous => ({ path, view, line: null, nonce: (previous?.nonce ?? 0) + 1 }))
  })
  const openFile = (agentId: string, reference: string) => {
    const place = referencedLocation(reference, worktreeFor(agentId))
    if (!place) { reportUiError("room.file", new Error(`The machine has not supplied this agent's workspace, so ${reference} has no place to be read from. Reconnect this Room before opening files.`)); return }
    views.open("files")
    setFileRequest(previous => ({ ...place, nonce: (previous?.nonce ?? 0) + 1 }))
  }
  const openTrigger = useRef<HTMLButtonElement>(null)
  const openMenu = useRef<HTMLDivElement>(null)
  // An App's view is the owner's: the kernel answers its open and its calls to the owner only, so only the owner is offered Apps.
  const apps = useOwnerRoomApps(navigator, kernelId, roomId, menu && (viewerOwnsRoom || ownerViewsPending))
  useChoiceMenu(menu ? openTrigger.current : null, openMenu, () => setMenu(false), apps)
  const panelRegions = useRef<HTMLDivElement>(null)
  useFastTouchTap(panelRegions, compact, "[data-room-agent]", ".room-section-items", markPressed)
  useFastTouchTap(openMenu, compact && menu, 'button[role="menuitem"]:not(:disabled)', ".room-view-open-menu")
  const decisions = useKept(useMemo(() => paneDecisions(roomAgents, state.decisions), [roomAgents, state.decisions]))
  // A sub-agent's decision also shows in its own read-only pane; the first answer in either pane closes it.
  const subAgentDecisions = (agentId: string) => state.decisions.filter(decision => decision.agentId === agentId)
  // One presence value decides it: while the kernel is down, nothing it last said an agent was doing is shown as happening.
  const kernelOffline = useKernelUnreachable(navigator, kernelId)
  const sent = useFilteredStore(
    navigator.prompts.pending,
    `${kernelId}\0${roomId}`,
    row => row.agent.kernelId === kernelId && row.agent.sessionId === roomId,
  )
  const displayAgents = useMemo(() => roomAgents.map(agent => {
    if (kernelOffline) return shownOnKernel(agent, true)
    if (agent.status !== "working" && promptStarting(sent, { kernelId, sessionId: roomId, agentId: agent.id })) return { ...agent, status: "working" as const, starting: true as const }
    if (agent.status !== "unread") return agent
    const transcript = state.transcripts[agent.id]
    // Completion can reach the state before its history: finish drawing that turn before exposing its unread mark.
    if (focused && state.refreshing && transcript?.turns.at(-1)?.lifecycle === "open") return { ...agent, status: "working" as const }
    return state.presentedOutput?.[agent.id] === transcript?.revision ? { ...agent, status: "idle" as const } : agent
  }), [roomAgents, sent, kernelId, roomId, kernelOffline, state.transcripts, focused, state.refreshing, state.presentedOutput])
  const agentAwaitingDecision = useCallback((agent: RoomAgent) => (agent.interactions?.length ?? 0) > 0 || (decisions[agent.id]?.length ?? 0) > 0 || state.interactions.some(interaction => interaction.shownInAgentId === agent.id), [decisions, state.interactions])
  const orderedDisplayAgents = useMemo(() => orderAgentsByActivity(displayAgents, agent => listed.get(agent.id)?.createdAtMs, agentAwaitingDecision), [displayAgents, listed, agentAwaitingDecision])
  const shownDisplay = useMemo(() => displayAgents.filter(isShown), [displayAgents, isShown])
  const orderedShownDisplay = useMemo(() => orderedDisplayAgents.filter(isShown), [orderedDisplayAgents, isShown])
  const displayAgentsById = useMemo(() => new Map(displayAgents.map(agent => [agent.id, agent] as const)), [displayAgents])
  // The Sub-agents view exists while the Room agent has sub-agents, finished ones included, because the stripe and the card list them; a click on a sub-agent in the list card shows the view and moves the focus to that sub-agent's panel.
  useSubAgentFeed(navigator, kernelId, roomId, state, live)
  const rawSubAgentTrees = useSubAgentTrees(kernelId, roomId)
  const [openRoomToken] = useState(() => Symbol("open-room"))
  useEffect(() => {
    if (!live) return
    const snapshot = { agents: state.agents, transcripts: state.transcripts, trees: rawSubAgentTrees }
    withOpenRoomSnapshot(module => module.publishOpenRoomSnapshot(kernelId, roomId, openRoomToken, snapshot))
  }, [live, kernelId, roomId, openRoomToken, state.agents, state.transcripts, rawSubAgentTrees])
  useEffect(() => {
    if (!live) return
    return () => withOpenRoomSnapshot(module => module.clearOpenRoomSnapshot(kernelId, roomId, openRoomToken))
  }, [live, kernelId, roomId, openRoomToken])
  const subAgentTrees = useMemo(() => {
    const rank = new Map(orderedDisplayAgents.map((agent, index) => [agent.id, index]))
    return [...rawSubAgentTrees].sort((a, b) => (rank.get(a.root) ?? Number.MAX_SAFE_INTEGER) - (rank.get(b.root) ?? Number.MAX_SAFE_INTEGER))
  }, [rawSubAgentTrees, orderedDisplayAgents])
  const subAgentsRead = useSubAgentTreesRead(kernelId, roomId)
  const subAgentPanels = useMemo(() => subAgentPanelRows(subAgentTrees), [subAgentTrees])
  // Every text of every conversation reads these two, so they change only with a name or a workspace, not with what an agent does.
  const mentioned = useKept(roomAgents.map(({ id, name }) => ({ id, name })))
  const worktrees = useKept(Object.fromEntries([...subAgentPanels.map(agent => [agent.id, agent.config.worktree] as const), ...roomAgents.flatMap(agent => agent.workspace?.worktree ? [[agent.id, agent.workspace.worktree] as const] : [])]))
  const worktreeFor = useCallback((agentId: string) => worktrees[agentId] ?? null, [worktrees])
  const locateFile = useCallback((agentId: string, reference: string): PaneFileLocation | null => {
    const worktree = worktreeFor(agentId)
    const place = referencedLocation(reference, worktree)
    if (!files || !place) return null
    const root = worktree?.replace(/\/+$/, "")
    if (root && (reference.startsWith("/") || reference.startsWith("./")) &&
      (place.path === root || place.path.startsWith(`${root}/`))) return "known"
    // Bare slash-separated words resolve against the worktree too, so they need file evidence.
    return { files: files.forKernel(kernelId), path: place.path }
  }, [files, kernelId, worktreeFor])
  const remembered = useMemo(() => rememberedSubAgents(tab), [tab.subAgents])
  // Each tree answer paints at once. Until every root answers, keep the other remembered children.
  const subAgentList = useMemo(() => subAgentsRead ? subAgentPanels : [
    ...remembered.map(row => subAgentPanels.find(known => known.id === row.id) ?? row),
    ...subAgentPanels.filter(row => !remembered.some(known => known.id === row.id)),
  ], [subAgentsRead, subAgentPanels, remembered])
  const subAgentsShown = subAgentList.length > 0
  useLayoutEffect(() => {
    if (!deskActive || !live || !subAgentsRead && subAgentList.length === 0) return
    const known = subAgentList.map(({ id, name, word, roomId, roomName, startedBy }) => ({
      id, name, word, ...(roomId ? { roomId, roomName, startedBy } : {}),
    }))
    if (!sameRememberedSubAgents(known, remembered)) views.subAgents(known)
  }, [deskActive, live, subAgentsRead, subAgentList, remembered])
  const [subAgentReveal, setSubAgentReveal] = useState<{ readonly id: string; readonly nonce: number } | null>(null)
  const focusedSubAgentId = subAgentList.find(row => row.id === tab.focusedSubAgentId)?.id ?? subAgentList[0]?.id ?? null
  const localSubAgents = subAgentList.filter(row => !row.roomId).map(row => row.id)
  const shownSubAgentsRef = useRef<Set<string>>(new Set())
  const selectSubAgentOnly = (agentId: string) => {
    agentFollow.current?.update(localSubAgents.filter(id => id === agentId || shownSubAgentsRef.current.has(id)), localSubAgents)
    views.selectSubAgent(agentId)
  }
  const subAgentPanes = subAgentList.map(row => {
    const status = subAgentIconState(row.word, kernelOffline)
    const raw: RoomAgent = shownOnKernel(
      displayAgents.find(candidate => candidate.id === row.id) ?? { id: row.id, name: row.name, provider: "", model: "", status, unread: false, hidden: true, banners: [] },
      kernelOffline || row.word === "unreachable",
    )
    const agent: RoomAgent = raw.status === "unread" ? { ...raw, status: "idle", unread: false } : raw
    return { row, settings: (row as Partial<SubAgentRow>).settings ?? { provider: agent.provider, model: agent.model }, agent }
  })
  const subAgentStrip = useRoomStrip({ storage, principal, rememberedPrincipal, kernelId, roomId: `${roomId}:subagents`, agents: subAgentPanes.map(({ agent }) => agent.id), ready: subAgentsRead, selected: focusedSubAgentId, select: selectSubAgentOnly })
  const openSubAgent = (agentId: string) => {
    // Row 1256: opening a hidden sub-agent from the side panel unhides it in kernel state so the parent stripe comes back across all clients.
    const node = subAgentTrees.flatMap(tree => tree.nodes).find(candidate => candidate.agent_id === agentId)
    if (node?.hidden) {
      void navigator.prompts.hideAgent({ kernelId, sessionId: node.room_id ?? roomId, agentId }, false).catch(error => reportUiError("sub-agent.unhide", error))
    }
    setSubAgentReveal(current => ({ id: agentId, nonce: (current?.nonce ?? 0) + 1 }))
    subAgentStrip.focusPane(agentId)
  }
  // An ancestor in a sub-agent's path opens its own pane: a sub-agent in this view (including finished parents), or the Room agent in the Agents view.
  const openAncestor = (agentId: string) => { if (subAgentList.some(row => row.id === agentId)) openSubAgent(agentId); else reveal(agentId) }
  // A passive effect: the list card hands focus back to what had it as it unmounts, and the chosen panel takes it after that.
  useEffect(() => {
    if (!subAgentReveal || focusedSubAgentId !== subAgentReveal.id) return
    const target = [...(subAgentCanvas.current?.querySelectorAll<HTMLElement>("[data-sub-agent-pane]") ?? [])].find(el => el.dataset.subAgentPane === subAgentReveal.id)
    target?.focus({ preventScroll: true })
  }, [subAgentReveal, focusedSubAgentId])
  const workflowId = typeof tab.workflowId === "string" ? tab.workflowId : null
  const settingsTitle = tab.kind === "workflow" ? typeof tab.title === "string" && tab.title ? tab.title : workflowId || "Workflow" : state.title
  const reveal = (agentId: string) => {
    if (shown !== "agents") views.select("agents")
    strip.focusPane(agentId)
    if (unseen.has(agentId)) setUnseen(previous => new Set([...previous].filter(id => id !== agentId)))
    if (focused && deskActive && roomAgents.some(agent => agent.id === agentId && agent.unread)) {
      void navigator.acknowledgeAgentOutputSeen(kernelId, roomId, agentId).catch(() => {})
    }
  }
  // Hiding never touches the agent's work: it only leaves the panes, for every client, until the kernel brings it back or the person does.
  const hide = async (agent: RoomAgent) => {
    if (agent.id === selected) {
      // The Prompt bar moves to a real agent: a pane still being created cannot take a prompt.
      const order = stripPanes(strip.layout).filter(id => id === agent.id || !isPendingSpawn(id)), at = order.indexOf(agent.id)
      const next = order[at + 1] ?? order[at - 1]
      if (next) onTarget(next)
    }
    try { await navigator.prompts.hideAgent({ kernelId, sessionId: roomId, agentId: agent.id }, true) }
    catch (error) { reportUiError("room.hide", error) }
  }
  const hiddenAgents = roomAgents.filter(isHidden)
  // Archiving or deleting takes the Room out of the kernel's list, so its window closes with it.
  const changeRoom = async (change: RoomChange) => {
    const result = tab.kind === "workflow"
      ? workflowId && workflows
        ? await changeWorkflow(workflowId, change, operation => workflows.design(operation))
        : { changed: false, reason: "Wait for the workflow to finish loading, then retry." }
      : change.kind === "delete"
        // A Room delete leaves at once with Undo; the kernel is asked only once Undo has passed (UI-OPTIMISTIC-01).
        ? (navigator.deleteRoomWithUndo(kernelId, roomId), { changed: true as const })
        : await navigator.changeRoom(kernelId, roomId, change)
    if (!result.changed) { reportUiError(`room.${change.kind}`, result.reason); return false }
    if (change.kind === "rename") onRenamed(change.alias)
    else onClose()
    return true
  }
  const createWorkflow = async () => {
    if (!workflows || workflowCreationPending.current) return
    workflowCreationPending.current = true
    setCreatingWorkflow(true)
    try {
      if (workflows.state.get().phase === "loading") await workflows.refresh()
      const current = workflows.state.get()
      if (current.phase !== "ready" || !current.session) { if (current.error) reportUiError("room.workflows", current.error); return }
      const names = new Set(current.session.workflows?.map(workflow => workflow.alias))
      let index = 1
      while (names.has(`workflow-${index}`)) index++
      const id = crypto.randomUUID()
      await workflows.design({ kind: "workflow_create", workflow: { id, alias: `workflow-${index}` } })
      views.workflow(id)
      views.select(workflowView)
    } catch (error) { reportUiError("room.workflow-create", error) }
    finally { workflowCreationPending.current = false; setCreatingWorkflow(false) }
  }
  // The Room's agents leave out its sub-agents, so only the sub-agent panes in view have the Room read their histories.
  const shownSubAgents = new Set(
    subAgentStrip.size.width > 0 && !subAgentStrip.overview && !subAgentStrip.layout.fullScreen
      ? subAgentStrip.geometry.columns.filter(c => c.visible).flatMap(c => subAgentStrip.layout.columns[c.index]?.panes ?? [])
      : [],
  )
  if (focusedSubAgentId) shownSubAgents.add(focusedSubAgentId)
  shownSubAgentsRef.current = shownSubAgents
  const followed = deskActive && (onScreen.has(subAgentsView) || shown === subAgentsView) ? localSubAgents.filter(id => shownSubAgents.has(id)).join("\n") : ""
  // A Room on a desk that is not shown reads its history when the desk shows again; share visibility with any App Agent Pane holding the same Room.
  const roomViews = useContext(RoomViewRegistryContext)
  useEffect(() => {
    if (!roomViews) {
      session.showing(deskActive)
      return
    }
    if (!deskActive) {
      roomViews.syncVisibility(kernelId, roomId)
      return
    }
    const release = roomViews.acquireVisible(kernelId, roomId)
    session.showing(true)
    return release
  }, [roomViews, session, kernelId, roomId, deskActive])
  const agentFollow = useRef<ReturnType<RoomSession["followAgents"]> | null>(null)
  useEffect(() => {
    const lease = session.followAgents([])
    agentFollow.current = lease
    return () => { agentFollow.current = null; lease.release() }
  }, [session])
  // Every listed sub-agent keeps the transcript the Room loaded, so choosing one again shows its output at once.
  const subAgentIds = localSubAgents.join("\n")
  useEffect(() => { agentFollow.current?.update(followed ? followed.split("\n") : [], subAgentIds ? subAgentIds.split("\n") : []) }, [session, followed, subAgentIds])
  const nameOfAgent = (agentId: string) => displayAgents.find(agent => agent.id === agentId)?.name ?? agentId
  const overviewAgents = useMemo(() => new Map([...shownDisplay.map(agent => [agent.id, { name: agent.name, status: agent.status }] as const), ...pendingAgents.map(agent => [agent.id, { name: "New agent", status: agent.status }] as const)]), [shownDisplay, pendingAgents])
  const subAgentOverviewAgents = useMemo(() => new Map(subAgentPanes.map(({ agent }) => [agent.id, { name: agent.name, status: agent.status }] as const)), [subAgentPanes])
  const inSubAgentsView = shown === subAgentsView
  const subAgentsVisible = onScreen.has(subAgentsView) || inSubAgentsView
  // Install lazy sub-agent styles whenever the Sub-agents tile is visible, even if another tile (e.g. Agents) is focused.
  useLayoutEffect(() => {
    if (!subAgentsVisible) return
    let active = true
    const doc = roomShell.current?.ownerDocument
    const ready = subAgentUiChunk.state()
    if (ready !== "loading" && ready !== "failed") { ready.installSubAgentStyles(doc); return }
    void subAgentUiChunk.load().then(chunk => { if (active) chunk.installSubAgentStyles(doc) }, () => {})
    return () => { active = false }
  }, [subAgentsVisible])
  const activeStrip = inSubAgentsView ? subAgentStrip : strip
  const fullScreen = () => { activeStrip.toggleFullScreen(); if (!inSubAgentsView && shown !== "agents") views.select("agents") }
  const carry = useCarryAgent()
  useRoomPaneCommands(roomShell, command => {
    switch (command) {
      case "focusLeft": activeStrip.focusBeside(-1); break
      case "focusRight": activeStrip.focusBeside(1); break
      case "focusAbove": activeStrip.focusInStack(-1); break
      case "focusBelow": activeStrip.focusInStack(1); break
      case "cycleWidth": activeStrip.cycleWidth(1); break
      case "moveLeft": activeStrip.moveColumn(-1); break
      case "moveRight": activeStrip.moveColumn(1); break
      case "stackLeft": activeStrip.stack(-1); break
      case "stackRight": activeStrip.stack(1); break
      case "hide": { if (inSubAgentsView) break; const agent = shownAgents.find(candidate => candidate.id === selected); if (agent && tab.kind === "room") void hide(agent); break }
      case "newPane": void addAgent(); break
      case "overview": activeStrip.toggleOverview(); break
      case "fullScreen": fullScreen(); break
      case "togglePanel": togglePanel(); break
      case "collapsePanel": closePanel(); break
      case "expandPanel": setPanelChoice("expanded"); break
      case "carrySelected": { const agent = shownAgents.find(candidate => candidate.id === selected); if (agent && carry) carry.start({ kernelId, sessionId: roomId, agentId: agent.id }, tab, session, interactionBrowser); break }
      case "retrySetup": void session.retrySetup().catch(error => reportUiError("room-setup.retry", error)); break
      case "dismissSetup": void session.dismissSetup().catch(error => reportUiError("room-setup.dismiss", error)); break
    }
  })
  // Escape leaves the Overview, then full screen, unless it is meant for a field or a menu.
  useEffect(() => {
    if (!focused || !deskActive || (!activeStrip.overview && !activeStrip.layout.fullScreen)) return
    const leave = (event: KeyboardEvent) => {
      const target = event.target as Element | null
      if (event.key !== "Escape" || event.defaultPrevented || target?.closest?.("input, textarea, select, [contenteditable=true], [role=menu], [role=dialog]")) return
      event.preventDefault()
      if (activeStrip.overview) activeStrip.leaveOverview(); else activeStrip.toggleFullScreen()
    }
    document.addEventListener("keydown", leave)
    return () => document.removeEventListener("keydown", leave)
  }, [focused, deskActive, activeStrip.overview, activeStrip.layout.fullScreen, activeStrip])
  const counts = useMemo(() => {
    const total = { working: 0, waiting: 0, idle: 0, done: 0, error: 0, unreachable: 0 }
    for (const agent of displayAgents) total[agent.status === "unread" ? "done" : agent.status] += 1
    return total
  }, [displayAgents])
  const subAgentCounts = useMemo(() => {
    const total = { working: 0, waiting: 0, idle: 0, error: 0, unreachable: 0 }
    for (const { agent } of subAgentPanes) total[agent.status === "unread" ? "idle" : agent.status] += 1
    return total
  }, [subAgentPanes])
  const summaryCounts = inSubAgentsView ? subAgentCounts : counts
  const summaryKeys = (inSubAgentsView ? ["working", "waiting", "idle", "error", "unreachable"] : ["working", "waiting", "idle", "done", "error", "unreachable"]) as readonly (keyof typeof counts)[]
  const summaryItems = summaryKeys.filter(name => (summaryCounts[name as keyof typeof summaryCounts] ?? 0) > 0)
  const subAgentTreeRoots = useMemo(() => subAgentTrees.map(tree => {
    const rootAgent = displayAgentsById.get(tree.root)
    const status = kernelOffline || rootAgent?.status === "unreachable" ? "unreachable" : rootAgent?.status === "working" ? "working" : rootAgent?.status === "waiting" ? "waiting" : rootAgent?.status === "error" ? "error" : "idle"
    return { id: tree.root, name: rootAgent?.name || tree.root, icon: status, label: status === "unreachable" ? "Not reachable" : status, rows: subAgentRows(tree) } as const
  }), [subAgentTrees, displayAgentsById, kernelOffline])
  const subAgentTreeFallback = useMemo(() => subAgentList.map(row => {
    const icon = subAgentIconState(row.word, kernelOffline)
    return { id: row.id, name: row.name, icon, label: icon === "unreachable" ? "Not reachable" : row.word }
  }), [subAgentList, kernelOffline])
  const announcement = useCompletionAnnouncement(roomAgents)
  const shownWorkflow = useShownWorkflow(workflows, tab.workflowId)
  // What the panes get from the Room stays the same from one drawing to the next, so a pane is drawn again only when it changed itself.
  const steady = useSteadyActions({
    hide, reveal, openFile, openSubAgent, openAncestor, focusSubAgent: selectSubAgentOnly, windowTab: () => tab,
    showPage: (...page: Parameters<NonNullable<typeof showPage>>) => showPage?.(...page),
    focusAgent: (agentId: string) => { chooseAgent(agentId); if (unseen.has(agentId)) setUnseen(previous => new Set([...previous].filter(id => id !== agentId))) },
  })
  const subAgentsOf = useMemo(() => new Map(rawSubAgentTrees.map(tree => [tree.root, { tree, open: steady.openSubAgent }])), [rawSubAgentTrees, steady])
  const fileLinks = useMemo(() => files && viewerOwnsRoom ? { open: steady.openFile, locate: locateFile } : undefined, [files, viewerOwnsRoom, steady, locateFile])
  const viewLabels: Record<string, ViewLabel> = {
    agents: { label: "Agents", icon: "agent" }, workflows: { label: "Workflows", icon: "workflow" }, workflow: { label: "Workflow", icon: "workflow" },
    collaborators: { label: "Collaborators", icon: "people" }, [subAgentsView]: { label: "Sub-agents", icon: "agent" }, ...catalogLabels,
  }
  // A related view carries its title and a way to open it in a window of its own, as in the prototype.
  const viewHeading = (id: string): ViewHeading => {
    if (tab.kind === "room" && id === "workflows" && shownWorkflow) return { name: shownWorkflow.title, icon: "workflow", action: <ActionControl action="workflow.open"><button type="button" className="window-tab-action" data-open-related-workflow={shownWorkflow.title} aria-label={`Open ${shownWorkflow.title} in a new window`} data-tooltip="Open in new window" data-tooltip-placement="bottom" onClick={() => views.openWorkflow(shownWorkflow.id, shownWorkflow.title)}><Icon name="popout" /></button></ActionControl> }
    if (tab.kind === "workflow" && id === "agents") return { name: state.title, icon: "room", action: <ActionControl action="room.open"><button type="button" className="window-tab-action" data-open-related-room={roomId} aria-label={`Open ${state.title} in a new window`} data-tooltip="Open in new window" data-tooltip-placement="bottom" onClick={() => views.openRoom(state.title)}><Icon name="popout" /></button></ActionControl> }
    return {}
  }
  const viewContent = (id: string) => {
    switch (id) {
      case "agents":
        return (
          <section className="workspace-surface workspace-agents">
            <PaneStrip strip={strip} ready={state.phase === "ready"} agents={[...shownDisplay.map(agent => agent.id), ...pendingAgents.map(agent => agent.id)]} label="Agents" overviewAgents={overviewAgents}
              renderPane={(id, drawn) => {
                if (isPendingSpawn(id)) return (
                  <article key={id} className={`agent-pane${id === selected ? " pane-active" : ""}`} data-room-pane={id} data-pending-agent-pane onPointerDown={() => chooseAgent(id)}>
                    <header className="agent-head"><strong className="agent-inline-pending" aria-hidden="true">reviewer</strong><span className="agent-config"><AgentDot status="idle" /></span></header>
                    <div className="agent-terminal ap ap-column" role="log" aria-live="off" aria-label="Creating agent"><p className="pane-transcript-progress" role="status">Creating agent…</p></div>
                  </article>
                )
                if (!drawn) return <article key={id} className="agent-pane" data-room-pane={id} />
                const agent = shownDisplay.find(candidate => candidate.id === id)!
                return (
                  <AgentPane interactionBrowser={interactionBrowser} deskActive={deskActive} creation={creating} windowTab={steady.windowTab} key={agent.id} onHide={tab.kind === "room" ? steady.hide : undefined} navigator={navigator} kernelId={kernelId} roomId={roomId} agent={agent} mentions={mentioned} onMention={steady.reveal} decisions={decisions[agent.id] ?? NO_DECISIONS} subAgents={subAgentsOf.get(agent.id)} showPage={showPage && steady.showPage} transcript={state.transcripts[agent.id]} session={session} active={agent.id === selected} canControlGoal={viewerOwnsRoom}
                  focused={focused && state.phase === "ready"} ready={state.phase === "ready"} onFocus={steady.focusAgent} holdDone={unseen.has(agent.id)} />
                )
              }} />
          </section>
        )
      case subAgentsView:
        return (
          <section ref={subAgentCanvas} className="workspace-surface workspace-agents workspace-sub-agents" data-sub-agents-surface>
            <PaneStrip strip={subAgentStrip} ready={subAgentsRead} agents={subAgentPanes.map(({ agent }) => agent.id)} label="Sub-agents" overviewAgents={subAgentOverviewAgents}
              renderPane={paneId => {
                const entry = subAgentPanes.find(candidate => candidate.agent.id === paneId)
                if (!entry) return null
                const { row, settings, agent } = entry
                const isActive = agent.id === focusedSubAgentId
                if (!subAgentStrip.overview && !shownSubAgents.has(row.id) && (subAgentStrip.size.width > 0 || subAgentPanes.length > 4)) {
                  return <article key={row.id} className="agent-pane" data-sub-agent-pane={row.id} />
                }
                const rowUsageLimit = (row as Partial<SubAgentRow>).usageLimit
                return row.roomId ? (
                  <CrossRoomSubAgentPane key={row.id} row={row as Partial<SubAgentRow> & typeof row} unreachable={agent.status === "unreachable"} active={isActive} onSelect={() => selectSubAgentOnly(row.id)} />
                ) : (
                  <AgentPane key={agent.id} deskActive={deskActive} windowTab={steady.windowTab} navigator={navigator} kernelId={kernelId} roomId={roomId} agent={agent} mentions={mentioned} onMention={steady.reveal}
                    subAgent={{ path: subAgentPath(subAgentTrees, agent.id, nameOfAgent) ?? [{ id: agent.id, name: agent.name }], open: steady.openAncestor, settings, liveness: (row as Partial<SubAgentRow>).liveness, usageLimit: rowUsageLimit, reason: (row as Partial<SubAgentRow>).reason }} subAgents={subAgentsOf.get(agent.id)} decisions={subAgentDecisions(agent.id)} transcript={state.transcripts[agent.id]} session={session}
                    active={isActive} focused={focused && state.phase === "ready" && isActive} ready={state.phase === "ready"} onFocus={steady.focusSubAgent} />
                )
              }} />
          </section>
        )
      case "workflow":
      case "workflows":
        return <section className="workspace-surface workspace-workflow">{workflows && Workbench ? <Workbench deskActive={deskActive} key={String(tab.workflowId ?? "unselected")} controller={workflows} create={() => { void createWorkflow() }} creatingWorkflow={creatingWorkflow} navigator={navigator} kernelId={kernelId} roomId={roomId} tab={tab} room={session} actions={views} viewports={viewports} /> : null}</section>
      case "browser":
        // On desktop, the Browser stays mounted on an inactive Desk; on phone, RoomBrowser suspends live surfaces when off-screen.
        return <section className="workspace-surface workspace-browser">{browserHost ? <RoomBrowserSlot interactions={state.interactions} selectedTab={browserTab} context={interactionBrowser?.room} focused={focused && deskActive} visible={deskActive && (viewLayout.groups.some(group => group.active === "browser") || viewLayout.main === "browser" && !viewLayout.fullScreen)} showTab={showTab} onShown={showTabHandled} host={browserHost} navigator={navigator} kernelId={kernelId} roomId={roomId} name={state.title} agents={displayAgents} /> : null}</section>
      // The Terminal stays drawn on a Desk that is not shown, so its screens keep their place.
      case "terminal":
        if (!terminalAllowed) return <OfflineRoomTerminal terminalLine={roomBrowser !== undefined ? terminalLine : null} />
        return roomBrowser ? <RoomTerminalSlot offlineLine={terminalLine} visible={deskActive && (viewLayout.groups.some(group => group.active === "terminal") || viewLayout.main === "terminal" && !viewLayout.fullScreen)} host={roomBrowser} kernelId={kernelId} roomId={roomId} name={state.title} agents={displayAgents} selectedAgent={selected} machineOf={agentId => agentMachine(listed.get(agentId), remoteKernel(listed.get(agentId)))} navigator={navigator} dictationRecorder={dictationRecorder} openDictationSettings={openDictationSettings} /> : null
      case "history":
        return <RoomTaskHistoryChunk key={roomId} navigator={navigator} room={session} agents={state.agents} />
      case "collaborators":
        return <RoomCollaboratorsChunk navigator={navigator} kernelId={kernelId} roomId={roomId} title={state.title} names={state.collaborators} canInvite={viewerOwnsRoom} inviteAvailable={navigator.prompts.canInviteByLink} />
      case "extensions":
        if (!viewerOwnsRoom) return <section className="workspace-surface workspace-extensions" />
        return <section className="workspace-surface workspace-extensions"><RoomExtensions navigator={navigator} kernelId={kernelId} roomId={roomId} agentId={selected} /></section>
      case "slices":
        if (!viewerOwnsRoom) return <section className="workspace-surface workspace-slices" />
        return <section className="workspace-surface workspace-slices"><SlicesWindowChunk navigator={navigator} kernelId={kernelId} title="Slices" current={deskActive && focused} roomId={roomId} /></section>
      case "files": {
        // The machine's files are the owner's, as its Browser and Terminal are: a collaborator is offered none of them.
        if (!files || !viewerOwnsRoom) return <section className="workspace-surface workspace-files" />
        const start = (roomAgents.find(agent => agent.id === selected) ?? roomAgents.find(agent => agent.workspace))?.workspace?.worktree ?? null
        return <section className="workspace-surface workspace-files"><FilesRoomView files={files} state={filesState} dispatch={dispatchFiles} device={filesDevice} kernel={{ id: kernelId, name: kernel?.name ?? "" }} start={start} request={fileRequest} split={{ ratio: filesSplitOf(tab), set: views.filesSplit }} /></section>
      }
      default:
        return <PlaceholderView icon={viewLabels[id]?.icon ?? "grid"} title={viewLabels[id]?.label ?? id} />
    }
  }
  const [addingAgent, setAddingAgent] = useState(false)
  const addAgent = async () => {
    if (addingAgent) return
    setAddingAgent(true)
    if (shown !== "agents") views.select("agents")
    try {
      const created = await navigator.prompts.spawnAgent({ kernelId, sessionId: roomId })
      // Its pending pane stays selected until the Room lists it; the Prompt bar addresses it already.
      target(created.agentId)
    } catch (error) { reportUiError("room.agent-create", error) }
    finally { setAddingAgent(false) }
  }
  const agentsRow = (
    <div className="nav-row-action">
            <ActionControl action="room.view_select"><button type="button" className={rowClass("agents")} data-room-panel="agents" aria-current={shown === "agents" ? "true" : undefined} onClick={() => views.select("agents")}><Icon name="agent" /><span>Agents</span><small className="nav-row-count">{state.phase === "loading" && roomAgents.length === 0 && pendingAgents.length === 0 ? null : roomAgents.length + pendingAgents.length}</small></button></ActionControl>
            <ActionControl action="room.agent_new"><button type="button" className="nav-row-trailing-action" data-room-action="create-agent" data-action="create-room-agent" aria-label="Create Agent" data-tooltip="Create Agent" disabled={addingAgent || !live || !reachable} onClick={() => { void addAgent() }}><Icon name="plus" /></button></ActionControl>
          </div>
  )
  const workflowRow = (
    <WorkflowNavRow listed={listedRoom ? listedRoom.workflows.length : null} create={() => { void createWorkflow() }} busy={creatingWorkflow} controller={workflows} single={tab.kind === "workflow"} active={shown === workflowView} visible={onScreen.has(workflowView)} select={() => views.select(workflowView)} />
  )
  const phoneServiceLayout = roomPhoneServiceLayout(shown, {
    workbench: Boolean(workflows && Workbench),
    terminal: Boolean(terminalAllowed && roomBrowser),
    browser: Boolean(browserHost),
    files: Boolean(files && viewerOwnsRoom),
  })
  return (
    <section ref={roomShell} className="room-shell" data-panel-overlay={overlay || undefined} data-room-narrow={narrow || undefined} style={{ gridTemplateColumns: `${panelCollapsed || narrow ? "0px" : `min(${panelWidth}px, calc(100% - 120px))`} minmax(0, 1fr)`, "--inner-panel-width": `${panelWidth}px` } as CSSProperties} data-room-window={roomId} data-room-kernel-id={kernelId} data-room-phase={state.phase} data-phone-service-view={phoneServiceLayout ? "true" : undefined}>
      {!panelCollapsed && !narrow && <div className="inner-panel-width-splitter" role="separator" tabIndex={0} aria-label="Resize Room panel width" aria-orientation="vertical" aria-valuemin={120} aria-valuenow={Math.round(panelWidth)} onPointerDown={event => { const startPointer = event.clientX, maximum = roomShell.current!.getBoundingClientRect().width - 180; resizePanel(event, moved => setPanelWidth(widthFromDrag({ startWidth: panelWidth, startPointer, currentPointer: moved.clientX, minimum: 120, maximum }))) }} onKeyDown={event => setPanelWidth(panelResizeKey(event, panelWidth, 120, Math.max(120, roomShell.current!.getBoundingClientRect().width - 180), 10))} />}
      {overlay && deskActive && <PanelBackdrop compact={compact} close={closePanel} closeOutside={closePanelKeepFocus} />}
      <div className="inner-panel room-panel" hidden={panelCollapsed} onKeyDown={event => {
        if (overlay && event.key === "Escape" && !event.defaultPrevented) { event.stopPropagation(); closePanel() }
      }} onClick={event => {
        if (overlay && (event.target as Element).closest("[data-room-panel],[data-room-agent],[data-room-workflow],[data-sub-agent-tree-node],[data-open-room-view],[data-open-room-app],[data-action=create-room-workflow],[data-room-action=create-agent]")) closePanel()
      }}>
        <div className="inner-panel-head"><strong>{tab.kind === "workflow" ? "Workflow" : "Room"}</strong><span className="inner-panel-head-actions"><ActionControl action="room.panel"><ToolbarButton ref={panelToggle} data-action="toggle-room-panel" data-room-toggle="" aria-expanded={!panelCollapsed} data-tooltip-shortcut="toggleRoomPanel" label={panelCollapsed ? "Expand panel" : "Collapse panel"} data-tooltip="Collapse panel" onClick={togglePanel}><Icon name="panel" /></ToolbarButton></ActionControl></span></div>
        <nav className="inner-panel-tabs" aria-label={`${settingsTitle || "Room"} views`}>
          {tab.kind === "workflow" ? <>{workflowRow}{agentsRow}</> : <>{agentsRow}{workflowRow}</>}
          <div className="nav-row-action"><ActionControl action="room.view_select"><button type="button" className={rowClass("collaborators")} data-room-panel="collaborators" aria-current={shown === "collaborators" ? "true" : undefined} onClick={() => views.select("collaborators")}><Icon name="people" /><span>Collaborators</span><small className="nav-row-count">{state.collaborators?.length ?? null}</small></button></ActionControl></div>
          {subAgentsShown ? <div className="nav-row-action"><ActionControl action="room.view_select"><button type="button" className={rowClass(subAgentsView)} data-room-panel={subAgentsView} aria-current={shown === subAgentsView ? "true" : undefined} onClick={() => views.select(subAgentsView)}><Icon name="agent" /><span>Sub-agents</span><small className="nav-row-count">{subAgentList.length}</small></button></ActionControl></div> : null}
          {open.map(view => (
            <div key={view} className="nav-row-action room-view-closable">
              <ActionControl action="room.view_select"><button type="button" className={rowClass(view)} data-room-panel={view} aria-current={shown === view ? "true" : undefined} onClick={() => views.select(view)}><Icon name={catalogLabels[view].icon} /><span>{catalogLabels[view].label}</span></button></ActionControl>
              <ActionControl action="room.view_remove"><button type="button" className="nav-row-trailing-action" data-action="close-room-view" aria-label={`Close ${catalogLabels[view].label}`} data-tooltip={`Close ${catalogLabels[view].label}`} onClick={() => { if (view === "browser") setShowTab(null); views.remove(view) }}><Icon name="close" /></button></ActionControl>
            </div>
          ))}
          <div className="room-open-menu-anchor">
            <ActionControl action="room.view_open"><button type="button" ref={openTrigger} className="nav-row nav-row-primary room-open-view" data-room-action="open-view" data-action="open-room-view" aria-label="Open a view" data-tooltip-shortcut="openRoomView" data-tooltip="Open a view" aria-haspopup="menu" aria-expanded={menu} onClick={() => { void loadRoomBrowser(); void loadRoomTerminal(); setMenu(value => !value) }}><Icon name="plus" /><span className="room-open-label">Open</span></button></ActionControl>
            {menu ? createPortal(<div ref={openMenu} className="provider-menu room-view-open-menu" role="menu" aria-label="Open a view"><PhoneSheet back={() => setMenu(false)} opener={openTrigger.current} deferFocus={compact} />{roomCatalogViews.filter(view => !isOwnerView(view) || (viewerOwnsRoom || ownerViewsPending) && (view !== "terminal" || roomBrowser !== undefined)).map(view => <ActionControl key={view} action="room.view_open"><button type="button" className="nav-row nav-row-primary" role="menuitem" data-open-room-view={view} disabled={ownerViewsPending && isOwnerView(view)} onClick={() => { setMenu(false); views.open(view) }}><Icon name={catalogLabels[view].icon} /><span>{catalogLabels[view].label}</span>{ownerViewsPending && isOwnerView(view) ? ownerViewsLoading ? <small>Loading…</small> : null : open.includes(view) ? <small>Open</small> : null}</button></ActionControl>)}{apps.map(app => <ActionControl key={app.installationId} action="room.app_open"><button type="button" className="nav-row nav-row-primary" role="menuitem" data-open-room-app={app.installationId} disabled={ownerViewsPending} data-tooltip={app.name} data-tooltip-overflow="span" onClick={() => { setMenu(false); views.openApp(app.installationId, app.name, app.windowMode) }}><Icon name="grid" /><span>{app.name}</span></button></ActionControl>)}</div>, openTrigger.current!.closest(".shell")!) : null}
          </div>
        </nav>
        <div ref={panelRegions} className="room-panel-regions">
          {shown === "workflows" && workflows ? <RoomWorkflowRows controller={workflows} listed={listedRoom?.workflows ?? []} workflowId={tab.workflowId} choose={views.workflow} />
            : inSubAgentsView ? <RoomSubAgentTreeHost roots={subAgentTreeRoots} fallbackRows={subAgentTreeFallback} selectedSubAgentId={focusedSubAgentId} unreachable={kernelOffline} collapsed={panelCollapsed} onFocusRoomAgent={reveal} onSelectSubAgent={openSubAgent} />
            : <div className="inner-panel-content room-section-items" role="group" aria-label="Room agents">
              <RoomAgentRows navigator={navigator} kernelId={kernelId} roomId={roomId} agents={[...orderedShownDisplay, ...pendingAgents]} listed={listed} remote={remoteKernel} transcripts={state.transcripts} selected={selected} deskActive={deskActive} collapsed={panelCollapsed} reveal={steady.reveal} hide={tab.kind === "room" ? steady.hide : undefined} />
              {failedSpawn ? <p className="room-hidden-refusal" role="alert" data-spawn-refusal>{plainFailureText(failedSpawn.error, "Couldn’t add an agent; try again.")}</p> : null}
            </div>}
        </div>
        {tab.kind === "room" ? <RoomHidden navigator={navigator} kernelId={kernelId} roomId={roomId} title={settingsTitle || "Room"} agents={orderAgentsByActivity(hiddenAgents.map(agent => shownOnKernel(agent, kernelOffline)), agent => listed.get(agent.id)?.createdAtMs, agentAwaitingDecision)} unseen={unseen} /> : null}
      </div>
      <div className="room-workspace" inert={overlay}>
        <PaneOpenFileContext.Provider value={fileLinks}>
          <RoomViewLayout tab={tab} views={viewLabels} content={viewContent} heading={viewHeading} phoneServiceLayout={phoneServiceLayout} tiles={{ select: views.select, close: views.closeTile, arrange: views.arrange, move: views.move, fullScreen: views.fullScreen, resize: views.resize }} />
        </PaneOpenFileContext.Provider>
      </div>
      {(() => {
        const footerView = inSubAgentsView ? subAgentsView : (tab.kind === "room" && panesShown ? "agents" : shown)
        const showAgentStrip = footerView === subAgentsView || footerView === "agents"
        const workflowCount = listedRoom?.workflows.length ?? 0
        const collaboratorCount = state.collaborators?.length ?? 0
        const footerViewInfo = viewLabels[footerView]
        const footerLabel = footerView === subAgentsView ? "Sub-agents status and controls" : footerView === "agents" ? "Room status and settings" : `${footerViewInfo?.label ?? "View"} status and settings`
        const remoteJobs = viewerOwnsRoom && !creating && tab.kind === "room" ? { navigator, kernelId, sessionId: roomId } : undefined
        return (
          <footer className="app-kernel-footer room-window-footer" data-room-footer-view={footerView} data-sub-agents-footer={inSubAgentsView ? "" : undefined} aria-label={footerLabel} inert={overlay}>
            {panelCollapsed && !compact && <ActionControl action="room.panel"><ToolbarButton ref={footerToggle} className="pane-action room-panel-reopen" data-action="expand-room-panel" label="Expand panel" data-tooltip="Expand panel" data-tooltip-shortcut="toggleRoomPanel" onClick={togglePanel}><Icon name="menu" /></ToolbarButton></ActionControl>}
            {showAgentStrip ? <div className="room-footer-panes" role="group" aria-label="Pane view"><PaneMinimap strip={activeStrip} platform={platform} /></div> : null}
            {showAgentStrip ? (
              <div className="room-agent-summary" role="group" aria-label={`${inSubAgentsView ? "Sub-agent" : "Agent"} states: ${summaryItems.map(name => `${summaryCounts[name as keyof typeof summaryCounts]} ${name === "unreachable" ? "not reachable" : name}`).join(", ") || (inSubAgentsView ? "No sub-agents" : "No agents")}`}>
                <Icon name="agent" />
                <span className="room-agent-summary-items">
                  {summaryItems.map(name => (
                    <span key={name} className="room-agent-summary-item">
                      {name === "working" ? <span className="room-card-state working" aria-hidden="true" /> : <span className={`room-agent-summary-dot ${name}`} aria-hidden="true" />}
                      <strong>{summaryCounts[name as keyof typeof summaryCounts]}</strong><span className="room-agent-summary-label">{name === "unreachable" ? "Not reachable" : name}</span>
                    </span>
                  ))}
                </span>
              </div>
            ) : (
              <span className="room-footer-view-summary" data-room-footer-summary={footerView}>
                <Icon name={footerView === "workflow" || footerView === "workflows" ? "workflow" : footerView === "collaborators" ? "people" : (footerViewInfo?.icon ?? "grid")} />
                <span>{footerView === "workflow" || footerView === "workflows" ? (workflowCount === 1 ? "1 workflow" : `${workflowCount} workflows`) : footerView === "collaborators" ? (collaboratorCount === 1 ? "1 collaborator" : `${collaboratorCount} collaborators`) : (footerViewInfo?.label ?? footerView)}</span>
              </span>
            )}
            {showAgentStrip ? <PaneModeButtons strip={activeStrip} onFullScreen={fullScreen} /> : null}
            {inSubAgentsView ? null : <RoomSettings title={settingsTitle} subject={tab.kind === "workflow" ? "Workflow" : "Room"} change={changeRoom} deskActive={deskActive} {...(favorite && tab.kind === "room" ? { favorite } : {})} {...(remoteJobs ? { remoteJobs } : {})} />}
            <span className="room-announcement" role="status" data-room-announcement>{announcement}</span>
          </footer>
        )
      })()}
    </section>
  )
})

const RoomSubAgentTreeHost = memo(function RoomSubAgentTreeHost(props: { readonly roots: readonly SubAgentTreeRootView[]; readonly fallbackRows: readonly SubAgentFallbackItem[]; readonly selectedSubAgentId: string | null; readonly unreachable: boolean; readonly collapsed: boolean; readonly onFocusRoomAgent: (agentId: string) => void; readonly onSelectSubAgent: (agentId: string) => void }) {
  const state = useDeferredChunk(subAgentUiChunk)
  if (state === "loading") return <LoadingMark />
  if (state === "failed") return <div className="inner-panel-content room-section-items"><ChunkLoadFailed message="Sub-agents tree did not load." /></div>
  return <state.RoomSubAgentTree {...props} />
})

export type { RoomBanner }

function PanelPhoneBack({ close }: { close: () => void }) {
  usePhoneScreenBack(close)
  return null
}

function PanelBackdrop({ compact, close, closeOutside }: { compact: boolean; close: () => void; closeOutside: () => void }) {
  useEffect(() => {
    const onPrompt = (event: Event) => {
      if ((event.target as Element | null)?.closest?.(".prompt-bar")) closeOutside()
    }
    document.addEventListener("pointerdown", onPrompt, true)
    document.addEventListener("focusin", onPrompt, true)
    return () => {
      document.removeEventListener("pointerdown", onPrompt, true)
      document.removeEventListener("focusin", onPrompt, true)
    }
  }, [closeOutside])
  return <>
    {compact ? <PanelPhoneBack close={close} /> : null}
    <div className="room-panel-backdrop" aria-hidden="true" onClick={close} />
  </>
}
