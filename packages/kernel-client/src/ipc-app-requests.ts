import type { AppAgentPermissionSummary } from "./kernel-types-apps.js"

export function beginAppDevPushRequest(options: { sessionId: string; requestId: string; directory: string }) {
  return { BeginAppDevPush: { session_id: options.sessionId, request_id: options.requestId, directory: options.directory } }
}
export function getAppDevPushRequest(options: { sessionId: string; requestId: string }) {
  return { GetAppDevPush: { session_id: options.sessionId, request_id: options.requestId } }
}

export const appHostActionMinimumProtocolVersion = 409
export const appFileRevokeMinimumProtocolVersion = 394
export const appDataSnapshotRestoreMinimumProtocolVersion = 410

export function listAppInstallationsRequest(options: { after?: string; limit?: number; sessionId?: string } = {}) {
  return { ListAppInstallations: { after: options.after ?? null, limit: options.limit ?? null, ...(options.sessionId ? { session_id: options.sessionId } : {}) } }
}

export function beginAppPublisherEnrollmentRequest(options: {
  sessionId: string; requestId: string; publisherId: string; keyId: string;
  publicKeyBase64: string; expectedRevision: string;
}) {
  return { BeginAppPublisherEnrollment: {
    session_id: options.sessionId, request_id: options.requestId,
    publisher_id: options.publisherId, key_id: options.keyId,
    public_key_base64: options.publicKeyBase64, expected_revision: options.expectedRevision,
  } }
}

export function getAppPublisherEnrollmentRequest(requestId: string) {
  return { GetAppPublisherEnrollment: { request_id: requestId } }
}

export function cancelAppPublisherEnrollmentRequest(requestId: string) {
  return { CancelAppPublisherEnrollment: { request_id: requestId } }
}

export function getAppInstallationRequest(installationId: string) {
  return { GetAppInstallation: { installation_id: installationId } }
}

export function getAppInstallationJournalRequest(installationId: string) {
  return { GetAppInstallationJournal: { installation_id: installationId } }
}

export function beginAppPackageUploadRequest(options: { requestId: string; expectedSize: number; sha256: string }) {
  return { BeginAppPackageUpload: { request_id: options.requestId, expected_size: options.expectedSize, sha256: options.sha256 } }
}

export function putAppPackageUploadChunkRequest(options: { handle: string; offset: number; dataBase64: string; chunkSha256: string }) {
  return { PutAppPackageUploadChunk: { handle: options.handle, offset: options.offset, data_base64: options.dataBase64, chunk_sha256: options.chunkSha256 } }
}

export function getAppPackageUploadRequest(handle: string) {
  return { GetAppPackageUpload: { handle } }
}

export function abortAppPackageUploadRequest(handle: string) {
  return { AbortAppPackageUpload: { handle } }
}

/** The upload is owner-bound by the kernel; this request supplies no trust key or approval. */
export function beginAppInstallRequest(options: { sessionId: string; requestId: string; uploadHandle: string; expectedPackageDigest: string; source?: "dev_push" | "register" }) {
  return { BeginAppInstall: { ...(options.source ? { source: options.source } : {}), session_id: options.sessionId, request_id: options.requestId, upload_handle: options.uploadHandle, expected_package_digest: options.expectedPackageDigest } }
}

/** Replaces the release of an existing installation, fenced on the generation the caller read. */
export function beginAppUpdateRequest(options: { sessionId: string; requestId: string; installationId: string; expectedGeneration: string; uploadHandle: string; expectedPackageDigest: string; source?: "dev_push" | "register" }) {
  return { BeginAppUpdate: { ...(options.source ? { source: options.source } : {}), session_id: options.sessionId, request_id: options.requestId, installation_id: options.installationId, expected_generation: options.expectedGeneration, upload_handle: options.uploadHandle, expected_package_digest: options.expectedPackageDigest } }
}

export function getAppInstallOperationRequest(requestId: string) {
  return { GetAppInstallOperation: { request_id: requestId } }
}

export function cancelAppInstallOperationRequest(requestId: string) {
  return { CancelAppInstallOperation: { request_id: requestId } }
}

export function getAppLogsRequest(installationId: string, afterSequence?: string, limit?: number) {
  return { GetAppLogs: { installation_id: installationId,
    ...(afterSequence ? { after_sequence: afterSequence } : {}), ...(limit ? { limit } : {}) } }
}

export function uninstallAppRequest(installationId: string, expectedGeneration: string, deleteData = false) {
  return { UninstallApp: { installation_id: installationId, expected_generation: expectedGeneration,
    ...(deleteData ? { delete_data: true } : {}) } }
}

export function openAppViewRequest(sessionId: string, installationId: string) {
  return { OpenAppView: { session_id: sessionId, installation_id: installationId } }
}

export function getAppWorkerRequest(installationId: string) {
  return { GetAppWorker: { installation_id: installationId } }
}

export function controlAppWorkerRequest(installationId: string, action: "start" | "stop" | "restart") {
  return { ControlAppWorker: { installation_id: installationId, action } }
}

export function listAppAutomationsRequest(installationId: string, sessionId?: string) {
  return { ListAppAutomations: { installation_id: installationId, ...(sessionId ? { session_id: sessionId } : {}) } }
}

/** Expected revision zero creates the automation; replacements name the current revision. */
export function configureAppAutomationRequest(options: {
  installationId: string; automationId: string; expectedRevision: number; eventName: string;
  sessionId: string; publicationRef: string; queueRef?: string; scheduled?: boolean;
}) {
  return { ConfigureAppAutomation: {
    installation_id: options.installationId, automation_id: options.automationId,
    expected_revision: options.expectedRevision, event_name: options.eventName,
    session_id: options.sessionId, publication_ref: options.publicationRef,
    queue_ref: options.queueRef ?? null, scheduled: options.scheduled ?? false,
  } }
}

export function disableAppAutomationRequest(installationId: string, automationId: string, expectedRevision: number, sessionId?: string) {
  return { DisableAppAutomation: { installation_id: installationId, automation_id: automationId, expected_revision: expectedRevision, ...(sessionId ? { session_id: sessionId } : {}) } }
}

/** Protocol 1011: stops an automation delivering without ending it; `app automation add --revision` resumes it. */
export function pauseAppAutomationRequest(installationId: string, automationId: string, expectedRevision: number, sessionId?: string) {
  return { PauseAppAutomation: { installation_id: installationId, automation_id: automationId, expected_revision: expectedRevision, ...(sessionId ? { session_id: sessionId } : {}) } }
}

/** An event generator connection an inbox route subscribes to (protocol 358). */
export type AppInboxConnection = { generatorId: string; connectionId: string; connectionScope: string; filter?: unknown }

/** Protocol 353: route one external event type to an App's declared incoming
 * event; with a connection (358) the kernel subscribes to it at the generator. */
export function createAppInboxRouteRequest(options: {
  installationId: string; routeId: string; eventName: string; sourceEventType: string; sourceEventVersion: number;
  connection?: AppInboxConnection;
}) {
  const connection = options.connection
  return { CreateAppInboxRoute: {
    installation_id: options.installationId, route_id: options.routeId, event_name: options.eventName,
    source_event_type: options.sourceEventType, source_event_version: options.sourceEventVersion,
    ...(connection ? { connection: {
      generator_id: connection.generatorId, connection_id: connection.connectionId,
      connection_scope: connection.connectionScope, ...(connection.filter == null ? {} : { filter: connection.filter }),
    } } : {}),
  } }
}

/** Protocol 361: the caller's App set (releases, approved capabilities, configuration). */
export function getAppSetRequest() {
  return { GetAppSet: {} }
}

/** Protocol 367/377: the Apps a new release of a workflow publication would deploy
 * with (the owner's current App set); with `packageDigest` (377) also the Apps
 * that release was exported with. */
export function previewDeploymentAppsRequest(sessionId: string, publicationRef: string, packageDigest?: string) {
  return { PreviewDeploymentApps: {
    session_id: sessionId, publication_ref: publicationRef, ...(packageDigest ? { package_digest: packageDigest } : {}),
  } }
}

/** Protocol 367: ask the owner once to deploy a workflow with the Apps of this
 * release's App plan; the same `requestId` polls the answer. Since 377 a
 * release with the App releases the owner approved before is approved at once. */
export function prepareDeploymentAppsRequest(options: {
  sessionId: string; requestId: string; publicationRef: string; deploymentId: string; releaseId: string; packageDigest: string
}) {
  return { PrepareDeploymentApps: {
    session_id: options.sessionId, request_id: options.requestId, publication_ref: options.publicationRef,
    deployment_id: options.deploymentId, release_id: options.releaseId, package_digest: options.packageDigest,
  } }
}

/** Protocol 359: let an App act through one of the owner's generator connections. */
export function grantAppConnectionRequest(installationId: string, generatorId: string, connectionId: string) {
  return { GrantAppConnection: { installation_id: installationId, generator_id: generatorId, connection_id: connectionId } }
}

export function revokeAppConnectionRequest(installationId: string, connectionId: string) {
  return { RevokeAppConnection: { installation_id: installationId, connection_id: connectionId } }
}

export function listAppConnectionsRequest(installationId: string) {
  return { ListAppConnections: { installation_id: installationId } }
}

export type AppAccountAllow = "read" | "write" | "destructive"

export type AppAccountAuthKind = "http_bearer" | "secret" | "oauth2"
export type AppAccountEndpoint = { host: string; port: number; starttls?: boolean }

/** The owner binds one of their Vault entries to a credentialed destination or TCP/TLS endpoints of the App's manifest. */
export function grantAppAccountRequest(
  installationId: string,
  account: string,
  credential: string,
  vaultCredentialId: string,
  allow: AppAccountAllow,
  options?: {
    authKind?: AppAccountAuthKind
    tcpEndpoints?: AppAccountEndpoint[]
  },
) {
  return {
    GrantAppAccount: {
      installation_id: installationId,
      account,
      credential,
      vault_credential_id: vaultCredentialId,
      allow,
      ...(options?.authKind ? { auth_kind: options.authKind } : {}),
      ...(options?.tcpEndpoints?.length ? { tcp_endpoints: options.tcpEndpoints } : {}),
    },
  }
}

export function revokeAppAccountRequest(installationId: string, account: string) {
  return { RevokeAppAccount: { installation_id: installationId, account } }
}

export function listAppAccountsRequest(installationId: string) {
  return { ListAppAccounts: { installation_id: installationId } }
}

export type AppStandingClass = "merge" | "close" | "delete_branch" | "review" | "send_message"

/** The owner lets an action class run without its card in one repository (`owner/name`), for a bound account. */
export function grantAppStandingRequest(
  installationId: string, account: string, repo: string, standingClass: AppStandingClass, expiresAtMs?: number,
) {
  return { GrantAppStanding: { installation_id: installationId, account, repo, class: standingClass, ...(expiresAtMs === undefined ? {} : { expires_at_ms: expiresAtMs }) } }
}

export function revokeAppStandingRequest(installationId: string, standingId: string) {
  return { RevokeAppStanding: { installation_id: installationId, standing_id: standingId } }
}

export function listAppStandingRequest(installationId: string) {
  return { ListAppStanding: { installation_id: installationId } }
}

/** Row 1473 (local 1042): what the person kept on an App's first-use card for each of their agents. */
export function listAppAgentPermissionsRequest(installationId: string) {
  return { ListAppAgentPermissions: { installation_id: installationId } }
}

/** Ends a kept Always or Deny; the App's next message to that agent asks the person again. */
export function revokeAppAgentPermissionRequest(installationId: string, agentId: string) {
  return { RevokeAppAgentPermission: { installation_id: installationId, agent_id: agentId } }
}

/** Issue 467 (local 1054): the person's answer about an App messaging one agent, given while they choose that agent for the App.
 * `elsewhere` names the machine of an agent that is not on the App's own, and what the person calls that agent. */
export function setAppAgentPermissionRequest(installationId: string, agentId: string, decision: AppAgentPermissionSummary["decision"], elsewhere?: { readonly machineId: string; readonly agentLabel: string }) {
  return { SetAppAgentPermission: { installation_id: installationId, agent_id: agentId, decision,
    ...(elsewhere ? { machine: { machine_id: elsewhere.machineId, agent_label: elsewhere.agentLabel } } : {}) } }
}

export function removeAppInboxRouteRequest(installationId: string, routeId: string) {
  return { RemoveAppInboxRoute: { installation_id: installationId, route_id: routeId } }
}

/** Protocol 1011: pauses or resumes one inbox route; a paused route takes no occurrence. */
export function setAppInboxRoutePausedRequest(installationId: string, routeId: string, paused: boolean) {
  return { SetAppInboxRoutePaused: { installation_id: installationId, route_id: routeId, paused } }
}

export function listAppInboxRoutesRequest(installationId: string) {
  return { ListAppInboxRoutes: { installation_id: installationId } }
}

/** Accepts one occurrence as a source would; the payload must match the App's signed schema. */
export function testAppInboxRouteRequest(installationId: string, routeId: string, occurrenceId: string, payload: unknown) {
  return { TestAppInboxRoute: { installation_id: installationId, route_id: routeId, occurrence_id: occurrenceId, payload } }
}

/** Protocol 354: the owner answers an App's file request with the chosen files' names and bytes. */
export function grantAppFileRequest(sessionId: string, operationId: string, files: { name: string; contentsBase64: string }[]) {
  return { GrantAppFile: { session_id: sessionId, operation_id: operationId,
    files: files.map(file => ({ name: file.name, contents_base64: file.contentsBase64 })) } }
}

/**
 * Protocol 394: the owner ends an installation's file requests and the grants
 * its App has not imported: all of them, or one request's.
 */
export function revokeAppFileGrantsRequest(installationId: string, operationId?: string) {
  return { RevokeAppFileGrants: { installation_id: installationId, ...(operationId ? { operation_id: operationId } : {}) } }
}

/** Protocol 355: the owner takes a copy of a file an App offered with `files.export`. */
export function saveAppFileExportRequest(sessionId: string, operationId: string) {
  return { SaveAppFileExport: { session_id: sessionId, operation_id: operationId } }
}

/** Protocol 409: take a copy/link offer once, after an explicit human gesture.
 * Execute the returned payload in the accepting terminal, never in an App view. */
export function acceptAppHostActionRequest(sessionId: string, operationId: string) {
  return { AcceptAppHostAction: { session_id: sessionId, operation_id: operationId } }
}

/** Protocol 410: restore one same-installation saved snapshot; leaves the App stopped. */
export function restoreAppDataSnapshotRequest(installationId: string, expectedGeneration: string, snapshotId: string) {
  return { RestoreAppDataSnapshot: { installation_id: installationId,
    expected_generation: expectedGeneration, snapshot_id: snapshotId } }
}

export const userAppViewsMinimumProtocolVersion = 443

/** User-domain views have no session, Room, slice or agent field. */
export function openUserAppViewRequest(installationId: string, host?: "client_native") {
  return { OpenUserAppView: { installation_id: installationId, ...(host ? { host } : {}) } }
}

export function listUserAppViewsRequest() {
  return { ListUserAppViews: {} }
}

export function closeUserAppViewRequest(viewId: string) {
  return { CloseUserAppView: { view_id: viewId } }
}

export function getUserAppViewFrontendRequest(viewId: string) {
  return { GetUserAppViewFrontend: { view_id: viewId } }
}

export function callUserAppViewRequest(viewId: string, method: string, input: unknown) {
  return { CallUserAppView: { view_id: viewId, method, input } }
}

export function subscribeUserAppViewsRequest(after?: number, waitMs = 25_000) {
  return { SubscribeUserAppViews: { after: after ?? null, wait_ms: waitMs } }
}

/** Trusted terminal action, never exposed to the App frame bridge. */
export function answerUserDomainInteractionRequest(options: {
  interactionId: string; choiceId: string; passkey?: string; passkeyRememberMinutes?: number
}) {
  return { AnswerUserDomainInteraction: {
    interaction_id: options.interactionId, choice_id: options.choiceId,
    passkey: options.passkey ?? null, passkey_remember_minutes: options.passkeyRememberMinutes ?? null,
  } }
}

export function inspectAppViewRequest(sessionId: string, targetId?: string) {
  return { InspectAppView: { session_id: sessionId, ...(targetId ? { target_id: targetId } : {}) } }
}

export function inspectAppConfirmationInputRequest(
  interactionId: string,
  offset = 0,
  limit?: number,
) {
  return {
    InspectAppConfirmationInput: {
      interaction_id: interactionId,
      offset,
      ...(limit === undefined ? {} : { limit }),
    },
  }
}

export function startAppOAuthRequest(options: {
  installationId: string
  providerId: string
  vaultCredentialId: string
  scopes?: string[]
  tcpEndpoints?: Array<{ host: string; port: number; starttls?: boolean }>
  loginHint?: string
  presentInSessionId?: string
  bindOnComplete?: {
    account: string
    credential: string
    allow: "read" | "write" | "destructive"
  }
}) {
  return {
    StartAppOAuth: {
      installation_id: options.installationId,
      provider_id: options.providerId,
      vault_credential_id: options.vaultCredentialId,
      ...(options.scopes?.length ? { scopes: options.scopes } : {}),
      ...(options.tcpEndpoints?.length
        ? {
            tcp_endpoints: options.tcpEndpoints.map((ep) => ({
              host: ep.host,
              port: ep.port,
              ...(ep.starttls ? { starttls: true } : {}),
            })),
          }
        : {}),
      ...(options.loginHint ? { login_hint: options.loginHint } : {}),
      ...(options.presentInSessionId !== undefined
        ? { present_in_session_id: options.presentInSessionId }
        : {}),
      ...(options.bindOnComplete ? { bind_on_complete: options.bindOnComplete } : {}),
    },
  }
}

export function getAppOAuthStatusRequest(flowId: string) {
  return { GetAppOAuthStatus: { flow_id: flowId } }
}

export function cancelAppOAuthRequest(flowId: string) {
  return { CancelAppOAuth: { flow_id: flowId } }
}

export const clientAppViewMinimumProtocolVersion = 999
export function clientAppViewRequest(command: import("./kernel-types-apps.js").ClientAppViewRequest) {
  return { ClientAppView: command }
}
