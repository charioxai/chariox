// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Keeps what a New Room needs from one kernel read: the owner's defaults, the provider catalog with its
// accounts, and the worktrees of the launch workspace. Each part is read once per link, shown to the
// popup as soon as it arrives, and read again when the kernel announces a change or a read goes stale. A read that
// fails is read again by the reader itself on a growing pause, for as long as the link is up, until the kernel answers.
import { providerAccountFamily } from "../launch/account-options.js"
import { catalogRefreshRequest, catalogRequest, readCatalog, readCatalogReply, readWorktreesReply, worktreesRequest, launchCatalogScopeKey, type CatalogRevisions, type LaunchCatalogScope, type LaunchCatalog } from "../launch/launch-data.js"
import { announcesMissedEvents, announcesUnlock, type KernelEventRecord, type KernelLink } from "../platform/kernel-link.js"
import { boundedSend } from "./bounded-send.js"
import { readBackoff } from "./read-backoff.js"
import { getUserConfigRequest, readLaunchDefaults, type KernelLaunch } from "./launch-store.js"

export interface LaunchReaderDeps {
  readonly link: KernelLink
  readonly now: () => number
  /** Spreads the waits between repeated reads; tests pass a fixed value. */
  readonly random?: () => number
  /** Runs `run` after `delayMs`; the returned function cancels it. */
  readonly schedule: (run: () => void, delayMs: number) => () => void
  /** How long a read of the defaults or the worktrees counts as current; the catalog is current until the kernel announces a change. */
  readonly freshMs: number
  readonly current: () => KernelLaunch
  readonly update: (patch: Partial<KernelLaunch>) => void
  /** False once the link is no longer the kernel's current one. */
  readonly live: () => boolean
}

export interface LaunchReader {
  /** Reads what is missing, stale or not yet confirmed on this link. Reads in flight are not repeated; `force` bypasses backoff; `refresh` asks the kernel to renew a model list older than 5 minutes when opening the model picker. */
  warm(scope?: LaunchCatalogScope, workspaceId?: string, options?: { readonly force?: boolean; readonly refresh?: boolean }): void
  /** The link is ready again: what failed while it was away is read at once, not after the pause of its last failure. */
  linkReturned(): void
  hear(event: KernelEventRecord): void
  /** The worktrees of the launch workspace changed, for example because this client made one. */
  worktreesChanged(): void
}

type Part = "defaults" | "catalog" | "worktrees"

function sameCatalogRevisions(left: CatalogRevisions | null, right: CatalogRevisions | null): boolean {
  if (left === right) return true
  if (left === null || right === null) return false
  return left.provider_accounts === right.provider_accounts
    && left.provider_catalog === right.provider_catalog
    && left.provider_commands === right.provider_commands
    && left.terminal_commands === right.terminal_commands
}

function withoutWorkspaceProblem(
  problems: Readonly<Record<string, string>> | undefined,
  workspaceId: string,
): Record<string, string> | undefined {
  if (!problems || !(workspaceId in problems)) return undefined
  const next = { ...problems }
  delete next[workspaceId]
  return next
}

function isProfileUnavailableError(error: unknown): boolean {
  return error !== null
    && typeof error === "object"
    && "code" in error
    && (error as { readonly code?: unknown }).code === "provider_profile_unavailable"
}

function localScopeAccountKnownMissing(scope: LaunchCatalogScope, catalog: LaunchCatalog | null): boolean {
  if (scope.workerKernelId || !scope.provider || !scope.account || scope.account === "default") return false
  const accounts = catalog?.accounts
  if (!accounts || accounts.length === 0) return false
  const family = providerAccountFamily(scope.provider)
  return !accounts.some(account => account.provider === family && account.profile_id === scope.account)
}

function withoutScopeKey<T>(
  record: Readonly<Record<string, T>> | undefined,
  key: string,
): Record<string, T> | undefined {
  if (!record || !(key in record)) return undefined
  const next = { ...record }
  delete next[key]
  return next
}

export function startLaunchReader(deps: LaunchReaderDeps): LaunchReader {
  const send = boundedSend(deps.link, deps.schedule)
  const flights = new Set<Part>()
  const backoff = readBackoff(deps.now, deps.random ?? Math.random)
  const confirmed = new Map<Part, number>()
  /** Parts a change announced while they were being read; they are read again when that read ends. */
  const again = new Set<Part>()
  let catalogRead: LaunchCatalog | null = null
  let lastCatalogRevision: number | null = null
  const scopes = new Map<string, LaunchCatalogScope>()
  const scopeFlights = new Set<string>()
  const refreshFlights = new Set<string>()
  const scopeConfirmed = new Set<string>()
  const scopeAgain = new Set<string>()
  /** Scopes refused as provider_profile_unavailable; stay quiet until the kernel announces a catalog change or refreshed inventory contains them. */
  const unavailableScopes = new Map<string, LaunchCatalogScope>()
  const workspaces = new Set<string>()
  const workspaceFlights = new Set<string>()
  const workspaceConfirmed = new Map<string, number>()
  const workspaceAgain = new Set<string>()
  /** One timer reads again what a warm found waiting; it is set for the earliest wait and runs no read of its own once the link is gone. */
  let retry: { at: number; cancel: () => void } | null = null
  const held = (key: string) => {
    const wait = backoff.remaining(key)
    if (wait === 0) return false
    const at = deps.now() + wait
    if (retry === null || at < retry.at) {
      retry?.cancel()
      retry = { at, cancel: deps.schedule(() => { retry = null; if (deps.live()) warm() }, wait) }
    }
    return true
  }
  /**
   * A read failed: the part waits out its pause and is read again by itself, on pauses that grow to a ceiling, until the kernel
   * answers. A kernel that is slow for a minute is not left unread until some other event happens to warm it.
   */
  const failedRead = (key: string) => {
    backoff.failed(key)
    if (deps.live()) held(key)
  }
  const forgive = (key?: string) => backoff.clear(key)
  const readWorkspace = (workspaceId: string) => {
    workspaces.add(workspaceId)
    if (!ready() || workspaceFlights.has(workspaceId) || (deps.current().target?.workspace_id === workspaceId && flights.has("worktrees"))) return
    const confirmedAt = workspaceConfirmed.get(workspaceId)
    if (confirmedAt !== undefined && deps.now() - confirmedAt < deps.freshMs) return
    if (held(`workspace:${workspaceId}`)) return
    workspaceFlights.add(workspaceId)
    void send(worktreesRequest(workspaceId)).then(reply => {
      const next = readWorktreesReply(reply, workspaceId)
      if (!next) throw new Error("The machine's worktree list cannot be read.")
      if (!deps.live()) return
      const isLaunchWorkspace = deps.current().target?.workspace_id === workspaceId
      const problems = withoutWorkspaceProblem(deps.current().workspaceWorktreeProblems, workspaceId)
      deps.update({
        workspaceWorktrees: { ...deps.current().workspaceWorktrees, [workspaceId]: next },
        ...(problems !== undefined ? { workspaceWorktreeProblems: problems } : {}),
        ...(isLaunchWorkspace ? { worktrees: next } : {}),
      })
      workspaceConfirmed.set(workspaceId, deps.now())
      if (isLaunchWorkspace) confirmed.set("worktrees", deps.now())
      forgive(`workspace:${workspaceId}`)
    }).catch(error => {
      failedRead(`workspace:${workspaceId}`)
      if (deps.live()) deps.update({ workspaceWorktreeProblems: { ...deps.current().workspaceWorktreeProblems, [workspaceId]: error instanceof Error ? error.message : String(error) } })
    }).finally(() => {
      workspaceFlights.delete(workspaceId)
      if (workspaceAgain.delete(workspaceId) && deps.live()) { forgive(`workspace:${workspaceId}`); workspaceConfirmed.delete(workspaceId); readWorkspace(workspaceId) }
    })
  }
  const invalidateWorkspaces = () => {
    workspaceConfirmed.clear()
    for (const workspace of workspaces) { if (workspaceFlights.has(workspace)) workspaceAgain.add(workspace); else readWorkspace(workspace) }
  }
  const protocol = () => { const status = deps.link.status(); return status.state === "ready" ? status.protocol : null }
  const ready = () => deps.link.status().state === "ready"

  const knownCatalogRevisions = (previous: LaunchCatalog | null) =>
    previous?.revisions && !previous.providers?.length
      ? { ...previous.revisions, provider_commands: "" }
      : previous?.revisions ?? null

  const pruneMissingLocalScopes = (catalog: LaunchCatalog | null) => {
    if (!catalog?.accounts || catalog.accounts.length === 0) return
    for (const [key, scope] of unavailableScopes) {
      if (!localScopeAccountKnownMissing(scope, catalog)) {
        unavailableScopes.delete(key)
      }
    }
    const dropped: string[] = []
    for (const [key, scope] of scopes) {
      if (scopeConfirmed.has(key) || scopeFlights.has(key) || !localScopeAccountKnownMissing(scope, catalog)) continue
      scopes.delete(key)
      scopeAgain.delete(key)
      unavailableScopes.set(key, scope)
      forgive(`scope:${key}`)
      dropped.push(key)
    }
    const existing = deps.current().accountCatalogs
    if (!existing) return
    let nextCatalogs: Record<string, LaunchCatalog> | undefined
    for (const key of dropped) {
      if (!(key in existing)) continue
      nextCatalogs ??= { ...existing }
      delete nextCatalogs[key]
    }
    if (nextCatalogs && deps.live()) deps.update({ accountCatalogs: nextCatalogs })
  }

  const confirmedCatalog = () => (confirmed.has("catalog") ? (catalogRead ?? deps.current().catalog) : null)

  const readScope = (scope: LaunchCatalogScope, knownKey?: string) => {
    const key = knownKey ?? launchCatalogScopeKey(scope)
    if (unavailableScopes.has(key) || localScopeAccountKnownMissing(scope, confirmedCatalog())) {
      scopes.delete(key)
      scopeConfirmed.delete(key)
      scopeAgain.delete(key)
      forgive(`scope:${key}`)
      const nextCatalogs = withoutScopeKey(deps.current().accountCatalogs, key)
      if (nextCatalogs && deps.live()) deps.update({ accountCatalogs: nextCatalogs })
      return
    }
    if (!scopes.has(key)) scopes.set(key, scope)
    if (!ready() || scopeFlights.has(key) || scopeConfirmed.has(key) || held(`scope:${key}`)) return
    scopeFlights.add(key)
    const previous = deps.current().accountCatalogs?.[key] ?? null
    void send(catalogRequest(protocol(), knownCatalogRevisions(previous), scope)).then(reply => {
      const next = readCatalogReply(reply, previous)
      if (!next) throw new Error("The machine's account catalog cannot be read.")
      if (!deps.live()) return
      const problems = { ...deps.current().accountCatalogProblems }; delete problems[key]
      deps.update({ accountCatalogs: { ...deps.current().accountCatalogs, [key]: next }, accountCatalogProblems: problems })
      scopeConfirmed.add(key)
      forgive(`scope:${key}`)
    }).catch(error => {
      if (isProfileUnavailableError(error)) {
        unavailableScopes.set(key, scope)
        scopes.delete(key)
        scopeConfirmed.delete(key)
        scopeAgain.delete(key)
        forgive(`scope:${key}`)
        if (deps.live()) {
          const nextCatalogs = withoutScopeKey(deps.current().accountCatalogs, key)
          deps.update({
            ...(nextCatalogs !== undefined ? { accountCatalogs: nextCatalogs } : {}),
            accountCatalogProblems: { ...deps.current().accountCatalogProblems, [key]: error instanceof Error ? error.message : String(error) },
          })
        }
        return
      }
      failedRead(`scope:${key}`)
      if (deps.live()) deps.update({ accountCatalogProblems: { ...deps.current().accountCatalogProblems, [key]: error instanceof Error ? error.message : String(error) } })
    }).finally(() => {
      scopeFlights.delete(key)
      if (scopeAgain.delete(key) && !unavailableScopes.has(key) && deps.live()) { forgive(`scope:${key}`); scopeConfirmed.delete(key); readScope(scope, key) }
    })
  }
  const readers: Record<Part, () => Promise<void>> = {
    async defaults() {
      const reply = await send(getUserConfigRequest())
      if (deps.live()) deps.update({ defaults: readLaunchDefaults(reply) })
    },
    async catalog() {
      const previous = catalogRead ?? deps.current().catalog
      const next = readCatalogReply(await send(catalogRequest(protocol(), knownCatalogRevisions(previous))), previous)
      if (!next) throw new Error("The machine's provider catalog cannot be read.")
      // The catalog keeps its identity while the kernel reports the same revisions, so nothing that shows it redraws.
      catalogRead = previous !== null && next.revisions !== null && sameCatalogRevisions(previous.revisions, next.revisions) && (Boolean(previous.providers?.length) || !next.providers?.length) ? previous : next
      if (deps.live()) deps.update({ catalog: catalogRead })
      pruneMissingLocalScopes(catalogRead)
    },
    async worktrees() {
      const workspaceId = deps.current().target?.workspace_id
      if (!workspaceId) return
      try {
        const next = readWorktreesReply(await send(worktreesRequest(workspaceId)), workspaceId)
        if (!next) throw new Error("The machine's worktree list cannot be read.")
        if (!deps.live()) return
        const problems = withoutWorkspaceProblem(deps.current().workspaceWorktreeProblems, workspaceId)
        // The prompt prefers the workspace entry; it must follow the same read as New Room.
        deps.update({
          worktrees: next,
          workspaceWorktrees: { ...deps.current().workspaceWorktrees, [workspaceId]: next },
          ...(problems !== undefined ? { workspaceWorktreeProblems: problems } : {}),
        })
        workspaceConfirmed.set(workspaceId, deps.now())
      } catch (error) {
        if (deps.live()) deps.update({ workspaceWorktreeProblems: { ...deps.current().workspaceWorktreeProblems, [workspaceId]: error instanceof Error ? error.message : String(error) } })
        throw error
      }
    },
  }
  /** Reads one part unless it is being read. A failed read leaves the part as it was and waits for the next warm. */
  const syncRefreshing = () => {
    if (!deps.live()) return
    const next = flights.has("catalog") || flights.has("defaults")
    if ((deps.current().refreshing ?? false) !== next) deps.update({ refreshing: next })
  }
  const start = (part: Part) => {
    if (flights.has(part) || held(part)) return
    flights.add(part)
    syncRefreshing()
    void readers[part]().then(() => { confirmed.set(part, deps.now()); forgive(part) }, () => failedRead(part)).finally(() => {
      flights.delete(part)
      if (again.delete(part) && deps.live() && ready()) { forgive(part); start(part) }
      else syncRefreshing()
    })
  }
  const invalidate = (part: Part) => {
    confirmed.delete(part)
    forgive(part)
    if (flights.has(part)) again.add(part)
    else if (ready()) start(part)
  }
  const due = (part: Part) => !confirmed.has(part) || deps.now() - confirmed.get(part)! >= deps.freshMs
  const refreshCatalog = (scope?: LaunchCatalogScope) => {
    if (!ready()) return
    const key = scope ? launchCatalogScopeKey(scope) : ""
    if (scope && (unavailableScopes.has(key) || localScopeAccountKnownMissing(scope, confirmedCatalog()))) return
    if (refreshFlights.has(key)) return
    refreshFlights.add(key)
    void send(catalogRefreshRequest(scope)).then(reply => {
      if (!deps.live()) return
      const root = typeof reply === "object" && reply !== null ? reply as Record<string, unknown> : null
      const payload = typeof root?.ProviderCatalog === "object" && root.ProviderCatalog !== null ? root.ProviderCatalog as Record<string, unknown> : null
      const nextCatalog = readCatalog(payload?.catalog ?? root?.ProviderCatalog)
      if (!nextCatalog) return
      if (!scope) {
        const previous = catalogRead ?? deps.current().catalog
        if (previous && JSON.stringify(previous.catalog) === JSON.stringify(nextCatalog)) return
        const next: LaunchCatalog = previous
          ? { ...previous, catalog: nextCatalog }
          : { catalog: nextCatalog, accounts: null, revisions: null }
        catalogRead = next
        deps.update({ catalog: next })
      } else {
        const previous = deps.current().accountCatalogs?.[key] ?? null
        if (previous && JSON.stringify(previous.catalog) === JSON.stringify(nextCatalog)) return
        const next: LaunchCatalog = previous
          ? { ...previous, catalog: nextCatalog }
          : { catalog: nextCatalog, accounts: null, revisions: null }
        deps.update({ accountCatalogs: { ...deps.current().accountCatalogs, [key]: next } })
      }
    }).catch(() => {}).finally(() => {
      refreshFlights.delete(key)
    })
  }
  const warm = (scope?: LaunchCatalogScope, workspaceId?: string, options?: { readonly force?: boolean; readonly refresh?: boolean }) => {
    if (options?.force) {
      forgive("defaults")
      forgive("catalog")
      forgive("worktrees")
    }
    if (workspaceId) workspaces.add(workspaceId)
    if (scope) readScope(scope)
    if (!ready()) return
    if (options?.refresh) {
      refreshCatalog()
      if (scope) refreshCatalog(scope)
    }
    if (due("defaults")) start("defaults")
    if (!confirmed.has("catalog")) start("catalog")
    const accountCatalogs = deps.current().accountCatalogs
    if (accountCatalogs) {
      const currentCatalog = confirmedCatalog()
      let prunedCatalogs: Record<string, LaunchCatalog> | undefined
      for (const key in accountCatalogs) {
        if (!Object.hasOwn(accountCatalogs, key) || scopes.has(key) || unavailableScopes.has(key)) continue
        const [provider, account, workerKernelId] = JSON.parse(key) as [string, string, string?]
        const parsed: LaunchCatalogScope = { provider, account, ...(workerKernelId ? { workerKernelId } : {}) }
        if (localScopeAccountKnownMissing(parsed, currentCatalog)) {
          prunedCatalogs ??= { ...accountCatalogs }
          delete prunedCatalogs[key]
          continue
        }
        scopes.set(key, parsed)
      }
      if (prunedCatalogs && deps.live()) deps.update({ accountCatalogs: prunedCatalogs })
    }
    for (const [key, wanted] of scopes) readScope(wanted, key)
    const launch = deps.current()
    if (launch.target?.workspace_id && !workspaceFlights.has(launch.target.workspace_id) && (due("worktrees") || launch.worktrees?.workspaceId !== launch.target.workspace_id)) start("worktrees")
    for (const workspace of workspaces) readWorkspace(workspace)
  }
  return {
    warm,
    linkReturned() { lastCatalogRevision = null; forgive(); warm() },
    hear(event) {
      // Unlocking the device screen only retries reads that failed or were withheld while locked; already-confirmed catalog and defaults stay quiet.
      if (announcesUnlock(event)) { forgive(); warm(); return }
      if (event.event === "client_catalog_changed") {
        const rawRevision = (event as { readonly revision?: unknown }).revision
        const revision = typeof rawRevision === "number" ? rawRevision : null
        if (revision !== null) {
          if (lastCatalogRevision !== null && revision <= lastCatalogRevision) return
          lastCatalogRevision = revision
        }
      }
      // Changes announced while the link was away are not replayed, so everything is confirmed again (not after a carrier switch,
      // which resumes from the cursor: row 264).
      if (event.event === "client_catalog_changed" || announcesMissedEvents(event)) {
        if (event.event !== "client_catalog_changed") lastCatalogRevision = null
        forgive()
        unavailableScopes.clear()
        invalidateWorkspaces()
        scopeConfirmed.clear()
        for (const [key, scope] of scopes) { if (scopeFlights.has(key)) scopeAgain.add(key); else readScope(scope, key) }
        if (event.event === "client_catalog_changed") { invalidate("defaults"); invalidate("catalog") }
        else confirmed.clear()
      }
    },
    worktreesChanged: () => { invalidate("worktrees"); forgive(); invalidateWorkspaces() },
  }
}
