// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
export type EventGeneratorParty = {
  readonly id: string
  readonly name: string
  readonly url?: string | null
}

export type EventGeneratorCatalogSummary = {
  readonly schema_version: number
  readonly generator_id: string
  readonly version: string
  readonly name: string
  readonly summary: string
  readonly provider: string
  readonly publisher: EventGeneratorParty
  readonly operator: EventGeneratorParty
  readonly verification: string
  readonly manifest_digest: string
  readonly protocol_version: number
  readonly categories: readonly string[]
  readonly installed_count: number
  readonly recommended: boolean
  readonly availability: "available" | "development_preview" | "coming_soon"
  readonly management_url?: string | null
}

export type EventGeneratorEventDefinition = {
  readonly event_type: string
  readonly version: number
  readonly name: string
  readonly description: string
  readonly filter_schema: unknown
  readonly required_scopes?: readonly string[]
}

export type EventGeneratorCatalogPage = {
  readonly services: readonly EventGeneratorCatalogSummary[]
  readonly next_cursor?: string | null
  readonly categories: readonly {
    readonly id: string
    readonly name: string
    readonly service_count: number
  }[]
  readonly facets: readonly {
    readonly id: string
    readonly values: readonly { readonly value: string; readonly count: number }[]
  }[]
  readonly stale: boolean
}

export type EventGeneratorCatalogDetail = EventGeneratorCatalogSummary & {
  readonly authorization: Record<string, unknown>
  readonly events: readonly EventGeneratorEventDefinition[]
  readonly signature: Record<string, unknown>
  readonly deprecation?: Record<string, unknown> | null
}

export type EventConnectionStatus = "pending" | "ready" | "expired" | "revoked" | "unavailable" | "error"

export type EventConnectionLifecycleState =
  | "not_installed"
  | "authorization_required"
  | "connecting"
  | "connected"
  | "connected_restricted"
  | "degraded"
  | "reauthorization_required"
  | "provider_unreachable"
  | "aegs_unavailable"
  | "unused"
  | "disconnecting"
  | "disconnected"

export type EventConnection = {
  readonly generator_id: string
  readonly connection_id: string
  readonly status: EventConnectionStatus
  readonly lifecycle_state?: EventConnectionLifecycleState
  readonly scopes?: readonly {
    readonly id: string
    readonly label: string
    readonly granted: boolean
    readonly required: boolean
  }[]
  readonly resources?: readonly {
    readonly id: string
    readonly name: string
    readonly kind: string
  }[]
  readonly attached_trigger_count?: number
  readonly metadata?: unknown
  readonly expires_at_ms?: number | null
  readonly created_at_ms: number
  readonly updated_at_ms: number
  readonly last_validated_at_ms?: number | null
  readonly last_successful_health_check_at_ms?: number | null
  readonly last_accepted_event_at_ms?: number | null
  readonly problem_code?: string | null
  readonly problem_message?: string | null
  readonly recovery_action?: string | null
  readonly test_event_supported?: boolean
}

export type EventConnectionTestResult = {
  readonly occurrence_id: string
  readonly accepted: boolean
  readonly message?: string | null
}

export type EventConnectionAuthorization = {
  readonly authorization_id: string
  readonly generator_id: string
  readonly connection_id?: string | null
  readonly status: string
  readonly authorization_url?: string | null
  readonly user_code?: string | null
  readonly expires_at_ms?: number | null
  readonly created_at_ms: number
}

export type EventConnectionPage = {
  readonly connections: readonly EventConnection[]
  readonly next_cursor?: string | null
}

export function eventGeneratorCatalogLandingRequest(limit = 24) {
  return { GetEventGeneratorCatalogLanding: { limit } }
}

export function searchEventGeneratorCatalogRequest(input: {
  readonly query?: string
  readonly category?: string | null
  readonly verification?: string | null
  readonly cursor?: string | null
  readonly limit?: number
}) {
  return {
    SearchEventGeneratorCatalog: {
      query: input.query ?? "",
      category: input.category ?? null,
      verification: input.verification ?? null,
      cursor: input.cursor ?? null,
      limit: input.limit ?? 24,
    },
  }
}

export function getEventGeneratorDetailRequest(generatorId: string, version?: string | null) {
  return {
    GetEventGeneratorDetail: {
      generator_id: generatorId,
      version: version ?? null,
    },
  }
}

export function listEventConnectionsRequest(input: {
  readonly generatorId?: string | null
  readonly cursor?: string | null
  readonly limit?: number
} = {}) {
  return { ListEventConnections: {
    generator_id: input.generatorId ?? null,
    cursor: input.cursor ?? null,
    limit: input.limit ?? 20,
  } }
}

export function installEventConnectionRequest(generatorId: string, returnUrl?: string | null) {
  return { InstallEventConnection: { generator_id: generatorId, return_url: returnUrl ?? null } }
}

export function observeEventConnectionAuthorizationRequest(authorizationId: string) {
  return { ObserveEventConnectionAuthorization: { authorization_id: authorizationId } }
}

export function refreshEventConnectionRequest(connectionId: string) {
  return { RefreshEventConnection: { connection_id: connectionId } }
}

export function testEventConnectionRequest(connectionId: string, eventType?: string | null) {
  return {
    TestEventConnection: {
      connection_id: connectionId,
      event_type: eventType ?? null,
    },
  }
}

export function reconnectEventConnectionRequest(connectionId: string, returnUrl?: string | null) {
  return { ReconnectEventConnection: { connection_id: connectionId, return_url: returnUrl ?? null } }
}

export function removeEventConnectionRequest(connectionId: string, confirm = false) {
  return { RemoveEventConnection: { connection_id: connectionId, confirm } }
}

export const eventPublicationMinimumProtocolVersion = 253
export const eventConnectionLifecycleMinimumProtocolVersion = 257

export function kernelSupportsEventPublication(protocolVersion: number | null | undefined): boolean {
  return protocolVersion !== null
    && protocolVersion !== undefined
    && protocolVersion >= eventPublicationMinimumProtocolVersion
}

export function kernelSupportsEventConnectionLifecycle(protocolVersion: number | null | undefined): boolean {
  return protocolVersion !== null
    && protocolVersion !== undefined
    && protocolVersion >= eventConnectionLifecycleMinimumProtocolVersion
}
