// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// NC-13 / NC-18: the Notification center's Sources: the table of every watcher, the screen that makes
// one with a utility agent, and Change / Fix, which continue that agent's conversation.
import { memo } from "react"
import { useCompact } from "../use-compact.js"
import { useHeadStyle } from "../head-style.js"
import { Overlay } from "../overlay.js"
import type { KernelId, Navigator, OutlineKernel } from "@chariox/terminal-domain"
import { useNotificationSources } from "../data/use-notification-sources.js"
import { reportUiError } from "../ui-error.js"
import { SourceBuild, SourcePrompt, type Building } from "./source-create.js"
import { fixPrompt, type SourceRow } from "./sources-model.js"
import { sourcesStyles } from "./sources-styles.js"
import { SourcesTable } from "./sources-table.js"

/** What the Sources tab shows; the window's + toggles between the list and a new source. */
export type SourcesView = { readonly kind: "list" } | { readonly kind: "prompt" } | { readonly kind: "build"; readonly building: Building }

/** The agent that continues a source: the one that made it while it is still in the Room, else the Room's first agent; none once the Room is gone. */
export function sourceBuilder(outline: readonly OutlineKernel[], row: SourceRow): Building | null {
  const room = outline.find(kernel => kernel.id === row.kernelId)?.projects.flatMap(project => project.rooms).find(entry => entry.room.id === row.watcher.session_id)
  const agentId = room?.agents.find(agent => agent.id === row.watcher.creator_agent_id)?.id ?? room?.agents[0]?.id
  return agentId ? { kernelId: row.kernelId as KernelId, sessionId: row.watcher.session_id, agentId, watcherId: row.watcher.watcher_id } : null
}

export const SourcesPane = memo(function SourcesPane({ navigator, outline, notify, view, show }: { readonly navigator: Navigator; readonly outline: readonly OutlineKernel[]; readonly notify: (message: string) => void; readonly view: SourcesView; readonly show: (view: SourcesView) => void }) {
  useHeadStyle("notification-sources", sourcesStyles)
  const { inventory, change: sources, pause, remove } = useNotificationSources(navigator, outline)
  const list = () => show({ kind: "list" })
  const open = async (row: SourceRow, fix: boolean) => {
    const building = sourceBuilder(outline, row)
    if (!building) { notify(`The Room ${row.name} was made in is gone. Remove it and make it again.`); return }
    show({ kind: "build", building: { ...building, repairing: fix } })
    if (!fix || (row.watcher.state === "draft" && row.watcher.dry_run)) return
    try { await navigator.prompts.submit({ kind: "agent", source: "explicit", agent: { kernelId: building.kernelId, sessionId: building.sessionId, agentId: building.agentId } }, fixPrompt(row.watcher), []) }
    catch (error) { reportUiError("notification-sources.fix", error); notify(`Could not ask for a fix of ${row.name}. Try again.`) }
  }
  const phone = useCompact()
  const detail = view.kind === "prompt" ? <SourcePrompt navigator={navigator} outline={outline} start={building => show({ kind: "build", building })} cancel={list} />
    : view.kind === "build" ? <SourceBuild key={`${view.building.kernelId}/${view.building.sessionId}`} navigator={navigator} outline={outline} inventory={inventory} building={view.building} change={sources.run} done={list} notify={notify} />
    : null
  const table = <SourcesTable outline={outline} inventory={inventory} change={sources.run} pause={pause.run} remove={remove.run} open={(row, fix) => void open(row, fix)} notify={notify} />
  return phone ? <>{table}{detail && <Overlay label={view.kind === "prompt" ? "New source" : "Change source"} className="phone-source-screen workflow-settings" deferFocus="after-transition" onClose={list}>{detail}</Overlay>}</> : detail ?? table
})
