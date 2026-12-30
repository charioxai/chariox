// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The agents panel's markup that the first paint (agents-panel-first-paint.tsx) and the whole panel (agents-panel.tsx, its own
// chunk) both draw, so the panel looks the same before and after its chunk is in and nothing moves when it takes over.
import { memo, type ReactNode } from "react"
import { assistantKey, assistantStatusDot, defaultAssistantOf, formatElapsed, personAgentKey, waitingForText, type AgentsPanelChoice, type AgentsPanelGroup, type KernelsState, type PersonAgentRow, type PersonAssistantRow } from "@chariox/terminal-domain"
import { AgentDot } from "../agent-dot.js"
import { ActionControl } from "../action-control.js"
import { Icon } from "../icon.js"
import { KernelStatus, rowConnectivity } from "../kernel-status.js"
import { MachineName } from "../machine-name.js"
import { useMinuteNow } from "../minute-tick.js"
import { hasProviderIcon, ProviderIcon } from "../provider-icon.js"

/**
 * True while the Assistants section still waits for at least one machine that can actually answer its first
 * assistants snapshot (`unknown`, `connecting`, or `connected`). Machines that are `offline`, `unreachable`,
 * `access-expired`, `needs-update`, or `reconnecting` never hold the section without count/empty copy.
 */
export function isAssistantsLoading(
  kernels: KernelsState,
  assistantsByKernel: Readonly<Record<string, unknown>>,
  rowCount: number,
): boolean {
  if (rowCount > 0) return false
  return kernels.order.some(id => {
    if (id in assistantsByKernel) return false
    const state = kernels.byId[id]?.connectivity.state
    return state === "unknown" || state === "connecting" || state === "connected"
  })
}

export const groupLabel: Record<AgentsPanelGroup, string> = { status: "Status", room: "Room", project: "Project", machine: "Machine" }
/** The Room panel's dot for each status: done is the kernel's unread mark, blocked the error dot; an unreachable machine's agent shows no state. */
const dotOf = (row: PersonAgentRow) => row.unreachable ? "unreachable" as const : ({ working: "working", waiting: "waiting", blocked: "error", done: "unread", idle: "idle" } as const)[row.status]

export type RowPlace = { readonly machine: string | null; readonly project: string | null; readonly room: string | null }
/** What a row names of where its agent lives: only what the grouping and the filters leave ambiguous. */
export const rowPlace = (show: { readonly machine: boolean; readonly project: boolean; readonly room: boolean }, row: PersonAgentRow): RowPlace =>
  ({ machine: show.machine ? row.machine : null, project: show.project ? row.project?.name ?? null : null, room: show.room ? row.room_name : null })

type Filters = { readonly machines: readonly string[]; readonly projects: readonly string[]; readonly rooms: readonly string[] }
type Offered = { readonly machines: readonly AgentsPanelChoice[]; readonly projects: readonly AgentsPanelChoice[]; readonly rooms: readonly AgentsPanelChoice[] }
const summarizeFilter = (choices: readonly AgentsPanelChoice[], chosen: readonly string[]): string => {
  if (chosen.length === 0) return "All"
  if (chosen.length === 1) {
    const value = chosen[0]!
    return choices.find(choice => choice.value === value)?.label ?? value
  }
  const labels = new Map<string, string>()
  for (const { value, label } of choices) if (!labels.has(value)) labels.set(value, label)
  return chosen.map(value => labels.get(value) ?? value).join(", ")
}

/** What each filter leaves ("All", or the chosen names), and the compact button's one line of them. */
export function filterSummaries(offered: Offered, filters: Filters) {
  const values = {
    machine: summarizeFilter(offered.machines, filters.machines),
    project: summarizeFilter(offered.projects, filters.projects),
    room: summarizeFilter(offered.rooms, filters.rooms),
  }
  const parts = [filters.machines.length ? values.machine : null, filters.projects.length ? values.project : null, filters.rooms.length ? values.room : null].filter(Boolean)
  return { values, compact: parts.length === 0 ? "All" : parts.join(" · ") }
}

/** The search field and the pin and width buttons. Without handlers (the first paint) they are drawn but do nothing yet. */
export const PanelTop = memo(function PanelTop({ width, pinned, search, onSearch, onPin, onWidth, onBack }: {
  readonly width: "compact" | "expanded"
  readonly pinned: boolean
  readonly search: string
  readonly onSearch?: (text: string) => void
  readonly onPin?: () => void
  readonly onWidth?: () => void
  readonly onBack?: () => void
}) {
  return (
    <div className="agents-top">
      {onBack ? <ActionControl action="panel.open"><button type="button" className="agents-tool" data-start-back aria-label="Back" onClick={onBack}><Icon name="chevron" /></button></ActionControl> : null}
      <label className="agents-search">
        <Icon name="search" />
        <input type="search" aria-label="Search agents, Rooms and conversations" placeholder={width === "compact" ? "Search agents, messages" : "Search agents, Rooms and conversations"} value={search} readOnly={!onSearch}
          onInput={event => onSearch?.(event.currentTarget.value)}
          onKeyDown={event => { if (event.key === "Escape" && search && onSearch) { event.preventDefault(); event.stopPropagation(); onSearch("") } }} />
      </label>
      <ActionControl action="panel.pin"><button type="button" className={`agents-tool${pinned ? " on" : ""}`} data-action="pin-panel" aria-pressed={pinned} aria-label={pinned ? "Unpin the agents panel" : "Pin the agents panel"} data-tooltip={pinned ? "Unpin" : "Pin: keep the panel open"} onClick={onPin}><Icon name="pin" /></button></ActionControl>
      <ActionControl action="panel.width"><button type="button" className="agents-tool" data-action="panel-width" aria-label={width === "compact" ? "Expand the agents panel" : "Make the agents panel compact"} data-tooltip={width === "compact" ? "Expand" : "Compact"} onClick={onWidth}><Icon name={width === "compact" ? "expand" : "collapse"} /></button></ActionControl>
    </div>
  )
})

/** The compact width's one filter button: what the filters leave and how the list is grouped. */
export const CompactFilter = memo(function CompactFilter({ summary, chosen, group, open = false, onClick }: { readonly summary: string; readonly chosen: boolean; readonly group: AgentsPanelGroup; readonly open?: boolean; readonly onClick?: (event: React.MouseEvent<HTMLElement>) => void }) {
  return (
    <ActionControl action="panel.filter">
      <button type="button" className={`prompt-setting agents-filter agents-filter-all${chosen ? " set" : ""}`} data-filter="Filters" aria-haspopup="menu" aria-expanded={open} onClick={onClick}>
        <span className="agents-filter-label">Filter</span><span className="agents-filter-value agents-filter-summary">{summary}</span>
        <span className="agents-filter-label agents-filter-by">Group by</span><span className="agents-filter-value">{groupLabel[group]}</span><Icon name="chevron" />
      </button>
    </ActionControl>
  )
})

/** A section's title with its count; collapsible sections (status groups and Hidden) toggle with a chevron; a Room's or Project's title opens it. */
export const SectionTitle = memo(function SectionTitle({ label, count, hidden, collapsible = false, collapsed, onToggle, openKind, onOpen }: { readonly label: string; readonly count: number; readonly hidden: boolean | undefined; readonly collapsible?: boolean; readonly collapsed: boolean | undefined; readonly onToggle?: () => void; readonly openKind?: "room" | "project" | undefined; readonly onOpen?: () => void }) {
  if (hidden) return <ActionControl action="panel.hidden"><button type="button" className={`agents-section-toggle${collapsed ? "" : " expanded"}`} aria-expanded={!collapsed} onClick={onToggle}><span>{label}</span><small>{count}</small><Icon name="chevron" /></button></ActionControl>
  if (collapsible) return <ActionControl action="panel.group"><button type="button" className={`agents-section-toggle${collapsed ? "" : " expanded"}`} aria-expanded={!collapsed} onClick={onToggle}><span>{label}</span><small>{count}</small><Icon name="chevron" /></button></ActionControl>
  if (openKind === "project") return <ActionControl action="project.open"><button type="button" className="agents-section-title agents-section-open" aria-label={`Open ${label}`} onClick={onOpen}><span>{label}</span><small>{count}</small></button></ActionControl>
  if (openKind === "room") return <ActionControl action="room.open"><button type="button" className="agents-section-title agents-section-open" aria-label={`Open ${label}`} onClick={onOpen}><span>{label}</span><small>{count}</small></button></ActionControl>
  return <span className="agents-section-title"><span>{label}</span><small>{count}</small></span>
})

/**
 * One agent: the Room panel's row (room-agent-rows.tsx: name with its time or dot; worktree with the provider; the route chip,
 * here with the machine and the Room), then the expanded columns (`columns`: what it does now and where it lives), which only the
 * whole panel draws: compact hides them, and the first paint is compact or about to be the whole panel.
 */
export const AgentRow = memo(function AgentRow({ row, where, chip, active, columns, menuOpen, matchBelow = false, onMenu, onOpen, now = Date.now() }: { readonly row: PersonAgentRow; readonly where: RowPlace; readonly chip: boolean; readonly active: boolean; readonly columns?: ReactNode; /** A search line stands below the row. */ readonly matchBelow?: boolean; readonly menuOpen: boolean; readonly onMenu?: (anchor: HTMLElement) => void; readonly onOpen?: () => void; readonly now?: number }) {
  const dot = dotOf(row)
  const settled = row.last_active_ms
  const elapsed = dot === "idle" && settled !== null && now - settled >= 60_000 ? formatElapsed(settled, now) : null
  const waitText = !row.unreachable && row.status === "waiting" ? waitingForText(row.waiting_on, now) : null
  const noProvider = !hasProviderIcon(row.provider)
  const routeChip = chip ? <span className="room-agent-route agents-route"><KernelStatus kernelId={row.kernel_id} name={row.machine} connectivity={rowConnectivity(row)} />
    <MachineName name={where.machine ?? where.room ?? ""} />{where.machine && where.room ? <small>· {where.room}</small> : null}</span> : null
  const inlineRoute = !row.worktree && routeChip !== null
  return (
    <div className={`room-agent-item has-agent-menu agents-item${menuOpen ? " menu-open" : ""}`} data-match-below={matchBelow ? "true" : undefined}>
      <ActionControl action="room.open"><button type="button" className={`inner-list-row nav-row nav-row-compact room-agent-row agents-row${active ? " active" : ""}`} data-agent={personAgentKey(row)} data-status={dot} data-waiting-line={waitText ? "true" : undefined} aria-pressed={active} onClick={onOpen}>
        <span className="room-agent-content agents-cell-agent">
          <span className="room-agent-primary" data-idle-dot={dot === "idle" ? "true" : undefined} data-active-dot={dot !== "idle" ? "true" : undefined}><strong data-tooltip={row.name} data-tooltip-overflow>{row.name}</strong><span className="room-agent-state" data-has-time={elapsed !== null ? "true" : undefined}>{elapsed === null ? null : <time dateTime={new Date(settled!).toISOString()} aria-label={`Updated ${elapsed} ago`}>{elapsed}</time>}<AgentDot status={dot} /></span></span>
          {waitText ? <small className="agents-wait-line" data-agent-wait={personAgentKey(row)} data-tooltip={waitText} data-tooltip-overflow>{waitText}</small> : null}
          <span className="room-agent-secondary" data-no-provider={noProvider ? "true" : undefined} data-inline-route={inlineRoute ? "true" : undefined} data-empty={!row.worktree && !inlineRoute && noProvider ? "true" : undefined}>
            {row.worktree ? <span className="room-agent-worktree"><Icon name={row.worktree.kind === "branch" ? "branch" : "folder"} /><span>{row.worktree.label}</span></span> : routeChip ?? <span />}
            <span className="room-agent-provider" role="img" aria-label={row.provider}><ProviderIcon provider={row.provider} /></span>
          </span>
          {!inlineRoute ? routeChip : null}
        </span>
        {columns}
      </button></ActionControl>
      {/* The Room panel's dots (room-agent-rows.tsx): it takes the time's place on hover and opens the row's menu. */}
      <ActionControl action="agent.setting"><button type="button" className="room-agent-menu-trigger" data-action="room-agent-menu" aria-label={`Options for ${row.name}`} aria-haspopup="menu" aria-expanded={menuOpen}
        onPointerDown={event => event.stopPropagation()} onClick={event => { event.stopPropagation(); onMenu?.(event.currentTarget) }}><Icon name="more-vertical" /></button></ActionControl>
    </div>
  )
})

/**
 * The menu's Assistants section (Row 1135): sits above Room agents and their filters.
 * Its only filter is a small machine chip on the section header, beside the "+" New assistant button.
 */
export const AssistantsMenuSection = memo(function AssistantsMenuSection({ rows, totalCount, machineLabel, machineFiltered, machineMenuOpen, selectedKey, menuKey = null, defaultAssistantKey, emptyText, onMachineMenu, onCreate, onOpen, onMenu, now: nowProp }: {
  readonly rows: readonly PersonAssistantRow[]
  readonly totalCount: number | null
  readonly machineLabel: string
  readonly machineFiltered: boolean
  readonly machineMenuOpen: boolean
  readonly selectedKey: string | null
  readonly menuKey?: string | null
  readonly defaultAssistantKey?: string | null
  readonly emptyText: string | null
  readonly onMachineMenu?: (anchor: HTMLElement) => void
  readonly onCreate?: () => void
  readonly onOpen?: (row: PersonAssistantRow) => void
  readonly onMenu?: (row: PersonAssistantRow, anchor: HTMLElement) => void
  readonly now?: number
}) {
  const minuteNow = useMinuteNow(nowProp === undefined && rows.length > 0)
  const now = nowProp ?? minuteNow
  const resolvedDefaultKey = defaultAssistantKey !== undefined
    ? defaultAssistantKey
    : (() => { const winner = defaultAssistantOf(rows); return winner ? assistantKey(winner) : null })()
  return (
    <div className="agents-assistants" data-assistants-section role="group" aria-label="Assistants">
      <header className="agents-assistants-head">
        <span className="agents-section-title"><span>Assistants</span>{totalCount !== null ? <small>{totalCount}</small> : null}</span>
        <span className="agents-assistants-actions">
          <button
            type="button"
            className={`prompt-setting assistants-machine-chip${machineFiltered ? " set" : ""}`}
            data-assistants-machine-filter
            aria-label={`Filter assistants by machine: ${machineLabel}`}
            aria-haspopup="menu"
            aria-expanded={machineMenuOpen}
            onClick={event => onMachineMenu?.(event.currentTarget)}
          >
            <MachineName name={machineLabel} className="assistants-machine-chip-value" />
            <Icon name="chevron" />
          </button>
          <button
            type="button"
            className="agents-section-action"
            data-action="new-assistant"
            aria-label="New assistant"
            data-tooltip="New assistant"
            onClick={onCreate}
          >
            <Icon name="plus" />
          </button>
        </span>
      </header>
      {rows.length > 0 ? (
        <div className="agents-assistants-list">
          {rows.map(row => {
            const key = assistantKey(row), dot = assistantStatusDot(row), settled = row.last_active_ms, active = key === selectedKey
            const elapsed = dot === "idle" && settled !== null && now - settled >= 60_000 ? formatElapsed(settled, now) : null
            const hasMenu = onMenu !== undefined
            const menuOpen = hasMenu && menuKey === key
            return (
              <div key={key} className={`room-agent-item${hasMenu ? " has-agent-menu" : ""}${menuOpen ? " menu-open" : ""}`}>
                <button type="button" className={`inner-list-row nav-row nav-row-compact room-agent-row assistant-menu-row${active ? " active" : ""}`} data-assistant={key} data-status={dot} aria-pressed={active} onClick={() => onOpen?.(row)}>
                  <span className="room-agent-content">
                    <span className="room-agent-primary" data-idle-dot={dot === "idle" ? "true" : undefined} data-active-dot={dot !== "idle" ? "true" : undefined}>
                      <span className="assistant-menu-name">
                        <strong data-tooltip={row.name} data-tooltip-overflow>{row.name}</strong>
                        {resolvedDefaultKey !== null && key === resolvedDefaultKey ? <small className="assistant-default-tag">Default</small> : null}
                      </span>
                      <span className="room-agent-state" data-has-time={elapsed ? "true" : undefined}>
                        {elapsed ? <time dateTime={new Date(settled!).toISOString()} aria-label={`Updated ${elapsed} ago`}>{elapsed}</time> : null}
                        <AgentDot status={dot} />
                      </span>
                    </span>
                    <span className="room-agent-secondary">
                      <span className="room-agent-route agents-route">
                        <KernelStatus kernelId={row.kernel_id} name={row.machine} connectivity={rowConnectivity(row)} />
                        <MachineName name={row.machine} />
                      </span>
                      <span className="room-agent-provider" role="img" aria-label={row.provider}><ProviderIcon provider={row.provider} /></span>
                    </span>
                  </span>
                </button>
                {hasMenu ? (
                  <button
                    type="button"
                    className="room-agent-menu-trigger"
                    data-action="assistant-row-menu"
                    data-assistant-menu-for={key}
                    aria-label={`Options for ${row.name}`}
                    aria-haspopup="menu"
                    aria-expanded={menuOpen}
                    onPointerDown={event => event.stopPropagation()}
                    onClick={event => { event.stopPropagation(); onMenu(row, event.currentTarget) }}
                  >
                    <Icon name="more-vertical" />
                  </button>
                ) : null}
              </div>
            )
          })}
        </div>
      ) : emptyText ? (
        <p className="agents-assistants-empty" data-assistants-empty>{emptyText}</p>
      ) : null}
    </div>
  )
})

/** Header above the Room agents filter bar with the "+ New Room" action (Row 1135). */
export const RoomsSectionHeader = memo(function RoomsSectionHeader({ count, onNewRoom }: { readonly count: number; readonly onNewRoom?: () => void }) {
  return (
    <div className="agents-rooms-head">
      <span className="agents-section-title"><span>Room agents</span><small>{count}</small></span>
      <button
        type="button"
        className="prompt-setting agents-new-room"
        data-action="open-new-room"
        aria-label="New Room"
        data-tooltip="New Room"
        onClick={onNewRoom}
      >
        <Icon name="plus" />
        <span>New Room</span>
      </button>
    </div>
  )
})
