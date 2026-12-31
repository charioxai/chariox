// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The shared "Apply to all machines" action of a machine setting's row. The row calls `offer()` right after the person changed the value; the
// button then shows until it is used, and sends that value once to every other machine where the setting exists (`appliesOn`). The others are
// skipped. A failure keeps the action available for the machines that missed the change.
import { ActionButton } from "../design-system/ActionButton.js"
import { useCallback, useRef, useState, type ReactNode } from "react"
import { applyToMachines, type KernelId, type OutlineKernel } from "@chariox/terminal-domain"
import { reportUiError } from "./ui-error.js"
import { useSelectedMachine } from "./selected-machine.js"
import "./press-styles.js"

export function useApplyToAllMachines({ setting, kernels, appliesOn, apply }: {
  /** What the row sets, in the person's words ("volume"): the action reads "Apply volume to all machines". */
  readonly setting: string
  readonly kernels: readonly Pick<OutlineKernel, "id" | "connectivity" | "name">[]
  /** Whether the setting can exist on that machine (its capability or hardware area is there). */
  readonly appliesOn: (kernel: KernelId) => boolean
  /** Sends the row's current value to that machine. */
  readonly apply: (kernel: KernelId) => Promise<void>
}): { readonly offer: () => void; readonly control: ReactNode } {
  const selected = useSelectedMachine().kernel
  const [offered, setOffered] = useState(false)
  const [missed, setMissed] = useState<readonly KernelId[]>([])
  const [busy, setBusy] = useState(false)
  const latest = useRef({ kernels, appliesOn, apply, except: selected?.id ?? null })
  latest.current = { kernels, appliesOn, apply, except: selected?.id ?? null }
  const offer = useCallback(() => { setMissed([]); setOffered(true) }, [])
  const run = async () => {
    if (busy) return
    setBusy(true)
    const { kernels: all, appliesOn: applies, apply: send, except } = latest.current
    const targets = missed.length ? all.filter(machine => missed.includes(machine.id)) : all
    const outcomes = await applyToMachines(targets, except, applies, send)
    const failed: KernelId[] = []
    for (const outcome of outcomes) {
      if (outcome.state !== "failed") continue
      failed.push(outcome.kernel)
      const name = all.find(machine => machine.id === outcome.kernel)?.name ?? outcome.kernel
      const reason = outcome.error instanceof Error ? outcome.error.message : String(outcome.error)
      reportUiError("apply-to-all-machines", new Error(`${name}: ${reason}`))
    }
    setMissed(failed)
    setBusy(false)
    setOffered(failed.length > 0)
  }
  // The shared secondary button, right-aligned under the row it applies to.
  const control = offered
    ? <div className="apply-to-all-machines-row" data-apply-to-all-slot>
        {missed.length > 0 && <span role="status">Not applied to {missed.length} {missed.length === 1 ? "machine" : "machines"}</span>}
        <ActionButton kind="secondary" className="apply-to-all-machines" data-action="apply-to-all-machines" disabled={busy} onClick={() => { void run() }}>{missed.length ? "Try again" : `Apply ${setting} to all machines`}</ActionButton>
      </div>
    : null
  return { offer, control }
}
