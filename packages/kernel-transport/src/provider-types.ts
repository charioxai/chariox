// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
export type ProviderCatalog = {
  readonly all: readonly ProviderInfo[]
  readonly default: Record<string, string>
  readonly connected: readonly string[]
}

export type ProviderInfo = {
  readonly id: string
  readonly name: string
  readonly remote_machine_aliases?: readonly string[]
  readonly models: Record<string, ProviderModel>
}

export type ProviderModelServiceTier = {
  readonly id: string
  readonly name: string
  readonly description?: string
}

export type ProviderModel = {
  readonly id: string
  readonly name: string
  readonly status: string
  readonly variants?: Record<string, unknown>
  readonly service_tiers?: readonly ProviderModelServiceTier[]
  readonly default_service_tier?: string | null
}

/** Shared identity for account management and the read-only provider usage menu. */
export interface ProviderAccountIdentity {
  readonly provider: string
  readonly profile_id: string
  readonly label: string
}

/** Public, value-free description of a local account removal currently in its Undo window. */
export interface PendingProviderAccountRemoval {
  readonly removal_id: string
  readonly provider: string
  readonly profile_id: string
  readonly label: string
  readonly removed_at_ms: number
  readonly undo_display_ms: number
  readonly undo_display_until_ms: number
  readonly undo_remaining_ms?: number
  readonly finalize_at_ms: number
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
  /** The Claude sign-in the machine wants offered first: the setup token on a managed machine, the subscription on the own computer. Absent: only the subscription. */
  readonly preferred_login_method?: string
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
