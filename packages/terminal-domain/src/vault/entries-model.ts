// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { vaultUseBinding } from "./use-binding.js"
import { createStore } from "../store.js"
import { listCredentialsRequest } from "@chariox/kernel-transport/extension-requests"
import type { ProviderAccountRequestPort } from "../provider-accounts/types.js"
import { vaultEntries, type VaultEntry } from "./entries.js"

import { paymentCardRefusal } from "./payment-card.js"
import { ownerVaultRequest, ownerVaultResult, type NewVaultSecret, type VaultActivity, type VaultKindUse } from "./owner-requests.js"

export type VaultChange = { readonly ok: true } | { readonly ok: false; readonly message: string }
/** Why a reveal gave no value: the Vault is locked, the kernel refused the person, or the kernel did not answer (not connected, reconnecting, no reply). */
export type VaultRevealFailure =
  | { readonly ok: false; readonly reason: "locked" | "unconfirmed"; readonly error: unknown }
  | { readonly ok: false; readonly reason: "refused"; readonly message: string; readonly error: unknown }
export interface VaultEntriesState { readonly entries: readonly VaultEntry[]; readonly received: boolean; readonly busy: string | null }

/** One kernel's inventory, shared by every Vault window. Polling never displaces a row or an owner's action result. */
export class VaultEntriesModel {
  readonly state = createStore<VaultEntriesState>({ entries: [], received: false, busy: null })
  private reading: Promise<void> | null = null
  private readingRevision = -1
  private revision = 0
  private closed = false

  constructor(private readonly port: ProviderAccountRequestPort) {}

  refresh(): Promise<void> {
    if (this.closed) return Promise.resolve()
    if (this.reading && this.readingRevision === this.revision) return this.reading
    const revision = this.revision
    const read = async () => {
      const incoming = [...vaultEntries(await this.port.send(listCredentialsRequest()))].sort((a, b) => (a.createdAt ?? 0) - (b.createdAt ?? 0))
      if (revision !== this.revision) return
      this.show(incoming)
    }
    const reading = read().finally(() => { if (this.reading === reading) this.reading = null })
    this.reading = reading
    this.readingRevision = revision
    return reading
  }

  /** The entries as the kernel last reported them, remembered or pushed by the kernel resource feed: shown ones keep their place. */
  show(incoming: readonly VaultEntry[]): void {
    if (this.closed) return
    this.state.update(state => {
      const remaining = new Map<string, VaultEntry>()
      for (let i = 0; i < incoming.length; i += 1) {
        const entry = incoming[i]!
        remaining.set(entry.id, entry)
      }
      const entries: VaultEntry[] = []
      const existing = state.entries
      for (let i = 0; i < existing.length; i += 1) {
        const entryId = existing[i]!.id
        const next = remaining.get(entryId)
        if (next !== undefined) {
          remaining.delete(entryId)
          entries.push(next)
        }
      }
      for (const entry of remaining.values()) entries.push(entry)
      return { ...state, entries, received: true }
    })
  }

  async create(secret: NewVaultSecret): Promise<VaultChange & { readonly id?: string }> {
    let id: string | undefined
    try { vaultUseBinding(secret.kind, secret.usage, secret.variable) } catch (error) { return { ok: false, message: error instanceof Error ? error.message : "Enter one exact use." } }
    const outcome = await this.change("new", async () => {
      const { name, kind, usage, variable } = secret
      const use_binding = vaultUseBinding(kind, usage, variable)
      const response = await this.port.send(ownerVaultRequest(secret.generate ? { action: "generate", name, kind, use_binding } : { action: "create", name, kind, use_binding, value: secret.value }))
      const result = ownerVaultResult(response, "saved")
      if (typeof result.id !== "string" || !result.id) throw Error("Unconfirmed creation")
      id = result.id
    }, error => paymentCardRefusal(error) ?? changeFailure(error, "save the secret"))
    return { ...outcome, ...(outcome.ok && id ? { id } : {}) }
  }

  async replace(id: string, value: string): Promise<VaultChange> {
    if (!value) return { ok: false, message: "Enter a replacement value." }
    return this.change(id, async () => {
      const result = ownerVaultResult(await this.port.send(ownerVaultRequest({ action: "replace", id, value })), "saved")
      if (result.id !== id) throw Error("Unconfirmed replacement")
    }, error => changeFailure(error, "replace the value"))
  }

  /** A new entry in the place, and under the id, of one the machine cannot read; its old file is set aside there. */
  async replaceUnreadable(id: string, secret: NewVaultSecret): Promise<VaultChange> {
    const { name, kind, usage, variable } = secret
    let use_binding: ReturnType<typeof vaultUseBinding>
    try { use_binding = vaultUseBinding(kind, usage, variable) } catch (error) { return { ok: false, message: error instanceof Error ? error.message : "Enter one exact use." } }
    return this.change(id, async () => {
      const result = ownerVaultResult(await this.port.send(ownerVaultRequest({ action: "replace_unreadable", id, name, kind, use_binding, ...(secret.generate ? {} : { value: secret.value }) })), "saved")
      if (result.id !== id) throw Error("Unconfirmed replacement")
    }, error => paymentCardRefusal(error) ?? signInRefusal(error) ?? changeFailure(error, "replace the secret"))
  }

  /** Changes the entry's Kind and Use in place: the kernel keeps its id and value and answers a value that cannot serve the new Kind with the reason. */
  async update(id: string, change: VaultKindUse): Promise<VaultChange> {
    let use_binding
    try { use_binding = vaultUseBinding(change.kind, change.usage, change.variable) } catch (error) { return { ok: false, message: error instanceof Error ? error.message : "Enter one exact use." } }
    return this.change(id, async () => {
      const result = ownerVaultResult(await this.port.send(ownerVaultRequest({ action: "update", id, kind: change.kind, use_binding })), "saved")
      if (result.id !== id) throw Error("Unconfirmed change")
    }, error => kindChangeRefusal(error) ?? changeFailure(error, "change the Kind and Use"))
  }

  async delete(id: string): Promise<VaultChange> {
    return this.change(id, async () => {
      const result = ownerVaultResult(await this.port.send(ownerVaultRequest({ action: "delete", id })), "deleted")
      if (result.id !== id) throw Error("Unconfirmed deletion")
      if (!this.closed) {
        this.state.update(state => {
          const existing = state.entries
          let found = false
          for (let i = 0; i < existing.length; i += 1) {
            if (existing[i]!.id === id) { found = true; break }
          }
          if (!found) return state
          const entries: VaultEntry[] = []
          for (let i = 0; i < existing.length; i += 1) {
            const candidate = existing[i]!
            if (candidate.id !== id) entries.push(candidate)
          }
          return { ...state, entries }
        })
      }
    }, error => changeFailure(error, "delete the secret"))
  }

  async activity(id: string): Promise<readonly VaultActivity[]> {
    await this.port.whenReady?.()
    const result = ownerVaultResult(await this.port.send(ownerVaultRequest({ action: "activity", id })), "activity")
    if (result.id !== id || !Array.isArray(result.events)) throw Error("Unconfirmed Activity")
    const rawEvents = result.events
    const out: VaultActivity[] = new Array(rawEvents.length)
    for (let i = 0; i < rawEvents.length; i += 1) {
      const value = rawEvents[i]
      if (!value || typeof value !== "object" || typeof value.at_ms !== "number" || !Number.isFinite(value.at_ms) || value.at_ms < 0 || value.at_ms > 8640000000000000 || typeof value.event !== "string") throw Error("Invalid Activity")
      out[i] = { at: value.at_ms, event: value.event }
    }
    return out
  }

  /** The caller owns this short-lived value; it never enters shared state. A failure says what the person can do next, never the wording of the transport. */
  async reveal(id: string): Promise<{ readonly ok: true; readonly value: string; readonly username?: string } | VaultRevealFailure> {
    try {
      await this.port.whenReady?.()
      const result = ownerVaultResult(await this.port.send(ownerVaultRequest({ action: "reveal", id })), "revealed")
      if (result.id !== id || typeof result.value !== "string") throw Error("Unconfirmed reveal")
      const username = typeof result.username === "string" && result.username.length > 0 ? result.username : undefined
      return username !== undefined ? { ok: true, value: result.value, username } : { ok: true, value: result.value }
    } catch (error) {
      const code = errorCode(error)
      if (code === "vault_locked") return { ok: false, reason: "locked", error }
      if (code === "vault_change_owner_only" || code === "vault_owner_only" || code === "vault_unlock_owner_only") return { ok: false, reason: "refused", message: "Only the owner of this machine can open its Vault values.", error }
      return { ok: false, reason: "unconfirmed", error }
    }
  }

  private async change(id: string, action: () => Promise<void>, failure: (error: unknown) => string): Promise<VaultChange> {
    if (this.closed) return { ok: false, message: "This Vault window has closed. Open it again." }
    if (this.state.get().busy) return { ok: false, message: "Another Vault change is still running." }
    this.revision++
    this.state.update(state => ({ ...state, busy: id }))
    try {
      try { await this.port.whenReady?.() } catch (error) { return { ok: false, message: error instanceof Error ? error.message : String(error) } }
      await action()
      return { ok: true }
    }
    catch (error) { return { ok: false, message: failure(error) } }
    finally { this.revision++; if (!this.closed) this.state.update(state => ({ ...state, busy: null })) }
  }

  close(): void { this.closed = true; this.revision++ }
}

/** The kernel's own reason an entry's value cannot serve a Kind, as the sentence the form shows; null for any other failure. */
const kindChangeRefusal = (error: unknown): string | null => {
  const message = error instanceof Error ? error.message : ""
  return /A [\w ]+ keeps its Kind and Use: [^.]+\. Create a new entry for another Kind or use\.|An entry cannot become a [\w ]+: it needs its own kind of value\. Create a new entry\.|Only entries made in the Vault window can change their Kind and Use\.|Choose the matching kind for this use\./.exec(message)?.[0] ?? null
}

const signInRefusal = (error: unknown): string | null => {
  const sentence = "This entry is an account's sign-in. Sign in to the account again to replace it."
  return error instanceof Error && error.message.includes(sentence) ? sentence : null
}

const errorCode = (error: unknown): unknown => error !== null && typeof error === "object" && "code" in error ? error.code : null

function changeFailure(error: unknown, action: string): string {
  const code = errorCode(error)
  if (code === "vault_change_owner_only" || code === "vault_owner_only" || code === "vault_unlock_owner_only") return "Only the owner of this machine can change its Vault."
  if (code === "vault_owner_recovery_required") return "The Vault change could not be rolled back. Restore the Vault backup before retrying."
  if (code === "vault_locked") return "Unlock the Vault and try again."
  // The kernel names this refusal only in its message, and a retry of the same key can never succeed.
  if (error instanceof Error && error.message.includes("`credential_totp`")) return "Enter the 2FA setup key or an otpauth:// link."
  return `The machine did not confirm the request to ${action}. Try again.`
}
