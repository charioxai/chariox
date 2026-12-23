// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../../design-system/ActionButton.js"
import { memo, useEffect, useRef } from "react"
import { pendingKernelRemovalsResource, type Navigator, type PendingKernelRemoval } from "@chariox/terminal-domain"
import { kernelUndoUntilText } from "../../ui/kernel-removal-copy.js"
import { ActionControl } from "../action-control.js"
import { useKeyedAction } from "../data/use-action.js"
import { useResource } from "../data/use-resource.js"
import { attachMachinePending, failMachineEnvelope, mergeMachineDetail, useMachineCommands } from "./machine-commands.js"

/** Row 500: kernels removed from the Machines window wait here for their Undo (the same 24 hours and the same list as Settings > Machines & kernels). */
export const RemovedKernels = memo(function RemovedKernels({navigator, notify}: {readonly navigator: Navigator; readonly notify: (message: string) => void}) {
  const {watchKernelRemovals, undoKernelRemoval} = navigator
  const rootRef = useRef<HTMLDivElement>(null)
  useEffect(() => watchKernelRemovals?.call(navigator), [navigator, watchKernelRemovals])
  const removed = useResource(pendingKernelRemovalsResource, null, undefined)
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
  return <div ref={rootRef} className="machines-removed" data-removed-kernels role="status">
    {removed.data.map(entry => <div key={entry.targetId} className="machines-removed-row" data-removed-kernel={entry.targetId}>
      <span>Removed {entry.kernelName}<small> · {kernelUndoUntilText(entry.undoUntil)}</small></span>
      <ActionControl action="kernel.undo_remove"><ActionButton kind="secondary" aria-label={`Undo Remove ${entry.kernelName}`} onClick={() => { void undo.run(entry) }}>Undo</ActionButton></ActionControl>
    </div>)}
  </div>
})
