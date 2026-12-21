// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Which provider accounts each kernel has, as its snapshot lists them. The
// signature changes when an account is added, removed or renamed.
import type { PublicSnapshot } from "../inventory/public-snapshot.js"
import type { KernelId } from "../platform/kernel-link.js"

export type AccountIdentities = Readonly<Record<KernelId, string>>
export const noAccountIdentities: AccountIdentities = {}

export function accountSignature(snapshot: PublicSnapshot): string {
  return JSON.stringify((snapshot.provider_accounts ?? []).map(({ provider, profile_id, label }) => [provider, profile_id, label]).sort())
}

export function applyAccounts(state: AccountIdentities, kernelId: KernelId, snapshot: PublicSnapshot): AccountIdentities {
  const signature = accountSignature(snapshot)
  return state[kernelId] === signature ? state : { ...state, [kernelId]: signature }
}

export function forgetKernelAccounts(state: AccountIdentities, kernelId: KernelId): AccountIdentities {
  if (!(kernelId in state)) return state
  const { [kernelId]: _, ...rest } = state
  return rest as AccountIdentities
}
