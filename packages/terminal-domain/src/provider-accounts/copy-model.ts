// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createStore, type Store } from "../store.js"
import type { KernelId } from "../platform/kernel-link.js"
import type { ProviderAccountPort } from "./types.js"
import { copyProviderAccount, listProviderAccountCopyOffers, offerKey, providerAccountCopyMinimumProtocolVersion, type CopyProgress, type CopyWait, type ProviderAccountCopyOffer } from "./copy.js"
import { copyWording } from "./copy-wording.js"
import { plainKernelFailure } from "../failure/plain-kernel-failure.js"

type CopyStatus = "idle" | "copying" | "waiting" | "copied"

export interface ProviderAccountCopyState {
  /** In the order they were first offered; a new offer is added at the end. */
  readonly offers: readonly { readonly offer: ProviderAccountCopyOffer; readonly status: CopyStatus }[]
}

export type CopyOutcome = { readonly kind: "copied" } | { readonly kind: "busy" } | { readonly kind: "source_locked" } | { readonly kind: "failed"; readonly message: string }

const code = (error: unknown): string | null => error !== null && typeof error === "object" && "code" in error && typeof error.code === "string" ? error.code : null


/** Logins other kernels offer to this one. The source kernel resumes a pending copy after the receiving Vault opens. */
export class ProviderAccountCopyModel {
  readonly state: Store<ProviderAccountCopyState>
  // One operation id per offer, so a retry after the unlock continues the same copy.
  private readonly operations = new Map<string, string>()
  private closed = false
  private readonly lifetime = new AbortController()

  constructor(readonly kernelId: KernelId, private readonly port: ProviderAccountPort, private readonly watch: (kernelId: KernelId, show: (rows: readonly CopyProgress[]) => void) => () => void) {
    this.state = createStore<ProviderAccountCopyState>({ offers: [] })
  }

  /** Offers appear when the kernel can copy; a failed read keeps the last list. */
  async refresh(): Promise<void> {
    if (this.closed || this.port.currentKernelRef() !== this.port.kernelRef) return
    if ((this.port.protocolVersion ?? 0) < providerAccountCopyMinimumProtocolVersion) return
    const offers = await listProviderAccountCopyOffers(this.port)
    if (this.closed || this.port.currentKernelRef() !== this.port.kernelRef) return
    this.state.update(state => {
      const known = new Set<string>()
      for (const entry of state.offers) known.add(offerKey(entry.offer))
      const offersByKey = new Map<string, ProviderAccountCopyOffer>()
      const fresh: ProviderAccountCopyOffer[] = []
      for (const offer of offers) {
        const key = offerKey(offer)
        if (!offersByKey.has(key)) offersByKey.set(key, offer)
        if (!known.has(key)) fresh.push(offer)
      }
      fresh.sort((left, right) => left.source_label.localeCompare(right.source_label) || left.provider.localeCompare(right.provider) || left.label.localeCompare(right.label))
      // A copied login the kernel offers again (its local account was removed) can be copied again.
      const kept: { readonly offer: ProviderAccountCopyOffer; readonly status: CopyStatus }[] = []
      for (const entry of state.offers) {
        const currentOffer = offersByKey.get(offerKey(entry.offer))
        if (currentOffer) {
          kept.push({ offer: currentOffer, status: entry.status === "copied" ? "idle" as const : entry.status })
        } else if (entry.status !== "idle") {
          kept.push(entry)
        }
      }
      for (const offer of fresh) kept.push({ offer, status: "idle" as const })
      return { ...state, offers: kept }
    })
  }

  async copy(offer: ProviderAccountCopyOffer): Promise<CopyOutcome> {
    const key = offerKey(offer)
    if (this.closed || this.status(key) !== "idle") return { kind: "busy" }
    this.set(key, "copying")
    try {
      const operationId = this.operations.get(key) ?? `account-copy-${crypto.randomUUID()}`
      this.operations.set(key, operationId)
      const wait = await copyProviderAccount(this.port, offer, operationId)
      if (wait) {
        this.set(key, "waiting")
        await this.waitForCopy(offer, wait)
      }
      this.operations.delete(key)
      this.set(key, "copied")
      return { kind: "copied" }
    } catch (error) {
      if (code(error) === "provider_account_copy_cancelled") this.operations.delete(key)
      this.set(key, "idle")
      if (code(error) === "provider_account_copy_vault_locked") return { kind: "source_locked" }
      return { kind: "failed", message: copyFailure(error) }
    }
  }

  close(): void { this.closed = true; this.lifetime.abort() }

  private waitForCopy(offer: ProviderAccountCopyOffer, wait: CopyWait): Promise<void> {
    const signal = this.lifetime.signal
    if (signal.aborted) return Promise.reject(Error(copyWording.copyFailed))
    return new Promise((resolve, reject) => {
      let stop: (() => void) | undefined
      let settled = false
      const cancel = () => finish(Error(copyWording.copyFailed))
      const finish = (error?: Error) => {
        if (settled) return
        settled = true
        clearTimeout(timer)
        signal.removeEventListener("abort", cancel)
        queueMicrotask(() => stop?.())
        if (error) reject(error)
        else resolve()
      }
      // The receiving kernel can still be verifying a copy it admitted just before the wait ended.
      const remaining = Math.min(600_000, Math.max(0, wait.expiresAt - Date.now()))
      const timer = setTimeout(cancel, remaining + 95_000)
      signal.addEventListener("abort", cancel, { once: true })
      try {
        stop = this.watch(wait.sourceKernelId as KernelId, rows => {
          const result = rows.find(row => row.operationId === wait.operationId)
          if (result?.kind === "copied" && result.targetKernelId === wait.targetKernelId && result.sourceProfileId === offer.account_profile) finish()
          if (result?.kind === "failed") {
            const message = result.code === "provider_account_copy_cancelled" ? "The Vault unlock request was cancelled or expired." : copyWording.copyFailed
            finish(Object.assign(Error(message), { code: result.code }))
          }
        })
      } catch (error) { finish(error instanceof Error ? error : Error(copyWording.copyFailed)) }
    })
  }

  private status(key: string) { return this.state.get().offers.find(entry => offerKey(entry.offer) === key)?.status ?? "idle" }
  private set(key: string, status: CopyStatus) {
    this.state.update(state => ({ ...state, offers: state.offers.map(entry => offerKey(entry.offer) === key ? { ...entry, status } : entry) }))
  }
}

function copyFailure(error: unknown): string {
  return error instanceof Error && code(error)?.startsWith("provider_account_copy_") ? plainKernelFailure(error.message) : copyWording.copyFailed
}
