// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { plainKernelFailure } from "../failure/plain-kernel-failure.js"

/** Account failures are classified by protocol code; diagnostic messages never enter the UI. */
export function providerAccountFailure(error: unknown, fallback = "Could not update the account. Try again.", label?: string): string {
  if (error instanceof ProviderAccountActionError) return error.message
  const code = error !== null && typeof error === "object" && "code" in error ? error.code : null
  switch (code) {
    case "provider_account_name_taken": return label ? `An account named ${label} already exists. Choose another name.` : "An account with that name already exists. Choose another name."
    case "provider_account_in_use": {
      const detail = error !== null && typeof error === "object" && "message" in error && typeof error.message === "string" ? error.message.trim() : ""
      return plainKernelFailure(detail) || "An agent still uses this account. Choose another account for it or delete the agent first."
    }
    case "provider_accounts_unreadable": {
      const detail = error !== null && typeof error === "object" && "message" in error && typeof error.message === "string" ? error.message.trim() : ""
      return plainKernelFailure(detail) || fallback
    }
    case "provider_account_duplicate": return "This account is already signed in under another profile. Use a different account."
    case "provider_login_code_incomplete": return "The code looks incomplete. Copy the whole code, including # and the part after it."
    case "provider_login_code_invalid": return "The code could not be read. Copy the whole code and try again."
    case "provider_profile_unavailable": return "This account is no longer available. Choose another account."
    case "provider_profile_unverified": return "Check this account's sign-in and try again."
    case "provider_profile_unauthenticated": return "Sign in to this account and try again."
    case "provider_profile_usage_exhausted": return "This account has reached its limit. Choose another account."
    case "vault_locked": case "credential_vault_locked": return "Unlock the Vault and try again."
    case "provider_login_vault_entry_unavailable": return "This Vault entry is no longer available. Choose another entry or add one in Vault."
    case "credential_policy": return "Pick a Vault entry made for this provider's site."
    case "provider_executable_not_found": return "Install the provider on this machine and try again."
    case "permission_denied": case "unauthorized": case "forbidden": return "You do not have permission to manage this account."
    case "target_not_connected": case "target_disconnected": case "unavailable": return "The machine is not connected. Try again when it reconnects."
    default: return fallback
  }
}

export class ProviderAccountActionError extends Error {}
