// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { ProviderAccountProfile } from "@chariox/kernel-transport/runtime-types"
import {
  providerAccountCapacity,
  providerAccountAdmissionBlocked,
  providerAccountOptionLabel,
  providerAccountProfileSupportsModel,
} from "@chariox/terminal-domain"
import { providerAccountStateIsReady } from "../ui/provider-account-readiness.js"

/**
 * Honest account availability for the Freeform spawn and substitute dialogs.
 * `loading` means the kernel is connected but inventory has not arrived;
 * `unavailable` means there is no connected kernel to ask; `empty` means a
 * loaded inventory with no account profiles for the provider at all.
 */
export type FreeformAccountState =
  | { readonly kind: "unavailable" }
  | { readonly kind: "loading" }
  | { readonly kind: "empty" }
  | { readonly kind: "ready"; readonly profiles: readonly ProviderAccountProfile[] }

/**
 * A visible profile is only usable when its shared readiness semantics say
 * so: unknown profiles defer their first authentication check to the kernel;
 * expired, error, and not_configured remain blocked.
 */
export function freeformAccountIsLaunchable(
  state: FreeformAccountState,
  accountProfileId: string | null | undefined,
  model?: string | null,
): boolean {
  if (state.kind !== "ready") {
    return false
  }
  const id = accountProfileId?.trim() ?? ""
  const profile = state.profiles.find((candidate) => candidate.profile_id === id)
  return Boolean(profile)
    && providerAccountStateIsReady(profile?.auth_state)
    && providerAccountProfileSupportsModel(profile!, model)
    && !providerAccountAdmissionBlocked(profile!, Date.now(), model)
}

export function spawnAccountBlockedMessage(
  state: FreeformAccountState,
  provider: string,
  selected: ProviderAccountProfile | null = null,
  model?: string | null,
): string {
  if (state.kind === "loading") {
    return "Provider accounts are still loading; wait a moment, then retry."
  }
  if (state.kind === "unavailable") {
    return "Provider accounts are unavailable; reconnect the machine, then retry."
  }
  if (state.kind === "empty") {
    return `No ${provider} account is configured on this machine; add or import one, then retry.`
  }
  if (!selected) {
    return `The previously selected ${provider} account is no longer available; choose an available account.`
  }
  const nowMs = Date.now()
  const capacity = providerAccountCapacity(selected, nowMs, model)
  if (providerAccountAdmissionBlocked(selected, nowMs, model)) {
    const reason = capacity.detail === "usage allowance and credits exhausted"
      ? "both its usage allowance and credits are exhausted"
      : capacity.detail === "usage exhausted"
        ? "its usage is exhausted"
        : `its ${capacity.detail}`
    return `The ${provider} account "${selected.label}" cannot start new work because ${reason}; refresh usage or choose another account.`
  }
  const authState = selected.auth_state
  if (authState === "expired") {
    return `The ${provider} account "${providerAccountOptionLabel(selected)}" has an expired session; log in again to reconnect it, then retry.`
  }
  if (authState === "error") {
    return `The ${provider} account "${providerAccountOptionLabel(selected)}" reported an authentication error; manage or reconnect it under Provider accounts, then retry.`
  }
  if (providerAccountStateIsReady(authState) && !providerAccountProfileSupportsModel(selected, model)) {
    return `The ${provider} account "${providerAccountOptionLabel(selected)}" has no credentials for ${model ?? "the selected model"}; choose an account for that service.`
  }
  return `The ${provider} account "${providerAccountOptionLabel(selected)}" is not signed in yet; log in or import credentials, then retry.`
}
