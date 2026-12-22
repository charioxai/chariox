import {
  configureAppAutomationRequest, controlAppWorkerRequest, disableAppAutomationRequest, getAppInstallationJournalRequest,
  getAppInstallationRequest, getAppWorkerRequest, listAppAutomationsRequest, listAppInstallationsRequest,
  getAppLogsRequest, openAppViewRequest, uninstallAppRequest, createAppInboxRouteRequest, listAppInboxRoutesRequest,
  type AppInboxConnection,
  removeAppInboxRouteRequest, setAppInboxRoutePausedRequest, pauseAppAutomationRequest, testAppInboxRouteRequest,
  grantAppConnectionRequest, revokeAppConnectionRequest, listAppConnectionsRequest, getAppSetRequest,
  grantAppAccountRequest, revokeAppAccountRequest, listAppAccountsRequest, type AppAccountAllow,
  type AppAccountAuthKind, type AppAccountEndpoint,
  grantAppStandingRequest, revokeAppStandingRequest, listAppStandingRequest, type AppStandingClass,
  revokeAppFileGrantsRequest, inspectAppViewRequest,
} from "./ipc-app-requests.js"
import type { AppViewCatalog, AppViewInspection, AppAutomationSummary, AppAccountSummary, AppConnectionSummary, AppStandingSummary, AppCredentialSummary, AppInboxRouteSummary, AppInstallationSummary, AppUpdateSummary, AppWorkerSummary } from "./kernel-types-apps.js"
import { LocalIpcError } from "./local-ipc-error.js"
import type { ShellCommandResult } from "./shell-core.js"

type Client = { send(request: Record<string, unknown>): Promise<Record<string, unknown>> }
const usage = [
  "usage: app list [--after <installation-id>] [--limit <1..100>] | status <installation-id> | journal <installation-id> | set",
  "       app logs <installation-id> [--after <sequence>]",
  "       app worker <installation-id> | start <installation-id> | stop <installation-id> | restart <installation-id>",
  "       app actions [--tab <target-id>] [--session <session-id>] [--json]",
  "       app open <installation-id> [--session <session-id>] | uninstall <installation-id> [--generation <n>] [--delete-data]",
  "       app automation list <installation-id>",
  "       app automation add <installation-id> <automation-id> <event> <session-id> <workflow> [--queue <queue>] [--scheduled] [--revision <n>]",
  "       app automation disable <installation-id> <automation-id> <revision> | pause <installation-id> <automation-id> <revision>",
  "       app inbox list <installation-id> | remove <installation-id> <route-id> | pause <installation-id> <route-id> | resume <installation-id> <route-id>",
  "       app inbox add <installation-id> <route-id> <event> <source-event-type> [--version <n>] [--connection <generator>/<connection-id>/<scope>] [--filter-json <object>]",
  "       app inbox test <installation-id> <route-id> <occurrence-id> '<json-payload>'",
  "       app connection list <installation-id> | grant <installation-id> <generator>/<connection-id> | revoke <installation-id> <connection-id>",
  "       app account list <installation-id> | grant <installation-id> <account> <credential> <vault-entry-id> [--allow read|write|destructive] [--auth-kind http_bearer|secret|oauth2] [--tcp-endpoint <host:port>...] | revoke <installation-id> <account>",
  "       app standing list <installation-id> | grant <installation-id> <account> <owner/repo> <merge|close|delete_branch|review|send_message> [--days <n>|--never] | revoke <installation-id> <standing-id>",
  "       app file revoke <installation-id> [<operation-id>]",
].join("\n")

/** `/app` arguments with an `inbox test` payload taken from the raw line, so
 * every shell passes the JSON exactly as typed, quotes and spaces included. */
export function appCommandArgs(raw: string, args: readonly string[]): string[] {
  const test = /^\/?app\s+inbox\s+test\s+(\S+)\s+(\S+)\s+(\S+)\s+([\s\S]+)$/.exec(raw.trim())
  return test ? ["inbox", "test", test[1]!, test[2]!, test[3]!, test[4]!.trim()] : [...args]
}

export async function executeAppCommand(
  args: string[],
  client: Client,
  defaults: { sessionId?: string | undefined; appCommandPrefix?: string } = {},
): Promise<ShellCommandResult> {
  const [action = "list", ...rest] = args
  let request: Record<string, unknown>
  let catalogJson = false
  if (action === "actions") {
    let session = defaults.sessionId, target: string | undefined
    const seen = new Set<string>()
    for (let i = 0; i < rest.length; i++) {
      const flag = rest[i]!
      if (seen.has(flag)) return { ok: false, message: usage }
      seen.add(flag)
      if (flag === "--json") catalogJson = true
      else if ((flag === "--session" || flag === "--tab") && rest[i+1] && !rest[i+1]!.startsWith("--")) {
        if (flag === "--session") session = rest[++i]!
        else target = rest[++i]!
      } else return { ok: false, message: usage }
    }
    if (!session) return { ok: false, message: "Attach to a Room or pass --session before /app actions." }
    request = inspectAppViewRequest(session, target)
  } else if (action === "list") {
    const options: { after?: string; limit?: number } = {}
    for (let index = 0; index < rest.length; index += 2) {
      const flag = rest[index]
      const value = rest[index + 1]
      if (value == null || value.startsWith("--")) return { ok: false, message: usage }
      if (flag === "--after" && options.after == null) options.after = value
      else if (flag === "--limit" && options.limit == null && /^\d+$/.test(value) && Number(value) >= 1 && Number(value) <= 100) options.limit = Number(value)
      else return { ok: false, message: usage }
    }
    request = listAppInstallationsRequest(options)
  } else if (action === "set" && rest.length === 0) {
    request = getAppSetRequest()
  } else if ((action === "status" || action === "journal") && rest.length === 1 && rest[0]) {
    request = action === "status" ? getAppInstallationRequest(rest[0]) : getAppInstallationJournalRequest(rest[0])
  } else if (action === "logs" && rest[0] && (rest.length === 1 || (rest.length === 3 && rest[1] === "--after" && /^\d{1,19}$/.test(rest[2] ?? "")))) {
    request = getAppLogsRequest(rest[0], rest[2])
  } else if (action === "worker" && rest.length === 1 && rest[0]) {
    request = getAppWorkerRequest(rest[0])
  } else if ((action === "start" || action === "stop" || action === "restart") && rest.length === 1 && rest[0]) {
    request = controlAppWorkerRequest(rest[0], action)
  } else if (action === "open") {
    if (!rest[0] || rest[0].startsWith("--") || !(rest.length === 1 ||
      (rest.length === 3 && rest[1] === "--session" && rest[2] && !rest[2].startsWith("--")))) {
      return { ok: false, message: "usage: app open <installation-id> [--session <session-id>]" }
    }
    const sessionId = rest[2] ?? defaults.sessionId
    if (!sessionId) return { ok: false, message: "Attach to a session or pass --session to open an App view." }
    request = openAppViewRequest(sessionId, rest[0])
  } else if (action === "uninstall" && rest[0] && uninstallFlags(rest.slice(1))) {
    // Fenced by --generation (the one the user reviewed) or, by default, the
    // generation read just now; the kernel refuses a stale one without effect.
    const flags = uninstallFlags(rest.slice(1))!
    let generation = flags.generation
    if (!generation) {
      const current = await client.send(getAppInstallationRequest(rest[0]))
      const installation = (current.AppInstallation as { installation?: AppInstallationSummary } | undefined)?.installation
      if (!installation) return appFailure(current)
      generation = installation.generation
    }
    request = uninstallAppRequest(rest[0], generation, flags.deleteData)
  } else if (action === "inbox") {
    const parsed = inboxRequest(rest)
    if (!parsed) return { ok: false, message: usage }
    request = parsed
  } else if (action === "connection") {
    const [verb, installation, target] = rest
    if (verb === "list" && installation && rest.length === 2) request = listAppConnectionsRequest(installation)
    else if (verb === "revoke" && installation && target && rest.length === 3) request = revokeAppConnectionRequest(installation, target)
    else if (verb === "grant" && installation && target && rest.length === 3 && /^[^/]+\/[^/]+$/.test(target)) {
      const [generatorId = "", connectionId = ""] = target.split("/")
      request = grantAppConnectionRequest(installation, generatorId, connectionId)
    } else return { ok: false, message: usage }
  } else if (action === "account") {
    const [verb, installation, account, credential, entry, ...flags] = rest
    if (verb === "list" && installation && rest.length === 2) request = listAppAccountsRequest(installation)
    else if (verb === "revoke" && installation && account && rest.length === 3) request = revokeAppAccountRequest(installation, account)
    else if (verb === "grant" && installation && account && credential && entry) {
      const parsed = parseAccountGrantFlags(flags)
      if (!parsed) return { ok: false, message: usage }
      request = grantAppAccountRequest(installation, account, credential, entry, parsed.allow, {
        ...(parsed.authKind ? { authKind: parsed.authKind } : {}),
        ...(parsed.tcpEndpoints.length ? { tcpEndpoints: parsed.tcpEndpoints } : {}),
      })
    } else return { ok: false, message: usage }
  } else if (action === "standing") {
    const [verb, installation, account, repo, standingClass, ...flags] = rest
    const day = 24 * 60 * 60 * 1000
    // A standing permission ends in 30 days unless the owner says otherwise.
    const days = flags.length === 0 ? 30 : flags.length === 2 && flags[0] === "--days" && /^[1-9][0-9]{0,3}$/.test(flags[1]!) ? Number(flags[1]) : flags.length === 1 && flags[0] === "--never" ? null : undefined
    if (verb === "list" && installation && rest.length === 2) request = listAppStandingRequest(installation)
    else if (verb === "revoke" && installation && account && rest.length === 3) request = revokeAppStandingRequest(installation, account)
    else if (verb === "grant" && installation && account && repo && days !== undefined && (standingClass === "merge" || standingClass === "close" || standingClass === "delete_branch" || standingClass === "review" || standingClass === "send_message")) {
      request = grantAppStandingRequest(installation, account, repo, standingClass as AppStandingClass, days === null ? undefined : Date.now() + days * day)
    } else return { ok: false, message: usage }
  } else if (action === "file" && rest[0] === "revoke" && rest[1] && rest.length <= 3) {
    request = revokeAppFileGrantsRequest(rest[1], rest[2])
  } else if (action === "automation") {
    const parsed = automationRequest(rest)
    if (!parsed) return { ok: false, message: usage }
    request = parsed
  } else return { ok: false, message: usage }

  let response: Record<string, unknown>
  try {
    response = await client.send(request)
  } catch (error) {
    // Only a worker control or an uninstall ends this way: the client does not
    // resend one the kernel may be running, so its outcome is checked, not retried.
    if (!(error instanceof LocalIpcError && error.code === "outcome_unknown")) throw error
    const check = action === "uninstall" ? `app status ${rest[0]}` : `app worker ${rest[0]}`
    return { ok: false, message: `The kernel did not answer, so the ${action} may still happen. Check with ${check} before trying again.` }
  }
  if (hasOwn(response, "AppRequestFailed") && response.AppRequestFailed) return appFailure(response, action === "connection" || action === "account" || action === "standing" || action === "file" ? `${action} ${rest[0]}` : action)
  if (hasOwn(response, "AppLogs") && response.AppLogs) {
    const data = expect<{ installation_id: string; entries: AppLogEntry[] }>(response, "AppLogs")
    const entries = Array.isArray(data.entries) ? data.entries : []
    const lines = entries.map(formatLogEntry)
    const last = entries.at(-1)
    if (last) lines.push(`More: app logs ${data.installation_id} --after ${last.sequence}`)
    return { ok: true, message: lines.join("\n") || "No App log entries.", data }
  }
  if (action === "uninstall") {
    const data = expect<{ installation: AppInstallationSummary }>(response, "AppInstallation")
    const kept = data.installation.data_kept
      ? `Its data is kept: app update ${data.installation.installation_id} <package> reinstalls into it.`
      : "Its data is deleted."
    return { ok: true, message: `Uninstalled ${data.installation.installation_id}. ${kept}`, data }
  }
  if (action === "list") {
    const page = expect<{ installations: AppInstallationSummary[]; next_cursor: string | null }>(response, "AppInstallationsListed")
    const installations = Array.isArray(page.installations) ? page.installations : []
    const lines = installations.map(formatInstallation)
    if (page.next_cursor) lines.push(`Next page: app list --after ${JSON.stringify(page.next_cursor)}`)
    return { ok: true, message: lines.join("\n") || "No App installations.", data: page }
  }
  if (action === "status") {
    const data = expect<{ installation: AppInstallationSummary }>(response, "AppInstallation")
    return { ok: true, message: formatInstallation(data.installation), data }
  }
  if (hasOwn(response, "AppViewInspected") && response.AppViewInspected) {
    const data = expect<AppViewInspection>(response, "AppViewInspected")
    return { ok: true, message: catalogJson ? appViewCatalogJson(data) : formatAppViewInspection(data), data }
  }
  if (hasOwn(response, "AppViewOpened") && response.AppViewOpened) {
    const data = expect<{ installation_id: string; target_id: string; origin: string; bound_agent_id?: string | null }>(response, "AppViewOpened")
    const bound = data.bound_agent_id ? ` Its tools are available to the focus agent (${data.bound_agent_id}).` : ""
    return { ok: true, message: `Opened ${data.installation_id} as a Room browser Tab (${data.origin}). Use /room view to see it.${bound}`, data }
  }
  if (hasOwn(response, "AppConnections") && response.AppConnections) {
    const data = expect<{ installation_id: string; connections: AppConnectionSummary[] }>(response, "AppConnections")
    const connections = Array.isArray(data.connections) ? data.connections : []
    const lines = connections.map((connection) =>
      `${connection.connection_id} · ${connection.generator_id} · actions: ${(Array.isArray(connection.actions) ? connection.actions : []).join(", ") || "none declared"}`)
    return { ok: true, message: lines.join("\n") || "No connections granted to this App.", data }
  }
  if (hasOwn(response, "AppAccounts") && response.AppAccounts) {
    const data = expect<{ installation_id: string; credentials: AppCredentialSummary[]; accounts: AppAccountSummary[] }>(response, "AppAccounts")
    const credentials = Array.isArray(data.credentials) ? data.credentials : []
    const accounts = Array.isArray(data.accounts) ? data.accounts : []
    const wants = credentials.map((c) => `${c.credential} · ${c.origin} · ${c.routes} routes up to ${c.safety}`)
    const bound = accounts.map((a) => {
      const extras: string[] = []
      if (a.auth_kind && a.auth_kind !== "http_bearer") extras.push(a.auth_kind)
      if (Array.isArray(a.tcp_endpoints) && a.tcp_endpoints.length) extras.push(`tcp ${a.tcp_endpoints.map((ep) => `${ep.host}:${ep.port}`).join(",")}`)
      if (a.vault_binding_id) extras.push(`binding ${a.vault_binding_id}`)
      return `${a.account} · ${a.credential} · entry ${a.vault_credential_id} · allows ${a.allow}${extras.length ? ` · ${extras.join(" · ")}` : ""}`
    })
    return { ok: true, message: [...wants.map((line) => `needs ${line}`), ...bound].join("\n") || "This App declares no credentialed destination.", data }
  }
  if (hasOwn(response, "AppStanding") && response.AppStanding) {
    const data = expect<{ installation_id: string; standing: AppStandingSummary[] }>(response, "AppStanding")
    const standing = Array.isArray(data.standing) ? data.standing : []
    const lines = standing.map((s) => `${s.standing_id} · ${s.repo} · ${s.class} · account ${s.account} · ${s.expires_at_ms === undefined ? "until revoked" : `until ${formatSafeIsoTimestamp(s.expires_at_ms)}`} · used ${s.uses}×`)
    return { ok: true, message: lines.join("\n") || "No standing permissions for this App.", data }
  }
  if (hasOwn(response, "AppFileGrantsRevoked") && response.AppFileGrantsRevoked) {
    const data = expect<{ installation_id: string; requests: number; files: number }>(response, "AppFileGrantsRevoked")
    if (data.requests === 0) return { ok: true, message: `No open file requests or unused grants for ${data.installation_id}.`, data }
    const plural = (count: number, noun: string) => `${count} ${noun}${count === 1 ? "" : "s"}`
    return { ok: true, message: `Revoked ${plural(data.requests, "file request")} for ${data.installation_id}; `
      + `${plural(data.files, "granted file")} the App had not imported ${data.files === 1 ? "was" : "were"} dropped. `
      + "Files it already imported stay in its data.", data }
  }
  if (hasOwn(response, "AppSet") && response.AppSet) {
    const data = expect<{ schema: string; installations: Array<{ installation_id: string; app_id: string;
      release: { version: string }; automations: unknown[]; inbox_routes: unknown[]; connections: unknown[] }> }>(response, "AppSet")
    const plural = (count: number, noun: string) => `${count} ${noun}${count === 1 ? "" : "s"}`
    const installations = Array.isArray(data.installations) ? data.installations : []
    const lines = installations.map((installation) => `${installation.installation_id} · ${installation.app_id} v${installation.release.version} · `
      + `${plural(Array.isArray(installation.automations) ? installation.automations.length : 0, "automation")}, ${plural(Array.isArray(installation.inbox_routes) ? installation.inbox_routes.length : 0, "inbox route")}, `
      + `${plural(Array.isArray(installation.connections) ? installation.connections.length : 0, "connection")}`)
    return { ok: true, message: [`App set (${data.schema}): ${plural(installations.length, "active installation")}`, ...lines].join("\n"), data }
  }
  if (hasOwn(response, "AppWorker") && response.AppWorker) {
    const data = expect<{ worker: AppWorkerSummary }>(response, "AppWorker")
    return { ok: true, message: formatWorker(data.worker, defaults.appCommandPrefix ?? "app"), data }
  }
  if (hasOwn(response, "AppAutomations") && response.AppAutomations) {
    const data = expect<{ installation_id: string; automations: AppAutomationSummary[] }>(response, "AppAutomations")
    const automations = Array.isArray(data.automations) ? data.automations : []
    return { ok: true, message: automations.map(formatAutomation).join("\n") || "No App automations.", data }
  }
  if (hasOwn(response, "AppInboxRoutes") && response.AppInboxRoutes) {
    const data = expect<{ installation_id: string; routes: AppInboxRouteSummary[] }>(response, "AppInboxRoutes")
    const routes = Array.isArray(data.routes) ? data.routes : []
    return { ok: true, message: routes.map(formatInboxRoute).join("\n") || "No App inbox routes.", data }
  }
  if (hasOwn(response, "AppInboxOccurrenceAccepted") && response.AppInboxOccurrenceAccepted) {
    const data = expect<{ route_id: string; occurrence_id: string; duplicate: boolean }>(response, "AppInboxOccurrenceAccepted")
    const note = data.duplicate ? "was already accepted" : "accepted; the App receives it shortly"
    return { ok: true, message: `Occurrence ${data.occurrence_id} on ${data.route_id} ${note}.`, data }
  }
  if (hasOwn(response, "AppAutomation") && response.AppAutomation) {
    const data = expect<{ installation_id: string; automation: AppAutomationSummary }>(response, "AppAutomation")
    return { ok: true, message: formatAutomation(data.automation), data }
  }
  const data = expect<{ installation_id: string; updates: AppUpdateSummary[] }>(response, "AppInstallationJournal")
  const updates = Array.isArray(data.updates) ? data.updates : []
  return {
    ok: true,
    message: updates.map(update => `Generation ${update.generation}: ${update.release.version} · ${update.phase} · ${update.decision}`).join("\n") || "No retained App updates.",
    data,
  }
}

function automationRequest(args: string[]): Record<string, unknown> | null {
  const [verb, installation, ...rest] = args
  if (!installation) return null
  if (verb === "list" && rest.length === 0) return listAppAutomationsRequest(installation)
  if (verb === "disable" && rest.length === 2 && /^\d+$/.test(rest[1] ?? "")) {
    const rev = Number(rest[1])
    if (!Number.isSafeInteger(rev)) return null
    return disableAppAutomationRequest(installation, rest[0] ?? "", rev)
  }
  if (verb === "pause" && rest.length === 2 && /^\d+$/.test(rest[1] ?? "")) {
    const rev = Number(rest[1])
    if (!Number.isSafeInteger(rev)) return null
    return pauseAppAutomationRequest(installation, rest[0] ?? "", rev)
  }
  if (verb !== "add" || rest.length < 4) return null
  const [automationId, eventName, sessionId, publicationRef, ...flags] = rest
  let queueRef: string | undefined
  let scheduled = false
  let expectedRevision = 0
  for (let index = 0; index < flags.length; index += 1) {
    const flag = flags[index]
    const value = flags[index + 1]
    if (flag === "--scheduled") scheduled = true
    else if (flag === "--queue" && value && queueRef === undefined) { queueRef = value; index += 1 }
    else if (flag === "--revision" && value && /^\d+$/.test(value) && Number.isSafeInteger(Number(value))) { expectedRevision = Number(value); index += 1 }
    else return null
  }
  return configureAppAutomationRequest({
    installationId: installation, automationId: automationId ?? "", expectedRevision,
    eventName: eventName ?? "", sessionId: sessionId ?? "", publicationRef: publicationRef ?? "",
    ...(queueRef === undefined ? {} : { queueRef }), scheduled,
  })
}

/** `app inbox ...` arguments to a kernel request, or null when malformed. */
export function inboxRequest(args: string[]): Record<string, unknown> | null {
  const [verb, installation, ...rest] = args
  if (!installation) return null
  if (verb === "list" && rest.length === 0) return listAppInboxRoutesRequest(installation)
  if (verb === "remove" && rest.length === 1 && rest[0]) return removeAppInboxRouteRequest(installation, rest[0])
  if ((verb === "pause" || verb === "resume") && rest.length === 1 && rest[0]) {
    return setAppInboxRoutePausedRequest(installation, rest[0], verb === "pause")
  }
  // The JSON payload is the rest of the line: a terminal splits it at spaces.
  if (verb === "test" && rest.length >= 3 && rest[0] && rest[1]) {
    try {
      return testAppInboxRouteRequest(installation, rest[0], rest[1], JSON.parse(rest.slice(2).join(" ")))
    } catch {
      return null
    }
  }
  if (verb !== "add" || rest.length < 3 || rest.length % 2 === 0) return null
  const [routeId, eventName, sourceEventType, ...flags] = rest
  if (!routeId || !eventName || !sourceEventType) return null
  let version = 1
  let connection: AppInboxConnection | undefined
  let filter: unknown
  for (let index = 0; index < flags.length; index += 2) {
    const [flag, value = ""] = [flags[index], flags[index + 1]]
    if (flag === "--version" && /^[1-9]\d{0,8}$/.test(value)) version = Number(value)
    else if (flag === "--filter-json") {
      try { filter = JSON.parse(value) } catch { return null }
      if (!filter || typeof filter !== "object" || Array.isArray(filter)) return null
    }
    else if (flag === "--connection") {
      // generator/connection-id/scope; the scope may itself contain slashes.
      const [generatorId, connectionId, ...scope] = value.split("/")
      if (!generatorId || !connectionId || scope.length === 0 || !scope.join("/")) return null
      connection = { generatorId, connectionId, connectionScope: scope.join("/") }
    } else return null
  }
  if (filter !== undefined) { if (!connection) return null; connection.filter = filter }
  return createAppInboxRouteRequest({
    installationId: installation, routeId, eventName, sourceEventType, sourceEventVersion: version,
    ...(connection ? { connection } : {}),
  })
}

function formatInboxRoute(route: AppInboxRouteSummary): string {
  const overflow = route.overflow_rejected > 0 ? `, ${route.overflow_rejected} overflow-rejected attempts` : ""
  const counts = `${route.pending} pending, ${route.delivered} delivered, ${route.failed} failed, ${route.expired} expired${overflow}`
  const source = route.connection ? ` from ${route.connection.generator_id} (${route.connection.connection_scope})` : ""
  return `${route.route_id} · ${route.source_event_type} v${route.source_event_version}${source} → ${route.event_name}${route.paused ? " · paused" : ""} · ${counts}`
}

function workerFailureHint(worker: AppWorkerSummary): string {
  switch (worker.failure) {
    case "app_lifecycle_disk_space":
      return `: not enough free disk space on the host; app logs ${worker.installation_id} says how much to free`
    case "app_wasm_containment":
      return ": this computer cannot isolate the App worker, so the App was not started; your App data is retained. "
        + "On Linux, App files need Landlock (Linux 5.13 or later); on macOS, reinstall Chariox so its signed App worker is intact"
    default:
      return ""
  }
}

function formatWorker(worker: AppWorkerSummary, commandPrefix: string): string {
  const enabled = worker.enabled ? "" : " (stopped by user)"
  const hint = workerFailureHint(worker)
  const failure = worker.failure ? ` · ${worker.failure}${hint}` : ""
  const recovery = worker.phase === "quarantined"
    ? ` · explicit start required: ${commandPrefix} start ${JSON.stringify(worker.installation_id)}`
    : ""
  return `${worker.installation_id} · ${worker.phase.replace("_", " ")}${recovery}${enabled}${failure}`
}

function formatAutomation(automation: AppAutomationSummary): string {
  const scheduled = automation.scheduled ? " · scheduled" : ""
  return `${automation.automation_id} · ${automation.event_name} v${automation.event_version} → workflow ${automation.publication_id} (queue ${automation.queue_id}) · ${automation.status} · revision ${automation.revision}${scheduled}`
}

function formatInstallation(app: AppInstallationSummary): string {
  const version = app.active_release ? `version ${app.active_release.version}; digest ${app.active_release.package_digest}` : "no active release"
  const pending = app.pending_generation == null ? "" : `; pending generation ${app.pending_generation}`
  const paused = app.admission_paused ? "; admission paused" : ""
  const kept = app.data_kept ? "; data kept" : ""
  return `${app.installation_id} · ${app.app_id} · ${version}; generation ${app.generation}${pending}${paused}${kept}`
}

function uninstallFlags(args: string[]): { generation?: string; deleteData: boolean } | null {
  const flags: { generation?: string; deleteData: boolean } = { deleteData: false }
  for (let index = 0; index < args.length; index += 1) {
    const arg = args[index]
    if (arg === "--delete-data" && !flags.deleteData) flags.deleteData = true
    else if (arg === "--generation" && !flags.generation && /^\d{1,19}$/.test(args[index + 1] ?? "")) flags.generation = args[++index]!
    else return null
  }
  return flags
}

function hasOwn(record: Record<string, unknown>, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(record, key)
}

function formatSafeIsoTimestamp(timestampMs: number): string {
  if (typeof timestampMs !== "number" || !Number.isFinite(timestampMs)) return "unknown-time"
  const date = new Date(timestampMs)
  return Number.isNaN(date.getTime()) ? "unknown-time" : date.toISOString()
}

function expect<T>(response: Record<string, unknown>, variant: string): T {
  const value = hasOwn(response, variant) ? response[variant] : undefined
  if (value == null || typeof value !== "object" || Array.isArray(value)) throw new Error(`Expected ${variant} response`)
  return value as T
}

function appFailure(response: Record<string, unknown>, action?: string): ShellCommandResult {
  const failure = (hasOwn(response, "AppRequestFailed") && response.AppRequestFailed ? response.AppRequestFailed : { code: "unexpected" }) as { code?: string }
  const messages: Record<string, string> = {
    unauthorized: "This connection is not authorized to access Apps.",
    not_found: action === "automation"
      ? "Not found: check the App installation, session, workflow or automation."
      : action === "inbox" ? "Not found: check the App installation and route."
      : action?.startsWith("connection") ? "Not found: check the App installation and the connection id."
      : action?.startsWith("account") ? "Not found: check the App installation and the account name."
      : action?.startsWith("standing") ? "Not found: bind the account first (app account grant), and check the App installation and the standing permission id."
      : action === "file revoke" ? "Not found: check the App installation and the file request id."
      : "App installation not found.",
    invalid_request: action === "inbox"
      ? "Invalid App request: the event must be one the App declares as incoming, and a payload must match its schema."
      : action === "account grant"
        ? "Invalid App request: the App must declare this credential, and the Vault entry must be made for HTTP use at its origin (chariox.vault.copy_for_use makes one)."
      : action === "standing grant"
        ? "Invalid App request: the repository must be owner/name, the expiry in the future, and the App must declare an action of this class."
      : action === "connection grant"
        ? "Invalid App request: the App's signed manifest must declare this generator under capabilities.connections."
        : "Invalid App request.",
    busy: "App requests are busy. Try again shortly.",
    receipt_expired: "App receipt expired. This request was not re-executed; check the App state before issuing a new command.",
    storage_unavailable: "App storage is unavailable.",
    reserved_publisher: "local_dev is the kernel's own publisher for Apps pushed from a developer Room; it cannot be enrolled.",
    conflict: "The request conflicts with the App's current state (for example a stale revision). Refresh and try again.",
    limit_exceeded: "An App limit was reached.",
  }
  const code = typeof failure.code === "string" ? failure.code : ""
  return { ok: false, message: hasOwn(messages, code) ? messages[code]! : "App request failed.", data: failure }
}

type AppLogEntry = { sequence: string; at_ms: number; level: string; message: string; fields: Record<string, unknown> }

// App-authored text: C0/C1 controls and bidi overrides are shown escaped,
// never interpreted (U+009B is CSI in 8-bit terminals such as xterm.js).
function formatLogEntry(entry: AppLogEntry): string {
  const safe = (value: string) => value.replace(/[\u0000-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069]/g, (c) => `\\u${c.charCodeAt(0).toString(16).padStart(4, "0")}`)
  const fields = entry.fields && typeof entry.fields === "object" && Object.keys(entry.fields).length ? ` ${safe(JSON.stringify(entry.fields))}` : ""
  return `${formatSafeIsoTimestamp(entry.at_ms)} ${String(entry.level ?? "").toUpperCase().padEnd(5)} ${safe(String(entry.message ?? ""))}${fields}`
}

/** Kept compact so the DEV panel can show the exact catalog JSON bytes. */
export function appViewCatalogJson(view: AppViewInspection): string {
  if (typeof view.catalog_json !== "string") throw new Error("The kernel returned an invalid App catalog")
  return view.catalog_json
}
export function formatAppViewInspection(view: AppViewInspection): string {
  let parsed: unknown
  try {
    parsed = JSON.parse(appViewCatalogJson(view))
  } catch {
    throw new Error("The kernel returned an invalid App catalog")
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error("The kernel returned an invalid App catalog")
  }
  const catalog = parsed as Partial<AppViewCatalog>
  if (!Array.isArray(catalog.actions) || !Array.isArray(catalog.registrations) || !Array.isArray(catalog.warnings)) {
    throw new Error("The kernel returned an invalid App catalog")
  }
  const text = (value: string) => value.replace(/[\u0000-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069]/gu,
    char => "\\u" + char.charCodeAt(0).toString(16).padStart(4, "0"))
  const lines = [`${view.development ? "DEV " : ""}App ${text(view.installation_id)} · generation ${text(view.generation)} · Tab ${text(view.target_id)}`, "Signed actions:"]
  for (const action of catalog.actions) lines.push(`${text(action.name)} · ${action.effect} · ${text(action.description)}\n  input: ${text(JSON.stringify(action.inputSchema))}${action.outputSchema ? `\n  output: ${text(JSON.stringify(action.outputSchema))}` : ""}${action.approvalReason ? `\n  approval: ${text(action.approvalReason)}` : ""}${action.confirmationView ? `\n  confirms with the person using: ${text(action.confirmationView)}` : ""}`)
  if (!catalog.actions.length) lines.push("No signed UI actions in this release.")
  lines.push("View registrations:", ...catalog.registrations.map(action => text(JSON.stringify(action))))
  lines.push(`State: ${text(JSON.stringify(catalog.state))}`, "Coverage warnings:", ...catalog.warnings.map(warning => `${text(warning.code)}: ${text(warning.message)}`))
  if (!catalog.warnings.length) lines.push("None.")
  return lines.join("\n")
}

function parseTcpEndpoint(raw: string): AppAccountEndpoint | null {
  const trimmed = raw.trim()
  if (!trimmed) return null
  let host = ""
  let portStr = ""
  if (trimmed.startsWith("[")) {
    const close = trimmed.indexOf("]:")
    if (close <= 1) return null
    host = trimmed.slice(1, close).trim()
    portStr = trimmed.slice(close + 2).trim()
  } else {
    const colon = trimmed.lastIndexOf(":")
    if (colon <= 0 || trimmed.indexOf(":") !== colon) return null
    host = trimmed.slice(0, colon).trim()
    portStr = trimmed.slice(colon + 1).trim()
  }
  if (!host || /\s/.test(host) || !/^[1-9][0-9]{0,4}$/.test(portStr)) return null
  const port = Number(portStr)
  if (!Number.isInteger(port) || port < 1 || port > 65535) return null
  return { host, port }
}

function parseAccountGrantFlags(flags: string[]): {
  allow: AppAccountAllow
  authKind?: AppAccountAuthKind
  tcpEndpoints: AppAccountEndpoint[]
} | null {
  let allow: AppAccountAllow = "read"
  let authKind: AppAccountAuthKind | undefined
  const tcpEndpoints: AppAccountEndpoint[] = []
  for (let i = 0; i < flags.length; i += 2) {
    const flag = flags[i]
    const value = flags[i + 1]
    if (!value) return null
    if (flag === "--allow") {
      if (value !== "read" && value !== "write" && value !== "destructive") return null
      allow = value
    } else if (flag === "--auth-kind") {
      if (value !== "http_bearer" && value !== "secret" && value !== "oauth2") return null
      authKind = value
    } else if (flag === "--tcp-endpoint") {
      const ep = parseTcpEndpoint(value)
      if (!ep) return null
      tcpEndpoints.push(ep)
    } else {
      return null
    }
  }
  return { allow, ...(authKind ? { authKind } : {}), tcpEndpoints }
}
