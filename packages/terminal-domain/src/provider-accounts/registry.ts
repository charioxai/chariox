// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelId, KernelRequest } from "../platform/kernel-link.js"
import type { Navigator } from "../navigator/navigator.js"
import { whenKernelReady } from "../navigator/kernel-action.js"
import type { ProviderAccountsModel } from "./model.js"
import type { ProviderAccountCopyModel } from "./copy-model.js"
import { VaultEntriesModel } from "../vault/entries-model.js"
import { KernelVaultModel, vaultUnlockRefusalFor, type UnlockOutcome } from "./vault-model.js"
import type { ProviderAccountPort } from "./types.js"
import { providerAccountCopiesResource, providerAccountRemovalsResource, providerAccountsResource, vaultEntriesResource, vaultStatusResource } from "../data/vault-and-accounts-resources.js"

/** One account model per kernel, kept for as long as the window is open so that switching kernels shows the last list at once. */
export class ProviderAccountsRegistry {
  private readonly models = new Map<KernelId, ProviderAccountsModel>()
  private readonly copies = new Map<KernelId, ProviderAccountCopyModel>()
  private readonly entries = new Map<KernelId, VaultEntriesModel>()
  private readonly vaults = new Map<KernelId, KernelVaultModel>()

  /** The kernel resource feed watches behind the models, ended with the registry. */
  private readonly watches: (() => void)[] = []

  constructor(private readonly source: Pick<Navigator, "kernels" | "requestKernel" | "relayPublicKey" | "watchKernelResource">) {}

  // Account views supply their constructors from the lazy chunk, keeping a cold Room small.
  forKernel(kernelId: KernelId, Model: typeof ProviderAccountsModel): ProviderAccountsModel {
    const known = this.models.get(kernelId)
    if (known) return known
    const model = new Model(kernelId, this.portFor(kernelId))
    this.models.set(kernelId, model)
    this.watches.push(this.source.watchKernelResource(kernelId, providerAccountsResource, undefined, {}, profiles => model.show(profiles)))
    this.watches.push(this.source.watchKernelResource(kernelId, providerAccountRemovalsResource, undefined, {}, removals => model.showPendingRemovals(removals)))
    return model
  }

  /** The logins other kernels offer to this one. */
  copiesForKernel(kernelId: KernelId, Model: typeof ProviderAccountCopyModel): ProviderAccountCopyModel {
    const known = this.copies.get(kernelId)
    if (known) return known
    const model = new Model(kernelId, this.portFor(kernelId), (source, show) => this.source.watchKernelResource(source, providerAccountCopiesResource, undefined, {}, show))
    this.copies.set(kernelId, model)
    return model
  }

  /** The kernel's Vault: whether it is locked, and the unlock. */
  vaultForKernel(kernelId: KernelId): KernelVaultModel {
    const known = this.vaults.get(kernelId)
    if (known) return known
    const model = new KernelVaultModel(kernelId, this.portFor(kernelId))
    this.vaults.set(kernelId, model)
    this.watches.push(this.source.watchKernelResource(kernelId, vaultStatusResource, undefined, {}, status => model.show(status)))
    return model
  }

  /** Gives `target` a Vault that opens with the passphrase of the open Vault on `source`: the key is sealed there for the target's relay key, and the target creates its own. */
  async createVaultLike(source: KernelId, target: KernelId, machine: string): Promise<UnlockOutcome> {
    try {
      const seed = await this.vaultForKernel(source).seal(target, await this.source.relayPublicKey(target))
      return await this.vaultForKernel(target).createFromSeed(seed, machine)
    } catch (error) { return { ok: false, message: vaultUnlockRefusalFor(error, machine) } }
  }

  /** The current, value-free Vault entries for this kernel. */
  entriesForKernel(kernelId: KernelId): VaultEntriesModel {
    const known = this.entries.get(kernelId)
    if (known) return known
    const model = new VaultEntriesModel(this.portFor(kernelId))
    this.entries.set(kernelId, model)
    this.watches.push(this.source.watchKernelResource(kernelId, vaultEntriesResource, undefined, {}, entries => model.show(entries)))
    return model
  }

  private portFor(kernelId: KernelId): ProviderAccountPort {
    const { source } = this
    return {
      kernelRef: kernelId,
      currentKernelRef: () => kernelId,
      send: request => source.requestKernel(kernelId, request as KernelRequest),
      whenReady: options => whenKernelReady(source.kernels, kernelId, options),
      get protocolVersion() {
        const link = source.kernels.get().byId[kernelId]?.link
        return link?.state === "ready" ? link.protocol ?? undefined : undefined
      },
    }
  }

  close(): void {
    for (const stop of this.watches.splice(0)) stop()
    for (const model of this.models.values()) model.close()
    for (const model of this.copies.values()) model.close()
    this.models.clear()
    this.copies.clear()
    this.vaults.clear()
    for (const model of this.entries.values()) model.close()
    this.entries.clear()
  }
}
