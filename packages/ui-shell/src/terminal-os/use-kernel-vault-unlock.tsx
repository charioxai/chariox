// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The one place that asks for the passphrase of a machine's Vault: the Vault window, Settings and the Copy dialog open the same popup through it.
import { useEffect, useId, useLayoutEffect, useRef, useState, useSyncExternalStore, type ReactNode } from "react"
import { reportUiError } from "./ui-error.js"
import { VaultUnlockPopup, type VaultCreation } from "./vault-unlock-popup.js"
import { type KernelId, type ProviderAccountsRegistry, type VaultUnlockSurface } from "@chariox/terminal-domain"

type Machine = { readonly id: KernelId; readonly name: string }
const EMPTY_MACHINES: readonly Machine[] = []
const noopSubscribe = () => () => {}

/** The other machines whose Vault is open, in the order given: each can lend its passphrase to a machine that has no Vault. Read only while `watching`. */
export function useOpenVaults(vaults: Pick<ProviderAccountsRegistry, "vaultForKernel">, machines: readonly Machine[], watching: boolean): readonly Machine[] {
  const [, changed] = useState(0)
  const ids = watching ? machines.map(machine => machine.id).join("\n") : ""
  useEffect(() => {
    if (!watching) return
    const stops = ids.split("\n").filter(Boolean).map(id => {
      const model = vaults.vaultForKernel(id as KernelId)
      void model.refresh().catch(() => undefined)
      return model.state.subscribe(() => changed(value => value + 1))
    })
    return () => { for (const stop of stops) stop() }
  }, [vaults, ids, watching])
  return watching ? machines.filter(machine => { const state = vaults.vaultForKernel(machine.id).state.get(); return state.locked === false && !state.volatile }) : EMPTY_MACHINES
}

/**
 * `ask` opens the popup for `kernel` at once when the Vault was last known locked, and reads its status again, since that lock may have been undone by another client: a Vault found unlocked closes the popup and tells the caller, which may still show it locked. With no status known it is read first.
 * A status read that answers after the surface is gone, or after it moved to another kernel, changes nothing.
 * A retained phone window releases its request when it leaves the foreground.
 * Surfaces of one kernel share the model: only the one that asked draws the popup, and it goes with that surface.
 * A machine with no Vault gets the creation form; `others` are the machines that can lend it their passphrase.
 */
export function useKernelVaultUnlock(vaults: Pick<ProviderAccountsRegistry, "vaultForKernel" | "createVaultLike">, kernel: Machine, surface: VaultUnlockSurface, unlocked?: () => void, others: readonly Machine[] = [], active = true): { readonly ask: () => Promise<void>; readonly popup: ReactNode } {
  const model = vaults.vaultForKernel(kernel.id)
  const me = useId()
  // Subscribe only to this surface's active prompt state so background Vault refreshes never re-render idle surfaces.
  const activePrompt = useSyncExternalStore(
    active ? model.state.subscribe : noopSubscribe,
    () => {
      if (!active) return null
      const state = model.state.get()
      return state.asking === me ? state : null
    },
  )
  const locked = activePrompt?.locked ?? null
  const options = activePrompt?.options ?? null
  const awaitingPassphrase = activePrompt?.awaitingPassphrase ?? false
  const lifetime = useRef<object | null>(null)
  const machine = kernel.name
  const lenders = useOpenVaults(vaults, awaitingPassphrase ? others.filter(other => other.id !== kernel.id) : EMPTY_MACHINES, awaitingPassphrase)
  useLayoutEffect(() => {
    if (!active) return
    lifetime.current = {}
    let wasMine = model.state.get().asking === me
    const stop = model.state.subscribe(() => {
      const asking = model.state.get().asking
      // Success clears the asker too; only losing the popup while still locked ends its continuation.
      if (wasMine && asking !== me && model.state.get().locked !== false) lifetime.current = {}
      wasMine = asking === me
    })
    return () => { stop(); lifetime.current = null; model.release(me) }
  }, [model, me, surface, active])
  const ask = async (): Promise<void> => {
    if (!lifetime.current) return
    const mine = lifetime.current = {}
    // What the machine last said is on screen at once; the read behind it only corrects it.
    const known = model.state.get(), shown = known.locked === true && known.options !== null && known.options !== undefined
    if (shown) model.ask(me)
    await model.refresh().then(() => {
      if (lifetime.current !== mine) return
      if (model.state.get().locked === false) { model.release(me); unlocked?.() }
      else if (!shown) model.ask(me)
    }, error => reportUiError("vault.unlock", error))
  }
  const done = async <T extends { readonly ok: boolean }>(work: Promise<T>): Promise<T> => {
    // The kernel may finish its operation; only the still-open surface may continue.
    const mine = lifetime.current
    const outcome = await work
    if (outcome.ok && mine && lifetime.current === mine) unlocked?.()
    return outcome
  }
  const creation: VaultCreation | undefined = awaitingPassphrase ? {
    create: passphrase => done(model.create(passphrase, machine)),
    sources: lenders.map(lender => ({ machine: lender.name, use: () => done(vaults.createVaultLike(lender.id, kernel.id, machine)) })),
  } : undefined
  // A completed popup may still close after another surface or request took ownership.
  const popupLifetime = lifetime.current
  const popup = activePrompt && locked && options
    ? <VaultUnlockPopup machine={machine} options={options} onClose={() => { if (!popupLifetime || lifetime.current !== popupLifetime) return; lifetime.current = {}; model.dismiss() }} {...(creation ? { creation } : {})} submit={(passphrase, duration) => done(model.unlock(passphrase, duration, surface, machine))} /> : null
  return { ask, popup }
}
