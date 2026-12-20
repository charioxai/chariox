import type { WorkflowPublicationApp, WorkflowPublicationApps } from "./kernel-types-workflow.js"
export type AppReleaseSummary = {
  version: string
  publisher_id: string
  package_digest: string
  schema_version: number
  /** The signed manifest's `displayName`; absent when the App declares none. */
  display_name?: string
  /** The signed manifest's icon as a PNG or SVG `data:` URL; absent when none. */
  icon?: string
  /** Protocol 1040: whether this release declares a UI view; false for background Apps. */
  has_view?: boolean
}

export type AppPublisherEnrollmentSummary = {
  request_id: string
  phase: "pending" | "approved" | "denied" | "cancelled" | "failed"
  publisher_id: string
  key_id: string
  key_fingerprint: string
  /** Historical approval; later revocation can supersede this revision. */
  approved_revision: string | null
  interaction_id: string | null
  failure: string | null
}

export type AppAcquisitionSource = "local_file" | "dev_push" | "register" | "library" | "direct_feed"
export type AppInstallationSummary = {
  channel: "dev" | "release"
  dev_room_id: string | null
  installation_id: string
  app_id: string
  /** Outgoing events declared by the active verified release. */
  events?: { name: string; label: string }[]
  /** How many standing permissions the owner gave this App's actions (absent when none). */
  standing_permissions?: number
  /** Opaque decimal generation, never convert to a JavaScript number. */
  generation: string
  active_release: AppReleaseSummary | null
  /** `display_name` and `icon` of the active (or retained) release, for list rows. */
  display_name?: string
  icon?: string
  /** Protocol 1040: whether the active (or retained) release declares a UI view; false for background Apps. */
  has_view?: boolean
  pending_generation: string | null
  admission_paused: boolean
  /** Protocol 363: uninstalled, with its data kept for a reinstall. */
  data_kept: boolean
}

export type AppUpdateSummary = {
  base_generation: string
  generation: string
  release: AppReleaseSummary
  phase: "staged" | "quiescing" | "prepared" | "committed" | "aborted"
  decision: "pending" | "approved" | "declined"
  created_at_ms: number
  updated_at_ms: number
}

export type AppRequestErrorCode = "invalid_request" | "unauthorized" | "not_found" | "busy" | "limit_exceeded" | "conflict" | "digest_mismatch" | "storage_unavailable" | "receipt_expired" | "reserved_publisher"

export type AppPackageUploadSummary = {
  handle: string
  phase: "receiving" | "finalized" | "aborted"
  expected_size: number
  accepted_bytes: number
  sha256: string
  expires_at_ms: number
}

export type AppInstallOperationSummary = {
  request_id: string
  /** Protocol 381: `queued` is approved and waiting to start, usually for a free App worker slot. */
  phase: "preparing" | "awaiting_approval" | "queued" | "starting" | "committed" | "cancelled" | "failed"
  installation_id: string | null
  /** Opaque decimal generation. Present only after verified staging. */
  generation: string | null
  package_digest: string
  interaction_id: string | null
  failure: string | null
}

/** Protocol 345 worker control. `dormant` workers start on their next use. */
export type AppWorkerSummary = {
  installation_id: string
  /** Protocol 407: quarantine requires an explicit start. */
  phase: "not_started" | "starting" | "running" | "dormant" | "stopped" | "failed" | "quarantined"
  /** False after a user stop; on-demand use does not restart it. */
  enabled: boolean
  failure: string | null
  updated_at_ms: number | null
}

/** Protocol 345: one App event routed to one workflow endpoint and queue. */
export type AppAutomationSummary = {
  target_kind: "workflow_endpoint" | "agent";
  automation_id: string
  revision: number
  event_name: string
  event_version: number
  session_id: string
  publication_id: string
  endpoint_id: string
  queue_id: string
  scheduled: boolean
  status: "active" | "paused" | "broken" | "disabled"
}

/** Protocol 353: one inbox route of an installation, with occurrence outcomes. */
export interface AppInboxRouteSummary {
  route_id: string
  event_name: string
  source_event_type: string
  source_event_version: number
  active: boolean
  /** Protocol 1011: paused by the owner or the App; independent of `active`. */
  paused: boolean
  /** Protocol 358: the generator connection that feeds the route. */
  connection?: { generator_id: string; connection_id: string; connection_scope: string; filter?: unknown }
  pending: number
  delivered: number
  failed: number
  expired: number
  /** Protocol 1024: retryable backpressure rejections when the App inbox was full. */
  overflow_rejected: number
  last_overflow_at_ms?: number
}

/** Protocol 359: a generator connection an App may act through. */
export interface AppConnectionSummary {
  generator_id: string
  connection_id: string
  granted_at_ms: number
  actions: string[]
  /** Protocol 1011: set when the App's manifest routes this generator's events itself. */
  event_routing?: { max_routes: number; routes: number; paused: number }
}

/** An account the owner bound to an App: the Vault entry is named by id, never by value. */
export interface AppAccountSummary {
  account: string
  credential: string
  vault_credential_id: string
  allow: "read" | "write" | "destructive"
  auth_kind?: "http_bearer" | "secret" | "oauth2"
  tcp_endpoints?: Array<{ host: string; port: number; starttls?: boolean }>
  vault_binding_id?: string
  bound_at_ms: number
}

/** Row 1473: one kept answer on an App's first-use card. `agent_name` is empty when the agent is gone. */
export interface AppAgentPermissionSummary {
  agent_id: string
  agent_name: string
  decision: "always" | "deny"
  decided_at_ms: number
}

/** A standing permission the owner gave: the action class runs without its card in this repository. */
export interface AppStandingSummary {
  standing_id: string
  account: string
  repo: string
  class: "merge" | "close" | "delete_branch" | "review" | "send_message"
  created_at_ms: number
  expires_at_ms?: number
  uses: number
  last_used_ms?: number
}

/** A credentialed destination the App's release declares, with the most authority one of its routes needs. */
export interface AppCredentialSummary {
  credential: string
  origin: string
  routes: number
  safety: "read" | "write" | "destructive"
}

/** Protocol 367: the owner's consent to deploy a workflow with the Apps of its
 * publication's pinned App plan. Replaying the same `request_id` reports the answer. */
export type DeploymentAppsConsentStatus = "awaiting_approval" | "approved" | "declined" | "expired"

export type DeploymentAppsConsent = {
  request_id: string
  interaction_id: string
  deployment_id: string
  release_id: string
  package_digest: string
  status: DeploymentAppsConsentStatus
  expires_at_ms: number
}

/** An App plan with each App's signed capabilities. */
export type DeploymentAppsPlan = Omit<WorkflowPublicationApps, "apps"> & {
  apps: (WorkflowPublicationApp & { capabilities: Record<string, unknown> })[]
}

/** Protocol 367: `DeploymentAppsPreview` — the App plan a new release would
 * package (the owner's current App set); `plan` is null when the workflow uses
 * no App and `pinned` says a release was prepared. Protocol 377 adds
 * `release_plan`, the plan of the release asked for by package digest. */
export type DeploymentAppsPreview = {
  publication_id: string
  pinned: boolean
  plan: DeploymentAppsPlan | null
  release_plan?: DeploymentAppsPlan | null
}

/** Protocol 409: the exact payload released only to the accepting terminal. */
export type AppHostAction =
  | { kind: "clipboard_write"; text: string }
  | { kind: "open_link"; url: string }

export type AppHostActionAccepted = { operation_id: string; action: AppHostAction }
/** Protocol 410: owner-scoped restore result. Authority is never restored. */
export interface AppDataSnapshotRestored {
  installation_id: string
  generation: string
  snapshot_id: string
}

/** Protocol 418. Kernel identity; neither an installation grant nor a session. */
export type UserAppView = {
  view_id: string
  installation_id: string
  generation: string
  origin: string
}

export type AppFrontendBundle = {
  entry: string
  assets: { path: string; content_type: string; body_base64: string }[]
  content_security_policy: string
  iframe_sandbox: string
}

/** Read-only catalog; runtime registrations never grant signed authority. */
export type AppViewCatalog = {
  actions: AppViewAction[]
  registrations: unknown[]
  state: { ok: true; value: unknown } | { ok: false; code: string; message: string }
  warnings: { code: string; message: string }[]
}
export type AppViewAction = {
  name: string; description: string; inputSchema: unknown; outputSchema?: unknown
  effect: "read" | "write" | "approval" | "person_confirmed"; approvalReason?: string
  /** `person_confirmed` only: the App's own view that previews the exact input on the person's card. */
  confirmationView?: string
}
/** target_id is the logical Room Tab ID, also accepted by InspectAppView. */
export type AppViewInspection = {
  installation_id: string; target_id: string; generation: string; development: boolean; catalog_json: string
}

export type ClientAppViewVaultFieldKind =
  | "password"
  | "api_token"
  | "payment_secret"
  | "generic_secret"

/** MP-08/09/10/11: client App-view delivery and owner-authenticated Desktop Vault fill. */
export type ClientAppViewRequest =
  | { Open: { installation_id: string } }
  | { Read: { view_id: string; offset: number; max_bytes: number } }
  | { Check: { view_id: string } }
  | { Close: { view_id: string } }
  | { RegisterVaultField: { view_id: string; field_name: string; field_kind: ClientAppViewVaultFieldKind } }
  | { FillVaultField: { view_id: string; field_handle: string; vault_credential_id: string; filling_agent_id?: string } }

export type ClientAppViewDescriptor = {
  view_id: string
  installation_id: string
  generation: string
  package_digest: string
  bundle: { manifest: string; inventory: string; signature: unknown }
  trust: { publisherId: string; keyId: string; contentDigest: string; publicKey: string }
  tier: ClientAppViewTier
}

/** Decided by the kernel from the package signer: a trusted (Chariox-signed) App opens in every client in a
 * sandboxed frame limited to `allowed_origins`; an untrusted App opens only in Chariox Desktop (AV1). */
export type ClientAppViewTier =
  | { kind: "trusted"; allowed_origins: string[] }
  | { kind: "untrusted" }

export type ClientAppViewResponse =
  | { Opened: ClientAppViewDescriptor }
  | { Chunk: { view_id: string; offset: number; body_base64: string; eof: boolean } }
  | { Valid: { view_id: string; generation: string } }
  | { Closed: { view_id: string } }
  | {
      VaultFieldRegistered: {
        view_id: string
        installation_id: string
        generation: string
        field_handle: string
        field_name: string
        field_kind: ClientAppViewVaultFieldKind
      }
    }
  | {
      VaultFieldFilled: {
        view_id: string
        installation_id: string
        generation: string
        field_handle: string
        field_name: string
        secret_value: string
        claimed_agent_input: boolean
        filling_agent_id?: string
      }
    }
