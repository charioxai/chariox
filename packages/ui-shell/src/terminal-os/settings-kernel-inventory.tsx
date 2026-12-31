// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../design-system/ActionButton.js"
import { memo, useEffect, useRef, useState } from "react"
import { kernelManagementGroups, kernelManagementStatus, kernelRemovalActivity, needsUpdate, pendingKernelRemovalsResource, updateThenRestartHint, type KernelId, type OutlineKernel, type PendingKernelRemoval } from "@chariox/terminal-domain"
import { kernelLastSeenText, kernelRemovalIdentityText, kernelRemovalWarning, kernelUndoUntilText, siblingKernelTag } from "../ui/kernel-removal-copy.js"
import { ActionControl } from "./action-control.js"
import { useKeyedAction } from "./data/use-action.js"
import { useResource } from "./data/use-resource.js"
import { KernelRestartButton } from "./kernel-restart-button.js"
import { KernelStatus } from "./kernel-status.js"
import { MachineName } from "./machine-name.js"
import { formatLocaleDateTime } from "./locale-format.js"
import { useMinuteNow } from "./minute-tick.js"
import { Overlay } from "./overlay.js"
import { SETTINGS_COMMAND_EVENT, type SettingsCommandEnvelope } from "./ui-actions/settings-commands.js"
import { useCompact } from "./use-compact.js"
import "./press-styles.js"

export const SettingsKernelLastSeen = memo(function SettingsKernelLastSeen({ kernel, now, tag }: { readonly kernel: OutlineKernel; readonly now: number; readonly tag?: string | null }) {
  const { label, connected } = kernelManagementStatus(kernel)
  const heartbeat = kernel.heartbeatAt ?? null
  if (heartbeat === null && connected) return <small>{[tag, label].filter(Boolean).join(" · ")}</small>
  const moment = heartbeat === null ? undefined : formatLocaleDateTime(heartbeat)
  return <small title={moment}>{[tag, label, kernelLastSeenText(heartbeat, now)].filter(Boolean).join(" · ")}</small>
})

export const SettingsKernelInventory = memo(function SettingsKernelInventory({ kernels, localKernelId, remove, watchRemovals, undo, restart }: {
  readonly kernels: readonly OutlineKernel[]
  /** This client's own same-machine kernel, which cannot be unlinked from itself. */
  readonly localKernelId?: KernelId | null | undefined
  readonly remove: ((id: KernelId) => Promise<void>) | undefined
  readonly watchRemovals?: (() => () => void) | undefined
  readonly undo?: ((removal: PendingKernelRemoval) => Promise<void>) | undefined
  /** Row 551: restart a kernel (a hot reload of it); absent where the page cannot reach kernels. */
  readonly restart?: ((id: KernelId) => Promise<void>) | undefined
}) {
  const root = useRef<HTMLDivElement>(null)
  const compact = useCompact()
  const [showOffline, setShowOffline] = useState(false)
  // The line says what did not happen; Try again is the action itself, and the cause goes to the log.
  const [failure, setFailure] = useState<{ readonly text: string; readonly again: { readonly kind: "remove"; readonly kernel: OutlineKernel } | { readonly kind: "undo"; readonly entry: PendingKernelRemoval } } | null>(null)
  const [confirmation, setConfirmation] = useState<{ kernel: OutlineKernel; warning: string } | null>(null)
  useEffect(() => watchRemovals?.(), [watchRemovals])
  const removed = useResource(pendingKernelRemovalsResource, null, undefined)
  const undoRemoval = useKeyedAction("kernel.undo-remove", (entry: PendingKernelRemoval) => entry.targetId, async entry => {
    setFailure(null)
    try { await undo?.(entry) }
    catch (error) {
      setFailure({ text: `Could not undo removal of ${entry.kernelName}.`, again: { kind: "undo", entry } })
      throw error
    }
  })
  const removal = useKeyedAction("kernel.remove", (kernel: OutlineKernel) => kernel.id, async kernel => {
    setFailure(null)
    try { await remove?.(kernel.id) }
    catch (error) {
      setFailure({ text: `Could not remove ${kernel.name}.`, again: { kind: "remove", kernel } })
      throw error
    }
  })
  const { active, offline } = kernelManagementGroups(kernels)
  const now = useMinuteNow(kernels.length > 0)
  const requestRemove = (kernel: OutlineKernel) => {
    const warning = kernelRemovalWarning(kernel.name, kernelRemovalActivity(kernel, Date.now()), kernel.roomList.state === "ready")
    // A kernel that is connected is always asked about: removing a live kernel is the case that must not happen by mistake.
    if (warning || kernelManagementStatus(kernel).connected) setConfirmation({ kernel, warning: warning ?? `Remove ${kernel.name}?` })
    else void removal.run(kernel)
  }
  useEffect(() => {
    const host = root.current?.closest<HTMLElement>("[data-settings-window]") ?? root.current
    if (!host) return
    // `run` never throws: it answers false when the request failed or the same one is still under way. The agent hears that, as the person sees it.
    const settle = async (envelope: SettingsCommandEnvelope, run: Promise<boolean>, code: string, message: string, done?: Readonly<Record<string, unknown>>) => {
      if (await run) { if (done) envelope.detail = { ...envelope.detail, ...done } }
      else { envelope.code = code; envelope.message = message }
    }
    const listener = (event: Event) => {
      const envelope = (event as CustomEvent<SettingsCommandEnvelope>).detail
      if (envelope.command.kind !== "kernel") return
      const { action, kernelId, confirm } = envelope.command
      if (action === "remove" && remove) {
        const target = kernels.find(kernel => kernel.id === kernelId)
        if (!target) return
        envelope.handled = true
        if (confirm) {
          setConfirmation(null)
          envelope.detail = { action, machine: target.name }
          envelope.pending = settle(envelope, removal.run(target), "kernel_remove_failed", `Could not remove ${target.name}.`, { removed: true })
        } else {
          requestRemove(target)
          envelope.detail = { action, machine: target.name }
        }
      } else if (action === "confirm_remove" && confirmation) {
        envelope.handled = true
        const target = confirmation.kernel
        setConfirmation(null)
        envelope.detail = { action, machine: target.name }
        envelope.pending = settle(envelope, removal.run(target), "kernel_remove_failed", `Could not remove ${target.name}.`, { removed: true })
      } else if (action === "cancel_remove" && confirmation) {
        envelope.handled = true
        const target = confirmation.kernel
        setConfirmation(null)
        envelope.detail = { action, machine: target.name }
      } else if (action === "undo_remove" && undo && removed.state === "data") {
        const entry = kernelId ? removed.data.find(candidate => candidate.targetId === kernelId) : (removed.data.length === 1 ? removed.data[0] : undefined)
        if (!entry) return
        envelope.handled = true
        envelope.detail = { action, machine: entry.kernelName }
        envelope.pending = settle(envelope, undoRemoval.run(entry), "kernel_undo_failed", `Could not undo removal of ${entry.kernelName}.`)
      } else if (action === "retry" && failure) {
        envelope.handled = true
        const again = failure.again
        envelope.detail = { action, kind: again.kind }
        envelope.pending = again.kind === "remove"
          ? settle(envelope, removal.run(again.kernel), "kernel_remove_failed", `Could not remove ${again.kernel.name}.`, { removed: true })
          : settle(envelope, undoRemoval.run(again.entry), "kernel_undo_failed", `Could not undo removal of ${again.entry.kernelName}.`)
      }
    }
    host.addEventListener(SETTINGS_COMMAND_EVENT, listener)
    return () => host.removeEventListener(SETTINGS_COMMAND_EVENT, listener)
  })
  const row = (kernel: OutlineKernel) => {
    const status = kernelManagementStatus(kernel)
    const tag = siblingKernelTag(kernel, kernels)
    return <div key={kernel.id} className="settings-kernel settings-kernel-management-row" data-settings-kernel={kernel.id}>
      <KernelStatus name={kernel.name} connectivity={status.indicator} kernelId={kernel.id} />
      <span className="kernel-choice-name">
        <MachineName name={kernel.name} />
        <SettingsKernelLastSeen kernel={kernel} now={now} tag={tag} />
        {/* A kernel older than this page cannot take the request: say what to do, in the relay's own words. */}
        {needsUpdate(kernel) ? <small data-update-hint>{updateThenRestartHint}</small> : null}
      </span>
      {restart ? <KernelRestartButton kernel={kernel} restart={restart} /> : null}
      {remove && kernel.id !== localKernelId ? <ActionControl action="settings.kernel"><ActionButton kind="danger" aria-label={`Remove ${kernel.name}`} onClick={() => requestRemove(kernel)}>Remove</ActionButton></ActionControl> : null}
    </div>
  }
  return <div ref={root} className="settings-kernel-inventory" data-settings-kernel-inventory>
    {active.map(row)}
    {offline.length > 0 ? <details className="settings-kernel-offline" open={showOffline} onToggle={event => setShowOffline(event.currentTarget.open)}>
      <summary className="settings-window-section">Offline and stale ({offline.length})</summary>
      {showOffline ? <div>{offline.map(row)}</div> : null}
    </details> : null}
    {undo && removed.state === "data" && removed.data.length ? <>
      <div className="settings-window-section">Removed machines</div>
      {removed.data.map(entry => <div key={entry.targetId} className="settings-kernel settings-kernel-management-row">
        <span className="kernel-choice-name"><MachineName name={entry.kernelName} /><small>{kernelUndoUntilText(entry.undoUntil)}</small></span>
        <ActionControl action="settings.kernel"><ActionButton kind="secondary" aria-label={`Undo Remove ${entry.kernelName}`}
          onClick={() => { void undoRemoval.run(entry) }}>Undo Remove</ActionButton></ActionControl>
      </div>)}
    </> : null}
    {confirmation ? <Overlay label="Confirm remove" className="app-popup" layer="app-popup-layer" deferFocus={compact ? "after-transition" : false} onClose={() => setConfirmation(null)}>
      <div className="app-popup-body">
        <p>{confirmation.warning}</p>
        <p>{kernelRemovalIdentityText(confirmation.kernel.id, kernelManagementStatus(confirmation.kernel).connected, confirmation.kernel.heartbeatAt ?? null, Date.now())}</p>
        <div className="dialog-actions">
          <ActionControl action="settings.kernel"><ActionButton kind="secondary" data-action="cancel-remove-kernel" onClick={() => setConfirmation(null)}>Cancel</ActionButton></ActionControl>
          <ActionControl action="settings.kernel"><ActionButton kind="danger" data-solid="true" data-action="confirm-remove-kernel" onClick={() => {
            const kernel = confirmation.kernel
            setConfirmation(null)
            void removal.run(kernel)
          }}>Remove</ActionButton></ActionControl>
        </div>
      </div>
    </Overlay> : null}
    {failure ? <p role="status">{failure.text} <ActionControl action="settings.kernel"><ActionButton kind="secondary" data-action="retry-kernel-action"
      onClick={() => { if (failure.again.kind === "remove") void removal.run(failure.again.kernel); else void undoRemoval.run(failure.again.entry) }}>Try again</ActionButton></ActionControl></p> : null}
  </div>
})
