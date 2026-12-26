// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../../design-system/ActionButton.js"
import { memo, useEffect, useRef, useState } from "react"
import { pendingKernelRemovalsResource, type Navigator, type PendingKernelRemoval } from "@chariox/terminal-domain"
import { kernelUndoUntilText } from "../../ui/kernel-removal-copy.js"
import { ActionControl } from "../action-control.js"
import { useKeyedAction } from "../data/use-action.js"
import { useResource } from "../data/use-resource.js"
import { Overlay } from "../overlay.js"
import { useCompact } from "../use-compact.js"
import { attachMachinePending, failMachineEnvelope, mergeMachineDetail, useMachineCommands } from "./machine-commands.js"

/** Row 500: kernels removed from the Machines window wait here for their Undo (the same 24 hours and the same list as Settings > Machines & kernels). */
export const RemovedKernels = memo(function RemovedKernels({navigator, notify}: {readonly navigator: Navigator; readonly notify: (message: string) => void}) {
  const {watchKernelRemovals, undoKernelRemoval} = navigator
  const compact = useCompact()
  const rootRef = useRef<HTMLDivElement>(null)
  const [open, setOpen] = useState(false)
  useEffect(() => watchKernelRemovals?.call(navigator), [navigator, watchKernelRemovals])
  const removed = useResource(pendingKernelRemovalsResource, null, undefined)
  const count = removed.state === "data" ? removed.data.length : 0
  useEffect(() => { if (count < 2 && open) setOpen(false) }, [count, open])
  const undo = useKeyedAction("kernel.undo-remove", (entry: PendingKernelRemoval) => entry.targetId, async entry => {
    try { await undoKernelRemoval!.call(navigator, entry) }
    catch (error) { notify(`Could not undo removal of ${entry.kernelName}. Try again.`); throw error }
  })
  useMachineCommands(rootRef, envelope => {
    if (envelope.command.kind !== "undoKernelRemoval") return
    if (!undoKernelRemoval || removed.state !== "data" || removed.data.length === 0) {
      return failMachineEnvelope(envelope, "no_removed_kernel", "No recently removed kernels are waiting for Undo.")
    }
    const wanted = envelope.command.machine
    const same = (a: string, b: string) => a.trim().toLowerCase() === b.trim().toLowerCase()
    const matches = wanted === undefined
      ? removed.data
      : (() => {
          const byId = removed.data.filter(entry => entry.targetId === wanted)
          return byId.length > 0 ? byId : removed.data.filter(entry => same(entry.kernelName, wanted))
        })()
    if (matches.length === 0) return failMachineEnvelope(envelope, "kernel_not_found", `No removed kernel "${wanted}".`)
    if (matches.length > 1) return failMachineEnvelope(envelope, "ambiguous_kernel", `Several removed kernels can be restored: ${matches.map(entry => `"${entry.kernelName}"`).join(", ")}. Name one.`)
    const target = matches[0]!
    envelope.handled = true
    mergeMachineDetail(envelope, { undone: target.kernelName, target_id: target.targetId })
    attachMachinePending(envelope, undo.run(target).then(() => undefined))
  })
  if (!undoKernelRemoval || removed.state !== "data" || removed.data.length === 0) return null
  if (removed.data.length === 1) {
    const entry = removed.data[0]!
    return <div ref={rootRef} className="machines-removed" data-removed-kernels role="status">
      <div className="machines-removed-row" data-removed-kernel={entry.targetId}>
        <span className="machines-removed-label"><span>Removed {entry.kernelName}</span><small>{kernelUndoUntilText(entry.undoUntil)}</small></span>
        <ActionControl action="kernel.undo_remove"><ActionButton kind="secondary" aria-label={`Undo Remove ${entry.kernelName}`} onClick={() => { void undo.run(entry) }}>Undo</ActionButton></ActionControl>
      </div>
    </div>
  }
  return <div ref={rootRef} className="machines-removed" data-removed-kernels role="status">
    <div className="machines-removed-row machines-removed-summary" data-removed-kernels-summary>
      <span>{removed.data.length} machines removed</span>
      <ActionButton kind="secondary" data-action="show-removed-kernels" aria-expanded={open} onClick={() => setOpen(true)}>Show</ActionButton>
    </div>
    {open && (
      <Overlay label="Removed machines" className="app-popup machines-removed-popup" layer="app-popup-layer" deferFocus={compact ? "after-transition" : false} onClose={() => setOpen(false)}>
        <div className="app-popup-body">
          <div className="machines-removed-list">
            {removed.data.map((entry, index) => <div key={entry.targetId} className="machines-removed-row" data-removed-kernel={entry.targetId}>
              <span className="machines-removed-label"><span>{entry.kernelName}</span><small>{kernelUndoUntilText(entry.undoUntil)}</small></span>
              <ActionControl action="kernel.undo_remove"><ActionButton kind="secondary" data-autofocus={index === 0 ? "" : undefined} aria-label={`Undo Remove ${entry.kernelName}`} onClick={() => { void undo.run(entry) }}>Undo</ActionButton></ActionControl>
            </div>)}
          </div>
        </div>
      </Overlay>
    )}
  </div>
})
