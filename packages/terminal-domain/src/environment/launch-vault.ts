// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Vault of a new machine: the new machine gets its own, either with the passphrase of the kernel the Project is on or with one typed for it.
// The kernels seal and write the key themselves; this page only carries the sealed answer from one to the other.
import type { KernelLink } from "../platform/kernel-link.js"
import { refusedByKernel } from "../platform/kernel-link.js"
import { credentialVaultUnlockState, unlockCredentialVault, type CredentialVaultUnlockState } from "../provider-accounts/copy.js"
import { createCredentialVault, sealCredentialVaultKey } from "../provider-accounts/creation.js"

/** What the new machine's Vault opens with. */
export type LaunchVault = { readonly kind: "reuse" } | { readonly kind: "passphrase"; readonly passphrase: string }

/** The launch cannot continue; the message says what happened and is meant to be shown as it is. */
export class LaunchVaultFailed extends Error {}

/** The source kernel keeps its Vault in volatile memory (`process_memory`): it has no passphrase and cannot seal its key. */
export const volatileVaultRefusal = (error: unknown): boolean => refusedByKernel(error) && (error as { readonly code?: unknown }).code === "vault_not_chariox_encrypted"

type Port = Pick<KernelLink, "send">

/** A launch opens a locked Vault for the kernel's default unlock duration, as a popup that needs the Vault open. */
async function unlockForLaunch(port: Port, passphrase: string, state: CredentialVaultUnlockState): Promise<void> {
  await unlockCredentialVault(port, passphrase, state.options.default, "settings")
}

/** Before a machine is created: the kernel it copies or sends the Project from has its Vault open, as the copy and the Environment export it; the typed passphrase opens it. A volatile Vault has no passphrase and cannot be locked. */
export async function openSourceVault(source: Port, sourceName: string, sourcePassphrase: string | undefined, options?: { readonly allowUncreated?: boolean }): Promise<{ readonly volatile: boolean }> {
  const state = await credentialVaultUnlockState(source)
  if (state.volatile) return { volatile: true }
  if (options?.allowUncreated && state.awaitingPassphrase) return { volatile: false }
  if (!state.locked) return { volatile: false }
  if (!sourcePassphrase) throw new LaunchVaultFailed(`The Vault on ${sourceName} is locked. Enter its passphrase to launch.`)
  await unlockForLaunch(source, sourcePassphrase, state)
  return { volatile: false }
}

/** On the new machine, before the Project is sent: its Vault exists and is open. Returns false when the source Vault is volatile (not sealable), so the launch skips target Vault creation and carries on. `onDispatch` pins the origin before sending, even if the answer is lost. */
export async function createTargetVault(ports: { readonly source: Port; readonly target: Port }, vault: LaunchVault, target: { readonly kernelId: string; readonly relayPublicKey: string }, onDispatch: () => void): Promise<boolean> {
  if (vault.kind === "passphrase") {
    onDispatch()
    await createCredentialVault(ports.target, { kind: "passphrase", passphrase: vault.passphrase })
    return true
  }
  let seed: unknown
  try { seed = await sealCredentialVaultKey(ports.source, target.kernelId, target.relayPublicKey) }
  catch (error) {
    if (volatileVaultRefusal(error)) return false
    throw error
  }
  onDispatch()
  await createCredentialVault(ports.target, { kind: "seed", seed })
  return true
}

/** After a creation whose answer was lost: whether the new machine did create the Vault. A kernel never replaces a Vault, so repeating the creation could only be refused. A typed passphrase proves the Vault is the one asked for; a reused Vault can also be reopened with the source passphrase after a restart. */
export async function targetVaultCreated(target: Port, vault: LaunchVault, sourcePassphrase?: string): Promise<boolean> {
  if (vault.kind === "reuse") {
    const state = await credentialVaultUnlockState(target)
    if (!state.locked) return true
    if (!sourcePassphrase) throw new LaunchVaultFailed("The Vault on the new machine is locked. Enter its passphrase to launch.")
    try { await unlockForLaunch(target, sourcePassphrase, state) }
    catch (error) {
      if (!refusedByKernel(error)) throw error
      if ((error as { readonly code?: unknown }).code === "vault_awaiting_passphrase") return false
      throw new LaunchVaultFailed("The Vault on the new machine could not be opened. Check its passphrase and launch again.")
    }
    return true
  }
  try {
    await unlockForLaunch(target, vault.passphrase, await credentialVaultUnlockState(target))
    return true
  } catch (error) {
    if (refusedByKernel(error)) return false
    throw error
  }
}

/** The kernel a request was sent to is not on the relay yet: a machine that was just started reports itself ready a moment before it connects. */
export const kernelNotOnRelayYet = (error: unknown): boolean => error instanceof Error && /not connected to relay/i.test(error.message)
