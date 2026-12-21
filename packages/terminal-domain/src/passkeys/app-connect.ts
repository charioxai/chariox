// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Connecting an installed App to a service it calls with a credential (row 1375): an App installs with no account setup, and the
// shell offers to connect the first time the App is opened. Everything here is value-free; a pasted token only goes into one owner request.
import type { VaultEntry } from "../vault/entries.js"
import type { AppInstallAccount } from "./app-install.js"
import { grantAppAccountRequest } from "./app-install-follow.js"

const record = (value: unknown): Record<string, unknown> | null => value !== null && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : null
const text = (value: unknown): value is string => typeof value === "string" && value.trim().length > 0
const safeties = ["read", "write", "destructive"] as const

/** A credential an installed App calls a service with and that has no account yet. */
export interface AppConnectNeed extends AppInstallAccount {
  /** The service's origin, such as https://api.github.com. */
  readonly origin: string
}

/** What a `ListAppAccounts` answer says is still unconnected: `null` when the answer is not the installation's list (nothing is claimed then). */
export function readAppConnectNeeds(response: unknown, installationId: string): readonly AppConnectNeed[] | null {
  const wire = record(response)
  const listed = wire ? record(wire["AppAccounts"]) : null
  if (!listed || listed["installation_id"] !== installationId || !Array.isArray(listed["accounts"]) || !Array.isArray(listed["credentials"])) return null
  const bound = new Set(listed["accounts"].flatMap(account => record(account) && text(account["credential"]) ? [account["credential"]] : []))
  return listed["credentials"].flatMap((needed): AppConnectNeed[] => {
    if (!record(needed) || !text(needed["credential"]) || !text(needed["origin"]) || bound.has(needed["credential"])) return []
    const allow = safeties.find(safety => safety === needed["safety"]) ?? "read"
    return [{ credential: needed["credential"], origin: needed["origin"], host: new URL(needed["origin"]).host, allow }]
  })
}

/** The machine's Vault entries made for HTTP use at this service, by name; the person never sees an id. */
export const connectEntryOffers = (entries: readonly VaultEntry[], need: AppConnectNeed): readonly VaultEntry[] =>
  entries.filter(entry => (entry.uses.length === 0 || entry.uses.includes("http")) && (entry.hosts.includes(need.host) || entry.usage === need.origin))

/** The owner request that saves a pasted token as an entry usable at the service's origin. */
export const newConnectEntryRequest = (need: AppConnectNeed, name: string, token: string) => ({
  OwnerVault: { action: "create", name, kind: "API key", value: token, use_binding: { target: { kind: "site", origin: need.origin }, value_kind: "secret" } },
})

/** The id of the entry an `OwnerVault create` answer made, or null. */
export function createdEntryId(response: unknown): string | null {
  const result = record(record(record(response)?.["OwnerVault"])?.["result"])
  if (!result || result["action"] !== "saved") return null
  const id = result["id"]
  return text(id) ? id : null
}

/** The request that binds the chosen entry as the App's account for this credential; the account is named like the credential. */
export const connectGrantRequest = (installationId: string, need: AppConnectNeed, entryId: string) =>
  grantAppAccountRequest(installationId, need.credential, need.credential, entryId, need.allow)

/** What the person is told, in words, about what they would allow. */
export const connectAllowText = (need: AppConnectNeed): string =>
  need.allow === "read" ? `It will only be able to read from ${need.host}.` : `It will be able to read from ${need.host} and make changes there.`

const failureCode = (failure: unknown): string | null => {
  const obj = record(failure)
  if (!obj) return null
  if (text(obj["code"])) return obj["code"]
  const appFailed = record(obj["AppRequestFailed"])
  if (appFailed && text(appFailed["code"])) return appFailed["code"]
  const err = record(obj["Error"])
  if (err && text(err["code"])) return err["code"]
  return null
}

/** Why a connect did not work, in a plain sentence to act on without guessing about the remote service. */
export function connectFailureText(host: string, failure?: unknown): string {
  const code = failureCode(failure)
  if (code === "vault_locked") return "Unlock the Vault and try again."
  if (code === "vault_change_owner_only" || code === "vault_owner_only" || code === "vault_unlock_owner_only" || code === "permission_denied" || code === "owner_only" || code === "forbidden") {
    return "Only the owner of this machine can connect an account."
  }
  if (code === "vault_owner_recovery_required") return "The Vault change could not be rolled back. Restore the Vault backup before retrying."
  if (code === "invalid_request") return `That Vault entry cannot be used for ${host}. Pick an API key for ${host}, or paste a new token.`
  if (code === "busy" || code === "unavailable") return "The machine is busy. Try again in a moment."
  const message = failure instanceof Error ? failure.message : ""
  if (/not connected|offline|disconnected|closed|timed out|unreachable/i.test(message)) {
    return "The machine is not connected. Reconnect it and try again."
  }
  return `Could not connect ${host} on this machine. Check that the Vault is unlocked and try again.`
}
