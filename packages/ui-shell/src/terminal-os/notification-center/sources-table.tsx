// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { NavRowButton } from "../../design-system/NavRowButton.js"
import { ActionControl } from "../action-control.js"
import { DataTable, type DataTableColumn } from "../data-table.js"
import { ServiceSection } from "../service-section.js"
import { useCompact } from "../use-compact.js"
// NC-13 / NC-18: the Sources tab: every watcher of the person's machines, with its row menu.
import { memo, useMemo, useState } from "react"
import type { KernelId, KernelWatcherSources, OutlineKernel } from "@chariox/terminal-domain"
import type { SourcesInventory } from "../data/use-notification-sources.js"
import { KernelStatusLine } from "../kernel-status.js"
import { RowMenu } from "../machines/machine-list.js"
import { useMinuteNow } from "../minute-tick.js"
import { sourceActionLabels, sourceRows, type SourceAction, type SourceRow } from "./sources-model.js"

export type SourcesChange = (work: (sources: KernelWatcherSources) => Promise<void>) => Promise<boolean>

const sourceColumns: readonly DataTableColumn<SourceRow>[] = [
  { key: "source", label: "Source", width: "21%", sort: { value: row => row.name } },
  { key: "kind", label: "Kind", width: "8%", sort: { value: () => "Watcher" } },
  { key: "runsOn", label: "Runs on", width: "11%", sort: { value: row => row.runsOn } },
  { key: "checked", label: "Checked", width: "11%", numeric: true, sort: { value: row => row.watcher.last_check_ms, defaultDirection: "descending" } },
  { key: "lastFired", label: "Last fired", width: "11%", numeric: true, sort: { value: row => row.watcher.last_fired_ms, defaultDirection: "descending" } },
  { key: "subscribers", label: "Subscribers", width: "13%", sort: { value: row => row.subscribers === "None" ? null : row.subscribers } },
  { key: "madeBy", label: "Made by", width: "12%", sort: { value: row => row.madeBy } },
  { key: "health", label: "Health", width: "13%", sort: { value: row => row.health } },
  { key: "actions", label: "", ariaLabel: "Row menu", width: "calc(var(--px) * 34)" },
]

export const SourcesTable = memo(function SourcesTable({ outline, inventory, change, pause, remove, open, notify }: {
  readonly outline: readonly OutlineKernel[]
  readonly inventory: SourcesInventory | null
  readonly change: SourcesChange
  readonly pause?: (kernelId: KernelId, watcherId: string, paused: boolean) => Promise<boolean>
  readonly remove?: (kernelId: KernelId, watcherId: string) => Promise<boolean>
  readonly open: (row: SourceRow, fix: boolean) => void
  readonly notify: (message: string) => void
}) {
  const phone = useCompact()
  const [busy, setBusy] = useState<string | null>(null)
  const now = useMinuteNow(Boolean(inventory && inventory.watchers.length > 0))
  const rows = useMemo(
    () => (inventory ? sourceRows(outline, inventory.watchers, inventory.subscriptions, now) : []),
    [outline, inventory, now],
  )
  const perform = async (row: SourceRow, action: SourceAction) => {
    if (action === "change" || action === "fix") { open(row, action === "fix"); return }
    const id = row.watcher.watcher_id
    if (action === "remove" && remove) { void remove(row.kernelId, id); return }
    if ((action === "pause" || action === "resume") && pause) { void pause(row.kernelId, id, action === "pause"); return }
    setBusy(row.id)
    const done = await change(sources => action === "check" ? sources.checkNow(row.kernelId, id) : action === "remove" ? sources.remove(row.kernelId, id) : sources.pause(row.kernelId, id, action === "pause"))
    setBusy(null)
    if (!done) notify(`Could not ${sourceActionLabels[action].toLowerCase()} ${row.name}. Try again.`)
  }
  return <DataTable
    columns={sourceColumns}
    rows={rows}
    hasActions
    loading={inventory === null}
    empty={<div className="placeholder-view"><strong>No sources yet</strong><p>Make one with + above.</p></div>}
    scroll={{ role: "tabpanel", props: { "data-notification-sources": true } }}
    renderRow={row => <tr key={row.id} data-source-id={row.watcher.source_id} data-source-name={row.name}>
      <th scope="row">{phone ? <ServiceSection label={row.name}>
        <strong>{row.name}</strong><p>{row.sentence}</p>
        <dl>{[["Runs on",row.runsOn],["Checked",row.checked],["Last fired",row.lastFired],["Subscribers",row.subscribers],["Made by",row.madeBy],["Health",row.health]].map(([label,value]) => <div key={label}><dt>{label}</dt><dd>{value}</dd></div>)}</dl>
        {row.actions.map(action => <ActionControl key={action} action="notifications.source"><NavRowButton disabled={busy === row.id} onClick={() => void perform(row, action)}>{sourceActionLabels[action]}</NavRowButton></ActionControl>)}
      </ServiceSection> : <div className="machines-identity"><div>{row.name}<small>{row.sentence}</small></div></div>}</th>
      <td>Watcher</td>
      <td>{row.runsOn}<KernelStatusLine source={outline.find(kernel => kernel.id === row.kernelId) ?? {}} name={row.runsOn}/></td>
      <td data-numeric="true">{row.checked}</td>
      <td data-numeric="true">{row.lastFired}</td>
      <td>{row.subscribers}</td>
      <td>{row.madeBy}</td>
      <td><span className="machines-status">{row.problem ? <span className="machines-status-failed">{row.health}</span> : row.health}</span></td>
      <td><RowMenu label={row.name} actions={row.actions} busy={busy === row.id} labels={sourceActionLabels} onPick={action => void perform(row, action as SourceAction)}/></td>
    </tr>}
  />
})
