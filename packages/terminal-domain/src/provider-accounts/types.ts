// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { PendingProviderAccountRemoval, ProviderAccountIdentity, ProviderAccountProfile } from "@chariox/kernel-transport/provider-types"
export type { PendingProviderAccountRemoval, ProviderAccountIdentity, ProviderAccountProfile } from "@chariox/kernel-transport/provider-types"
import type { KernelId } from "../platform/kernel-link.js"

export type ProviderLoginStart = {
  readonly provider: string
  readonly account_profile: string
  readonly login_kind: string
  readonly login_id?: string | null
  readonly auth_url?: string | null
  readonly verification_url?: string | null
  readonly user_code?: string | null
}

export type ProviderLoginStatus = {
  readonly provider: string
  readonly account_profile: string
  readonly login_id: string
  readonly state: "running" | "succeeded" | "failed" | "cancelled"
  /** A plain public sign-in status from the kernel, never provider terminal output. */
  readonly message?: string | null
  readonly interaction?: {
    readonly title?: string | null
    readonly message?: string
    readonly custom_choice?: { readonly id: string; readonly label: string; readonly placeholder?: string | null } | null
  } | null
  readonly terminal_output_base64: string
  readonly started_at_ms: number
  readonly updated_at_ms: number
}

export interface ProviderAccountRequestPort {
  send(request: unknown): Promise<Record<string, unknown>>
  /** Resolves when the kernel's link is up, or rejects with the words for a kernel out of reach; an action the person takes waits on it, a read does not. */
  readonly whenReady?: (options?: { readonly onSlow?: () => void }) => Promise<void>
}

/** A request sequence stays attached to the kernel where the user began it. */
export interface ProviderAccountPort extends ProviderAccountRequestPort {
  readonly kernelRef: string
  readonly currentKernelRef: () => string
  readonly protocolVersion?: number
}

export interface ProviderAccountView {
  readonly key: string
  readonly identity: ProviderAccountIdentity
  readonly chosen: boolean
  readonly authState: ProviderAccountProfile["auth_state"]
  readonly identitySummary: string | null
  readonly plan: string | null
  readonly managementUrl: string | null
  readonly preferredLoginMethod: string | null
}
export interface PendingProviderAccountRemovalView {
  readonly removalId: string
  readonly provider: string
  readonly profileId: string
  readonly label: string
  readonly displayMs: number
  readonly displayUntilMs: number
  readonly finalizeAtMs: number
}
export interface ProviderAccountsGroup {
  readonly provider: string
  readonly accounts: readonly ProviderAccountView[]
}
export interface ProviderAccountsState {
  readonly kernelId: KernelId
  readonly phase: "idle" | "loading" | "ready" | "failed"
  readonly providers: readonly ProviderAccountsGroup[]
  readonly pendingRemovals: readonly PendingProviderAccountRemovalView[]
  readonly pending: "add" | "sign-in" | "choose" | "rename" | "remove" | "undo-remove" | null
  readonly error: string | null
}
