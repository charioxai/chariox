// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelId } from "../platform/kernel-link.js"

/** Shared identity for account management and the read-only provider usage menu. */
export interface ProviderAccountIdentity {
  readonly provider: string
  readonly profile_id: string
  readonly label: string
}

export type ProviderAccountProfile = ProviderAccountIdentity & {
  readonly owner_user_id: string
  readonly origin: "default" | "chariox_created" | "linked"
  readonly is_default: boolean
  readonly auth_state: "unknown" | "not_configured" | "authenticated" | "expired" | "error"
  readonly identity_summary?: string | null
  readonly plan?: string | null
  readonly detected_provider_version?: string | null
  readonly last_validated_at_ms?: number | null
  /** Absent means a managed machine's context transfer can carry this login, a Vault login included. */
  readonly context_transfer?: "available" | "unavailable"
  readonly usage?: {
    readonly availability: "available" | "partial" | "unavailable" | "stale" | "error"
    readonly meters?: readonly {
      readonly meter_id: string
      readonly label: string
      readonly service_id?: string | null
      readonly kind?: "rolling_limit" | "credit_balance" | "spend_limit" | "token_usage" | "local_cost" | "other"
      readonly scope?: "account" | "workspace" | "model" | "upstream_provider" | "plan"
      readonly used?: number | null
      readonly used_percent?: number | null
      readonly remaining?: number | null
      readonly total?: number | null
      readonly unit?: string | null
      readonly window_duration_minutes?: number | null
      readonly resets_at_ms?: number | null
      readonly state?: "healthy" | "warning" | "exhausted" | "unknown"
      readonly source?: string
      readonly observed_at_ms?: number
    }[]
    readonly observed_at_ms?: number | null
    readonly source?: string
    readonly management_url?: string | null
  }
  readonly services?: readonly {
    readonly service_id: string
    readonly label: string
    readonly auth_state: "unknown" | "not_configured" | "authenticated" | "expired" | "error"
    readonly credential_type: "api_key" | "oauth" | "unknown"
  }[]
  readonly materializations?: readonly {
    readonly target_kind: "worker" | "slice"
    readonly target_ref: string
    readonly state: "materialized" | "stale" | "error"
    readonly observed_at_ms: number
    readonly last_error?: string | null
  }[]
}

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
}

/** A request sequence stays attached to the kernel where the user began it. */
export interface ProviderAccountPort extends ProviderAccountRequestPort {
  readonly kernelRef: string
  readonly currentKernelRef: () => string
  readonly protocolVersion?: number
  /** Resolves when the kernel's link is up, or rejects with the words for a kernel out of reach; an action the person takes waits on it, a read does not. */
  readonly whenReady?: (options?: { readonly onSlow?: () => void }) => Promise<void>
}

export interface ProviderAccountView {
  readonly key: string
  readonly identity: ProviderAccountIdentity
  readonly chosen: boolean
  readonly authState: ProviderAccountProfile["auth_state"]
  readonly identitySummary: string | null
  readonly plan: string | null
  readonly managementUrl: string | null
}
export interface ProviderAccountsGroup {
  readonly provider: string
  readonly accounts: readonly ProviderAccountView[]
}
export interface ProviderAccountsState {
  readonly kernelId: KernelId
  readonly phase: "idle" | "loading" | "ready" | "failed"
  readonly providers: readonly ProviderAccountsGroup[]
  readonly pending: "add" | "sign-in" | "choose" | "rename" | "remove" | null
  readonly error: string | null
}
