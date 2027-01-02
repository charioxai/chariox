// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createStore, type Store } from "../store.js"
import type { KernelId } from "../platform/kernel-link.js"
import { deleteUndoMs } from "../prompt/prompt-service.js"
import type { PendingProviderAccountRemoval, PendingProviderAccountRemovalView, ProviderAccountIdentity, ProviderAccountPort, ProviderAccountProfile, ProviderAccountsState, ProviderLoginStart, ProviderLoginStatus } from "./types.js"
import { chooseProviderAccount, listProviderAccountSnapshot, providerAccountGroups, removeProviderAccount, renameProviderAccount, signInProviderAccount, readProviderAccountLogin, sendProviderAccountLoginInput, sendProviderAccountLoginVaultEntry, cancelProviderAccountLogin, undoRemoveProviderAccount } from "./accounts.js"
import { enrollProviderAccount, type EnrollmentRequest } from "./enrollment.js"
import { providerAccountFailure, ProviderAccountActionError } from "./failure.js"
import { kernelSupportsProviderAccounts } from "@chariox/kernel-transport/provider-account-requests"

/** Kernel-scoped account management; renderers supply only the request port. */
export class ProviderAccountsModel {
  readonly state: Store<ProviderAccountsState>
  private generation = 0
  private closed = false
  private readonly undoDeadlines = new Map<string, number>()

  constructor(readonly kernelId: KernelId, private readonly port: ProviderAccountPort) {
    this.state = createStore<ProviderAccountsState>({ kernelId, phase: "idle", providers: [], pendingRemovals: [], pending: null, error: null })
  }

  async refresh(): Promise<void> {
    this.requireScope()
    const generation = ++this.generation
    this.state.update(state => ({ ...state, phase: "loading", error: null }))
    try {
      const { profiles, pendingRemovals } = await listProviderAccountSnapshot(this.port)
      this.requireScope()
      if (generation !== this.generation) return
      const mappedRemovals = this.mapPendingRemovals(pendingRemovals)
      this.state.update(state => ({ ...state, phase: "ready", providers: providerAccountGroups(this.kernelId, profiles), pendingRemovals: mappedRemovals, error: null }))
    } catch (error) {
      if (!this.closed && generation === this.generation) this.state.update(state => ({ ...state, phase: "failed", error: providerAccountFailure(error, "Could not read the accounts. Try again.") }))
      throw new ProviderAccountActionError(providerAccountFailure(error, "Could not read the accounts. Try again."))
    }
  }

  /** The accounts as the kernel last reported them, remembered or pushed by the kernel resource feed. */
  show(profiles: readonly ProviderAccountProfile[]): void {
    if (this.closed) return
    this.state.update(state => ({ ...state, phase: "ready", providers: providerAccountGroups(this.kernelId, profiles), error: null }))
  }

  /** Local account removals currently inside their Undo window, pushed live by the kernel resource feed. */
  showPendingRemovals(removals: readonly PendingProviderAccountRemoval[]): void {
    if (this.closed) return
    const mapped = this.mapPendingRemovals(removals)
    this.state.update(state => ({ ...state, pendingRemovals: mapped }))
  }

  /** A failed list refresh after add is reported in state.error; the started login stays usable. */
  add(request: EnrollmentRequest): Promise<ProviderLoginStart> {
    return this.run("add", async () => {
      try { return (await enrollProviderAccount(this.port, request)).login }
      finally { if (this.sameScope()) await this.refresh().catch(() => undefined) }
    }, request.label)
  }

  signIn(account: ProviderAccountIdentity, method: string | null = null): Promise<ProviderLoginStart> {
    return this.run("sign-in", () => signInProviderAccount(this.port, account, method))
  }

  /** The chosen account shows at once; the kernel's refusal puts the previous list back and rejects with its reason. */
  choose(account: ProviderAccountIdentity): Promise<void> {
    return this.change("choose", "Default account changed", providers => chooseLocally(providers, account), () => chooseProviderAccount(this.port, account))
  }

  /** The new name shows at once, like `choose`. */
  rename(account: ProviderAccountIdentity, label: string): Promise<void> {
    const name = label.trim()
    if (!name) return Promise.reject(new ProviderAccountActionError("Name the account."))
    return this.change("rename", "Account renamed", providers => renameLocally(providers, account, name), () => renameProviderAccount(this.port, account, name))
  }

  async remove(account: ProviderAccountIdentity): Promise<PendingProviderAccountRemovalView | null> {
    const pending = await this.run("remove", async () => {
      const result = await removeProviderAccount(this.port, account)
      if (!result) return null
      // Count the displayed Undo window from the moment the kernel answered this removal.
      const displayMs = result.undo_display_ms > 0 ? result.undo_display_ms : deleteUndoMs
      const displayUntilMs = Date.now() + displayMs
      this.undoDeadlines.set(result.removal_id, displayUntilMs)
      const view: PendingProviderAccountRemovalView = {
        removalId: result.removal_id,
        provider: result.provider,
        profileId: result.profile_id,
        label: result.label,
        displayMs,
        displayUntilMs,
        finalizeAtMs: result.finalize_at_ms,
      }
      if (!this.closed) {
        this.state.update(state => ({
          ...state,
          providers: removeLocally(state.providers, account),
          pendingRemovals: [...state.pendingRemovals.filter(entry => entry.removalId !== view.removalId), view],
        }))
      }
      return view
    })
    if (pending) {
      // Do not block closing the dialog on ListProviderAccountProfiles (which can wait on stale usage);
      // reconcile in the background while the Undo row is already visible.
      void this.refresh().catch(() => {})
      return pending
    }
    try { await this.refresh() }
    catch { throw new ProviderAccountActionError("Account removed. Reopen Accounts to see the updated list.") }
    return null
  }

  async undoRemove(removalId: string): Promise<void> {
    await this.run("undo-remove", async () => {
      await undoRemoveProviderAccount(this.port, removalId)
      this.undoDeadlines.delete(removalId)
      if (!this.closed) {
        this.state.update(state => ({
          ...state,
          pendingRemovals: state.pendingRemovals.filter(entry => entry.removalId !== removalId),
        }))
      }
    })
    try { await this.refresh() }
    catch { throw new ProviderAccountActionError("Account restored. Reopen Accounts to see the updated list.") }
  }

  async loginStatus(loginId: string): Promise<ProviderLoginStatus> {
    this.requireScope()
    const status = await readProviderAccountLogin(this.port, loginId)
    this.requireScope()
    // The status is the answer; a failed list read is already in state.error.
    if (status.state !== "running") await this.refresh().catch(() => undefined)
    return status
  }

  async loginInput(loginId: string, dataBase64: string): Promise<void> {
    this.requireScope()
    try { await sendProviderAccountLoginInput(this.port, loginId, dataBase64) }
    catch (error) { throw new ProviderAccountActionError(providerAccountFailure(error, "Could not send the code. Try again.")) }
    this.requireScope()
  }

  async loginVaultEntry(loginId: string, credentialId: string): Promise<void> {
    this.requireScope()
    try { await sendProviderAccountLoginVaultEntry(this.port, loginId, credentialId) }
    catch (error) { throw new ProviderAccountActionError(providerAccountFailure(error, "Could not use the Vault entry. Try again.")) }
    this.requireScope()
  }

  async cancelLogin(loginId: string): Promise<ProviderLoginStatus> {
    this.requireScope()
    const status = await cancelProviderAccountLogin(this.port, loginId)
    this.requireScope()
    await this.refresh()
    return status
  }

  close(): void { this.closed = true; this.generation++ }

  /**
   * One change to an account. Only the kernel request holds `pending`; the list is read again afterwards
   * so the person can act again while the kernel's view reconciles.
   */
  private async change(kind: NonNullable<ProviderAccountsState["pending"]>, completed: string, optimistic: ((providers: ProviderAccountsState["providers"]) => ProviderAccountsState["providers"]) | null, request: () => Promise<void>): Promise<void> {
    await this.run(kind, async () => {
      const before = this.state.get().providers
      if (optimistic) this.state.update(state => ({ ...state, providers: optimistic(state.providers) }))
      try { await request() }
      catch (error) {
        if (!this.closed) this.state.update(state => ({ ...state, providers: before }))
        throw error
      }
    })
    try { await this.refresh() }
    catch { throw new ProviderAccountActionError(`${completed}. Reopen Accounts to see the updated list.`) }
  }

  private mapPendingRemovals(removals: readonly PendingProviderAccountRemoval[]): readonly PendingProviderAccountRemovalView[] {
    const now = Date.now()
    const liveIds = new Set(removals.map(entry => entry.removal_id))
    for (const id of [...this.undoDeadlines.keys()]) {
      if (!liveIds.has(id)) this.undoDeadlines.delete(id)
    }
    return removals.map(entry => {
      const displayMs = entry.undo_display_ms > 0 ? entry.undo_display_ms : deleteUndoMs
      let displayUntilMs = this.undoDeadlines.get(entry.removal_id)
      if (displayUntilMs === undefined) {
        const remaining = typeof entry.undo_remaining_ms === "number" && Number.isFinite(entry.undo_remaining_ms)
          ? Math.max(0, Math.min(displayMs, entry.undo_remaining_ms))
          : displayMs
        displayUntilMs = now + remaining
        this.undoDeadlines.set(entry.removal_id, displayUntilMs)
      }
      return {
        removalId: entry.removal_id,
        provider: entry.provider,
        profileId: entry.profile_id,
        label: entry.label,
        displayMs,
        displayUntilMs,
        finalizeAtMs: entry.finalize_at_ms,
      }
    })
  }

  private sameScope(): boolean { return !this.closed && this.port.currentKernelRef() === this.port.kernelRef }
  private requireScope(): void {
    if (this.closed) throw new ProviderAccountActionError("Reopen Accounts to continue.")
    if (!this.sameScope()) throw new ProviderAccountActionError("The connected machine changed. Reopen Accounts to continue.")
    // A kernel that reported no protocol is asked instead: its own refusal says what is missing.
    if (this.port.protocolVersion !== undefined && !kernelSupportsProviderAccounts(this.port.protocolVersion)) throw new ProviderAccountActionError("Update the machine to manage accounts.")
  }
  private async run<T>(kind: NonNullable<ProviderAccountsState["pending"]>, action: () => Promise<T>, label?: string): Promise<T> {
    this.requireScope()
    if (this.state.get().pending) throw new ProviderAccountActionError("Wait for the current account action to finish.")
    this.generation++
    this.state.update(state => ({ ...state, phase: state.phase === "loading" ? state.providers.length ? "ready" : "idle" : state.phase, pending: kind, error: null }))
    try {
      const result = await action()
      this.requireScope()
      return result
    } catch (error) {
      const message = providerAccountFailure(error, kind === "add" ? "Could not add the account. Try again." : kind === "sign-in" ? "Could not start sign-in. Try again." : "Could not update the account. Try again.", label)
      if (!this.closed) this.state.update(state => ({ ...state, error: message }))
      throw new ProviderAccountActionError(message)
    } finally {
      if (!this.closed) this.state.update(state => ({ ...state, pending: null }))
    }
  }
}
function chooseLocally(providers: ProviderAccountsState["providers"], account: ProviderAccountIdentity): ProviderAccountsState["providers"] {
  return providers.map(group => group.provider !== account.provider ? group : { ...group, accounts: [...group.accounts.map(entry => ({ ...entry, chosen: entry.identity.profile_id === account.profile_id }))].sort((left, right) => Number(right.chosen) - Number(left.chosen) || left.identity.label.localeCompare(right.identity.label)) })
}
function renameLocally(providers: ProviderAccountsState["providers"], account: ProviderAccountIdentity, label: string): ProviderAccountsState["providers"] {
  return providers.map(group => group.provider !== account.provider ? group : { ...group, accounts: group.accounts.map(entry => entry.identity.profile_id === account.profile_id ? { ...entry, identity: { ...entry.identity, label } } : entry).sort((left, right) => Number(right.chosen) - Number(left.chosen) || left.identity.label.localeCompare(right.identity.label)) })
}
function removeLocally(providers: ProviderAccountsState["providers"], account: ProviderAccountIdentity): ProviderAccountsState["providers"] {
  return providers
    .map(group => group.provider !== account.provider ? group : { ...group, accounts: group.accounts.filter(entry => entry.identity.profile_id !== account.profile_id) })
    .filter(group => group.accounts.length > 0)
}
