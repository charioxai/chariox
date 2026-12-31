// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { defaultKernel, kernelEntrySupportsServiceTier, launchCatalogScopeKey, launchOf, listedKernelIds, resolveNewRoom, type KernelId, type KernelItem, type KernelLaunch, type KernelsState, type LaunchState, type LaunchWorktrees, type NewRoomForm, type NewRoomPicks, type NewRoomRowKey } from "@chariox/terminal-domain"

/**
 * Paths, accounts, projects and slices belong to one machine. A selection with a machine of its own keeps its picks; one without
 * starts on `preferred` (the selected machine) and keeps the remembered picks only when they were made on that machine (`picksOn`).
 */
export function listedRoomSelection(selection: { readonly kernel: KernelId | null; readonly picks: NewRoomPicks }, kernels: readonly KernelId[], preferred: KernelId | null, picksOn: KernelId | null) {
  if (selection.kernel !== null && kernels.includes(selection.kernel)) return selection
  const kernel = preferred !== null && kernels.includes(preferred) ? preferred : kernels[0] ?? null
  return { kernel, picks: selection.kernel === null && (picksOn === null || picksOn === kernel) ? selection.picks : {} }
}

export interface FooterNewRoom {
  readonly kernel: KernelId | null
  /** Machine whose known launch values are shown; falls back to an offline machine so its known values stay. */
  readonly displayKernel: KernelId | null
  readonly present: KernelItem | undefined
  readonly launch: KernelLaunch
  readonly form: NewRoomForm
  readonly supportsServiceTier: boolean
  readonly workspaceId: string | null
  readonly workspaceChanged: boolean
  readonly differentWorkspace: boolean
  readonly directory: string | undefined
  readonly worktrees: LaunchWorktrees | null
}

/** Resolves the kernel and New Room form shown by the prompt footer, shared between the footer chips and direct Send. */
export function resolveFooterNewRoom(input: {
  readonly kernels: KernelsState
  readonly launches: LaunchState
  readonly directoryReady: boolean
  readonly selection: { readonly kernel: KernelId | null; readonly picks: NewRoomPicks }
  readonly preferred: KernelId | null
  readonly now: number
}): FooterNewRoom {
  const { kernels, launches, directoryReady, selection, preferred, now } = input
  let listedIds: readonly KernelId[] | null = null
  const listed = (id: KernelId | null) => {
    if (id === null) return null
    if (!directoryReady) return id
    if (listedIds === null) listedIds = listedKernelIds(kernels)
    return listedIds.includes(id) ? id : null
  }
  const kernel = listed(selection.kernel) ?? listed(preferred) ?? defaultKernel(kernels)
  const known = (id: KernelId | null) => id !== null && Boolean(kernels.byId[id]) ? id : null
  const displayKernel = kernel ?? known(selection.kernel) ?? known(preferred) ?? (kernels.order[0] ?? null)
  const present = displayKernel ? kernels.byId[displayKernel] : undefined
  const launch = launchOf(launches, (displayKernel ?? "") as KernelId)
  const supportsServiceTier = kernelEntrySupportsServiceTier(present)
  const { picks } = selection
  let project: NonNullable<KernelLaunch["projects"]>[number] | undefined
  if (picks.project?.startsWith("existing:") && launch.projects) {
    const targetId = picks.project.slice("existing:".length)
    const projects = launch.projects
    for (let i = 0; i < projects.length; i += 1) {
      const item = projects[i]!
      if (item.status === "active" && item.id === targetId) { project = item; break }
    }
  }
  const selectedDirectory = picks.workspace?.trim()
  const chosenFolder = selectedDirectory ?? (project?.workspace_id?.trim() || undefined)
  const workspaceChanged = chosenFolder !== undefined && chosenFolder !== (launch.target?.directory?.trim() || launch.target?.workspace_id)
  const workspaceId = workspaceChanged ? chosenFolder || null : launch.target?.workspace_id?.trim() || null
  const differentWorkspace = !!workspaceId && workspaceId !== launch.target?.workspace_id && workspaceId !== launch.target?.directory
  const directory = (picks.workspace ?? (differentWorkspace ? workspaceId : launch.target?.directory) ?? "").trim() || undefined
  const worktrees = workspaceId
    ? launch.workspaceWorktrees?.[workspaceId] ?? (launch.worktrees?.workspaceId === workspaceId ? launch.worktrees : null)
    : launch.worktrees
  const resolvedLaunch = worktrees === launch.worktrees ? launch : { ...launch, worktrees }
  const form = resolveNewRoom({ kernelId: (displayKernel ?? "") as KernelId, kernelName: present?.name ?? "", launch: resolvedLaunch, alias: "", picks, supportsServiceTier, now })
  return { kernel, displayKernel, present, launch, form, supportsServiceTier, workspaceId, workspaceChanged, differentWorkspace, directory, worktrees }
}

function rowValue(rows: NewRoomForm["rows"], key: NewRoomRowKey): string {
  for (let i = 0; i < rows.length; i += 1) {
    const row = rows[i]!
    if (row.key === key) return row.value
  }
  return ""
}

function footerNeedsWorktrees(footer: FooterNewRoom, picks: NewRoomPicks): boolean {
  if (footer.workspaceId === null || footer.worktrees !== null) return false
  if (footer.workspaceChanged || picks.publish === true) return true
  if (picks.worktree === undefined) return false
  const repository = footer.launch.target?.repository_state ?? "ready"
  if (repository === "not-repository" || repository === "unborn") return false
  return rowValue(footer.form.rows, "worktree") !== picks.worktree
}

function hasUnverifiedFooterWorkspace(footer: FooterNewRoom, picks: NewRoomPicks): boolean {
  // ListWorkspaceWorktrees returns an empty list for both non-git and missing directories; fall back to NewRoomDialog to verify directory existence before creating it.
  return footer.differentWorkspace && picks.workspace !== undefined && (footer.worktrees === null || footer.worktrees.list.length === 0)
}

/** True when direct Send from the prompt footer has all required launch and worktree data to call `CreateSession` safely. */
export function canStartFooterNewRoom(footer: FooterNewRoom, picks: NewRoomPicks, connectivityState: string | null): boolean {
  return footer.kernel !== null
    && connectivityState === "connected"
    && footer.form.create.ready
    && !footerNeedsWorktrees(footer, picks)
    && !hasUnverifiedFooterWorkspace(footer, picks)
}

/** True when a New Room cannot be submitted yet purely because launch data is still arriving on a connected kernel (never for a configuration blocker). */
export function isFooterNewRoomWarming(footer: FooterNewRoom, directoryReady: boolean, picks: NewRoomPicks, connectivityState: string | null): boolean {
  if (!directoryReady) return true
  if (footer.kernel === null || connectivityState !== "connected") return false
  const { launch, form } = footer
  if (!form.create.ready) {
    if (launch.catalog === null || launch.defaults === null || launch.projects === null) return true
    if (!picks.account) return false
    let provider = ""
    let account = ""
    const rows = form.rows
    for (let i = 0; i < rows.length; i += 1) {
      const row = rows[i]!
      if (row.key === "provider") provider = row.value
      else if (row.key === "account") account = row.value
    }
    if (!provider || !account) return false
    const scopeKey = launchCatalogScopeKey({ provider, account })
    return launch.accountCatalogs?.[scopeKey] === undefined && !launch.accountCatalogProblems?.[scopeKey]
  }
  if (footerNeedsWorktrees(footer, picks)) {
    return footer.workspaceId !== null && !launch.workspaceWorktreeProblems?.[footer.workspaceId]
  }
  return false
}

/**
 * Changing a row makes the rows that depend on it follow their defaults again; choosing what the row already shows changes
 * nothing else. Another Account keeps the Model and Variant picked: the form shows them while the Account's own catalog offers them
 * and falls back to the kernel's defaults when it does not.
 */
export function pickNewRoomOption(picks: NewRoomPicks, key: NewRoomRowKey, value: string, shown?: string): NewRoomPicks {
  if (key === "serviceTier") return { ...picks, serviceTier: value || undefined }
  if (value === shown) return { ...picks, [key]: value }
  switch (key) {
    case "provider": return { ...picks, provider: value, account: undefined, model: undefined, variant: undefined, serviceTier: undefined }
    case "model": return { ...picks, model: value, variant: undefined, serviceTier: undefined }
    case "account": return { ...picks, account: value }
    case "project": return value === "new" ? { ...picks, project: value } : { ...picks, project: value, workspace: undefined, worktree: undefined, slice: picks.slice?.startsWith("existing:") ? undefined : picks.slice }
    case "variant": case "worktree": case "slice": return { ...picks, [key]: value }
    case "mode": return { ...picks, mode: value as NewRoomPicks["mode"] }
    case "permission": return { ...picks, permission: value as NewRoomPicks["permission"] }
    default: return picks
  }
}
