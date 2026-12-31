// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The agents panel's content (approved dock mock r3), drawn inside the shell's panel slot, in two widths that share one list, so
// switching keeps the scroll position and the selected agent while the width animates. Its own chunk (agents-panel-chunk.ts): until
// it is in, the first paint draws the same frame and rows (agents-panel-first-paint.tsx).
// - Compact (pinnable): each row is the Room panel's agent row (room-agent-rows.tsx markup: name with its time or status dot,
//   worktree with the provider, the route chip with the machine and the Room) and its ⋮ menu (RoomAgentMenu).
// - Expanded: the same rows and first column (with status marks beside the name), then where the agent lives. It lies over the content.
import { OpenArea } from "../../design-system/OpenArea.js"
import { SettingButton } from "../../design-system/SettingButton.js"
import { MenuChoice } from "../../design-system/MenuChoice.js"
import { NavRowButton } from "../../design-system/NavRowButton.js"
import { ToolbarButton } from "../../design-system/ToolbarButton.js"
import { Fragment, memo, startTransition, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react"
import { createPortal } from "react-dom"
import { favoriteRoomKey } from "@chariox/terminal-os-model"
import {
  agentsPanelView, assistantKey, defaultAssistantOf, formatElapsed, narrowFilters, noAgentsPanelFilters, personAgentKey,
  type AccountUsageSummary, type AgentSearchHit, type AgentsPanelChoice, type AgentsPanelChoices, type AgentsPanelGroup, type AgentsPanelProjectRef, type AgentsPanelRoomRef, type AgentsPanelRow, type AgentsPanelSection, type KernelId, type Navigator, type PersonAgentRow, type PersonAgents, type PersonAgentStatus, type PersonAssistantRow, type RoomChange,
} from "@chariox/terminal-domain"
import { filterAssistants, offeredAssistantMachines } from "@chariox/terminal-domain/assistants/assistant-filters"
import { agentListUsageView, agentUsageFromAccountSummaries, compareAgentUsageAscending, type AgentListUsage } from "./agents-panel-usage.js"
import { useAgentsSearch } from "../data/use-agents-search.js"
import { AgentDot } from "../agent-pane.js"
import { KernelStatus, rowConnectivity } from "../kernel-status.js"
import { MachineName } from "../machine-name.js"
import { DataTable, sortRows, type DataTableColumn, type SortState } from "../data-table.js"
import { FLOATING_TOAST_SELECTOR, useOutsidePressDismiss } from "../dismiss-gesture.js"
import { Icon } from "../icon.js"
import { hasProviderIcon, ProviderIcon } from "../provider-icon.js"
import { ActionControl } from "../action-control.js"
import { AssistantRowMenu, RoomAgentMenu } from "../lazy-surfaces.js"
import { RoomSettingsMenu } from "../room-settings.js"
import { inventoryTableStyles } from "../table-styles.js"
import { useChoiceMenu } from "../use-choice-menu.js"
import { useStore } from "../use-store.js"
import { AgentRow, AssistantsMenuSection, CompactFilter, filterSummaries, groupLabel, PanelTop, RoomsSectionHeader, rowPlace, SectionTitle, type RowPlace } from "./agents-panel-parts.js"
import type { RevealHit } from "../prepared-rooms.js"
import { installAgentsPanelStyles } from "../shell-sheets.js"
import { useScrollIndicator, useStatusRowFlip } from "./agents-panel-motion.js"
import { agentsPanelMoreStyles } from "./agents-panel-more-styles.js"
import { agentsPanelUsageStyles } from "./agents-panel-usage-styles.js"
import { cachedViewMarks } from "../../platform/os-view-cache-window.js"
import type { ListPlace } from "./phone-start-state.js"

// The rules only the whole panel uses arrive with it. On phone compact Start open, defer the late
// sheet write until after the enter slide (or first menu/expanded interaction) so cold open never
// triggers a second full-shell UpdateLayoutTree mid-animation.
/** On phone Start open, mount only the first viewport's worth of rows synchronously on Frame 1 and reveal off-screen rows after paint. */
const PHONE_INITIAL_ROWS = 8
/** The lowest a row of the phone's list is. */
const PHONE_ROW_MIN_PX = 44
/** The rows the list shows, from its top edge down, and where each begins. */
function placesOf(box: HTMLElement, limit = Infinity): ListPlace[] {
  const edge = box.getBoundingClientRect(), shown: ListPlace[] = []
  for (const row of box.querySelectorAll<HTMLElement>("[data-agent]")) {
    const { top, bottom } = row.getBoundingClientRect()
    if (bottom <= edge.top) continue
    if (shown.length > 0 && top >= edge.bottom || shown.length >= limit) break
    shown.push({ id: row.dataset.agent!, offset: top - edge.top, section: row.closest<HTMLElement>("[data-section]")?.dataset.section })
  }
  return shown
}
function scrollToPlace(box: HTMLElement, place: ListPlace): void {
  const row = box.querySelector<HTMLElement>(`[data-agent="${CSS.escape(place.id)}"]`)
  if (row) box.scrollTop += row.getBoundingClientRect().top - box.getBoundingClientRect().top - place.offset
}
let panelMoreStylesInstalled = false
const fullPanelMoreStyles = () => inventoryTableStyles + agentsPanelMoreStyles + agentsPanelUsageStyles
function ensureAgentsPanelMoreStyles(): void {
  if (panelMoreStylesInstalled) return
  panelMoreStylesInstalled = true
  installAgentsPanelStyles(fullPanelMoreStyles())
}

type Menu = { readonly kind: "filters" | "machine" | "project" | "room" | "group" | "assistants-machine"; readonly anchor: HTMLElement }
type RoomMenu = { readonly room: AgentsPanelRoomRef; readonly anchor: HTMLElement; readonly action?: "archive" }
const noAssistants: readonly PersonAssistantRow[] = []
const noMachines: readonly { readonly id: KernelId; readonly name: string }[] = []

/** What the shell's slot lets the content do to the panel's place (the slot's own controls). */
export interface AgentsPanelPlace {
  readonly phone?: import("./phone-start-state.js").PhoneStartState
  readonly width: "compact" | "expanded"
  readonly pinned: boolean
  readonly setWidth: (width: "compact" | "expanded") => void
  readonly setPinned: (pinned: boolean) => void
  readonly close: () => void
}

export interface AgentsPanelProps {
  readonly navigator: Navigator
  readonly agents: PersonAgents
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
  readonly place: AgentsPanelPlace
  readonly choices: AgentsPanelChoices
  readonly change: (next: (choices: AgentsPanelChoices) => AgentsPanelChoices) => void
  readonly collapsedStatuses?: readonly PersonAgentStatus[]
  readonly onToggleStatus?: (status: PersonAgentStatus) => void
  readonly search: string
  readonly onSearch: (text: string) => void
  readonly hiddenOpen?: boolean
  readonly onToggleHidden?: () => void
  readonly selected: string | null
  /** The search field takes the focus when the panel opens, but not when the panel takes over from its first paint. */
  readonly takeFocus: boolean
  readonly startButton: () => HTMLElement | null
  /** Opens the agent's Room on it; from a search hit, the Room then shows that conversation line. */
  readonly onOpen: (row: PersonAgentRow, revealHit: RevealHit | null) => void
  /** Prewarms a Room session on pointer hover or press before click so opening paints with its transcript ready. */
  readonly onWarmRoom?: (kernelId: KernelId, roomId: string, agentId?: string) => void
  readonly changeRoom: (room: AgentsPanelRoomRef, change: RoomChange) => Promise<boolean>
  /** Settings at Archived Rooms: the expanded panel's last line, after Hidden (approved mock r9). */
  readonly onSeeArchive: () => void
  /** The Rooms the person starred, as the shell's favorites keep them (`favoriteRoomKey`). */
  readonly favoriteRooms: readonly string[]
  readonly toggleFavorite: (room: AgentsPanelRoomRef) => void
  /** A Room's or Project's header opens it, or is plain text without these: the way to a Room with no agents yet and to a Project not pinned to the Desktop. */
  readonly openRoom?: (room: AgentsPanelRoomRef) => void
  readonly openProject?: (project: AgentsPanelProjectRef) => void
  /** The Projects pinned to the Desktop (`kernel/project`), which a Project header's star adds to and takes from. */
  readonly pinnedProjects: readonly string[]
  readonly toggleProjectPin: (project: AgentsPanelProjectRef) => void
  readonly usageSummaries?: Readonly<Record<string, AccountUsageSummary>>
  readonly onUsageVisible?: (visible: boolean) => void
  readonly onBack?: () => void
}

export const AgentsPanel = memo(function AgentsPanel({ navigator, agents, assistants = noAssistants, assistantsLoading = false, assistantMachines = noMachines, selectedAssistant = null, onOpenAssistant, onCreateAssistant, onSetDefaultAssistant, onClearDefaultAssistant, onRenameAssistant, onDeleteAssistant, onNewRoom, place, choices, change, collapsedStatuses = [], onToggleStatus, search, onSearch, hiddenOpen: controlledHidden, onToggleHidden, selected, takeFocus, startButton, onOpen, onWarmRoom, changeRoom, onSeeArchive, favoriteRooms, toggleFavorite, openRoom, openProject, pinnedProjects, toggleProjectPin, usageSummaries, onUsageVisible, onBack }: AgentsPanelProps) {
  const panel = useRef<HTMLDivElement>(null)
  const listRef = useRef<HTMLDivElement>(null)
  const thumbRef = useRef<HTMLDivElement>(null)
  const showScrollPlace = useScrollIndicator(listRef, thumbRef)
  // On the phone Start opens where the person left its list, already in its first picture. That is no scroll of theirs, so the mark at the side stays away.
  const [left] = useState(() => place.phone?.place)
  const opened = useRef<ListPlace | null>(undefined)
  const placing = useRef(false)
  const onListScroll = () => { if (placing.current) placing.current = false; else showScrollPlace() }
  useLayoutEffect(() => {
    const box = listRef.current, phone = place.phone
    if (!box || !phone) return
    if (opened.current) {
      const before = box.scrollTop
      scrollToPlace(box, opened.current)
      placing.current = box.scrollTop !== before
    }
    return () => { phone.place = box.scrollTop > 0 ? placesOf(box) : undefined }
  }, [place.phone])
  const { width, pinned } = place
  const { group } = choices
  const [tableSort, setTableSort] = useState<SortState>(null)
  const agentUsage = useMemo(() => width === "expanded" ? agentUsageFromAccountSummaries(usageSummaries) : {}, [usageSummaries, width])
  useLayoutEffect(() => {
    if (!place.phone || width === "expanded") ensureAgentsPanelMoreStyles()
  }, [place.phone, width])
  useEffect(() => {
    if (!place.phone || panelMoreStylesInstalled) return
    const timer = setTimeout(ensureAgentsPanelMoreStyles, 240)
    return () => clearTimeout(timer)
  }, [place.phone])
  const [phoneFullRows, setPhoneFullRows] = useState(() => !place.phone || typeof requestAnimationFrame !== "function")
  useEffect(() => {
    if (!place.phone || phoneFullRows) return
    let cancelled = false
    let raf2 = 0
    const raf1 = requestAnimationFrame(() => {
      if (cancelled) return
      raf2 = requestAnimationFrame(() => {
        if (!cancelled) startTransition(() => setPhoneFullRows(true))
      })
    })
    return () => {
      cancelled = true
      cancelAnimationFrame(raf1)
      if (raf2) cancelAnimationFrame(raf2)
    }
  }, [place.phone, phoneFullRows])
  useEffect(() => {
    if (!onUsageVisible) return
    onUsageVisible(width === "expanded")
    return () => onUsageVisible(false)
  }, [onUsageVisible, width])
  const deletes = useStore(navigator.prompts.pendingDeletes)
  const visibleAgents = useMemo(() => {
    if (deletes.length === 0) return agents
    const pending = new Set(deletes.map(entry => `${entry.agent.kernelId}\n${entry.agent.sessionId}\n${entry.agent.agentId}`))
    const rows = agents.rows.filter(row => !pending.has(`${row.kernel_id}\n${row.room_id}\n${row.agent_id}`))
    return rows.length === agents.rows.length ? agents : { ...agents, rows }
  }, [agents, deletes])
  const filters = useMemo(() => narrowFilters(visibleAgents, choices.filters), [visibleAgents, choices.filters])
  /** The newest conversation line of each agent that holds the search text (`kernel/room/agent`). */
  const hits = useAgentsSearch(navigator, search)
  // Opened from a matching line, the Room shows that line: the hit rides with the opening to the browser tab that shows the Room.
  const open = (row: PersonAgentRow, hit: AgentSearchHit | null) => onOpen(row, hit ? { agentId: row.agent_id, sequence: hit.sequence, line: hit.line, query } : null)
  const [localHiddenOpen, setLocalHiddenOpen] = useState(false)
  const hiddenOpen = controlledHidden ?? localHiddenOpen
  const toggleHidden = onToggleHidden ?? (() => setLocalHiddenOpen(value => !value))
  const [menu, setMenu] = useState<Menu | null>(null)
  const [roomMenu, setRoomMenu] = useState<RoomMenu | null>(null)
  const [rowMenu, setRowMenu] = useState<{ readonly row: PersonAgentRow; readonly anchor: HTMLElement } | null>(null)
  const now = Date.now()
  // An agent that leaves the list (deleted, or its Room archived) takes its menu with it.
  useEffect(() => { if (rowMenu && !visibleAgents.rows.some(row => personAgentKey(row) === personAgentKey(rowMenu.row))) setRowMenu(null) }, [rowMenu, visibleAgents.rows])
  // Outside click and Esc: a pinned expanded panel goes back to compact (the slot closes an unpinned one). A menu or the search field takes Esc first.
  useOutsidePressDismiss(
    () => panel.current?.ownerDocument,
    pinned && width === "expanded",
    target => Boolean(
      panel.current?.contains(target)
      || startButton()?.contains(target)
      || target?.closest?.(".provider-menu, .app-popup-layer, .session-flyout-panel, [data-dock]")
      || target?.closest?.(FLOATING_TOAST_SELECTOR),
    ),
    () => place.setWidth("compact"),
  )
  useEffect(() => {
    if (!pinned || width !== "expanded") return
    const doc = panel.current!.ownerDocument
    const key = (event: KeyboardEvent) => { if (event.key === "Escape" && !event.defaultPrevented && !menu && !rowMenu && !roomMenu) { event.preventDefault(); place.setWidth("compact") } }
    doc.addEventListener("keydown", key)
    return () => { doc.removeEventListener("keydown", key) }
  }, [menu, rowMenu, roomMenu, place, width, pinned])
  useEffect(() => {
    if (takeFocus) panel.current?.querySelector<HTMLInputElement>(".agents-search input")?.focus({ preventScroll: true })
    // The selected agent is in view when the panel opens; skip DOM query/reflow when nothing is selected,
    // and defer past first paint on phone so opening the Start sheet never forces synchronous layout (Row 1394).
    // A list that opens where the person left it stays there.
    if (!selected || opened.current) return
    const revealSelected = () => {
      const list = listRef.current
      if (!list || list.ownerDocument.visibilityState === "hidden" || list.closest("[hidden], [aria-hidden='true'], [data-phone-off-desk='true'], [data-phone-retained-hidden='true']")) return
      list.querySelector<HTMLElement>(".agents-row.active")?.scrollIntoView({ block: "nearest" })
    }
    const view = listRef.current?.ownerDocument.defaultView
    if (place.phone && typeof view?.requestAnimationFrame === "function") {
      const frame = view.requestAnimationFrame(revealSelected)
      return () => view.cancelAnimationFrame(frame)
    }
    revealSelected()
  }, [])
  // The list keeps the row at its top where it was while the width changes (compact rows are taller when they carry the route line or a search match line).
  const anchor = useRef<ListPlace | null>(null)
  const changeWidth = (next: "compact" | "expanded") => {
    const box = listRef.current
    if (box) anchor.current = placesOf(box, 1)[0] ?? null
    setMenu(null)
    place.setWidth(next)
  }
  useLayoutEffect(() => {
    const box = listRef.current, kept = anchor.current
    if (!box || !kept) return
    anchor.current = null
    scrollToPlace(box, kept)
  }, [width])

  const baseView = useMemo(() => agentsPanelView(visibleAgents, filters, group, { query: search, hits }), [visibleAgents, filters, group, search, hits])
  // The expanded Agents table keeps each agent's folder readable even with one project or a narrow filter, unless grouped by project.
  const expandedShow = useMemo(() => {
    if (width !== "expanded" || group === "project" || baseView.show.project) return baseView.show
    const hasProject = baseView.sections.some(section => section.rows.some(({ row }) => row.project !== null))
    return hasProject ? { ...baseView.show, project: true } : baseView.show
  }, [width, group, baseView.show, baseView.sections])
  const agentColumns = useMemo((): readonly DataTableColumn<AgentsPanelRow>[] => width !== "expanded" ? [] : [
    {
      key: "agent",
      label: "Agent",
      width: "36%",
      sort: { value: entry => entry.row.name, ariaLabel: "Sort by agent" },
    },
    {
      key: "where",
      label: "Where",
      width: "26%",
      sort: {
        value: entry => {
          const placeText = rowPlace(expandedShow, entry.row)
          return [placeText.room, placeText.project, placeText.machine].filter(Boolean).join(" ") || null
        },
        ariaLabel: "Sort by location",
      },
    },
    {
      key: "usage",
      label: "Usage",
      width: "16%",
      align: "right",
      numeric: true,
      sort: {
        defaultDirection: "descending",
        compare: (a, b) => compareAgentUsageAscending(agentUsage[personAgentKey(a.row)], agentUsage[personAgentKey(b.row)]),
        missing: entry => !agentUsage[personAgentKey(entry.row)],
        ariaLabel: "Sort by usage",
        buttonProps: { "data-sort-usage": tableSort?.key === "usage" ? tableSort.direction : "none" },
      },
    },
    {
      key: "burn",
      label: "Burn",
      width: "14%",
      align: "right",
      numeric: true,
      sort: {
        defaultDirection: "descending",
        value: entry => {
          const rate = agentUsage[personAgentKey(entry.row)]?.tokensPerHour
          return rate && rate > 0 ? rate : null
        },
        ariaLabel: "Sort by burn rate",
        buttonProps: { "data-sort-burn": tableSort?.key === "burn" ? tableSort.direction : "none" },
      },
    },
    { key: "actions", label: "Actions", srOnly: true },
  ], [agentUsage, expandedShow, tableSort, width])
  const sections = useMemo(
    () => tableSort
      ? baseView.sections.map(section => ({ ...section, rows: sortRows(section.rows, tableSort, agentColumns) }))
      : baseView.sections,
    [baseView.sections, tableSort, agentColumns],
  )
  const view = { ...baseView, sections }
  const query = search.trim()
  const topSearchRow = query ? view.sections.find(s => !s.hidden && s.rows.length > 0)?.rows[0]?.row : undefined
  useEffect(() => {
    if (!onWarmRoom || !topSearchRow) return
    const timer = setTimeout(() => onWarmRoom(topSearchRow.kernel_id, topSearchRow.room_id, topSearchRow.agent_id), 120)
    return () => clearTimeout(timer)
  }, [onWarmRoom, topSearchRow?.kernel_id, topSearchRow?.room_id, topSearchRow?.agent_id])
  const folded = (section: (typeof view.sections)[number]) => !query && (section.hidden ? !hiddenOpen : group === "status" && collapsedStatuses.includes(section.key as PersonAgentStatus))
  let firstRows = PHONE_INITIAL_ROWS
  if (!phoneFullRows || opened.current === undefined) {
    const drawn = left ? view.sections.flatMap(section => folded(section) ? [] : section.rows.map(({ row }) => ({ id: personAgentKey(row), section: section.key as string }))) : []
    // An agent that was opened may be in another group now: the list opens at the next one that still stands where it stood.
    if (opened.current === undefined) opened.current = left?.find(each => drawn.some(row => row.id === each.id && row.section === each.section)) ?? left?.find(each => drawn.some(row => row.id === each.id)) ?? null
    // A list that opens further down has the rows above that place in its first picture too, and below it enough for the whole screen: a shorter list could not be moved that far.
    const above = drawn.findIndex(row => row.id === opened.current?.id)
    if (above >= 0) firstRows = above + Math.max(PHONE_INITIAL_ROWS, Math.ceil(window.innerHeight / PHONE_ROW_MIN_PX))
  }
  const [assistantMachineId, setAssistantMachineId] = useState<string | null>(null)
  const [assistantMenu, setAssistantMenu] = useState<{ readonly key: string; readonly anchor: HTMLElement } | null>(null)
  const hasAssistantActions = Boolean(onSetDefaultAssistant || onClearDefaultAssistant || onRenameAssistant || onDeleteAssistant)
  const activeAssistantMenuRow = assistantMenu ? assistants.find(row => assistantKey(row) === assistantMenu.key) ?? null : null
  useEffect(() => {
    if (assistantMenu && !activeAssistantMenuRow) setAssistantMenu(null)
  }, [assistantMenu, activeAssistantMenuRow])
  const offeredAssistantMachineChoices = useMemo(
    () => offeredAssistantMachines(assistants, assistantMachines),
    [assistants, assistantMachines],
  )
  const effectiveAssistantMachineId = assistantMachineId && offeredAssistantMachineChoices.some(choice => choice.value === assistantMachineId)
    ? assistantMachineId
    : null
  const assistantMachineLabel = effectiveAssistantMachineId
    ? offeredAssistantMachineChoices.find(choice => choice.value === effectiveAssistantMachineId)?.label ?? "All"
    : "All"
  const shownAssistants = useMemo(
    () => filterAssistants(assistants, { machineId: effectiveAssistantMachineId, query }),
    [assistants, effectiveAssistantMachineId, query],
  )
  const assistantsEmptyText = shownAssistants.length > 0
    ? null
    : assistants.length === 0
      ? (assistantsLoading ? null : "No assistants yet.")
      : effectiveAssistantMachineId
        ? `No assistants on ${assistantMachineLabel}.`
        : `No assistants match “${query}”.`
  const roomAgentCount = view.sections.reduce((total, section) => total + (section.hidden ? 0 : section.rows.length), 0)
  const statusGroups = group === "status" ? view.sections.map(s => [s.key, s.rows.map(r => personAgentKey(r.row))] as const) : []
  const flipResetKey = `${group}|${width}|${tableSort ? `${tableSort.key}:${tableSort.direction}` : "default"}|${hiddenOpen}|${collapsedStatuses.join(",")}|${query}|${JSON.stringify(filters)}`
  useStatusRowFlip(listRef, group === "status", ".agents-item", "data-section", el => el.querySelector<HTMLElement>("[data-agent]")?.dataset.agent ?? null, flipResetKey, statusGroups, Boolean(place.phone))
  const setFilters = (next: (current: typeof filters) => typeof filters) => change(current => ({ ...current, filters: narrowFilters(agents, next(narrowFilters(agents, current.filters))) }))
  const toggle = (values: readonly string[], value: string) => values.includes(value) ? values.filter(entry => entry !== value) : [...values, value]
  const choose = (kind: "machines" | "projects" | "rooms") => (value: string | null) => setFilters(current => ({ ...current, [kind]: value === null ? [] : toggle(current[kind], value) }))
  const { values, compact: compactSummary } = filterSummaries(view.offered, filters)
  const chosenCount = filters.machines.length + filters.projects.length + filters.rooms.length
  // A submenu of the compact filter popover keeps the popover open beside it; a chip's menu replaces any other.
  const [popover, setPopover] = useState<HTMLElement | null>(null)
  const openMenu = (kind: Menu["kind"]) => (event: React.MouseEvent<HTMLElement>) => {
    ensureAgentsPanelMoreStyles()
    const anchorElement = event.currentTarget
    if (kind === "filters") { setMenu(null); setPopover(current => current ? null : anchorElement); return }
    setMenu(current => current?.kind === kind && current.anchor === anchorElement ? null : { kind, anchor: anchorElement })
  }
  useEffect(() => { if (width === "expanded") setPopover(null) }, [width])
  const inPopover = menu !== null && popover !== null && popover.ownerDocument.querySelector(".agents-filter-popover")?.contains(menu.anchor) === true
  const chip = view.show.machine || view.show.room
  const hasWhere = expandedShow.room || expandedShow.project || expandedShow.machine

  const empty: ReactNode = view.empty === "none" ? <p className="agents-empty" data-empty="none">No agents yet.</p>
    : view.empty === "filters" ? <div className="agents-empty" data-empty="filters"><p>No agents in this selection.</p><ActionControl action="panel.filter"><SettingButton onClick={() => change(current => ({ ...current, filters: noAgentsPanelFilters }))}>Show all</SettingButton></ActionControl></div>
    : view.empty === "search" ? <p className="agents-empty" data-empty="search">Nothing matches “{query}”.</p>
    : null
  const defaultAssistant = useMemo(() => defaultAssistantOf(assistants), [assistants])
  const defaultAssistantKey = defaultAssistant ? assistantKey(defaultAssistant) : null

  return (
    <div ref={panel} className="agents-panel-body" data-group={group} data-chip={chip} {...cachedViewMarks("agents-panel", true)}>
      <PanelTop width={width} pinned={pinned} search={search} onSearch={onSearch} onPin={() => place.setPinned(!pinned)} onWidth={() => changeWidth(width === "compact" ? "expanded" : "compact")} onBack={onBack} />
      <AssistantsMenuSection
        rows={shownAssistants}
        totalCount={assistantsLoading && assistants.length === 0 ? null : effectiveAssistantMachineId || query ? shownAssistants.length : assistants.length}
        machineLabel={assistantMachineLabel}
        machineFiltered={effectiveAssistantMachineId !== null}
        machineMenuOpen={menu?.kind === "assistants-machine"}
        selectedKey={selectedAssistant}
        menuKey={activeAssistantMenuRow ? assistantKey(activeAssistantMenuRow) : null}
        defaultAssistantKey={defaultAssistantKey}
        emptyText={assistantsEmptyText}
        onMachineMenu={anchorElement => {
          setPopover(null)
          setMenu(current => current?.kind === "assistants-machine" && current.anchor === anchorElement ? null : { kind: "assistants-machine", anchor: anchorElement })
        }}
        onCreate={() => onCreateAssistant?.((effectiveAssistantMachineId as KernelId | null) ?? null)}
        onOpen={row => onOpenAssistant?.(row)}
        onMenu={hasAssistantActions ? (row, anchorElement) => {
          ensureAgentsPanelMoreStyles()
          const rowKey = assistantKey(row)
          setAssistantMenu(current => current && current.key === rowKey ? null : { key: rowKey, anchor: anchorElement })
        } : undefined}
      />
      <RoomsSectionHeader count={roomAgentCount} onNewRoom={onNewRoom} />
      {/* One row, two faces: the filter button in compact, the filter chips when expanded. Same height, so the list does not move. */}
      <div className="agents-filters">
        <div className="agents-filters-compact" inert={width !== "compact"}>
          <CompactFilter summary={compactSummary} chosen={chosenCount > 0} group={group} open={popover !== null} onClick={openMenu("filters")} />
        </div>
        {!place.phone ? <div className="agents-filters-wide" inert={width !== "expanded"}>
          <FilterButton label="Machine" value={values.machine} open={menu?.kind === "machine" && !inPopover} onClick={openMenu("machine")} />
          <FilterButton label="Project" value={values.project} open={menu?.kind === "project" && !inPopover} onClick={openMenu("project")} />
          <FilterButton label="Room" value={values.room} open={menu?.kind === "room" && !inPopover} onClick={openMenu("room")} />
          <span className="agents-filters-gap" />
          <FilterButton label="Group by" value={groupLabel[group]} open={menu?.kind === "group" && !inPopover} onClick={openMenu("group")} plain />
        </div> : null}
      </div>
      <div className="agents-list-wrap">
      <div ref={listRef} className="agents-list" data-has-where={hasWhere} role="group" aria-label="Agents" onScroll={onListScroll}>
        {empty ?? (width === "expanded" ? (
          <ExpandedAgentsTable
            columns={agentColumns}
            sections={view.sections}
            show={expandedShow}
            group={group}
            collapsedStatuses={collapsedStatuses}
            onToggleStatus={onToggleStatus}
            sort={tableSort}
            onSortChange={setTableSort}
            hiddenOpen={hiddenOpen}
            onToggleHidden={toggleHidden}
            query={query}
            selected={selected}
            now={now}
            rowMenu={rowMenu}
            agentUsage={agentUsage}
            favoriteRooms={favoriteRooms}
            pinnedProjects={pinnedProjects}
            openRoom={openRoom}
            openProject={openProject}
            toggleFavorite={toggleFavorite}
            toggleProjectPin={toggleProjectPin}
            onRoomMenu={setRoomMenu}
            onRowMenu={setRowMenu}
            onOpen={open}
            onWarmRoom={onWarmRoom}
          />
        ) : (() => {
          let rowBudget = place.phone && !phoneFullRows && !query ? firstRows : Infinity
          return view.sections.map(section => {
            const isStatus = group === "status" && !section.hidden && section.key !== "unreachable"
            const collapsed = folded(section)
            if (!collapsed && rowBudget <= 0) return null
            const visibleRows = collapsed || rowBudget === Infinity ? section.rows : section.rows.slice(0, rowBudget)
            if (!collapsed && rowBudget !== Infinity) rowBudget -= visibleRows.length
            const toggleSection = section.hidden ? toggleHidden : isStatus ? () => onToggleStatus?.(section.key as PersonAgentStatus) : undefined
            return (
              <section key={section.key} className="agents-section" data-section={section.key}>
                <header className="agents-section-header">
                  <SectionTitle label={section.label} count={section.rows.length} hidden={section.hidden} collapsible={isStatus} collapsed={collapsed} onToggle={toggleSection}
                    openKind={section.project ? openProject && "project" : section.room ? openRoom && "room" : undefined} onWarm={section.room && onWarmRoom ? () => onWarmRoom(section.room!.kernel_id, section.room!.room_id) : undefined} onOpen={() => { if (section.room) openRoom?.(section.room); else if (section.project) openProject?.(section.project) }} />
                  {section.project ? <span className="agents-section-actions">
                    <FavoriteButton kind="project" name={section.project.name} favorite={pinnedProjects.includes(`${section.project.kernel_id}/${section.project.project_id}`)} toggle={() => toggleProjectPin(section.project!)} />
                  </span> : null}
                  {section.room ? <span className="agents-section-actions">
                    <FavoriteButton kind="room" name={section.room.name} favorite={favoriteRooms.includes(favoriteRoomKey(section.room.kernel_id, section.room.room_id))} toggle={() => toggleFavorite(section.room!)} />
                    <ActionControl action="room.rename"><ToolbarButton className="agents-section-action" data-tooltip="Room settings" label={`Room settings: ${section.room.name}`} aria-haspopup="menu" onClick={event => { ensureAgentsPanelMoreStyles(); setRoomMenu({ room: section.room!, anchor: event.currentTarget }) }}><Icon name="settings" /></ToolbarButton></ActionControl>
                    <ActionControl action="room.archive"><ToolbarButton className="agents-section-action" data-tooltip="Archive Room" label={`Archive Room ${section.room.name}`} aria-haspopup="menu" onClick={event => { ensureAgentsPanelMoreStyles(); setRoomMenu({ room: section.room!, anchor: event.currentTarget, action: "archive" }) }}><Icon name="archive" /></ToolbarButton></ActionControl>
                  </span> : null}
                </header>
                {collapsed ? null : visibleRows.map(({ row, hit }) => (
                  <Fragment key={personAgentKey(row)}>
                    <AgentRow row={row} where={rowPlace(view.show, row)} chip={chip} active={personAgentKey(row) === selected} menuOpen={rowMenu !== null && personAgentKey(rowMenu.row) === personAgentKey(row)} now={now} matchBelow={Boolean(hit)}
                      onMenu={anchorElement => { ensureAgentsPanelMoreStyles(); setRowMenu(current => current && personAgentKey(current.row) === personAgentKey(row) ? null : { row, anchor: anchorElement }) }}
                      onWarm={onWarmRoom ? () => onWarmRoom(row.kernel_id, row.room_id, row.agent_id) : undefined}
                      onOpen={() => open(row, null)} />
                    {hit ? <ActionControl action="room.open"><NavRowButton className="agents-row-match" data-agent-match={personAgentKey(row)} onClick={() => open(row, hit)}>
                      <span><Highlight line={hit.line} query={query} /></span>
                    </NavRowButton></ActionControl> : null}
                  </Fragment>
                ))}
              </section>
            )
          })
        })())}
        {/* Archiving is the step after hiding, so its way back sits after Hidden; desktop compact has no room for it, phone shows it. */}
        {width === "expanded" || place.phone ? <section className="agents-section" data-section="archive">
          <header className="agents-section-header">
            <ActionControl action="settings.open"><button type="button" className="agents-section-toggle" data-action="see-archive" onClick={onSeeArchive}><span>See archive</span><Icon name="chevron" /></button></ActionControl>
          </header>
        </section> : null}
      </div>
      <div ref={thumbRef} className="agents-scroll-thumb" aria-hidden="true" />
      </div>
      {popover ? <FilterPopover anchor={popover} values={values} group={groupLabel[group]} open={inPopover ? menu!.kind : null} onRow={openMenu} close={() => { setMenu(null); setPopover(null) }} /> : null}
      {menu?.kind === "assistants-machine" ? <MultiChooser anchor={menu.anchor} beside={false} label="Assistants machine" all={effectiveAssistantMachineId === null} choices={offeredAssistantMachineChoices} chosen={effectiveAssistantMachineId ? [effectiveAssistantMachineId] : []} choose={value => { setAssistantMachineId(value); setMenu(null) }} close={() => setMenu(null)} /> : null}
      {menu?.kind === "machine" ? <MultiChooser anchor={menu.anchor} beside={inPopover && !place.phone} label="Machines" all={filters.machines.length === 0} choices={view.offered.machines} chosen={filters.machines} choose={choose("machines")} close={() => setMenu(null)} /> : null}
      {menu?.kind === "project" ? <MultiChooser anchor={menu.anchor} beside={inPopover && !place.phone} label="Projects" all={filters.projects.length === 0} choices={view.offered.projects} chosen={filters.projects} choose={choose("projects")} close={() => setMenu(null)} /> : null}
      {menu?.kind === "room" ? <MultiChooser anchor={menu.anchor} beside={inPopover && !place.phone} label="Rooms" all={filters.rooms.length === 0} choices={view.offered.rooms} chosen={filters.rooms} choose={choose("rooms")} close={() => setMenu(null)} /> : null}
      {menu?.kind === "group" ? <MultiChooser anchor={menu.anchor} beside={inPopover && !place.phone} label="Group by" single choices={(["status", "room", "project", "machine"] as const).map(value => ({ value, label: groupLabel[value] }))} chosen={[group]} choose={value => { if (value) change(current => ({ ...current, group: value as AgentsPanelGroup })); setMenu(null) }} close={() => setMenu(null)} /> : null}
      {assistantMenu && activeAssistantMenuRow ? <AssistantRowMenu key={assistantMenu.key} row={activeAssistantMenuRow} anchor={assistantMenu.anchor} isDefault={defaultAssistantKey !== null && assistantKey(activeAssistantMenuRow) === defaultAssistantKey} onSetDefault={onSetDefaultAssistant} onClearDefault={onClearDefaultAssistant} onRename={onRenameAssistant} onDelete={onDeleteAssistant} onClose={() => setAssistantMenu(null)} /> : null}
      {rowMenu ? <RoomAgentMenu key={personAgentKey(rowMenu.row)} navigator={navigator} target={{ kernelId: rowMenu.row.kernel_id, sessionId: rowMenu.row.room_id, agentId: rowMenu.row.agent_id }}
        agent={{ name: rowMenu.row.name }} anchor={rowMenu.anchor} hide={rowMenu.row.hidden ? undefined : () => { void navigator.prompts.hideAgent({ kernelId: rowMenu.row.kernel_id, sessionId: rowMenu.row.room_id, agentId: rowMenu.row.agent_id }, true) }} onClose={() => setRowMenu(null)} /> : null}
      {roomMenu ? <RoomSettingsMenu key={`${roomMenu.room.kernel_id}/${roomMenu.room.room_id}`} title={roomMenu.room.name} trigger={roomMenu.anchor} {...roomMenu.action ? { initialAction: roomMenu.action } : {}}
        change={next => changeRoom(roomMenu.room, next)} onClose={() => setRoomMenu(null)} /> : null}
    </div>
  )
})

function FilterButton({ label, value, open, onClick, plain = false }: { readonly label: string; readonly value: string; readonly open: boolean; readonly onClick: (event: React.MouseEvent<HTMLElement>) => void; readonly plain?: boolean }) {
  const props = { type: "button" as const, className: `prompt-setting agents-filter${plain ? " plain" : ""}${value !== "All" && !plain ? " set" : ""}`, "data-filter": label, "aria-haspopup": "menu" as const, "aria-expanded": open, onClick }
  const body = <><span className="agents-filter-label">{label}</span><MachineName name={value} className="agents-filter-value" /><Icon name="chevron" /></>
  return plain ? <ActionControl action="panel.group"><button {...props}>{body}</button></ActionControl> : <ActionControl action="panel.filter"><button {...props}>{body}</button></ActionControl>
}

/** The compact filter popover: the Room panel's row-options menu with one row per choice; each opens its list beside it. */
function FilterPopover({ anchor, values, group, open, onRow, close }: {
  readonly anchor: HTMLElement
  readonly values: { machine: string; project: string; room: string }
  readonly group: string
  readonly open: Menu["kind"] | null
  readonly onRow: (kind: Menu["kind"]) => (event: React.MouseEvent<HTMLElement>) => void
  readonly close: () => void
}) {
  const panel = useRef<HTMLDivElement>(null)
  // A click in one of its lists (they sit beside it, outside its box) leaves the popover open.
  useChoiceMenu(anchor, panel, close, values, "auto", true, false, null, undefined, ".agents-filter-menu")
  const host = anchor.closest<HTMLElement>(".shell") ?? anchor.ownerDocument.body
  const row = (kind: "machine" | "project" | "room" | "group", label: string, value: string) => {
    const props = { type: "button" as const, role: "menuitem" as const, className: `agent-option-row agents-filter-row${open === kind ? " open" : ""}`, "data-filter-row": kind, "aria-haspopup": "menu" as const, "aria-expanded": open === kind, "aria-label": `${label}: ${value}`, onClick: onRow(kind) }
    const body = <><span>{label}</span><strong><MachineName name={value} /></strong><Icon name="chevron" /></>
    return kind === "group" ? <ActionControl action="panel.group"><button {...props}>{body}</button></ActionControl> : <ActionControl action="panel.filter"><button {...props}>{body}</button></ActionControl>
  }
  return createPortal(<div ref={panel} className="provider-menu agent-options-menu agent-row-options-menu agents-filter-popover" role="menu" tabIndex={-1} aria-label="Filter and group">
    <div className="agent-option-list">
      {row("machine", "Machine", values.machine)}
      {row("project", "Project", values.project)}
      {row("room", "Room", values.room)}
      <div className="agents-filter-rule" role="separator" />
      {row("group", "Group by", group)}
    </div>
  </div>, host)
}

type ExpandedTableItem =
  | { readonly kind: "section"; readonly section: AgentsPanelSection; readonly collapsed: boolean }
  | { readonly kind: "agent"; readonly row: PersonAgentRow; readonly hit: AgentSearchHit | null }

const agentDotOf = (row: PersonAgentRow) => row.unreachable ? "unreachable" as const : ({ working: "working", waiting: "waiting", blocked: "error", done: "unread", idle: "idle" } as const)[row.status]

/** Expanded Agents list rendered through the shared sortable DataTable (Row 535). */
function ExpandedAgentsTable({
  columns, sections, show, group, collapsedStatuses, onToggleStatus, sort, onSortChange, hiddenOpen, onToggleHidden, query, selected, now, rowMenu, agentUsage,
  favoriteRooms, pinnedProjects, openRoom, openProject, toggleFavorite, toggleProjectPin, onRoomMenu, onRowMenu, onOpen, onWarmRoom,
}: {
  readonly columns: readonly DataTableColumn<AgentsPanelRow>[]
  readonly sections: readonly AgentsPanelSection[]
  readonly show: { readonly machine: boolean; readonly project: boolean; readonly room: boolean }
  readonly group: AgentsPanelGroup
  readonly collapsedStatuses: readonly PersonAgentStatus[]
  readonly onToggleStatus?: (status: PersonAgentStatus) => void
  readonly sort: SortState
  readonly onSortChange: (next: SortState) => void
  readonly hiddenOpen: boolean
  readonly onToggleHidden: () => void
  readonly query: string
  readonly selected: string | null
  readonly now: number
  readonly rowMenu: { readonly row: PersonAgentRow; readonly anchor: HTMLElement } | null
  readonly agentUsage: Readonly<Record<string, AgentListUsage>>
  readonly favoriteRooms: readonly string[]
  readonly pinnedProjects: readonly string[]
  readonly openRoom?: (room: AgentsPanelRoomRef) => void
  readonly openProject?: (project: AgentsPanelProjectRef) => void
  readonly toggleFavorite: (room: AgentsPanelRoomRef) => void
  readonly toggleProjectPin: (project: AgentsPanelProjectRef) => void
  readonly onRoomMenu: (menu: RoomMenu) => void
  readonly onRowMenu: (next: (current: { readonly row: PersonAgentRow; readonly anchor: HTMLElement } | null) => { readonly row: PersonAgentRow; readonly anchor: HTMLElement } | null) => void
  readonly onOpen: (row: PersonAgentRow, hit: AgentSearchHit | null) => void
  readonly onWarmRoom?: (kernelId: KernelId, roomId: string, agentId?: string) => void
}) {
  const items: ExpandedTableItem[] = []
  for (const section of sections) {
    const isStatus = group === "status" && !section.hidden && section.key !== "unreachable"
    const collapsed = !query && (section.hidden ? !hiddenOpen : isStatus && collapsedStatuses.includes(section.key as PersonAgentStatus))
    items.push({ kind: "section", section, collapsed })
    if (!collapsed) for (const entry of section.rows) items.push({ kind: "agent", row: entry.row, hit: entry.hit })
  }
  const tableColumns = columns as unknown as readonly DataTableColumn<ExpandedTableItem>[]
  return (
    <DataTable
      columns={tableColumns}
      rows={items}
      presorted
      sort={sort}
      onSortChange={onSortChange}
      className="agents-data-table"
      compact
      hasActions
      ariaLabel="Agents"
      renderRow={item => {
        if (item.kind === "section") {
          const { section, collapsed } = item
          const isStatus = group === "status" && !section.hidden && section.key !== "unreachable"
          const toggleSection = section.hidden ? onToggleHidden : isStatus ? () => onToggleStatus?.(section.key as PersonAgentStatus) : undefined
          return (
            <tr key={`section:${section.key}`} className="agents-table-section-row" data-section={section.key}>
              <td colSpan={columns.length}>
                <div className="agents-section-header">
                  <SectionTitle label={section.label} count={section.rows.length} hidden={section.hidden} collapsible={isStatus} collapsed={collapsed} onToggle={toggleSection}
                    openKind={section.project ? openProject && "project" : section.room ? openRoom && "room" : undefined} onWarm={section.room && onWarmRoom ? () => onWarmRoom(section.room!.kernel_id, section.room!.room_id) : undefined} onOpen={() => { if (section.room) openRoom?.(section.room); else if (section.project) openProject?.(section.project) }} />
                  {section.project ? <span className="agents-section-actions">
                    <FavoriteButton kind="project" name={section.project.name} favorite={pinnedProjects.includes(`${section.project.kernel_id}/${section.project.project_id}`)} toggle={() => toggleProjectPin(section.project!)} />
                  </span> : null}
                  {section.room ? <span className="agents-section-actions">
                    <FavoriteButton kind="room" name={section.room.name} favorite={favoriteRooms.includes(favoriteRoomKey(section.room.kernel_id, section.room.room_id))} toggle={() => toggleFavorite(section.room!)} />
                    <ActionControl action="room.rename"><ToolbarButton className="agents-section-action" data-tooltip="Room settings" label={`Room settings: ${section.room.name}`} aria-haspopup="menu" onClick={event => onRoomMenu({ room: section.room!, anchor: event.currentTarget })}><Icon name="settings" /></ToolbarButton></ActionControl>
                    <ActionControl action="room.archive"><ToolbarButton className="agents-section-action" data-tooltip="Archive Room" label={`Archive Room ${section.room.name}`} aria-haspopup="menu" onClick={event => onRoomMenu({ room: section.room!, anchor: event.currentTarget, action: "archive" })}><Icon name="archive" /></ToolbarButton></ActionControl>
                  </span> : null}
                </div>
              </td>
            </tr>
          )
        }
        const { row, hit } = item
        const key = personAgentKey(row)
        const dot = agentDotOf(row)
        const settled = row.last_active_ms
        const where = rowPlace(show, row)
        const active = key === selected
        const menuOpen = rowMenu !== null && personAgentKey(rowMenu.row) === key
        const shown = agentListUsageView(agentUsage[key])
        return (
          <Fragment key={key}>
            <tr className={`agents-table-row${menuOpen ? " menu-open" : ""}`} data-agent-row={key}>
              <td>
                <ActionControl action="room.open"><OpenArea className={`inner-list-row nav-row nav-row-compact room-agent-row agents-row${active ? " active" : ""}`} data-agent={key} data-status={dot} aria-pressed={active} onPointerEnter={onWarmRoom ? () => onWarmRoom(row.kernel_id, row.room_id, row.agent_id) : undefined} onPointerDown={onWarmRoom ? () => onWarmRoom(row.kernel_id, row.room_id, row.agent_id) : undefined} onClick={() => onOpen(row, null)}>
                  <span className="room-agent-content agents-cell-agent">
                    <span className="room-agent-primary" data-active-dot={dot !== "idle" ? "true" : undefined}><strong data-tooltip={row.name} data-tooltip-overflow>{row.name}</strong><span className="room-agent-state" data-has-time={dot === "idle" && settled !== null && now - settled >= 60_000 ? "true" : undefined}>{dot !== "idle" || settled === null || now - settled < 60_000 ? null : <time dateTime={new Date(settled).toISOString()} aria-label={`Updated ${formatElapsed(settled, now)} ago`}>{formatElapsed(settled, now)}</time>}<AgentDot status={dot} /></span></span>
                    <span className="room-agent-secondary" data-empty={!row.worktree && !hasProviderIcon(row.provider) ? "true" : undefined}>
                      {row.worktree ? <span className="room-agent-worktree"><Icon name={row.worktree.kind === "branch" ? "branch" : "folder"} /><span>{row.worktree.label}</span></span> : <span />}
                      <span className="room-agent-provider" role="img" aria-label={row.provider}><ProviderIcon provider={row.provider} /></span>
                    </span>
                  </span>
                </OpenArea></ActionControl>
              </td>
              <td>
                <span className="agents-cell-where">
                  {where.room ? <span className="agents-where-room" data-tooltip={where.room} data-tooltip-overflow>{where.room}</span> : null}
                  {where.project ? <small className="agents-where-project" data-tooltip={where.project} data-tooltip-overflow>{where.project}</small> : null}
                  {where.machine ? <small className="agents-where-machine"><KernelStatus kernelId={row.kernel_id} name={where.machine} connectivity={rowConnectivity(row)} /><MachineName name={where.machine} /></small> : null}
                </span>
              </td>
              <td data-align="right" data-numeric="true" data-agent-usage={key}>
                {shown ? shown.totalText : <span className="agents-usage-empty">—</span>}
              </td>
              <td data-align="right" data-numeric="true" data-agent-burn={key}>
                {shown?.burnText ?? <span className="agents-usage-empty">—</span>}
              </td>
              <td data-actions="">
                <ActionControl action="agent.setting"><ToolbarButton className="room-agent-menu-trigger" data-action="room-agent-menu" label={`Options for ${row.name}`} aria-haspopup="menu" aria-expanded={menuOpen}
                  onPointerDown={event => event.stopPropagation()} onClick={event => { event.stopPropagation(); const anchor = event.currentTarget; onRowMenu(current => current && personAgentKey(current.row) === key ? null : { row, anchor }) }}><Icon name="more-vertical" /></ToolbarButton></ActionControl>
              </td>
            </tr>
            {hit ? (
              <tr className="agents-table-match-row">
                <td colSpan={columns.length}>
                  <ActionControl action="room.open"><NavRowButton className="agents-row-match" data-agent-match={key} onClick={() => onOpen(row, hit)}>
                    <span><Highlight line={hit.line} query={query} /></span>
                  </NavRowButton></ActionControl>
                </td>
              </tr>
            ) : null}
          </Fragment>
        )
      }}
    />
  )
}

function Highlight({ line, query }: { readonly line: string; readonly query: string }) {
  const at = line.toLowerCase().indexOf(query.toLowerCase())
  if (at < 0) return <>{line}</>
  // Long lines keep the match in view, even in the compact width: two or three words before it, then the rest.
  const start = at > 18 ? line.lastIndexOf(" ", at - 14) + 1 : 0
  return <>{start > 0 ? "…" : ""}{line.slice(start, at)}<mark>{line.slice(at, at + query.length)}</mark>{line.slice(at + query.length)}</>
}

/** The machine picker's list (OptionChooser's markup and useChoiceMenu), with several choices and "All". */
function MultiChooser({ anchor, beside, label, choices, chosen, choose, close, all = false, single = false }: {
  readonly anchor: HTMLElement
  readonly beside: boolean
  readonly label: string
  readonly choices: readonly AgentsPanelChoice[]
  readonly chosen: readonly string[]
  readonly choose: (value: string | null) => void
  readonly close: () => void
  readonly all?: boolean
  readonly single?: boolean
}) {
  const panel = useRef<HTMLDivElement>(null)
  useChoiceMenu(anchor, panel, close, choices, beside ? "beside" : "auto")
  const host = anchor.closest<HTMLElement>(".shell") ?? anchor.ownerDocument.body
  return createPortal(<div ref={panel} className="provider-menu agent-option-submenu agents-filter-menu" role="menu" tabIndex={-1} aria-label={label}>
    <div className="agent-option-choices">
      {single ? null : <ActionControl action="panel.filter"><MenuChoice role="menuitemcheckbox" aria-checked={all} className={`${all ? " selected" : ""}`} data-value="" onClick={() => choose(null)}><span>All</span></MenuChoice></ActionControl>}
      {choices.map(choice => {
        const on = chosen.includes(choice.value)
        const props = { type: "button" as const, role: (single ? "menuitemradio" : "menuitemcheckbox") as "menuitemradio" | "menuitemcheckbox", "aria-checked": on, "data-value": choice.value, className: `agent-option-choice${on ? " selected" : ""}`, onClick: () => choose(choice.value) }
        const body = <MachineName name={choice.label} />
        return single ? <ActionControl key={choice.value} action="panel.group"><button {...props}>{body}</button></ActionControl> : <ActionControl key={choice.value} action="panel.filter"><button {...props}>{body}</button></ActionControl>
      })}
    </div>
  </div>, host)
}

/** A Room's or Project's header star: the same favorites (pinned Projects) the Desktop's tiles show. */
function FavoriteButton({ kind, name, favorite, toggle }: { readonly kind: "room" | "project"; readonly name: string; readonly favorite: boolean; readonly toggle: () => void }) {
  const label = favorite ? "Remove from favorites" : "Add to favorites"
  const props = { type: "button" as const, className: "agents-section-action", "data-action": `favorite-${kind}`, "data-tooltip": label, "aria-label": `${label}: ${name}`, "aria-pressed": favorite, onClick: toggle }
  return kind === "project" ? <ActionControl action="project.pin"><button {...props}><Icon name="star" /></button></ActionControl> : <ActionControl action="room.star"><button {...props}><Icon name="star" /></button></ActionControl>
}
