// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The agents panel as the first paint draws it, while its own chunk is still on its way (agents-panel-host.tsx): the same frame,
// filter row and rows as AgentsPanel, from the remembered agents, filters and grouping. The panel is there at once, with no spinner,
// and nothing moves when the whole panel takes over. What needs no chunk works already: pin, width, opening an agent, a Room or a
// Project. Search, filters and menus come with the chunk; when its download failed, the panel says so and offers a reload.
import { SettingButton } from "../../design-system/SettingButton.js"
import { memo } from "react"
import { agentsPanelView, assistantKey, defaultAssistantOf, narrowFilters, personAgentKey, sortAssistants, type AgentSearchHit, type AgentsPanelChoices, type AgentsPanelProjectRef, type AgentsPanelRoomRef, type KernelId, type PersonAgentRow, type PersonAgents, type PersonAgentStatus, type PersonAssistantRow } from "@chariox/terminal-domain"
import { ActionControl } from "../action-control.js"
import { ChunkLoadFailed } from "../chunk-load-failed.js"
import { AgentRow, AssistantsMenuSection, CompactFilter, filterSummaries, PanelTop, RoomsSectionHeader, rowPlace, SectionTitle } from "./agents-panel-parts.js"
import type { AgentsPanelPlace } from "./agents-panel.js"
import { cachedViewMarks } from "../../platform/os-view-cache-window.js"

const noHits: ReadonlyMap<string, AgentSearchHit> = new Map()
const noAssistants: readonly PersonAssistantRow[] = []

export interface FirstPaintOpeners {
  readonly agent: (row: PersonAgentRow) => void
  readonly room: (room: AgentsPanelRoomRef) => void
  readonly project: (project: AgentsPanelProjectRef) => void
  readonly assistant?: (row: PersonAssistantRow) => void
  readonly newAssistant?: () => void
  readonly newRoom?: () => void
  readonly warm?: (kernelId: KernelId, roomId: string, agentId?: string) => void
}

export const AgentsPanelFirstPaint = memo(function AgentsPanelFirstPaint({ agents, assistants = noAssistants, assistantsLoading = false, selectedAssistant = null, choices, collapsedStatuses = [], onToggleStatus, place, selected, open, failed, showAll, onBack }: {
  readonly agents: PersonAgents
  readonly assistants?: readonly PersonAssistantRow[]
  readonly assistantsLoading?: boolean
  readonly selectedAssistant?: string | null
  readonly choices: AgentsPanelChoices
  readonly collapsedStatuses?: readonly PersonAgentStatus[]
  readonly onToggleStatus?: (status: PersonAgentStatus) => void
  readonly place: AgentsPanelPlace
  readonly selected: string | null
  readonly open: FirstPaintOpeners
  /** The panel's own code did not download: the rest of it is a reload away. */
  readonly failed: boolean
  /** Forgets the chosen filters (the empty selection's Show all). */
  readonly showAll: () => void
  readonly onBack?: () => void
}) {
  const { width, pinned } = place
  const filters = narrowFilters(agents, choices.filters)
  const view = agentsPanelView(agents, filters, choices.group, { query: "", hits: noHits })
  const shownAssistants = sortAssistants(assistants)
  const defaultAssistant = defaultAssistantOf(assistants)
  const defaultAssistantKey = defaultAssistant ? assistantKey(defaultAssistant) : null
  const roomAgentCount = view.sections.reduce((total, section) => total + (section.hidden ? 0 : section.rows.length), 0)
  const chosen = filters.machines.length + filters.projects.length + filters.rooms.length
  const chip = view.show.machine || view.show.room
  return (
    <div className="agents-panel-body" data-group={choices.group} data-chip={chip} data-first-paint {...cachedViewMarks("agents-panel", true)}>
      <PanelTop width={width} pinned={pinned} search="" onPin={() => place.setPinned(!pinned)} onWidth={() => place.setWidth(width === "compact" ? "expanded" : "compact")} onBack={onBack} />
      <AssistantsMenuSection
        rows={shownAssistants}
        totalCount={assistantsLoading && assistants.length === 0 ? null : assistants.length}
        machineLabel="All"
        machineFiltered={false}
        machineMenuOpen={false}
        selectedKey={selectedAssistant}
        defaultAssistantKey={defaultAssistantKey}
        emptyText={assistants.length === 0 ? (assistantsLoading ? null : "No assistants yet.") : null}
        onCreate={open.newAssistant}
        onOpen={open.assistant}
      />
      <RoomsSectionHeader count={roomAgentCount} onNewRoom={open.newRoom} />
      <div className="agents-filters">
        <div className="agents-filters-compact" inert={width !== "compact"}>
          <CompactFilter summary={filterSummaries(view.offered, filters).compact} chosen={chosen > 0} group={choices.group} />
        </div>
        <div className="agents-filters-wide" inert />
      </div>
      {failed ? <div className="agents-empty" data-agents-chunk-failed><ChunkLoadFailed message="Search and filters did not load." /></div> : null}
      <div className="agents-list" role="group" aria-label="Agents">
        {view.empty === "none" ? <p className="agents-empty" data-empty="none">No agents yet.</p>
          : view.empty === "filters" ? <div className="agents-empty" data-empty="filters"><p>No agents in this selection.</p><ActionControl action="panel.filter"><SettingButton onClick={showAll}>Show all</SettingButton></ActionControl></div>
          : (() => {
            let rowBudget = place.phone ? 8 : Infinity
            const now = Date.now()
            return view.sections.map(section => {
              const isStatus = choices.group === "status" && !section.hidden && section.key !== "unreachable"
              const collapsed = Boolean(section.hidden) || (isStatus && collapsedStatuses.includes(section.key as PersonAgentStatus))
              if (!collapsed && rowBudget <= 0) return null
              const visibleRows = collapsed || rowBudget === Infinity ? section.rows : section.rows.slice(0, rowBudget)
              if (!collapsed && rowBudget !== Infinity) rowBudget -= visibleRows.length
              return (
                <section key={section.key} className="agents-section" data-section={section.key}>
                  <header className="agents-section-header"><SectionTitle label={section.label} count={section.rows.length} hidden={section.hidden} collapsible={isStatus} collapsed={collapsed}
                    onToggle={isStatus ? () => onToggleStatus?.(section.key as PersonAgentStatus) : undefined}
                    openKind={section.project ? "project" : section.room ? "room" : undefined}
                    onWarm={section.room && open.warm ? () => open.warm!(section.room!.kernel_id, section.room!.room_id) : undefined}
                    onOpen={() => { if (section.room) open.room(section.room); else if (section.project) open.project(section.project) }} /></header>
                  {collapsed ? null : visibleRows.map(({ row }) =>
                    <AgentRow key={personAgentKey(row)} row={row} where={rowPlace(view.show, row)} chip={chip} active={personAgentKey(row) === selected} menuOpen={false} now={now} onWarm={open.warm ? () => open.warm!(row.kernel_id, row.room_id, row.agent_id) : undefined} onOpen={() => open.agent(row)} />)}
                </section>
              )
            })
          })()}
      </div>
    </div>
  )
})
