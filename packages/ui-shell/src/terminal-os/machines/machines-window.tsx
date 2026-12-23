// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Pure OSS Machines window: one tree from each connected machine down to its kernels, Rooms, agents, terminals and processes,
// plus offline and recently removed machines. Cloud-only tabs and actions (Images, managed machine launch, offload) are contributed
// through `extensions.machines.renderWindow`.
import { memo, useContext, useEffect, useRef, useState, useSyncExternalStore } from "react"
import { useScreenBlanked } from "../screen-lock-context.js"
import { kernelRemovalActivity, offlineMachines, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"
import { cachedViewMarks } from "../../platform/os-view-cache-window.js"
import { kernelRemovalIdentityText, kernelRemovalWarning } from "../../ui/kernel-removal-copy.js"
import { Overlay } from "../overlay.js"
import { reportUiError } from "../ui-error.js"
import { useCompact } from "../use-compact.js"
import { useFastTouchTap } from "../use-fast-touch-tap.js"
import { machineRows, RowOrder, type MachineRow, type RowAction } from "./machine-rows.js"
import { MachineTree } from "./machine-tree.js"
import { runMachinesTabCommand, useMachineCommands, type MachinesTabs } from "./machine-commands.js"
import { useHeadStyle, warmHeadStyle } from "../head-style.js"
import { machinesStyles } from "./machines-styles.js"

warmHeadStyle("machines-window", machinesStyles)
import { offlineRows, type OfflineRow } from "./offline-machines.js"
import { machineTree, TreeOrder, type MachineNode } from "./process-tree.js"
import { RemovedKernels } from "./removed-kernels.js"
import { useProcessSamples } from "./use-process-samples.js"
import { ActionControl } from "../action-control.js"
import { useRelayRefusal } from "../data/use-relay-refusal.js"
import { LocalDeviceKernelContext } from "../use-dictation.js"

type Confirmation =
  | { readonly kind: "own"; readonly row: OfflineRow }
  | { readonly kind: "kernels"; readonly label: string; readonly kernels: readonly OutlineKernel[]; readonly key: string }

const noopSubscribe = () => () => {}

/** A waiting command the person asked to see: each request has its own sequence so asking again re-opens the row. */
export interface MachinesFocus { readonly processId: string; readonly sequence: number }

const onlyMachinesTab: MachinesTabs = { tabs: ["machines"], shown: () => "machines", select: () => {} }

export const MachinesWindow = memo(function MachinesWindow({ navigator, outline, notify, focus = null, active = true }: {
  readonly focus?: MachinesFocus | null
  readonly active?: boolean
  readonly navigator: Navigator
  readonly outline: readonly OutlineKernel[]
  readonly notify: (message: string) => void
}) {
  useHeadStyle("machines-window", machinesStyles)
  const compact = useCompact()
  const viewRef = useRef<HTMLDivElement>(null)
  useMachineCommands(viewRef, envelope => runMachinesTabCommand(envelope, viewRef.current!.ownerDocument, onlyMachinesTab))
  useFastTouchTap(viewRef, Boolean(compact && active), ".view-tab, [data-phone-machine-open], .machines-disclosure", ".inventory-table-scroll")
  const feed = useProcessSamples(navigator, outline, active)
  const [busy, setBusy] = useState<ReadonlySet<string>>(new Set())
  const [confirm, setConfirm] = useState<Confirmation | null>(null)
  const treeOrder = useRef(new TreeOrder()), rowOrder = useRef(new RowOrder())

  const perform = async (id: string, action: () => Promise<void>) => {
    setBusy(before => new Set([...before, id])); setConfirm(null)
    try { await action() }
    catch (error) { reportUiError("machines.action", error); notify("Could not change this machine. Try again.") }
    finally { setBusy(before => { const next = new Set(before); next.delete(id); return next }) }
  }
  const removeOffline = (row: OfflineRow) => perform(row.machineId, async () => {
    const result = await navigator.forgetMachine(row.machineId)
    if (!result.changed) throw new Error(result.reason)
  })
  const removeKernels = (label: string, nodes: readonly MachineNode[], key: string) => {
    const kernels = nodes.flatMap(node => outline.filter(kernel => kernel.id === node.kernelId))
    if (kernels.length === 0) return
    if (nodes.some(node => node.removable === "confirm")) setConfirm({ kind: "kernels", label, kernels, key })
    else void forgetKernels(kernels, key)
  }
  const forgetKernels = (kernels: readonly OutlineKernel[], key: string) => perform(key, async () => {
    for (const kernel of kernels) {
      const result = await navigator.forgetKernel(kernel.id)
      if (!result.changed) throw new Error(result.reason)
    }
  })
  const onAction = (row: MachineRow, action: RowAction) => {
    if (action === "remove") removeKernels(row.name, row.node.children, row.id)
  }

  const up = outline.filter(kernel => kernel.availability.machineUp)
  const nodes = machineTree(up, feed.kernels, feed.samples, feed.times, feed.titles, treeOrder.current, feed.disk, feed.execs)
  const rows = rowOrder.current.arrange(machineRows(nodes))
  const screenBlanked = useScreenBlanked()
  const machinesLive = active && !screenBlanked
  const relayRefusal = useRelayRefusal(navigator, useContext(LocalDeviceKernelContext), machinesLive)
  const machines = useSyncExternalStore(machinesLive ? navigator.machines.subscribe : noopSubscribe, navigator.machines.get)
  const kernels = feed.kernels
  const machineNames = new Map<string, string>()
  for (const id of kernels.order) {
    const { machineId, machineName } = kernels.byId[id]!
    if (machineId && machineName && !machineNames.has(machineId)) machineNames.set(machineId, machineName)
  }
  const offline = offlineRows(offlineMachines(machines, kernels), machineNames)
  const shownFocus = useRef<number | null>(null)
  const [appliedFocus, setAppliedFocus] = useState<number | null>(null)
  useEffect(() => {
    if (focus === null || focus.sequence === shownFocus.current) return
    shownFocus.current = focus.sequence
  }, [focus])

  return (
    <div ref={viewRef} className="machines-view workflow-settings" data-machines-view {...cachedViewMarks("machines", true)}>
      <div className="view-tabs machines-tabs">
        <div className="machines-tablist" role="tablist" aria-label="Machines">
          <ActionControl action="machine.view"><button type="button" className="view-tab" role="tab" data-machines-tab="machines" aria-selected="true">Machines</button></ActionControl>
        </div>
        {machines.phase === "known" && machines.renewing && <p className="machines-status machines-renewing" role="status" data-machines-renewing>Updating the machine list…</p>}
      </div>
      <div className="inventory-table-scroll" role="tabpanel">
        <MachineTree
          focus={focus?.sequence === appliedFocus ? null : focus}
          onFocusApplied={setAppliedFocus}
          rows={rows}
          offline={offline}
          machines={nodes}
          kernels={feed.kernels}
          navigator={navigator}
          busy={busy}
          onAction={onAction}
          onRemove={row => setConfirm({ kind: "own", row })}
          onRemoveKernel={node => removeKernels(node.label, [node], node.id)}
          notify={notify}
        />
        {rows.length === 0 && offline.length === 0 && <div className="placeholder-view"><strong>No machines</strong></div>}
      </div>
      {relayRefusal && <p className="machines-no-remote" role="status" data-machines-no-remote><strong>This device has no remote connection.</strong> {relayRefusal}</p>}
      <RemovedKernels navigator={navigator} notify={notify} />
      {confirm && (
        <Overlay label="Confirm action" className="app-popup" layer="app-popup-layer" deferFocus={compact ? "after-transition" : false} onClose={() => setConfirm(null)}>
          <div className="app-popup-body">
            {confirm.kind === "kernels" ? <KernelsQuestion confirm={confirm} /> : <p>{`Remove ${confirm.row.name}?`}</p>}
            <div className="dialog-actions">
              <ActionControl action="machine.action"><button type="button" className="button-secondary" data-autofocus onClick={() => setConfirm(null)}>Cancel</button></ActionControl>
              <ActionControl action="machine.action"><button type="button" className="button-danger" data-solid="true" data-action="confirm-action" onClick={() => void (confirm.kind === "own" ? removeOffline(confirm.row) : forgetKernels(confirm.kernels, confirm.key))}>Remove</button></ActionControl>
            </div>
          </div>
        </Overlay>
      )}
    </div>
  )
})

const KernelsQuestion = memo(function KernelsQuestion({ confirm }: { readonly confirm: { readonly label: string; readonly kernels: readonly OutlineKernel[] } }) {
  const now = Date.now(), [only] = confirm.kernels
  if (confirm.kernels.length !== 1 || !only) return <p>{`Remove ${confirm.label}? Its ${confirm.kernels.length} instances are removed from this machine list.`}</p>
  return <><p>{kernelRemovalWarning(only.name, kernelRemovalActivity(only, now), only.roomList.state === "ready") ?? `Remove ${only.name}?`}</p><p>{kernelRemovalIdentityText(only.id, false, only.heartbeatAt ?? null, now)}</p></>
})
