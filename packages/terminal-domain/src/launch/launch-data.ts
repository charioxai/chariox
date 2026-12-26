// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What a New Room reads from a kernel besides its Room list: the provider catalog with the
// accounts it offers, and the worktrees of the workspace that Rooms are created in.
// A reply is checked once here; code after this trusts the shape.
import { providerAccountFamily, type ProviderAccountProfile } from "./account-options.js"
import { readProviderRegistry, refineDerivedProviderRegistry, registeredProviders, setProviderRegistry, type ProviderCatalog, type ProviderRegistryEntry } from "./provider-catalog.js"

/** Catalog snapshots are served from protocol 534; older kernels answer `GetProviderCatalog` and offer the accounts of the Room list. */
export const clientCatalogSnapshotMinimumProtocol = 534

export interface CatalogRevisions {
  readonly provider_accounts: string
  readonly provider_catalog: string
  readonly provider_commands: string
  readonly terminal_commands: string
}

export interface LaunchCatalog {
  readonly catalog: ProviderCatalog
  /** Null when the kernel does not report accounts with its catalog. */
  readonly accounts: readonly ProviderAccountProfile[] | null
  /** The revisions the next snapshot read is compared against; null for kernels without snapshots. */
  readonly revisions: CatalogRevisions | null
  /** The kernel's provider registry from `provider_commands`, persisted so a reload rehydrates it without resending. */
  readonly providers?: readonly ProviderRegistryEntry[]
}

export interface LaunchWorktree {
  readonly path: string
  readonly branch: string | null
  readonly label: string | null
  readonly current: boolean
}

export interface LaunchWorktrees {
  readonly workspaceId: string
  readonly list: readonly LaunchWorktree[]
  /** The kernel found the folder holding nothing at all. */
  readonly empty: boolean
}

export interface LaunchCatalogScope { readonly provider: string; readonly account: string; readonly workerKernelId?: string }
export const launchCatalogScopeKey = (scope: LaunchCatalogScope): string =>
  scope.workerKernelId
    ? JSON.stringify([scope.provider, scope.account, scope.workerKernelId])
    : JSON.stringify([scope.provider, scope.account])

export function catalogRefreshRequest(scope?: LaunchCatalogScope) {
  return {
    GetProviderCatalog: scope
      ? {
          provider: scope.provider || null,
          account_profiles: scope.provider ? { [providerAccountFamily(scope.provider)]: scope.account } : {},
          execution_location: scope.workerKernelId ? { kind: "worker", kernel_ref: scope.workerKernelId } : { kind: "local" },
        }
      : {},
  }
}

export function catalogRequest(protocol: number | null, known: CatalogRevisions | null, scope?: LaunchCatalogScope) {
  // Never claim to already hold `provider_commands` when the in-memory registry is empty; an empty string keeps the struct valid and forces the kernel to send it.
  const knownRevisions = known && registeredProviders().length === 0 ? { ...known, provider_commands: "" } : known
  return protocol !== null && protocol < clientCatalogSnapshotMinimumProtocol
    ? catalogRefreshRequest(scope)
    : { GetClientCatalogSnapshot: { scope: { provider: scope?.provider || null, account_profiles: scope?.provider ? { [providerAccountFamily(scope.provider)]: scope.account } : {}, execution_location: scope?.workerKernelId ? { kind: "worker", kernel_ref: scope.workerKernelId } : { kind: "local" } }, known: knownRevisions } }
}

const record = (value: unknown): Record<string, unknown> | null => typeof value === "object" && value !== null && !Array.isArray(value) ? value as Record<string, unknown> : null
const revision = (value: unknown) => typeof value === "string" && value !== ""

export function readCatalog(value: unknown): ProviderCatalog | null {
  const catalog = record(value)
  return catalog && Array.isArray(catalog.all) && Array.isArray(catalog.connected) && record(catalog.default) ? catalog as unknown as ProviderCatalog : null
}

/**
 * The catalog in a reply to `catalogRequest`. A snapshot names only what changed since `previous`, so a part it leaves out
 * stays as it was. Null when the reply cannot be read, which leaves the previous catalog standing.
 */
export function readCatalogReply(reply: unknown, previous: LaunchCatalog | null): LaunchCatalog | null {
  const root = record(reply)
  const legacy = readCatalog(record(root?.ProviderCatalog)?.catalog ?? root?.ProviderCatalog)
  if (legacy) return { catalog: legacy, accounts: previous?.accounts ?? null, revisions: null }
  const snapshot = record(record(root?.ClientCatalogSnapshot)?.snapshot)
  const revisions = record(snapshot?.revisions)
  if (
    !snapshot
    || !revisions
    || !revision(revisions.provider_accounts)
    || !revision(revisions.provider_catalog)
    || !revision(revisions.provider_commands)
    || !revision(revisions.terminal_commands)
  ) return null
  const changedCatalog = readCatalog(snapshot.provider_catalog)
  const catalog = changedCatalog ?? (previous && previous.revisions?.provider_catalog === revisions.provider_catalog ? previous.catalog : null)
  if (!catalog) return null
  // The kernel's own list of providers rides in the commands section; a snapshot that leaves it out keeps the list the web holds.
  const registry = readProviderRegistry(snapshot.provider_commands, catalog)
  const unchangedProviders = previous && previous.revisions?.provider_commands === revisions.provider_commands ? previous.providers : undefined
  const refined = !registry && changedCatalog && unchangedProviders ? refineDerivedProviderRegistry(unchangedProviders, changedCatalog) : undefined
  const activeRegistry = registry ?? (refined && refined !== unchangedProviders ? refined : null)
  if (activeRegistry) setProviderRegistry(activeRegistry)
  const accounts = Array.isArray(snapshot.provider_accounts) ? snapshot.provider_accounts as readonly ProviderAccountProfile[]
    : previous && previous.revisions?.provider_accounts === revisions.provider_accounts ? previous.accounts : null
  const providers = activeRegistry ?? unchangedProviders
  return { catalog, accounts, revisions: revisions as unknown as CatalogRevisions, ...(providers ? { providers } : {}) }
}

export function worktreesRequest(workspaceId: string) {
  return { ListWorkspaceWorktrees: { workspace_id: workspaceId } }
}

/** The worktrees in a `ListWorkspaceWorktrees` reply, or null when the reply cannot be read. */
export function readWorktreesReply(reply: unknown, workspaceId: string): LaunchWorktrees | null {
  const listed = record(record(reply)?.WorkspaceWorktreesListed)
  if (!listed || !Array.isArray(listed.worktrees) || typeof listed.workspace_empty !== "boolean") return null
  const rawWorktrees = listed.worktrees
  const list = new Array<LaunchWorktree>(rawWorktrees.length)
  for (let i = 0; i < rawWorktrees.length; i += 1) {
    const worktree = record(rawWorktrees[i])
    if (typeof worktree?.path !== "string" || worktree.path.trim() === "") return null
    list[i] = { path: worktree.path, branch: typeof worktree.branch === "string" ? worktree.branch : null, label: typeof worktree.label === "string" ? worktree.label : null, current: worktree.current === true }
  }
  return { workspaceId: typeof listed.workspace_id === "string" && listed.workspace_id.trim() ? listed.workspace_id : workspaceId, list, empty: listed.workspace_empty }
}
