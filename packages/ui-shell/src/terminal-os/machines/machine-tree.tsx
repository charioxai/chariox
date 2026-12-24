// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { Fragment, memo, useEffect, useMemo, useRef, useState } from "react"
import type { KernelId, KernelsState, Navigator } from "@chariox/terminal-domain"
import { DataTable, sortRows, type DataTableColumn, type SortState } from "../data-table.js"
import { useCompact } from "../use-compact.js"
import { Icon } from "../icon.js"
import { KernelStatus, KernelStatusLine, machineUpdateAdvice } from "../kernel-status.js"
import { Overlay } from "../overlay.js"
import { usePlaceTerminalLaunch } from "../data/use-machine-remote-jobs.js"
import { reportUiError } from "../ui-error.js"
import { memory, created } from "./format.js"
import { MachineRowMenu } from "./row-menu.js"
import { MachineState, machineDetail, RowMenu } from "./machine-list.js"
import type { MachineRow, RowAction } from "./machine-rows.js"
import type { OfflineRow } from "./offline-machines.js"
import { RunOnJobMenu, RunOnMenu } from "./run-on-menu.js"
import { useMoveSessionJob } from "../data/use-machine-remote-jobs.js"
import { diskUsed } from "./disk-usage.js"
import { expectRunCommandResult, runCommandRequest } from "@chariox/kernel-client/run-command"
import type { MachinesFocus } from "./machines-window.js"
import { MachineRenameRow } from "../machine-rename-row.js"
import { useAction } from "../data/use-action.js"
import { renameMachineThrough } from "../data/rename-machine-through.js"
import { findProcessPath, jobDestinations, queuedLaunches, type MachineNode } from "./process-tree.js"
import { ActionControl } from "../action-control.js"
import { failMachineEnvelope, mergeMachineDetail, useMachineCommands } from "./machine-commands.js"

const waitingCount = (node: MachineNode): number => node.rows !== null ? node.rows.filter(row => row.state.kind !== "running").length + queuedLaunches(node) : node.launch ? 1 : node.children.reduce((sum, child) => sum + waitingCount(child), 0)
const toggle = (before: ReadonlySet<string>, id: string) => { const next = new Set(before); next.has(id) ? next.delete(id) : next.add(id); return next }

type TreeChange = "expand" | "collapse" | "toggle"
const changed = (before: ReadonlySet<string>, id: string, open: boolean) => { const next = new Set(before); open ? next.add(id) : next.delete(id); return next }

/** The rows from a machine down to each node that `matches`. */
const pathsTo = (node: MachineNode, matches: (node: MachineNode) => boolean, above: readonly MachineNode[] = []): readonly (readonly MachineNode[])[] => {
  const path = [...above, node]
  return [...(above.length > 0 && matches(node) ? [path] : []), ...node.children.flatMap(child => pathsTo(child, matches, path))]
}

interface TableRow {
  readonly id: string
  readonly name: string
  readonly node: MachineNode
  readonly status?: string | null
}

export interface MachineTreeProps<Row, Offline> {
  readonly focus?: MachinesFocus | null
  readonly onFocusApplied?: (sequence: number) => void
  readonly rows: readonly Row[]
  readonly offline: readonly Offline[]
  readonly machines: readonly MachineNode[]
  readonly kernels: KernelsState
  readonly navigator: Navigator
  readonly busy: ReadonlySet<string>
  readonly onRemove: (row: Offline) => void
  readonly onRemoveKernel: (node: MachineNode) => void
  readonly notify: (message: string) => void
  /** Rows a host adds at the end of the table, after the Offline group. */
  readonly afterRows?: React.ReactNode
}

export const MachineTree = memo(function MachineTree({onAction, ...props}: MachineTreeProps<MachineRow, OfflineRow> & {
  readonly onAction: (row: MachineRow, action: RowAction) => void
}) {
  return <MachineTable {...props} detail={machineDetail} state={(row, waiting) => <MachineState row={row} waiting={waiting}/>}
    menu={row => <RowMenu label={row.name} actions={row.actions} busy={props.busy.has(row.id)} onPick={action => onAction(row, action)}/>}/>
})

/** One table and phone drill-down for machine rows from either host. */
function MachineTableImpl<Row extends TableRow, Offline extends OfflineRow & { readonly kind?: string }>({
  focus = null, onFocusApplied, rows, offline, machines, kernels, navigator, busy: machineBusy,
  onRemove, onRemoveKernel, notify, detail, state, menu, updateAdvice, jobTargets = machines, afterRows,
}: MachineTreeProps<Row, Offline> & {
  readonly detail: (row: Row) => string
  readonly state: (row: Row, waiting: number) => React.ReactNode
  readonly menu: (row: Row) => React.ReactNode
  readonly updateAdvice?: (row: Row) => string | undefined
  readonly jobTargets?: readonly MachineNode[]
}) {
  // A machine starts collapsed; what lies below it starts open once the machine is.
  const phone = useCompact()
  const [phonePath, setPhonePath] = useState<readonly string[]>([])
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(new Set())
  const [collapsed, setCollapsed] = useState<ReadonlySet<string>>(new Set())
  const [offlineOpen, setOfflineOpen] = useState(false)
  const [busy, setBusy] = useState<ReadonlySet<string>>(new Set())
  const [sort, setSort] = useState<SortState>(null)
  const [focused, setFocused] = useState<string | null>(null)
  const table = useRef<HTMLTableElement>(null)
  const shownFocus = useRef<number | null>(null)
  const [scrollToFocus, setScrollToFocus] = useState(false)
  useEffect(() => {
    if (focus === null || focus.sequence === shownFocus.current) return
    for (const row of rows) {
      const path = findProcessPath(row.node, focus.processId)
      if (!path) continue
      shownFocus.current = focus.sequence
      setExpanded(before => new Set([...before, row.id]))
      setCollapsed(before => {
        const after = new Set(before)
        for (const node of path) after.delete(node.id)
        return after
      })
      if (phone) setPhonePath(path.map(node => node.id))
      setFocused(path[path.length - 1]!.id)
      setScrollToFocus(true)
      onFocusApplied?.(focus.sequence)
      break
    }
  }, [focus, rows, onFocusApplied, phone])
  useEffect(() => {
    if (!scrollToFocus) return
    const el = table.current
    if (el && !el.ownerDocument.hidden && !el.closest("[hidden]")) {
      el.querySelector('[data-focused="true"]')?.scrollIntoView?.({block: "nearest"})
    }
    setScrollToFocus(false)
  }, [scrollToFocus])
  const changeTree = (target: string, change: TreeChange): { readonly name: string } | { readonly code: string; readonly message: string } => {
    const same = (name: string) => name.trim().toLowerCase() === target.trim().toLowerCase()
    if (same("offline") && !rows.some(row => same(row.name))) {
      if (offline.length === 0) return { code: "offline_empty", message: "There are no offline machines to expand or collapse." }
      setOfflineOpen(open => change === "toggle" ? !open : change === "expand")
      return { name: "Offline" }
    }
    const find = (matchesRow: (row: Row) => boolean, matches: (node: MachineNode) => boolean) => rows.flatMap(row => [
      ...(matchesRow(row) ? [{ row, path: [row.node] as readonly MachineNode[] }] : []),
      ...pathsTo(row.node, matches).map(path => ({ row, path })),
    ])
    const byId = find(row => row.id === target || row.node.id === target, node => node.id === target || node.kernelId === target)
    const matches = byId.length > 0 ? byId : find(row => same(row.name), node => same(node.label))
    // A machine often shares its name with its own kernel: then the machine is meant. Any other shared name is refused.
    const found = matches.filter(({ row, path }) => !(path.length === 2 && path[1]!.kind === "kernel" && matches.some(other => other.row === row && other.path.length === 1)))
    if (!found[0]) return { code: "node_not_found", message: `No machine or tree row "${target}".` }
    if (found.length > 1) return { code: "node_ambiguous", message: `${found.length} rows are named "${target}"; use one of these ids: ${found.map(match => match.path.length === 1 ? match.row.id : match.path.at(-1)!.id).join(", ")}.` }
    const { row, path } = found[0], depth = path.length, node = path[depth - 1]!, name = depth === 1 ? row.name : node.label
    if (phone) {
      // On a phone a row opens as its own page, one per level.
      setPhonePath(before => {
        const open = path.every((step, at) => before[at] === step.id)
        return (change === "toggle" ? !open : change === "expand") ? open ? before : path.map(step => step.id) : open ? before.slice(0, depth - 1) : before
      })
      return { name }
    }
    if (node.children.length === 0) return { code: "nothing_to_expand", message: `"${name}" has no rows below it.` }
    if (depth === 1) setExpanded(before => changed(before, row.id, change === "toggle" ? !before.has(row.id) : change === "expand"))
    else {
      if (change === "expand") setExpanded(before => changed(before, row.id, true))
      setCollapsed(before => change === "expand" ? path.reduce((next, step) => changed(next, step.id, false), before)
        : changed(before, node.id, change === "collapse" || !before.has(node.id)))
    }
    return { name }
  }
  useMachineCommands(table, envelope => {
    if (envelope.command.kind !== "view") return
    // A phone page would cover the other tab.
    if (envelope.command.tab === "images") setPhonePath([])
    // A command that names a tab belongs to the window, which passes the rest on once that tab shows.
    if (envelope.command.tab !== undefined || table.current?.closest("[role='tabpanel'][hidden]")) return
    for (const change of ["expand", "collapse", "toggle"] as const) {
      const target = envelope.command[change]
      if (target === undefined) continue
      const result = changeTree(target, change)
      if ("code" in result) return failMachineEnvelope(envelope, result.code, result.message)
      envelope.handled = true
      mergeMachineDetail(envelope, { [change]: result.name })
    }
    if (envelope.command.sortByDisk === undefined) return
    setSort(envelope.command.sortByDisk ? { key: "disk", direction: "descending" } : null)
    envelope.handled = true
    mergeMachineDetail(envelope, { sort_by_disk: envelope.command.sortByDisk })
  })
  const [killAll, setKillAll] = useState<MachineNode | null>(null)
  const perform = async (id: string, failureMessage: string, action: () => Promise<void>) => {
    setBusy(before => new Set([...before, id])); setKillAll(null)
    try { await action() }
    catch (error) { reportUiError("machines.action", error); notify(failureMessage) }
    finally { setBusy(before => { const next = new Set(before); next.delete(id); return next }) }
  }
  const stop = (node: MachineNode) => perform(node.id, "Could not change this command. Try again.", async () => {
    const target = node.target!
    const response = await navigator.requestKernel(target.kernel, {StopSessionProcesses: {session_id: target.room, target: node.process ? {kind: "process", process_id: node.process.process_id} : {kind: "agent", agent_id: target.owner.id}}})
    if (!response.SessionProcessesStopped) throw Error("The process could not be stopped. Try again.")
  })
  const start = (node: MachineNode) => perform(node.id, "Could not change this command. Try again.", async () => {
    const response = await navigator.requestKernel(node.target!.kernel, {StartSessionProcessNow: {session_id: node.target!.room, process_id: node.process!.process_id}})
    if (!response.SessionProcessStartedNow) throw Error("The process could not be started. Try again.")
  })
  const moveJob = useMoveSessionJob(navigator)
  const rename = useAction("machine.rename", async (id: KernelId, name: string) => renameMachineThrough(navigator)(id, name))
  const renameMachine = { run: async (id: KernelId, name: string) => { const saved = await rename.run(id, name); if (!saved) notify("Could not rename this machine. Try again."); return saved } }
  const runOn = async (node: MachineNode, kernel: KernelId) => {
    const moved = await moveJob.run(node.target!.kernel, node.target!.room, node.process!.process_id, kernel)
    if (!moved) notify("Could not move this command. Check the destination is connected, then try again.")
    return moved
  }
  const queuedAction = (node: MachineNode, action: "exec_start_now" | "exec_cancel") => perform(node.id, "Could not change this command. Try again.", async () => {
    const target = node.target!
    const response = await navigator.requestKernel(target.kernel, runCommandRequest({kind: "room_workspace", session_id: target.room}, {operation: action, exec_id: node.launch!.exec_id}))
    expectRunCommandResult(response, action === "exec_start_now" ? "exec_opened" : "exec_cancelled")
  })
  const placement = usePlaceTerminalLaunch()
  const place = (node: MachineNode, kernel: string) => perform(node.id, "Could not run this command on another machine. Try again.", async () => {
    const target = node.target!
    if (!await placement.run({rowId: node.id, kernelId: target.kernel, roomId: target.room, execId: node.launch!.exec_id, destination: kernel})) {
      notify("Could not run this command on another machine. Try again.")
    }
  })
  const actions = (node: MachineNode) => {
    const enabled = node.target && kernels.byId[node.target.kernel]?.connectivity.state === "connected"
    if (!node.process && !node.launch && !node.removable && !(node.kind === "kernel" && node.kernelId && kernels.byId[node.kernelId]?.connectivity.state === "connected") && !(node.kind === "owner" && node.target?.owner.kind === "agent" && (node.rows?.length ?? 0) > 0)) return null
    return <MachineRowMenu label={`Actions for ${node.label}`}>{close => <>
      {node.launch && <>
        <ActionControl action="machine.process"><button type="button" role="menuitem" className="agent-option-choice" data-exec-action="start-now" disabled={!enabled || busy.has(node.id)} onClick={() => { close(); void queuedAction(node, "exec_start_now") }}>Start now</button></ActionControl>
        <ActionControl action="machine.process"><button type="button" role="menuitem" className="agent-option-choice" data-exec-action="cancel" disabled={!enabled || busy.has(node.id)} onClick={() => { close(); void queuedAction(node, "exec_cancel") }}>Cancel</button></ActionControl>
      </>}
      {node.process && <>
        {node.process.state.kind !== "running" && <ActionControl action="machine.process"><button type="button" role="menuitem" className="agent-option-choice" data-process-action="run-anyway" disabled={!enabled || busy.has(node.id)} aria-label={`Run ${node.process.pid === 0 ? "queued command" : `process ${node.process.pid}`} anyway, ignoring the ${node.process.state.reason} limit`} onClick={() => { close(); void start(node) }}>Run anyway<small>Ignore the {node.process.state.reason} limit</small></button></ActionControl>}
        <ActionControl action="machine.process"><button type="button" role="menuitem" className="agent-option-choice" disabled={!enabled || busy.has(node.id)} aria-label={node.process.pid === 0 ? "Stop queued command" : `Kill process ${node.process.pid}`} onClick={() => { close(); void stop(node) }}>{node.process.pid === 0 ? "Stop command" : "Kill process"}</button></ActionControl>
      </>}
      {node.kind === "kernel" && node.kernelId && kernels.byId[node.kernelId]?.connectivity.state === "connected" && <MachineRenameRow name={node.label} label="Edit name" rowClass="agent-option-choice" save={name => renameMachine.run(node.kernelId!, name)} />}
      {node.kind === "kernel" && node.removable && <ActionControl action="kernel.remove"><button type="button" role="menuitem" className="agent-option-choice" data-kernel-action="remove" disabled={machineBusy.has(node.id)} aria-label={`Remove ${node.label}`} onClick={() => { close(); onRemoveKernel(node) }}>Remove</button></ActionControl>}
      {node.kind === "owner" && node.target?.owner.kind === "agent" && (node.rows?.length ?? 0) > 0 && <ActionControl action="machine.process"><button type="button" role="menuitem" className="agent-option-choice" disabled={!enabled || busy.has(node.id)} aria-label={`Kill all processes of ${node.label}`} onClick={() => { close(); setKillAll(node) }}>Kill all</button></ActionControl>}
    </>}</MachineRowMenu>
  }
  // A kernel that needs an update says how to update it on its own row: its machine may read Connected through another kernel.
  const stateCell = (node: MachineNode, count: number, row: Row) => {
    if (count === 0 && node.kind === "kernel" && node.connectivity?.state === "needs-update") return <KernelStatusLine source={node} updateAdvice={updateAdvice?.(row)}/>
    const destinations = jobDestinations(node, jobTargets, kernels)
    return <span className="machines-state">{count > 0 ? <span className="kernel-status-dot waiting" role="img" aria-label="Waiting"/> : node.connectivity ? <KernelStatus connectivity={node.connectivity}/> : null}<span>{node.state}</span>{node.process?.state.kind === "held" && (destinations.length > 0 ? <RunOnJobMenu destinations={destinations} busy={moveJob.busy} run={kernel => runOn(node, kernel)}/> : <RunOnMenu node={node} machines={machines} available={placement.available}/>)}
    {node.launch && (!placement.available || !!node.launch.placeable_on?.length) && <RunOnMenu node={node} machines={machines} available={placement.available} disabled={!(node.target && kernels.byId[node.target.kernel]?.connectivity.state === "connected") || busy.has(node.id)} onPlace={kernel => void place(node, kernel)}/>}</span>
  }
  // Such a machine reads Connected and works; only its agents find no screen, and they cannot say why. The note stands with the name:
  // a narrow window hides the state column.
  const screenNotes = (row: Row) => row.node.children.filter(kernel => kernel.screenNeedsUpdate).map(kernel =>
    <small key={kernel.id} data-screen-needs-update={kernel.kernelId}>Agents on {kernel.label} cannot use this screen yet. {updateAdvice?.(row) ?? machineUpdateAdvice}</small>)
  // A right-click on a row opens the row's own Actions menu, so the menu and the context menu are one list; a row without actions keeps the browser's.
  const openActions = (event: React.MouseEvent<HTMLTableRowElement>) => {
    const trigger = event.currentTarget.querySelector<HTMLButtonElement>(":scope > td:last-child > [data-row-actions]")
    if (!trigger) return
    event.preventDefault()
    if (trigger.getAttribute("aria-expanded") !== "true") trigger.click()
  }
  const identity = (node: MachineNode, open: boolean, onToggle: () => void, depth: number, label = node.label, detail = node.detail, notes: React.ReactNode = null) => <div className="machines-identity" style={depth > 0 ? { paddingLeft: `calc(var(--px) * ${depth * 18})` } : undefined}>
    {node.children.length > 0 ? <ActionControl action="machine.view"><button className="window-action machines-disclosure" aria-label={`Expand or collapse ${label}`} aria-expanded={open} onClick={onToggle}><Icon name="chevron"/></button></ActionControl> : <span className="machines-leaf"/>}
    <div data-tooltip={label} data-tooltip-overflow="span"><span>{label}</span>{detail && <small>{detail}</small>}{notes}</div>
  </div>
  const cpuOf = (node: MachineNode) => node.rows === null ? null : node.rows.reduce((sum, row) => sum + row.cpu_millis, 0)
  const memOf = (node: MachineNode) => node.rows === null ? null : node.rows.reduce((sum, row) => sum + row.resident_set_bytes, 0)
  const load = (node: MachineNode) => {
    const cpu = cpuOf(node), mem = memOf(node), used = diskUsed(node.disk ?? null)
    return [
      ["CPU", cpu === null ? "—" : `${(cpu / 10).toFixed(1)}%`],
      ["Memory", mem === null ? "—" : memory(mem)],
      ["Disk", used === null ? "—" : memory(used)],
      ["Since", node.sinceMs == null ? "—" : created(node.sinceMs)],
    ] as const
  }
  const metrics = (node: MachineNode) => load(node).map(([label, value]) => <td key={label} data-align="right" data-numeric="true">{value}</td>)

  const nodeColumns = useMemo<readonly DataTableColumn<MachineNode>[]>(() => [
    { key: "name", label: "Machine / owner / process", sort: { value: node => node.label } },
    { key: "state", label: "State", sort: { value: node => node.state } },
    { key: "cpu", label: "CPU", sort: { value: cpuOf, defaultDirection: "descending" } },
    { key: "memory", label: "Memory", sort: { value: memOf, defaultDirection: "descending" } },
    { key: "disk", label: "Disk", sort: { value: node => diskUsed(node.disk ?? null), defaultDirection: "descending" } },
    { key: "since", label: "Since", sort: { value: node => node.sinceMs ?? null, defaultDirection: "descending" } },
  ], [])
  const rowColumns = useMemo<readonly DataTableColumn<Row>[]>(() => [
    { key: "name", label: "Machine / owner / process", width: "36%", sort: { value: row => row.name } },
    { key: "state", label: "State", width: "24%", sort: { value: row => row.status ?? row.node.state } },
    { key: "cpu", label: "CPU", width: "8%", align: "right", numeric: true, sort: { value: row => cpuOf(row.node), defaultDirection: "descending" } },
    { key: "memory", label: "Memory", width: "10%", align: "right", numeric: true, sort: { value: row => memOf(row.node), defaultDirection: "descending" } },
    { key: "disk", label: "Disk", width: "10%", align: "right", numeric: true, title: "Current disk occupancy", sort: { value: row => diskUsed(row.node.disk ?? null), defaultDirection: "descending", ariaLabel: "Sort by disk used", buttonProps: { "data-sort-disk": true } } },
    { key: "since", label: "Since", width: "12%", align: "right", numeric: true, sort: { value: row => row.node.sinceMs ?? null, defaultDirection: "descending" } },
    { key: "actions", label: "", ariaLabel: "Row menu", width: "calc(var(--px) * 34)" },
  ], [])
  const ordered = (nodes: readonly MachineNode[]) => sortRows(nodes, sort, nodeColumns)
  const render = (node: MachineNode, depth: number, row: Row): React.ReactNode => <Fragment key={node.id}><tr onContextMenu={openActions} data-focused={node.id === focused ? "true" : undefined} data-machine-node={node.kind} data-node-id={node.id} data-process-state={node.process?.state.kind} data-exec-state={node.launch?.state.kind}>
    <th scope="row">{identity(node, !collapsed.has(node.id), () => setCollapsed(before => toggle(before, node.id)), depth)}</th>
    <td>{stateCell(node, waitingCount(node), row)}</td>{metrics(node)}<td>{actions(node)}</td>
  </tr>{!collapsed.has(node.id) && ordered(node.children).map(child => render(child, depth + 1, row))}</Fragment>
  const machine = (row: Row) => {
    const open = expanded.has(row.id)
    return <Fragment key={row.id}><tr onContextMenu={openActions} data-machine-id={row.id} data-machine-name={row.name} data-machine-status={row.status ?? undefined} data-machine-node="machine" data-node-id={row.node.id}>
      <th scope="row">{phone ? <ActionControl action="machine.view"><button className="nav-row" data-phone-machine-open onClick={event => {
        event.currentTarget.focus(); setPhonePath([row.node.id])
      }}>{row.name}</button></ActionControl> : identity(row.node, open, () => setExpanded(before => toggle(before, row.id)), 0, row.name, detail(row), screenNotes(row))}</th>
      <td>{state(row, waitingCount(row.node))}</td>{metrics(row.node)}
      <td>{menu(row)}</td>
    </tr>{open && ordered(row.node.children).map(child => render(child, 1, row))}</Fragment>
  }
  // Keep each level mounted so returning from a process restores the kernel row and list position.
  const pathRow = phonePath.length ? rows.find(row => row.node.id === phonePath[0]) : undefined
  const phoneDetails = []
  if (phone && pathRow) {
    let node: MachineNode | undefined = pathRow.node
    for (let depth = 0; node && depth < phonePath.length; depth++) {
      const current: MachineNode = node
      const title = depth === 0 ? pathRow.name : current.label
      phoneDetails.push(<Overlay key={current.id} label={title} className="phone-machine-detail" deferFocus="after-transition" onClose={() => setPhonePath(path => path.slice(0, depth))}>
        <strong>{title}</strong>
        <p>{depth === 0 ? detail(pathRow) : current.detail}</p>
        {depth === 0 ? <>{state(pathRow, waitingCount(current))}{screenNotes(pathRow).map(note => <p key={note.key}>{note}</p>)}</> : stateCell(current, waitingCount(current), pathRow)}
        <dl>{load(current).map(([label, value]) => <div key={label}><dt>{label}</dt><dd>{value}</dd></div>)}</dl>
        {depth === 0 ? menu(pathRow) : actions(current)}
        {ordered(current.children).map(child => <ActionControl key={child.id} action="machine.view"><button key={child.id} className="nav-row" onClick={event => { event.currentTarget.focus(); setPhonePath(path => [...path.slice(0, depth + 1), child.id]) }}>{child.label}</button></ActionControl>)}
      </Overlay>)
      node = current.children.find(child => child.id === phonePath[depth + 1])
    }
  }
  const offlineGroup = offline.length > 0 && <>
    <tr data-machine-node="offline-group" data-offline-machines>
      <th scope="row"><div className="machines-identity"><ActionControl action="machine.view"><button className="window-action machines-disclosure" aria-label="Expand or collapse Offline" aria-expanded={offlineOpen} onClick={() => setOfflineOpen(open => !open)}><Icon name="chevron"/></button></ActionControl><div><span>Offline ({offline.length})</span></div></div></th>
      <td/><td/><td/><td/><td/><td/>
    </tr>
    {offlineOpen && offline.map(row => <tr key={row.machineId} onContextMenu={openActions} data-machine-node="offline" data-offline-machine={row.machineId} data-machine-name={row.name}>
      <th scope="row"><div className="machines-identity" style={{paddingLeft: "calc(var(--px) * 18)"}}><span className="machines-leaf"/><div data-tooltip={row.name} data-tooltip-overflow="span"><span>{row.name}</span><small>{row.kind ?? "Own"}</small></div></div></th>
      <td><span className="machines-state"><span>Offline</span></span></td><td data-align="right" data-numeric="true">—</td><td data-align="right" data-numeric="true">—</td><td data-align="right" data-numeric="true">—</td><td data-align="right" data-numeric="true" title="Last seen">{created(row.lastSeenMs)}</td>
      <td><RowMenu label={row.name} actions={["remove"]} busy={machineBusy.has(row.machineId)} onPick={() => onRemove(row)}/></td>
    </tr>)}
  </>
  return <>
    <DataTable
      tableRef={table}
      columns={rowColumns}
      rows={rows}
      sort={sort}
      onSortChange={setSort}
      hasActions
      renderRow={machine}
      afterRows={<>{offlineGroup}{afterRows}</>}
    />
    {phoneDetails}
    {killAll && <Overlay label="Confirm action" className="app-popup" layer="app-popup-layer" deferFocus={phone ? "after-transition" : false} onClose={() => setKillAll(null)}><div className="app-popup-body"><p>Kill all processes of {killAll.label}?</p><div className="dialog-actions"><ActionControl action="machine.process"><button type="button" className="button-secondary" data-autofocus onClick={() => setKillAll(null)}>Cancel</button></ActionControl><ActionControl action="machine.process"><button type="button" className="button-danger" data-solid="true" data-action="confirm-action" onClick={() => void stop(killAll)}>Kill all</button></ActionControl></div></div></Overlay>}
  </>
}

export const MachineTable = memo(MachineTableImpl) as typeof MachineTableImpl
