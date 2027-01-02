// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { NavRowButton } from "../../design-system/NavRowButton.js"
import { ToolbarButton } from "../../design-system/ToolbarButton.js"
import { memo, useCallback, useEffect, useMemo, useRef, useSyncExternalStore } from "react"
import { ActionControl } from "../action-control.js"
import { Icon } from "../icon.js"
import { ChunkLoadFailed } from "../chunk-load-failed.js"
import type { WorkflowSummary } from "@chariox/terminal-domain"
import type { WorkflowCommandEnvelope } from "./workflow-commands.js"
import type { WorkflowSession } from "../data/workflow-session.js"

const none = { get: () => null, subscribe: () => () => {} }

type WorkflowState = ReturnType<WorkflowSession["state"]["get"]>
type ShownWorkflow = { readonly id: string; readonly title: string }

/** The workflow a window shows: the one it chose, else the Room's first, which the window draws before it records that choice. */
export function useShownWorkflow(controller: WorkflowSession | null, workflowId: unknown): ShownWorkflow | null {
  const store = controller ? controller.state : none
  const cache = useRef<ShownWorkflow | null>(null)
  const getSnapshot = useCallback((): ShownWorkflow | null => {
    const state = store.get() as WorkflowState | null
    const workflows = state?.session?.workflows ?? []
    const workflow = workflows.find(candidate => candidate.id === workflowId) ?? (typeof workflowId === "string" ? null : workflows[0])
    if (!workflow) {
      cache.current = null
      return null
    }
    const title = workflow.alias || workflow.id
    if (cache.current && cache.current.id === workflow.id && cache.current.title === title) return cache.current
    const next: ShownWorkflow = { id: workflow.id, title }
    cache.current = next
    return next
  }, [store, workflowId])
  return useSyncExternalStore(store.subscribe, getSnapshot)
}

const countLabel = (count: number, noun: string) => `${count} ${noun}${count === 1 ? "" : "s"}`

type WorkflowRowsSlice = {
  readonly bridgeLoadFailed: boolean
  readonly workflows: NonNullable<WorkflowState["session"]>["workflows"] | undefined
}

/** The Room list already names the workflows, so the rows show at once; the Workflow session adds their counts as it reads. */
export const RoomWorkflowRows = memo(function RoomWorkflowRows({ controller, listed, workflowId, choose }: { readonly controller: WorkflowSession; readonly listed: readonly WorkflowSummary[]; readonly workflowId: unknown; readonly choose: (id: string) => void }) {
  const rowsRef = useRef<HTMLDivElement>(null)
  const cache = useRef<WorkflowRowsSlice | null>(null)
  const getSnapshot = useCallback((): WorkflowRowsSlice => {
    const state = controller.state.get()
    const bridgeLoadFailed = Boolean(state.bridgeLoadFailed)
    const workflows = state.session?.workflows
    if (cache.current && cache.current.bridgeLoadFailed === bridgeLoadFailed && cache.current.workflows === workflows) return cache.current
    const next: WorkflowRowsSlice = { bridgeLoadFailed, workflows }
    cache.current = next
    return next
  }, [controller])
  const { bridgeLoadFailed, workflows: read } = useSyncExternalStore(controller.state.subscribe, getSnapshot)
  const listedRows = useMemo(() => listed.map(workflow => ({ id: workflow.id, alias: workflow.name })), [listed])
  const rows = read ?? listedRows
  useEffect(() => {
    const host = rowsRef.current
    if (!host) return
    const onCommand = (event: Event) => {
      const envelope = (event as CustomEvent<WorkflowCommandEnvelope>).detail
      const cmd = envelope.command
      if (cmd.kind !== "selectWorkflow") return
      envelope.handled = true
      const wanted = cmd.workflow.trim().toLowerCase()
      const match = rows.find(workflow => workflow.id === cmd.workflow) ?? rows.find(workflow => (workflow.alias || workflow.id).trim().toLowerCase() === wanted)
      if (!match) {
        envelope.code = "workflow_not_found"
        envelope.message = `No workflow "${cmd.workflow}" in this Room.`
        return
      }
      choose(match.id)
      envelope.detail = { workflow: match.id, name: match.alias || match.id }
    }
    host.addEventListener("workflow-command", onCommand)
    return () => host.removeEventListener("workflow-command", onCommand)
  })
  return <div ref={rowsRef} className="inner-panel-content room-section-items" role="group" aria-label="Room workflows" data-room-workflow-rows>
    {bridgeLoadFailed ? <div className="workflow-settings" data-chunk-failed><ChunkLoadFailed message="Workflows did not load." /></div> : null}
    {rows.map(workflow => <ActionControl key={workflow.id} action="workflow.select"><NavRowButton className={`inner-list-row nav-row-compact room-workflow-row${workflowId === workflow.id ? " active" : ""}`} aria-label={workflow.alias || workflow.id} data-phone-section={`workflow:${workflow.id}`} data-room-workflow={workflow.id} onClick={() => choose(workflow.id)}>
      <span className="compact-item-initial" aria-hidden="true">{(workflow.alias || workflow.id)[0]?.toUpperCase()}</span>
      <span className="room-workflow-content"><span className="room-workflow-primary"><strong>{workflow.alias || workflow.id}</strong></span><span className="room-workflow-stats">{read && "nodes" in workflow ? `${countLabel(workflow.nodes?.length ?? 0, "node")} · ${countLabel(workflow.edges?.length ?? 0, "edge")} · ${countLabel(workflow.endpoints?.length ?? 0, "entry point")}` : "\u00a0"}</span></span>
    </NavRowButton></ActionControl>)}
  </div>
})

export const WorkflowNavRow = memo(function WorkflowNavRow({ controller, listed, active, visible = false, select, create, busy, single = false }: { readonly visible?: boolean; readonly listed: number | null; readonly create: () => void; readonly busy: boolean; readonly single?: boolean; readonly controller: WorkflowSession | null; readonly active: boolean; readonly select: () => void }) {
  return controller ? <ConnectedNavRow listed={listed} single={single} create={create} busy={busy} controller={controller} active={active} visible={visible} select={select} /> : <NavRow create={create} busy={busy} single={single} active={active} visible={visible} select={select} count={listed} />
})

type NavRowSlice = { readonly failed: boolean; readonly count: number | null }

const ConnectedNavRow = memo(function ConnectedNavRow({ controller, listed, active, visible, select, create, busy, single = false }: { readonly visible: boolean; readonly listed: number | null; readonly create: () => void; readonly busy: boolean; readonly single?: boolean; readonly controller: WorkflowSession; readonly active: boolean; readonly select: () => void }) {
  const cache = useRef<NavRowSlice | null>(null)
  const getSnapshot = useCallback((): NavRowSlice => {
    const state = controller.state.get()
    const failed = state.phase === "failed"
    const count = state.session?.workflows ? state.session.workflows.length : state.phase === "loading" || state.bridgeLoadFailed ? listed : 0
    if (cache.current && cache.current.failed === failed && cache.current.count === count) return cache.current
    const next: NavRowSlice = { failed, count }
    cache.current = next
    return next
  }, [controller, listed])
  const { failed, count } = useSyncExternalStore(controller.state.subscribe, getSnapshot)
  return <NavRow create={create} busy={busy || failed} single={single} active={active} visible={visible} select={select} count={count} />
})
const NavRow = memo(function NavRow({ active, visible, select, count, create, busy, single = false }: { readonly visible: boolean; readonly single?: boolean; readonly create: () => void; readonly busy: boolean; readonly active: boolean; readonly select: () => void; readonly count: number | null }) {
  return <div className="nav-row-action"><ActionControl action="room.view_select"><NavRowButton className={`nav-row-primary${active ? " active" : ""}${visible ? " view-visible" : ""}`} data-room-panel="workflows" aria-current={active ? "true" : undefined} onClick={select}><Icon name="workflow" /><span>{single ? "Workflow" : "Workflows"}</span><small className="nav-row-count">{count}</small></NavRowButton></ActionControl>{single ? null : <ActionControl action="workflow.new"><ToolbarButton className="nav-row-trailing-action" data-phone-section="create-workflow" data-action="create-room-workflow" label="Create Workflow" data-tooltip="Create Workflow" disabled={busy} onClick={create}><Icon name="plus" /></ToolbarButton></ActionControl>}</div>
})
