// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { VaultChange } from "../vault/entries-model.js"
import { lockCredentialVaultRequest } from "@chariox/kernel-transport/extension-requests"
import { createStore, type Store } from "../store.js"
import type { KernelId } from "../platform/kernel-link.js"
import type { ProviderAccountPort } from "./types.js"
import { credentialVaultUnlockMinimumProtocolVersion, credentialVaultUnlockState, setCredentialVaultUnlockAtStart, unlockCredentialVault, type CopyUnlockRequest, type CredentialVaultUnlockState } from "./copy.js"
import { createCredentialVault, sealCredentialVaultKey, type VaultSeed } from "./creation.js"
import type { VaultUnlockDuration, VaultUnlockOptions, VaultUnlockSurface } from "../vault/unlock-duration.js"
import { vaultUnlockRefusal } from "./copy-wording.js"
import { plainKernelFailure } from "../failure/plain-kernel-failure.js"

export type UnlockOutcome = { readonly ok: true; readonly current: boolean } | { readonly ok: false; readonly message: string }

/** The sentence for an unlock the kernel refused, from its public error. */
export const vaultUnlockRefusalFor = (error: unknown, kernel: string): string => {
  const code = error !== null && typeof error === "object" && "code" in error && typeof error.code === "string" ? error.code : null
  return vaultUnlockRefusal(code, error instanceof Error ? plainKernelFailure(error.message) : "", kernel)
}

/**
 * `locked` is null until the kernel has answered, or when the kernel cannot unlock a Vault for a client; `options` are the unlock durations the kernel offers, null until then.
 * `expiresAt` is when an open unlock ends (null while locked, and for an unlock that lasts until the kernel stops).
 * `awaitingPassphrase` is a kernel with no Vault yet: its owner creates it with a passphrase of their own or one sealed from another machine.
 * `asking` is the passphrase popup, owned by the window that asked (null when closed), so windows of one kernel show it once; `offered` says the person has been asked since the Vault last locked, so a window that mounts again does not ask again.
 */
export interface KernelVaultState { readonly copyUnlockRequests: readonly CopyUnlockRequest[]; readonly locked: boolean | null; readonly options: VaultUnlockOptions | null; readonly asking: string | null; readonly offered: boolean; readonly expiresAt: number | null; readonly singleUse: boolean; readonly awaitingPassphrase: boolean; readonly lockable?: boolean; readonly volatile: boolean; readonly unlockAtStart?: boolean }

/** One kernel's Vault as the person sees it: locked or not, and the unlock that needs no session. */
export class KernelVaultModel {
  readonly state: Store<KernelVaultState> = createStore<KernelVaultState>({ copyUnlockRequests: [], locked: null, options: null, asking: null, offered: false, expiresAt: null, singleUse: false, awaitingPassphrase: false, volatile: false, unlockAtStart: false })

  constructor(readonly kernelId: KernelId, private readonly port: ProviderAccountPort) {}

  /** A failed read keeps the last known state and throws for the caller to retry. */
  async refresh(): Promise<void> {
    if ((this.port.protocolVersion ?? 0) < credentialVaultUnlockMinimumProtocolVersion) return
    this.show(await credentialVaultUnlockState(this.port))
  }

  /** The Vault as the kernel last reported it, remembered or pushed by the kernel resource feed. */
  show({ locked, options, expiresAt, singleUse, awaitingPassphrase, lockable, volatile = false, copyUnlockRequests = [], unlockAtStart = false }: CredentialVaultUnlockState): void {
    this.state.update(state => ({ ...state, locked, options, expiresAt, singleUse, awaitingPassphrase, lockable: !volatile && lockable !== false, volatile, copyUnlockRequests, unlockAtStart: !volatile && unlockAtStart === true, ...(locked ? {} : { asking: null, offered: false }) }))
  }

  /** The durations an unlock offers, from the kernel when no window has read them yet; a failed read throws. */
  async unlockOptions(): Promise<VaultUnlockOptions> {
    if (!this.state.get().options) await this.refresh()
    const options = this.state.get().options
    if (!options) throw Error("This machine cannot unlock its Vault from here.")
    return options
  }

  /** The window opened or the person asked: the popup opens, owned by `requester` (the latest window to ask). */
  ask(requester: string): void { this.state.update(state => state.locked ? { ...state, asking: requester, offered: true } : state) }

  /** Esc or a click outside. */
  dismiss(): void { this.state.update(state => ({ ...state, asking: null })) }

  /** The window that asked is gone; a popup another window asked for stays. */
  release(requester: string): void { this.state.update(state => state.asking === requester ? { ...state, asking: null } : state) }

  /** Sent when the link is up, at most once; a kernel out of reach fails with its reason and the lock is not sent later. `onSlow` says the wait passed two seconds. */
  async lock(options: { readonly onSlow?: () => void } = {}): Promise<VaultChange> {
    try { await this.port.whenReady?.(options) } catch (error) { return { ok: false, message: error instanceof Error ? error.message : String(error) } }
    try {
      const response = await this.port.send(lockCredentialVaultRequest())
      const locked = response.CredentialVaultLocked as { status?: { unlocked?: unknown } } | undefined
      if (locked?.status?.unlocked !== false) throw Error("The machine did not confirm the lock")
      this.state.update(state => ({ ...state, locked: true, asking: null, offered: false, expiresAt: null, singleUse: false, unlockAtStart: false }))
      return { ok: true }
    } catch { return { ok: false, message: "The Vault could not be locked. Try again." } }
  }

  /** Enables or disables machine-sealed unlock-at-kernel-start for this machine's Vault. */
  async setUnlockAtStart(enabled: boolean, options: { readonly onSlow?: () => void } = {}): Promise<VaultChange> {
    try { await this.port.whenReady?.(options) } catch (error) { return { ok: false, message: error instanceof Error ? error.message : String(error) } }
    try {
      const { unlocked, unlockAtStart } = await setCredentialVaultUnlockAtStart(this.port, enabled)
      this.state.update(state => ({ ...state, locked: !unlocked, unlockAtStart }))
      return { ok: true }
    } catch (error) {
      return { ok: false, message: error instanceof Error ? plainKernelFailure(error.message) : "Could not update unlock at machine start." }
    }
  }

  async cancelCopyUnlock(interactionId: string, options: { readonly onSlow?: () => void } = {}): Promise<VaultChange> {
    try { await this.port.whenReady?.(options) } catch (error) { return { ok: false, message: error instanceof Error ? error.message : String(error) } }
    try {
      const reply = await this.port.send({ AnswerUserDomainInteraction: { interaction_id: interactionId, choice_id: "cancel" } })
      if (!("UserDomainInteractionAnswered" in reply)) throw Error("The machine did not confirm the cancellation.")
      this.state.update(state => ({ ...state, copyUnlockRequests: state.copyUnlockRequests.filter(request => request.interactionId !== interactionId) }))
      return { ok: true }
    } catch { return { ok: false, message: "The Vault unlock request could not be cancelled. Try again." } }
  }

  /** The passphrase lives only in this call: it is sent once and kept nowhere. */
  async unlock(passphrase: string, duration: VaultUnlockDuration, surface: VaultUnlockSurface, kernelName: string): Promise<UnlockOutcome> {
    try {
      const { expiresAt, singleUse, unlockAtStart } = await unlockCredentialVault(this.port, passphrase, duration, surface)
      this.state.update(state => ({ ...state, locked: false, asking: null, offered: false, expiresAt, singleUse, unlockAtStart }))
      return { ok: true, current: true }
    } catch (error) {
      return { ok: false, message: vaultUnlockRefusalFor(error, kernelName) }
    }
  }

  /** The kernel has no Vault: it gets one that opens with this passphrase, and stays open for the owner's lease. */
  async create(passphrase: string, machine: string): Promise<UnlockOutcome> {
    return this.created(createCredentialVault(this.port, { kind: "passphrase", passphrase }), machine)
  }

  /** The kernel has no Vault: it gets one that opens with the passphrase of the Vault another machine sealed for it. */
  async createFromSeed(seed: VaultSeed, machine: string): Promise<UnlockOutcome> {
    return this.created(createCredentialVault(this.port, { kind: "seed", seed }), machine)
  }

  /** Seals the key of this kernel's open Vault to a machine that has none; a locked Vault answers `vault_locked`. */
  seal(targetKernelId: KernelId, targetPublicKey: string): Promise<VaultSeed> { return sealCredentialVaultKey(this.port, targetKernelId, targetPublicKey) }

  private async created(creation: Promise<void>, machine: string): Promise<UnlockOutcome> {
    try {
      await creation
      await this.refresh()
      this.state.update(state => ({ ...state, asking: null, offered: false }))
      return { ok: true, current: true }
    } catch (error) {
      return { ok: false, message: vaultUnlockRefusalFor(error, machine) }
    }
  }
}
