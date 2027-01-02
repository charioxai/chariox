// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy-registered Vault and Provider Account resources (kept out of the cold Room bundle until Vault or Settings loads).
import { isPendingAccountRemoval, isProfile } from "../provider-accounts/accounts.js"
import { readCopyProgress, readCopyUnlockRequests, type CopyProgress, type CredentialVaultUnlockState } from "../provider-accounts/copy.js"
import type { PendingProviderAccountRemoval, ProviderAccountProfile } from "../provider-accounts/types.js"
import { vaultEntries, type VaultEntry } from "../vault/entries.js"
import { parseVaultUnlockOptions } from "../vault/unlock-duration.js"
import { mergeById, mergeValue } from "./merge.js"
import { defineResource, noParams } from "./resource.js"
import { isRecord, text, withoutSecretShapedFields } from "./sanitize.js"

// The feed resources of Vault and accounts arrive as the kernel's public projection (the fields of the response of the request they
// replace) and are remembered in the shape the views use; `sanitize` takes either, so a remembered record reads back unchanged.

/** The lock state and unlock choices; a lease that ended while the page was closed reads as locked. */
export const vaultStatusResource = defineResource<CredentialVaultUnlockState, undefined>({
  name: "vault.status", scope: "kernel", params: noParams, cache: "persist", maxBytes: 8 * 1024, schema: 1, revision: "kernel-feed", feed: "vault_status",
  owners: ["vault", "settings"],
  sanitize: value => {
    if (!isRecord(value)) return undefined
    const raw = isRecord(value.status) ? value.status : null
    const unlocked = raw ? raw.unlocked : value.locked === undefined ? undefined : value.locked === false
    const options = parseVaultUnlockOptions(raw ? value.unlock : value.options)
    if (typeof unlocked !== "boolean" || !options) return undefined
    const expires = raw ? raw.expires_at_ms : value.expiresAt
    const expiresAt = unlocked && typeof expires === "number" && Number.isFinite(expires) ? expires : null
    const singleUse = unlocked && (raw ? raw.single_use : value.singleUse) === true
    const awaitingPassphrase = (raw ? raw.awaiting_passphrase : value.awaitingPassphrase) === true
    const volatile = raw ? raw.path === "" : value.volatile === true
    const lockable = raw ? !(typeof raw.path === "string" && raw.path === "") : !volatile && value.lockable !== false
    const ended = expiresAt !== null && expiresAt <= Date.now()
    const copyUnlockRequests = readCopyUnlockRequests(raw ? value.copy_unlock_requests : value.copyUnlockRequests)
    const unlockAtStart = !volatile && (raw ? raw.unlock_at_start : value.unlockAtStart) === true
    return { locked: volatile ? false : !unlocked || ended, options, expiresAt: ended ? null : expiresAt, singleUse: singleUse && !ended, awaitingPassphrase: !volatile && awaitingPassphrase, ...(lockable ? {} : { lockable: false }), volatile, ...(unlockAtStart ? { unlockAtStart: true } : {}), ...(copyUnlockRequests.length ? { copyUnlockRequests } : {}) }
  },
  merge: mergeValue,
})

/** The names and value-free facts of the Vault's entries, oldest first. */
export const vaultEntriesResource = defineResource<readonly VaultEntry[], undefined>({
  name: "vault.entries", scope: "kernel", params: noParams, cache: "persist", maxBytes: 256 * 1024, schema: 1, revision: "kernel-feed", feed: "vault_entries",
  owners: ["vault"],
  sanitize: value => {
    try {
      const entries = Array.isArray(value) ? value.filter((entry): entry is VaultEntry => isRecord(entry) && text(entry.id) !== null && typeof entry.name === "string" && Array.isArray(entry.hosts) && Array.isArray(entry.uses))
        : isRecord(value) && Array.isArray(value.credentials) ? [...vaultEntries({ CredentialsListed: value })].sort((a, b) => (a.createdAt ?? 0) - (b.createdAt ?? 0))
        : undefined
      return entries && withoutSecretShapedFields(entries)
    } catch { return undefined }
  },
  merge: mergeById(entry => entry.id),
})

/** The kernel's provider accounts. */
export const providerAccountsResource = defineResource<readonly ProviderAccountProfile[], undefined>({
  name: "accounts", scope: "kernel", params: noParams, cache: "persist", maxBytes: 128 * 1024, schema: 1, revision: "kernel-feed", feed: "provider_accounts",
  owners: ["settings"],
  sanitize: value => {
    const profiles = Array.isArray(value) ? value : isRecord(value) && Array.isArray(value.profiles) ? value.profiles : undefined
    return profiles && withoutSecretShapedFields(profiles.filter(isProfile))
  },
  merge: mergeById(profile => `${profile.provider}\u0000${profile.profile_id}`),
})

/** Live results for login copies waiting on another kernel's Vault. */
export const providerAccountCopiesResource = defineResource<readonly CopyProgress[], undefined>({
  name: "accounts.copies", scope: "kernel", params: noParams, cache: "memory", maxBytes: 32 * 1024, schema: 1,
  revision: "kernel-feed", feed: "provider_account_copies", owners: ["settings"],
  sanitize: readCopyProgress, merge: mergeValue,
})

/** Local account removals currently inside their Undo window on this kernel. */
export const providerAccountRemovalsResource = defineResource<readonly PendingProviderAccountRemoval[], undefined>({
  name: "accounts.removals", scope: "kernel", params: noParams, cache: "memory", maxBytes: 32 * 1024, schema: 1,
  revision: "kernel-feed", feed: "provider_account_removals", owners: ["settings"],
  sanitize: value => {
    const entries = Array.isArray(value) ? value : isRecord(value) && Array.isArray(value.pending_removals) ? value.pending_removals : undefined
    return entries && withoutSecretShapedFields(entries.filter(isPendingAccountRemoval))
  },
  merge: mergeValue,
})
