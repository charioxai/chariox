// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The agents panel's content as the shell's slot mounts it: the person's agents, the search, the remembered filters and grouping,
// and what opening an agent or changing a Room does. Where the panel sits (open, pinned, width) is the slot's. The panel itself is its
// own chunk: a cold page draws its first paint from the remembered agents at once and loads the panel beside it.
import { memo, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react"
import { RoomViewRegistryContext } from "../room-view-registry-context.js"
import {
  agentsPanelChoicesOf, agentsPanelCollapsedStatusesOf, noAgentsPanelFilters, personAgentKey,
  type AccountUsageSummary, type AgentsPanelChoices, type AgentsPanelProjectRef, type AgentsPanelRoomRef, type KernelId, type Navigator, type PersonAgentRow, type PersonAgentStatus, type PersonAssistantRow, type RoomChange,
} from "@chariox/terminal-domain"
import { usePersonAgents } from "../data/use-person-agents.js"
import type { RevealHit, RoomLaunch } from "../prepared-rooms.js"
import { reportUiError } from "../ui-error.js"
import { LoadingMark } from "../loading-mark.js"
import { deferredChunk, useDeferredChunk } from "../deferred-chunk.js"
import type { AgentsPanelPlace } from "./agents-panel.js"
import { AgentsPanelFirstPaint } from "./agents-panel-first-paint.js"
import { PanelTop } from "./agents-panel-parts.js"
import type { PanelChoice } from "../ui-actions/shell-ui-actions.js"
import type { PersonLayout } from "../person-layout.js"
import { cachedViewMarks } from "../../platform/os-view-cache-window.js"
import type { PanelShows } from "../ui-actions/shell-ui-state.js"

const panelChunk = deferredChunk("agents-panel.load", () => import("./agents-panel.js"))
export const loadAgentsPanelChunk = panelChunk.load

/** The filters and grouping of the layout section; a change writes only the field it changed, so another device's change of the other stays. */
function useChoices({ device, section, change }: PersonLayout) {
  const choices = useMemo(() => agentsPanelChoicesOf(section), [section])
  const setChoices = (next: (choices: AgentsPanelChoices) => AgentsPanelChoices) => {
    const changed = next(choices)
    if (changed.group !== choices.group) change({ kind: "field", device, field: "panelGrouping", value: changed.group })
    if (changed.filters !== choices.filters) change({ kind: "field", device, field: "panelFilters", value: { ...changed.filters } })
  }
  return [choices, setChoices] as const
}

export const AgentsPanelHost = memo(function AgentsPanelHost({ place, focusedAgent = null, navigator, layout, openRoom, openArchive, assistants = [], assistantsLoading = false, assistantMachines = [], selectedAssistant = null, onOpenAssistant, onCreateAssistant, onSetDefaultAssistant, onClearDefaultAssistant, onRenameAssistant, onDeleteAssistant, onNewRoom, startButton, favoriteRooms, toggleFavorite, openProject, pinnedProjects, toggleProjectPin, choice, choiceApplied, shows, usageSummaries, onUsageVisible }: {
  readonly place: AgentsPanelPlace
  /** The currently focused agent across the shell, so the sidebar highlight matches the active Room pane and composer. */
  readonly focusedAgent?: string | null
  /** New filters, grouping or search an agent chose (`panel.filter`, `panel.search`); applied once each, like the person's own choice. */
  readonly choice?: PanelChoice | null
  /** The choice is in the panel now: the shell lets go of it, so a panel that opens again starts from the person's own choices. */
  readonly choiceApplied?: (choice: PanelChoice) => void
  /** Told what the panel lists at every change, so the screen's UI state shows an agent what the person sees. */
  readonly shows?: (shows: PanelShows) => void
  /** Settings at Archived Rooms ("See archive", the expanded panel's last line). */
  readonly openArchive: () => void
  readonly navigator: Navigator
  readonly layout: PersonLayout
  readonly openRoom: (room: RoomLaunch) => Promise<void>
  readonly assistants?: readonly PersonAssistantRow[]
  readonly assistantsLoading?: boolean
  readonly assistantMachines?: readonly { readonly id: KernelId; readonly name: string }[]
  readonly selectedAssistant?: string | null
  readonly onOpenAssistant?: (row: PersonAssistantRow) => void
  readonly onCreateAssistant?: (machineId: KernelId | null) => void
  readonly onSetDefaultAssistant?: (key: string) => void
  readonly onClearDefaultAssistant?: (key: string) => void
  readonly onRenameAssistant?: (key: string, name: string) => void
  readonly onDeleteAssistant?: (key: string) => void
  readonly onNewRoom?: () => void
  readonly startButton: () => HTMLElement | null
  readonly favoriteRooms: readonly string[]
  readonly toggleFavorite: (room: AgentsPanelRoomRef) => void
  readonly openProject: (project: AgentsPanelProjectRef) => void
  readonly pinnedProjects: readonly string[]
  readonly toggleProjectPin: (project: AgentsPanelProjectRef) => void
  readonly usageSummaries?: Readonly<Record<string, AccountUsageSummary>>
  readonly onUsageVisible?: (visible: boolean) => void
}) {
  const agents = usePersonAgents(navigator)
  const [choices, setChoices] = useChoices(layout)
  const collapsedStatuses = useMemo(() => agentsPanelCollapsedStatusesOf(layout.section), [layout.section])
  const toggleStatusGroup = useCallback((status: PersonAgentStatus) => {
    const next = collapsedStatuses.includes(status)
      ? collapsedStatuses.filter(entry => entry !== status)
      : [...collapsedStatuses, status]
    layout.change({ kind: "field", device: layout.device, field: "panelCollapsedStatuses", value: next })
  }, [collapsedStatuses, layout])
  const [search, setSearchState] = useState(() => place.phone?.search ?? "")
  const prevPhone = useRef(place.phone)
  useEffect(() => {
    if (prevPhone.current === place.phone) return
    prevPhone.current = place.phone
    if (place.phone) setSearchState(place.phone.search ?? "")
  }, [place.phone])
  const setSearch = (next: string) => {
    if (place.phone) place.phone.search = next
    setSearchState(next)
  }
  const [hiddenOpen, setHiddenOpen] = useState(false)
  const applied = useRef<PanelChoice | null>(null)
  useEffect(() => {
    if (!choice || choice === applied.current) return
    applied.current = choice
    if (choice.choices) setChoices(choice.choices)
    if (choice.search !== undefined) {
      if (place.phone) place.phone.search = choice.search
      setSearchState(choice.search)
    }
    if (choice.hiddenOpen !== undefined) setHiddenOpen(choice.hiddenOpen)
    choiceApplied?.(choice)
  }, [choice, choiceApplied, place.phone, setChoices])
  useEffect(() => {
    shows?.({ filters: choices.filters, group: choices.group, search, hiddenOpen })
  }, [shows, choices, search, hiddenOpen, place.phone])
  const panel = useDeferredChunk<typeof import("./agents-panel.js")>(panelChunk)
  // The search field takes the focus when the person opens the panel, not when the panel takes over from its first paint.
  const [takeFocus] = useState(() => !place.phone && typeof panelChunk.state() === "object")
  const [openedAgent, setOpenedAgent] = useState<string | null>(null)
  const selected = focusedAgent ?? openedAgent
  useEffect(() => {
    if (focusedAgent !== null) setOpenedAgent(null)
  }, [focusedAgent])
  const onBack = place.phone ? () => { place.close(); startButton()?.focus() } : undefined
  // An unpinned panel closes; an expanded one goes back to compact, beside what it opened.
  const leave = () => {
    if (!place.pinned) place.close()
    else if (place.width === "expanded") place.setWidth("compact")
  }
  const roomViews = useContext(RoomViewRegistryContext)
  const onWarmRoom = useCallback((kernelId: KernelId, roomId: string, agentId?: string) => {
    roomViews?.warm(navigator, kernelId, roomId, agentId)
  }, [roomViews, navigator])
  const onOpen = (row: PersonAgentRow, revealHit: RevealHit | null) => {
    if (place.phone) place.phone.opened = { kernel: row.kernel_id, room: row.room_id }
    leave()
    setOpenedAgent(personAgentKey(row))
    const opened = openRoom({ kernelId: row.kernel_id, sessionId: row.room_id, title: row.room_name, agentId: row.agent_id, ...(revealHit ? { revealHit } : {}) })
    if (row.status === "done") void opened.then(() => navigator.acknowledgeAgentOutputSeen(row.kernel_id, row.room_id, row.agent_id)).catch(() => {})
    void opened.catch(error => reportUiError("agents-panel.open", error))
  }
  const changeRoom = async (room: AgentsPanelRoomRef, next: RoomChange) => {
    // A Room delete leaves at once with Undo; the kernel is asked only once Undo has passed (UI-OPTIMISTIC-01).
    if (next.kind === "delete") { navigator.deleteRoomWithUndo(room.kernel_id, room.room_id); return true }
    const result = await navigator.changeRoom(room.kernel_id, room.room_id, next)
    if (!result.changed) reportUiError(`agents-panel.room.${next.kind}`, result.reason)
    return result.changed
  }
  const openRoomHeader = (room: AgentsPanelRoomRef) => {
    if (place.phone) place.phone.opened = { kernel: room.kernel_id, room: room.room_id }
    leave()
    void openRoom({ kernelId: room.kernel_id, sessionId: room.room_id, title: room.name }).catch(error => reportUiError("agents-panel.open-room", error))
  }
  const openProjectHeader = (project: AgentsPanelProjectRef) => {
    if (place.phone) place.phone.opened = { kernel: project.kernel_id, project: project.project_id }
    leave()
    openProject(project)
  }
  const openAssistantRow = (row: PersonAssistantRow) => {
    leave()
    onOpenAssistant?.(row)
  }
  const createAssistant = (machineId: KernelId | null = null) => {
    leave()
    // The pressed button goes with the panel, and the assistant's window comes later without taking the keyboard.
    if (!place.pinned) startButton()?.focus({ preventScroll: true })
    onCreateAssistant?.(machineId)
  }
  const startNewRoom = () => {
    leave()
    onNewRoom?.()
  }
  const clearFilters = () => setChoices(current => ({ ...current, filters: noAgentsPanelFilters }))
  // Nothing known yet (a first visit on this browser): the loading mark, never an empty list; the pin and width are the person's already.
  if (agents === null) return <div className="agents-panel-body" data-agents-loading {...cachedViewMarks("agents-panel", false)}>
    <PanelTop width={place.width} pinned={place.pinned} search="" onPin={() => place.setPinned(!place.pinned)} onWidth={() => place.setWidth(place.width === "compact" ? "expanded" : "compact")} onBack={onBack} />
    <LoadingMark />
  </div>
  if (typeof panel !== "object" || !("AgentsPanel" in panel)) return <AgentsPanelFirstPaint agents={agents} assistants={assistants} assistantsLoading={assistantsLoading} selectedAssistant={selectedAssistant} choices={choices} collapsedStatuses={collapsedStatuses} onToggleStatus={toggleStatusGroup} place={place} selected={selected} failed={panel === "failed"}
    showAll={clearFilters} onBack={onBack}
    open={{ agent: row => onOpen(row, null), room: openRoomHeader, project: openProjectHeader, assistant: openAssistantRow, newAssistant: () => createAssistant(null), newRoom: startNewRoom, warm: onWarmRoom }} />
  return <panel.AgentsPanel navigator={navigator} agents={agents} assistants={assistants} assistantsLoading={assistantsLoading} assistantMachines={assistantMachines} selectedAssistant={selectedAssistant} onOpenAssistant={openAssistantRow} onCreateAssistant={createAssistant} onSetDefaultAssistant={onSetDefaultAssistant} onClearDefaultAssistant={onClearDefaultAssistant} onRenameAssistant={onRenameAssistant} onDeleteAssistant={onDeleteAssistant} onNewRoom={startNewRoom} place={place} choices={choices} change={setChoices} collapsedStatuses={collapsedStatuses} onToggleStatus={toggleStatusGroup} search={search} onSearch={setSearch}
    selected={selected} takeFocus={takeFocus} startButton={startButton} onOpen={onOpen} onWarmRoom={onWarmRoom} changeRoom={changeRoom} favoriteRooms={favoriteRooms} toggleFavorite={toggleFavorite}
    hiddenOpen={hiddenOpen} onToggleHidden={() => setHiddenOpen(value => !value)}
    openRoom={openRoomHeader} openProject={openProjectHeader} pinnedProjects={pinnedProjects} toggleProjectPin={toggleProjectPin} onSeeArchive={() => { leave(); openArchive() }} usageSummaries={usageSummaries} onUsageVisible={onUsageVisible} onBack={onBack} />
})
