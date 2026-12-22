import assert from "node:assert/strict"
import { test } from "node:test"
import { abortAppPackageUploadRequest, beginAppPackageUploadRequest, getAppPackageUploadRequest, putAppPackageUploadChunkRequest, getAppInstallationJournalRequest, getAppInstallationRequest, listAppInstallationsRequest, listAppAutomationsRequest, disableAppAutomationRequest } from "./ipc-app-requests.js"
import { LOCAL_DAEMON_PROTOCOL_VERSION } from "./kernel-types.js"
import { beginAppInstallRequest, beginAppUpdateRequest, getAppInstallOperationRequest, cancelAppInstallOperationRequest } from "./ipc-app-requests.js"
import { beginAppPublisherEnrollmentRequest, getAppPublisherEnrollmentRequest, cancelAppPublisherEnrollmentRequest } from "./ipc-app-requests.js"
import { createAppInboxRouteRequest, listAppInboxRoutesRequest, removeAppInboxRouteRequest, testAppInboxRouteRequest } from "./ipc-app-requests.js"
import { pauseAppAutomationRequest, setAppInboxRoutePausedRequest } from "./ipc-app-requests.js"
import { grantAppFileRequest, saveAppFileExportRequest } from "./ipc-app-requests.js"
import { prepareDeploymentAppsRequest, previewDeploymentAppsRequest } from "./ipc-app-requests.js"

test("App inspection shares protocol 297 without client owner or host paths", () => {

  assert.deepEqual(listAppInstallationsRequest(), { ListAppInstallations: { after: null, limit: null } })
  assert.deepEqual(listAppInstallationsRequest({ after: "todo", limit: 1 }), { ListAppInstallations: { after: "todo", limit: 1 } })
  assert.deepEqual(getAppInstallationRequest("todo"), { GetAppInstallation: { installation_id: "todo" } })
  assert.deepEqual(getAppInstallationJournalRequest("todo"), { GetAppInstallationJournal: { installation_id: "todo" } })
})

test("App package transport uses opaque handles without owner, path or expiry authority", () => {
  assert.deepEqual(beginAppPackageUploadRequest({ requestId: "retry", expectedSize: 4, sha256: "sha256:digest" }), { BeginAppPackageUpload: { request_id: "retry", expected_size: 4, sha256: "sha256:digest" } })
  assert.deepEqual(putAppPackageUploadChunkRequest({ handle: "opaque", offset: 0, dataBase64: "dGVzdA==", chunkSha256: "sha256:chunk" }), { PutAppPackageUploadChunk: { handle: "opaque", offset: 0, data_base64: "dGVzdA==", chunk_sha256: "sha256:chunk" } })
  assert.deepEqual(getAppPackageUploadRequest("opaque"), { GetAppPackageUpload: { handle: "opaque" } })
  assert.deepEqual(abortAppPackageUploadRequest("opaque"), { AbortAppPackageUpload: { handle: "opaque" } })
})

test("install operation retry and cancellation share kernel ownership without client consent", () => {
  const options = { sessionId: "session", requestId: "retry", uploadHandle: `upload_${"a".repeat(64)}`, expectedPackageDigest: `sha256:${"b".repeat(64)}` }
  assert.deepEqual(beginAppInstallRequest(options), { BeginAppInstall: { session_id: "session", request_id: "retry", upload_handle: options.uploadHandle, expected_package_digest: options.expectedPackageDigest } })
  assert.deepEqual(getAppInstallOperationRequest("retry"), { GetAppInstallOperation: { request_id: "retry" } })
  assert.deepEqual(cancelAppInstallOperationRequest("retry"), { CancelAppInstallOperation: { request_id: "retry" } })
  assert.deepEqual(Object.keys(beginAppInstallRequest(options).BeginAppInstall).sort(), ["expected_package_digest", "request_id", "session_id", "upload_handle"])
})

test("update is fenced on the reviewed generation and otherwise matches install", () => {
  const options = { sessionId: "session", requestId: "retry", installationId: "todo", expectedGeneration: "9007199254740993", uploadHandle: `upload_${"a".repeat(64)}`, expectedPackageDigest: `sha256:${"b".repeat(64)}` }
  assert.deepEqual(beginAppUpdateRequest(options), { BeginAppUpdate: { session_id: "session", request_id: "retry", installation_id: "todo", expected_generation: "9007199254740993", upload_handle: options.uploadHandle, expected_package_digest: options.expectedPackageDigest } })
  assert.deepEqual(Object.keys(beginAppUpdateRequest(options).BeginAppUpdate).sort(), ["expected_generation", "expected_package_digest", "installation_id", "request_id", "session_id", "upload_handle"])
})

test("publisher enrollment sends review material and exact revisions without a client trust decision", () => {
  const options = { sessionId: "session", requestId: "retry", publisherId: "com.example", keyId: "developer",
    publicKeyBase64: Buffer.alloc(32, 7).toString("base64"), expectedRevision: "9007199254740993" }
  const request = beginAppPublisherEnrollmentRequest(options)
  assert.deepEqual(request, { BeginAppPublisherEnrollment: {
    session_id: "session", request_id: "retry", publisher_id: "com.example", key_id: "developer",
    public_key_base64: options.publicKeyBase64, expected_revision: "9007199254740993",
  } })
  assert.deepEqual(getAppPublisherEnrollmentRequest("retry"), { GetAppPublisherEnrollment: { request_id: "retry" } })
  assert.deepEqual(cancelAppPublisherEnrollmentRequest("retry"), { CancelAppPublisherEnrollment: { request_id: "retry" } })
})

test("inbox routes name an installation and its signed incoming event only", () => {
  assert.deepEqual(createAppInboxRouteRequest({ installationId: "todo", routeId: "mail", eventName: "todo_requested",
    sourceEventType: "dev.chariox.dummy/dummy.test", sourceEventVersion: 1 }), { CreateAppInboxRoute: {
    installation_id: "todo", route_id: "mail", event_name: "todo_requested",
    source_event_type: "dev.chariox.dummy/dummy.test", source_event_version: 1 } })
  assert.deepEqual(listAppInboxRoutesRequest("todo"), { ListAppInboxRoutes: { installation_id: "todo" } })
  assert.deepEqual(removeAppInboxRouteRequest("todo", "mail"), { RemoveAppInboxRoute: { installation_id: "todo", route_id: "mail" } })
  assert.deepEqual(setAppInboxRoutePausedRequest("todo", "mail", true), { SetAppInboxRoutePaused: { installation_id: "todo", route_id: "mail", paused: true } })
  assert.deepEqual(pauseAppAutomationRequest("todo", "reminders", 2), { PauseAppAutomation: { installation_id: "todo", automation_id: "reminders", expected_revision: 2 } })
  assert.deepEqual(testAppInboxRouteRequest("todo", "mail", "occ-1", { title: "x" }),
    { TestAppInboxRoute: { installation_id: "todo", route_id: "mail", occurrence_id: "occ-1", payload: { title: "x" } } })
})

test("file grants carry names and bytes for one pending request, never a path", () => {
  assert.deepEqual(grantAppFileRequest("s", "file-pick-1", [{ name: "notes.md", contentsBase64: "IyBO" }]), {
    GrantAppFile: { session_id: "s", operation_id: "file-pick-1", files: [{ name: "notes.md", contents_base64: "IyBO" }] },
  })
})

test("an owner revokes an installation's file requests and unused grants (protocol 394)", async () => {
  const { revokeAppFileGrantsRequest } = await import("./ipc-app-requests.js")
  assert.deepEqual(revokeAppFileGrantsRequest("docs"), { RevokeAppFileGrants: { installation_id: "docs" } })
  assert.deepEqual(revokeAppFileGrantsRequest("docs", "file-pick-1"),
    { RevokeAppFileGrants: { installation_id: "docs", operation_id: "file-pick-1" } })
  const { executeAppCommand } = await import("./shell-app-command.js")
  const sent: unknown[] = []
  const none = await executeAppCommand(["file", "revoke", "docs"], {
    send: async (request) => {
      sent.push(request)
      return { AppFileGrantsRevoked: { installation_id: "docs", requests: 0, files: 0 } }
    },
  })
  assert.deepEqual(sent, [{ RevokeAppFileGrants: { installation_id: "docs" } }])
  assert.equal(none.message, "No open file requests or unused grants for docs.")
  const missing = await executeAppCommand(["file", "revoke", "docs", "file-pick-9"], {
    send: async () => ({ AppRequestFailed: { code: "not_found" } }),
  })
  assert.deepEqual([missing.ok, missing.message], [false, "Not found: check the App installation and the file request id."])
  assert.equal((await executeAppCommand(["file", "revoke"], { send: async () => ({}) })).ok, false)
  assert.equal((await executeAppCommand(["file", "revoke", "docs", "a", "b"], { send: async () => ({}) })).ok, false)
})

test("saving an offered App file names only the session and the offer", () => {
  assert.deepEqual(saveAppFileExportRequest("s", "file-export-1"), { SaveAppFileExport: { session_id: "s", operation_id: "file-export-1" } })
})

test("an inbox route can subscribe to an event generator connection (protocol 358)", async () => {
  assert.deepEqual(createAppInboxRouteRequest({ installationId: "slack", routeId: "mentions", eventName: "mentioned",
    sourceEventType: "app.mentioned", sourceEventVersion: 1,
    connection: { generatorId: "dev.chariox.slack", connectionId: "connection-1", connectionScope: "team:T1" } }),
  { CreateAppInboxRoute: { installation_id: "slack", route_id: "mentions", event_name: "mentioned",
    source_event_type: "app.mentioned", source_event_version: 1,
    connection: { generator_id: "dev.chariox.slack", connection_id: "connection-1", connection_scope: "team:T1" } } })
  const { inboxRequest } = await import("./shell-app-command.js")
  assert.deepEqual(inboxRequest(["add", "slack", "mentions", "mentioned", "app.mentioned",
    "--connection", "dev.chariox.slack/connection-1/team:T1"]),
  { CreateAppInboxRoute: { installation_id: "slack", route_id: "mentions", event_name: "mentioned",
    source_event_type: "app.mentioned", source_event_version: 1,
    connection: { generator_id: "dev.chariox.slack", connection_id: "connection-1", connection_scope: "team:T1" } } })
  assert.equal(inboxRequest(["add", "slack", "r", "e", "t", "--connection", "only-generator"]), null)
})

test("an owner grants, lists and revokes an App's generator connections (protocol 359)", async () => {
  const { grantAppConnectionRequest, revokeAppConnectionRequest, listAppConnectionsRequest } = await import("./ipc-app-requests.js")
  assert.deepEqual(grantAppConnectionRequest("slack", "dev.chariox.slack", "connection-1"),
    { GrantAppConnection: { installation_id: "slack", generator_id: "dev.chariox.slack", connection_id: "connection-1" } })
  assert.deepEqual(revokeAppConnectionRequest("slack", "connection-1"),
    { RevokeAppConnection: { installation_id: "slack", connection_id: "connection-1" } })
  assert.deepEqual(listAppConnectionsRequest("slack"), { ListAppConnections: { installation_id: "slack" } })
  const { executeAppCommand } = await import("./shell-app-command.js")
  const sent: unknown[] = []
  const result = await executeAppCommand(["connection", "grant", "slack", "dev.chariox.slack/connection-1"], {
    send: async (request) => {
      sent.push(request)
      return { AppConnections: { installation_id: "slack", connections: [
        { generator_id: "dev.chariox.slack", connection_id: "connection-1", granted_at_ms: 1, actions: ["notification.reply"] }] } }
    },
  })
  assert.deepEqual(sent, [grantAppConnectionRequest("slack", "dev.chariox.slack", "connection-1")])
  assert.equal(result.message, "connection-1 · dev.chariox.slack · actions: notification.reply")
  assert.equal((await executeAppCommand(["connection", "grant", "slack", "no-slash"], { send: async () => ({}) })).ok, false)
  const undeclared = await executeAppCommand(["connection", "grant", "slack", "dev.chariox.other/connection-1"], {
    send: async () => ({ AppRequestFailed: { code: "invalid_request" } }),
  })
  assert.match(undeclared.message ?? "", /must declare this generator under capabilities\.connections/)
  // Only a grant checks the manifest; list and revoke refusals stay neutral.
  const listed = await executeAppCommand(["connection", "list", "slack"], {
    send: async () => ({ AppRequestFailed: { code: "invalid_request" } }),
  })
  assert.equal(listed.message, "Invalid App request.")
})

test("app set shows each active installation's release and configuration (protocol 361)", async () => {
  const { executeAppCommand } = await import("./shell-app-command.js")
  const sent: unknown[] = []
  const result = await executeAppCommand(["set"], { send: async (request) => {
    sent.push(request)
    return { AppSet: { schema: "chariox.app-set.v1", installations: [{
      installation_id: "slack", app_id: "com.chariox.slack", release: { version: "1.1.0" }, capabilities: {},
      automations: [{}], inbox_routes: [{}, {}], connections: [] }] } }
  } })
  assert.deepEqual(sent, [{ GetAppSet: {} }])
  assert.equal(result.message, "App set (chariox.app-set.v1): 1 active installation\nslack · com.chariox.slack v1.1.0 · 1 automation, 2 inbox routes, 0 connections")
  assert.equal((await executeAppCommand(["set", "extra"], { send: async () => ({}) })).ok, false)
})


test("deployment App consent names the release and carries no approval", () => {
  const request = prepareDeploymentAppsRequest({
    sessionId: "session", requestId: "deploy-apps-1", publicationRef: "publication-1",
    deploymentId: "deployment-1", releaseId: "release-1", packageDigest: `sha256:${"a".repeat(64)}`,
  })
  assert.deepEqual(request, { PrepareDeploymentApps: {
    session_id: "session", request_id: "deploy-apps-1", publication_ref: "publication-1",
    deployment_id: "deployment-1", release_id: "release-1", package_digest: `sha256:${"a".repeat(64)}`,
  } })
  assert.deepEqual(Object.keys(request.PrepareDeploymentApps).sort(), ["deployment_id", "package_digest", "publication_ref", "release_id", "request_id", "session_id"])
})

test("deployment App preview names the publication and optionally a release", () => {
  assert.deepEqual(previewDeploymentAppsRequest("session", "publication-1"), {
    PreviewDeploymentApps: { session_id: "session", publication_ref: "publication-1" },
  })
  assert.deepEqual(previewDeploymentAppsRequest("session", "publication-1", "sha256:release"), {
    PreviewDeploymentApps: { session_id: "session", publication_ref: "publication-1", package_digest: "sha256:release" },
  })
})

test("App host acceptance names only the session and operation, never a client payload or owner", async () => {
  const { acceptAppHostActionRequest } = await import("./ipc-app-requests.js")

  assert.deepEqual(acceptAppHostActionRequest("s", "offer"), { AcceptAppHostAction: { session_id: "s", operation_id: "offer" } })
})

import { restoreAppDataSnapshotRequest } from "./ipc-app-requests.js"
test("snapshot restore binds installation, generation and saved identity without authority", () => {

  assert.deepEqual(restoreAppDataSnapshotRequest("todo", "3", "snapshot-1"), {
    RestoreAppDataSnapshot: { installation_id: "todo", expected_generation: "3", snapshot_id: "snapshot-1" },
  })
})

import { openUserAppViewRequest, listUserAppViewsRequest, closeUserAppViewRequest, getUserAppViewFrontendRequest, callUserAppViewRequest, subscribeUserAppViewsRequest, answerUserDomainInteractionRequest, userAppViewsMinimumProtocolVersion } from "./ipc-app-requests.js"

test("protocol 418 user-domain channel and subscription supply no session or caller authority", () => {
  assert.equal(userAppViewsMinimumProtocolVersion, 443)
  assert.deepEqual(openUserAppViewRequest("todo"), { OpenUserAppView: { installation_id: "todo" } })
  assert.deepEqual(listUserAppViewsRequest(), { ListUserAppViews: {} })
  assert.deepEqual(closeUserAppViewRequest("v"), { CloseUserAppView: { view_id: "v" } })
  assert.deepEqual(getUserAppViewFrontendRequest("v"), { GetUserAppViewFrontend: { view_id: "v" } })
  assert.deepEqual(callUserAppViewRequest("v", "echo", { text: "hi" }), { CallUserAppView: { view_id: "v", method: "echo", input: { text: "hi" } } })
  assert.deepEqual(subscribeUserAppViewsRequest(4), { SubscribeUserAppViews: { after: 4, wait_ms: 25000 } })
  assert.deepEqual(answerUserDomainInteractionRequest({ interactionId: "d", choiceId: "deny" }), { AnswerUserDomainInteraction: { interaction_id: "d", choice_id: "deny", passkey: null, passkey_remember_minutes: null } })
})

test("protocol 418 user-domain view opens client_native explicitly or by default", async () => {
  const { openUserAppViewRequest } = await import("./ipc-app-requests.js")
  assert.deepEqual(openUserAppViewRequest("todo"), { OpenUserAppView: { installation_id: "todo" } })
  assert.deepEqual(openUserAppViewRequest("todo", "client_native"), { OpenUserAppView: { installation_id: "todo", host: "client_native" } })
})


test("a collaborator's App picker names its Room", () => {
  assert.deepEqual(listAppInstallationsRequest({ sessionId: "room" }), {
    ListAppInstallations: { after: null, limit: null, session_id: "room" },
  })
})

test("App subscription controls can be scoped to the caller's Room", () => {
  assert.deepEqual(listAppAutomationsRequest("app", "room"), { ListAppAutomations: { installation_id: "app", session_id: "room" } })
  assert.deepEqual(disableAppAutomationRequest("app", "binding", 2, "room"), { DisableAppAutomation: { installation_id: "app", automation_id: "binding", expected_revision: 2, session_id: "room" } })
})

test("an owner binds, lists and revokes the accounts an App calls a service with", async () => {
  const { grantAppAccountRequest, revokeAppAccountRequest, listAppAccountsRequest } = await import("./ipc-app-requests.js")
  assert.deepEqual(grantAppAccountRequest("github", "work", "github", "cpy-1", "write"),
    { GrantAppAccount: { installation_id: "github", account: "work", credential: "github", vault_credential_id: "cpy-1", allow: "write" } })
  assert.deepEqual(revokeAppAccountRequest("github", "work"), { RevokeAppAccount: { installation_id: "github", account: "work" } })
  assert.deepEqual(listAppAccountsRequest("github"), { ListAppAccounts: { installation_id: "github" } })
  const { executeAppCommand } = await import("./shell-app-command.js")
  const sent: unknown[] = []
  const answer = { AppAccounts: { installation_id: "github",
    credentials: [{ credential: "github", origin: "https://api.github.com", routes: 40, safety: "destructive" }],
    accounts: [{ account: "work", credential: "github", vault_credential_id: "cpy-1", allow: "read", bound_at_ms: 1 }] } }
  const client = { send: async (request: unknown) => { sent.push(request); return answer } }
  const listed = await executeAppCommand(["account", "list", "github"], client)
  assert.equal(listed.message, "needs github · https://api.github.com · 40 routes up to destructive\nwork · github · entry cpy-1 · allows read")
  // Granting without a level is the safest level; the entry is named by id.
  await executeAppCommand(["account", "grant", "github", "work", "github", "cpy-1"], client)
  await executeAppCommand(["account", "grant", "github", "work", "github", "cpy-1", "--allow", "destructive"], client)
  await executeAppCommand(["account", "revoke", "github", "work"], client)
  assert.deepEqual(sent, [
    listAppAccountsRequest("github"),
    grantAppAccountRequest("github", "work", "github", "cpy-1", "read"),
    grantAppAccountRequest("github", "work", "github", "cpy-1", "destructive"),
    revokeAppAccountRequest("github", "work"),
  ])
  for (const bad of [["grant", "github", "work", "github"], ["grant", "github", "work", "github", "cpy-1", "--allow", "root"],
    ["grant", "github", "work", "github", "cpy-1", "--allow"], ["revoke", "github"], ["list"]]) {
    assert.equal((await executeAppCommand(["account", ...bad], { send: async () => ({}) })).ok, false, bad.join(" "))
  }
  const refused = await executeAppCommand(["account", "grant", "github", "work", "other", "cpy-1"], {
    send: async () => ({ AppRequestFailed: { code: "invalid_request" } }),
  })
  assert.match(refused.message ?? "", /must declare this credential/)
})

test("the person gives, lists and ends an answer about an App messaging their agents", async () => {
  const { listAppAgentPermissionsRequest, revokeAppAgentPermissionRequest, setAppAgentPermissionRequest } = await import("./ipc-app-requests.js")
  assert.deepEqual(listAppAgentPermissionsRequest("todo"), { ListAppAgentPermissions: { installation_id: "todo" } })
  assert.deepEqual(revokeAppAgentPermissionRequest("todo", "agent-planner"), { RevokeAppAgentPermission: { installation_id: "todo", agent_id: "agent-planner" } })
  assert.deepEqual(setAppAgentPermissionRequest("todo", "agent-deployer", "deny", { machineId: "kernel-server", agentLabel: "Deployer in Infra on Server" }),
    { SetAppAgentPermission: { installation_id: "todo", agent_id: "agent-deployer", decision: "deny", machine: { machine_id: "kernel-server", agent_label: "Deployer in Infra on Server" } } })
  assert.deepEqual(setAppAgentPermissionRequest("todo", "agent-planner", "always"), { SetAppAgentPermission: { installation_id: "todo", agent_id: "agent-planner", decision: "always" } })
})

test("an owner gives, lists and ends a standing permission, 30 days unless told otherwise", async () => {
  const { grantAppStandingRequest, revokeAppStandingRequest, listAppStandingRequest } = await import("./ipc-app-requests.js")
  assert.deepEqual(grantAppStandingRequest("github", "work", "o/r", "merge", 5),
    { GrantAppStanding: { installation_id: "github", account: "work", repo: "o/r", class: "merge", expires_at_ms: 5 } })
  assert.deepEqual(grantAppStandingRequest("github", "work", "o/r", "review"), { GrantAppStanding: { installation_id: "github", account: "work", repo: "o/r", class: "review" } })
  assert.deepEqual(revokeAppStandingRequest("github", "standing-1"), { RevokeAppStanding: { installation_id: "github", standing_id: "standing-1" } })
  assert.deepEqual(listAppStandingRequest("github"), { ListAppStanding: { installation_id: "github" } })
  const { executeAppCommand } = await import("./shell-app-command.js")
  const sent: Record<string, Record<string, unknown>>[] = []
  const answer = { AppStanding: { installation_id: "github", standing: [
    { standing_id: "standing-1", account: "work", repo: "o/r", class: "merge", created_at_ms: 1, expires_at_ms: 86_400_000, uses: 2 },
    { standing_id: "standing-2", account: "work", repo: "o/s", class: "close", created_at_ms: 1, uses: 0 }] } }
  const client = { send: async (request: unknown) => { sent.push(request as Record<string, Record<string, unknown>>); return answer } }
  const listed = await executeAppCommand(["standing", "list", "github"], client)
  assert.equal(listed.message, "standing-1 · o/r · merge · account work · until 1970-01-02T00:00:00.000Z · used 2×\nstanding-2 · o/s · close · account work · until revoked · used 0×")
  const before = Date.now()
  await executeAppCommand(["standing", "grant", "github", "work", "o/r", "merge"], client)
  await executeAppCommand(["standing", "grant", "github", "work", "o/r", "merge", "--days", "7"], client)
  await executeAppCommand(["standing", "grant", "github", "work", "o/r", "merge", "--never"], client)
  await executeAppCommand(["standing", "revoke", "github", "standing-1"], client)
  const sendGrant = await executeAppCommand(["standing", "grant", "mail", "work", "*", "send_message"], client)
  assert.equal(sendGrant.ok, true, "CLI standing grant accepts send_message")
  assert.equal((sent[5]!.GrantAppStanding as Record<string, unknown>).class, "send_message")
  const days = (index: number) => Math.round(((sent[index]!.GrantAppStanding!.expires_at_ms as number) - before) / 86_400_000)
  assert.deepEqual([days(1), days(2)], [30, 7])
  assert.equal("expires_at_ms" in sent[3]!.GrantAppStanding!, false, "--never sends no expiry")
  assert.deepEqual(sent[4], revokeAppStandingRequest("github", "standing-1"))
  for (const bad of [["grant", "github", "work", "o/r", "force_push"], ["grant", "github", "work", "o/r", "merge", "--days", "0"], ["grant", "github", "work", "o/r", "merge", "--days"],
    ["grant", "github", "work", "o/r", "merge", "--forever"], ["revoke", "github"], ["list"]]) {
    assert.equal((await executeAppCommand(["standing", ...bad], { send: async () => ({}) })).ok, false, bad.join(" "))
  }
})

test("protocol 1032 App OAuth requests serialize cleanly without secrets", async () => {
  const { startAppOAuthRequest, getAppOAuthStatusRequest, cancelAppOAuthRequest } = await import("./ipc-app-requests.js")
  assert.deepEqual(
    startAppOAuthRequest({
      installationId: "inst-mail",
      providerId: "google",
      vaultCredentialId: "mail-gmail-oauth",
      scopes: ["https://mail.google.com/"],
      tcpEndpoints: [{ host: "imap.gmail.com", port: 993 }],
      loginHint: "alice@gmail.com",
      presentInSessionId: "room-1",
      bindOnComplete: { account: "gmail-main", credential: "mail-account", allow: "write" },
    }),
    {
      StartAppOAuth: {
        installation_id: "inst-mail",
        provider_id: "google",
        vault_credential_id: "mail-gmail-oauth",
        scopes: ["https://mail.google.com/"],
        tcp_endpoints: [{ host: "imap.gmail.com", port: 993 }],
        login_hint: "alice@gmail.com",
        present_in_session_id: "room-1",
        bind_on_complete: { account: "gmail-main", credential: "mail-account", allow: "write" },
      },
    },
  )
  assert.deepEqual(getAppOAuthStatusRequest("oauth-123"), {
    GetAppOAuthStatus: { flow_id: "oauth-123" },
  })
  assert.deepEqual(cancelAppOAuthRequest("oauth-123"), {
    CancelAppOAuth: { flow_id: "oauth-123" },
  })
})
