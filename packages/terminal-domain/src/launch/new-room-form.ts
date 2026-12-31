// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The New Room popup as data: the rows the classic create dialog offers, what each one shows and
// offers, and, once every choice is known, the request that Create sends. The popup draws this and
// changes nothing of it, so what a person sees selected is what the kernel is asked for.
import type { KernelLaunch } from "../navigator/launch-store.js"
import type { KernelId } from "../platform/kernel-link.js"
import type { Collaborator, CollaborationLevel } from "../control-plane/control-plane.js"
import { FREE_OPENCODE_ACCOUNT_LABEL, isFreeOpenCodeModel, providerAccountFamily, providerAccountOptionLabel, providerAccountProfilesForProvider, signedOutAccountWarning, type ProviderAccountProfile } from "./account-options.js"
import { catalogModelNamedBy, catalogModelOptions, formatBackendProviderLabel, isAlternateBackendProvider, modelIdForBackend, modelOptionServiceLabel, modelVariants, providerCatalogBackendOptions, providerHostsThirdPartyModels, recognizedBackendProviderId, selectConfiguredModel, selectConfiguredVariant, type BackendProviderId, type ProviderCatalog } from "./provider-catalog.js"
import { launchCatalogScopeKey, type LaunchWorktree } from "./launch-data.js"

export type RoomMode = "build" | "plan"
export type RoomPermission = "yolo" | "required"
export type ProjectChoice = { readonly kind: "default" } | { readonly kind: "existing"; readonly project_id: string } | { readonly kind: "new"; readonly name: string }
export type WorktreeChoice = { readonly kind: "existing"; readonly path: string } | { readonly kind: "create" }
/** Where a new Room starts: a checkout that exists, or a new worktree the kernel creates from the current checkout as the Room's first setup step. */
export type RoomWorktreeChoice = { readonly kind: "existing"; readonly path: string } | { readonly kind: "create"; readonly from: string }
export type SliceChoice = { readonly kind: "new"; readonly display: "headless" | "headed" } | { readonly kind: "existing"; readonly id: string }
export interface NewRoomSlice { readonly id: string; readonly name: string; readonly status: string; readonly workspaceId: string | null; readonly worktreeId: string | null }
export interface NewRoomCollaborator extends Collaborator { readonly level: CollaborationLevel }

/** What Create sends to the kernel. */
export interface NewRoomOptions {
  /** The Room's name; empty for the name the kernel gives it. */
  readonly alias: string
  /** The first agent's name; empty for the id the kernel gives it. */
  readonly agentName?: string
  readonly provider: string
  /** The model as the kernel names it (a Codex model without the `codex/` catalog prefix). */
  readonly model: string
  /** The variant; empty for the model's default. */
  readonly effort: string
  /** Optional provider speed / service tier id (e.g. `priority`, `ultrafast`, `fast`); absent for Standard. */
  readonly serviceTier?: string
  readonly accountProfile: string
  /** The form left provider, model and effort as the kernel's configured default: Create sends no agent defaults, so the kernel keeps its own. */
  readonly followsKernelDefault?: true
  readonly mode: RoomMode
  readonly permission: RoomPermission
  readonly project: ProjectChoice
  readonly workspaceId: string
  /** An explicitly chosen directory, ensured by the kernel when Create is pressed. */
  readonly workspaceDirectory?: string
  readonly worktree: RoomWorktreeChoice
  /** The kernel runs `git init` in the workspace before the Room starts working there. */
  readonly initGit?: true
  /** The Room's agent publishes the folder as a private repository named after it, with the machine's own login. */
  readonly publish?: true
  readonly slice?: SliceChoice
  readonly collaborators?: readonly NewRoomCollaborator[]
}

/** What the person has chosen so far; a row left out follows the kernel's default and what the other rows allow. */
export interface NewRoomPicks {
  readonly project?: string
  readonly projectName?: string
  readonly workspace?: string
  readonly provider?: string
  readonly account?: string
  readonly model?: string
  readonly variant?: string
  readonly serviceTier?: string
  readonly mode?: RoomMode
  readonly permission?: RoomPermission
  readonly worktree?: string
  readonly publish?: boolean
  readonly slice?: string
  readonly collaborators?: readonly NewRoomCollaborator[]
}

export type NewRoomRowKey = "machine" | "project" | "provider" | "account" | "model" | "variant" | "serviceTier" | "mode" | "permission" | "alias" | "agentName" | "workspace" | "worktree" | "publish" | "slice" | "collaborations"

export interface NewRoomOption {
  readonly value: string
  readonly label: string
}

export interface NewRoomRow {
  readonly key: NewRoomRowKey
  readonly label: string
  /** The words shown; null while the kernel has not told yet, which draws a placeholder of the row's size. */
  readonly display: string | null
  /** The value selected among `options`; empty when the row offers no choice. */
  readonly value: string
  readonly options: readonly NewRoomOption[]
  /** Present on a row that is a checkbox rather than a choice: whether it is checked. */
  readonly checked?: boolean
  /** One-sentence explanation shown when a row's capability is unavailable on this machine. */
  readonly detail?: string
}

export type NewRoomCreate =
  | { readonly ready: true; readonly options: NewRoomOptions; readonly projectName: string | null }
  | { readonly ready: false; readonly reason: string }

export type NewRoomUnreadyAction = "accounts"

export interface NewRoomForm {
  readonly rows: readonly NewRoomRow[]
  readonly create: NewRoomCreate
  /** Action that resolves the current create blocker, when one exists. */
  readonly createAction?: NewRoomUnreadyAction
}

export interface NewRoomFormInput {
  readonly kernelId: KernelId
  readonly kernelName: string
  readonly launch: KernelLaunch
  readonly alias: string
  readonly agentName?: string
  /** The name the kernel will give the Room when `alias` is empty, once it has said. */
  readonly autoAlias?: string | null
  readonly picks: NewRoomPicks
  readonly slices?: readonly NewRoomSlice[]
  /** One-sentence reason why this machine cannot run slices, when reported by the kernel. */
  readonly slicesUnavailableReason?: string | null
  readonly supportsServiceTier?: boolean
  readonly now: number
}

const titled = (value: string) => value.charAt(0).toUpperCase() + value.slice(1)
const variantLabel = titled
const modes: readonly NewRoomOption[] = [{ value: "build", label: "Build" }, { value: "plan", label: "Plan" }]
const permissions: readonly NewRoomOption[] = [{ value: "yolo", label: "Full access" }, { value: "required", label: "Ask first" }]
const baseName = (path: string) => path.replace(/\/+$/, "").split("/").filter(Boolean).at(-1) ?? path

/** What the kernel calls the first agent of a Room until it is named. */
export const defaultAgentName = "agent-1"

export const existingWorktreeValue = (path: string) => `existing:${path}`
export const createWorktreeValue = "create-new-worktree"
export const initGitValue = "init-git"

function worktreeLabel(worktree: LaunchWorktree): string {
  if (worktree.current) return `Current checkout (${worktree.branch?.trim() || "detached"})`
  return worktree.label?.trim() || `${baseName(worktree.path)} / ${worktree.branch?.trim() || "detached"}`
}

function freeOpenCodeProviderOption(
  catalog: ProviderCatalog | null,
  defaultProviderOptions: readonly BackendProviderId[],
  accounts: readonly ProviderAccountProfile[] | null | undefined,
): BackendProviderId | undefined {
  if (!catalog || !accounts) return undefined
  return defaultProviderOptions.find(option => {
    if (providerAccountFamily(option) !== "opencode") return false
    const optionProfiles = providerAccountProfilesForProvider(option, accounts)
    const selectedProfile = optionProfiles.find(profile => profile.is_default) ?? optionProfiles[0]
    if (selectedProfile && selectedProfile.auth_state !== "not_configured" && selectedProfile.auth_state !== "authenticated") return false
    return catalogModelOptions(catalog, option).some(candidate => isFreeOpenCodeModel(candidate.id))
  })
}

export function resolveNewRoom(input: NewRoomFormInput): NewRoomForm {
  const { launch, picks } = input
  const catalog = launch.catalog?.catalog ?? null
  const accounts = launch.catalog?.accounts ?? null
  const defaults = launch.defaults
  const configuredProvider = defaults?.provider ? recognizedBackendProviderId(defaults.provider) : null

  const providerOptions = providerCatalogBackendOptions(catalog)
  const standardProviderOptions = providerOptions.filter(option => !isAlternateBackendProvider(option))
  const defaultProviderOptions = standardProviderOptions.length > 0 ? standardProviderOptions : providerOptions
  const signedIn = accounts ? defaultProviderOptions.find(option => accounts.some(profile => profile.auth_state === "authenticated" && providerAccountProfilesForProvider(option, [profile]).length > 0)) : undefined
  const freeOpenCode = signedIn === undefined ? freeOpenCodeProviderOption(catalog, defaultProviderOptions, accounts) : undefined
  const pickedKnownProvider = Boolean(picks.provider && providerOptions.includes(picks.provider as BackendProviderId))
  const knownProvider = catalog !== null && (
    defaults !== null
      ? (configuredProvider !== null || accounts !== null)
      : (pickedKnownProvider || (accounts !== null && providerOptions.length > 0))
  )
  const provider: BackendProviderId | null = !knownProvider ? null
    : picks.provider && providerOptions.includes(picks.provider as BackendProviderId) ? picks.provider as BackendProviderId
    : configuredProvider ? (providerOptions.includes(configuredProvider) ? configuredProvider : defaultProviderOptions[0] ?? null)
    : signedIn ?? freeOpenCode ?? defaultProviderOptions[0] ?? null
  // No one chose this provider and none in the reply is signed in: its account must not be a signed-out one (tracker#387).
  const fallbackProvider = provider !== null && provider !== picks.provider && provider !== configuredProvider && signedIn === undefined

  const profiles: readonly ProviderAccountProfile[] = provider && accounts ? providerAccountProfilesForProvider(provider, accounts) : []
  // A kernel that reports no accounts with its catalog (before protocol 534) takes the account `default` it names itself.
  const account = provider === null ? null : accounts === null ? "default"
    : (profiles.find(profile => profile.profile_id === picks.account) ?? profiles.find(profile => profile.is_default) ?? profiles[0])?.profile_id ?? "default"

  const accountCatalog = provider && account ? launch.accountCatalogs?.[launchCatalogScopeKey({ provider, account })]?.catalog : undefined
  const modelCatalog = accountCatalog ?? (picks.account && !profiles.find(profile => profile.profile_id === account)?.is_default ? null : catalog)
  const models = provider ? catalogModelOptions(modelCatalog, provider) : []
  const configuredModel = picks.model ?? (provider === configuredProvider ? defaults?.model ?? "" : "")
  const configuredOrDefaultModel = provider === null ? null : selectConfiguredModel(modelCatalog, configuredModel, provider)
  const model = provider === null ? null
    : freeOpenCode && provider === freeOpenCode && !picks.model && !configuredModel && (!configuredOrDefaultModel || !isFreeOpenCodeModel(configuredOrDefaultModel.id))
      ? models.find(candidate => isFreeOpenCodeModel(candidate.id)) ?? configuredOrDefaultModel ?? models[0] ?? null
    : configuredOrDefaultModel ?? models[0] ?? null
  const variants = modelVariants(model)
  const variant = model === null ? null : selectConfiguredVariant(model, picks.variant ?? (provider === configuredProvider ? defaults?.effort ?? "" : ""))
  const availableServiceTiers = model?.serviceTiers ?? []
  const serviceTierOptions: NewRoomOption[] = model !== null
    ? [{ value: "", label: "Provider default" }, { value: "standard", label: "Standard" }, ...availableServiceTiers.map(tier => ({ value: tier.id, label: tier.name }))]
    : []
  const serviceTier = picks.serviceTier === "standard"
    ? "standard"
    : picks.serviceTier && availableServiceTiers.some(tier => tier.id === picks.serviceTier)
      ? picks.serviceTier
      : ""

  // Create hands the kernel's configured default back to it unchanged only while the person has picked nothing the default decides and the form shows what the default names.
  const effort = variant === null || variant === "default" || variant === "null" ? "" : variant
  const followsKernelDefault = configuredProvider !== null && provider === configuredProvider && model !== null
    && [picks.provider, picks.account, picks.model, picks.variant, picks.serviceTier, picks.mode, picks.permission].every(pick => pick === undefined)
    && (!defaults?.model || catalogModelNamedBy(modelCatalog, defaults.model, provider)?.id === model.id)
    && (!defaults?.effort || defaults.effort === effort)
  const mode = picks.mode ?? "build"
  const permission = picks.permission ?? "yolo"

  const target = launch.target
  const selectedDirectory = picks.workspace?.trim()
  const named = (launch.projects ?? []).filter(project => project.status === "active")
    .sort((left, right) => Number(right.pinned === true) - Number(left.pinned === true))
  // A Room in an existing Project works in that Project's folder; what the launch target says about its own folder (Git, branch) does not carry over.
  const projectFolder = named.find(item => `existing:${item.id}` === picks.project)?.workspace_id?.trim() || undefined
  const chosenFolder = selectedDirectory ?? projectFolder
  const workspaceChanged = chosenFolder !== undefined && chosenFolder !== (target?.directory?.trim() || target?.workspace_id)
  const workspaceId = workspaceChanged ? chosenFolder || null : target?.workspace_id?.trim() || null

  const auto = named.find(project => project.kind === "default" && project.workspace_id === workspaceId)
  const projectOptions: NewRoomOption[] = launch.projects === null ? [] : [
    { value: "default", label: `Auto (${auto?.name ?? "new project"})` },
    ...named.map(project => ({ value: `existing:${project.id}`, label: project.name })),
    { value: "new", label: "New" },
  ]
  const project = projectOptions.find(option => option.value === picks.project)?.value ?? "default"
  const projectName = picks.projectName?.trim() ?? ""
  const projectChoice: ProjectChoice = project === "default" ? { kind: "default" } : project === "new" ? { kind: "new", name: projectName } : { kind: "existing", project_id: project.slice("existing:".length) }

  const worktrees = launch.worktrees && launch.worktrees.workspaceId === workspaceId ? launch.worktrees.list : null
  const repository = workspaceChanged ? (worktrees?.length ? "ready" : "not-repository") : target?.repository_state ?? "ready"
  const worktreesUnavailable = repository === "not-repository" || repository === "unborn"
  const launchWorktree = workspaceChanged ? (worktrees?.find(tree => tree.current)?.path ?? worktrees?.[0]?.path ?? workspaceId) : target?.worktree_id?.trim() || null
  // A folder without Git can start one when the machine has git: the kernel runs `git init` as the Room's first setup step.
  const canInitGit = repository === "not-repository" && target?.git_available === true
  const inWorkspace = launchWorktree ?? workspaceId
  const worktreeOptions: NewRoomOption[] = worktreesUnavailable ? (canInitGit && inWorkspace ? [{ value: existingWorktreeValue(inWorkspace), label: "Not a repository" }, { value: initGitValue, label: "Initialize Git" }] : []) : worktrees
    ? [...worktrees.map(worktree => ({ value: existingWorktreeValue(worktree.path), label: worktreeLabel(worktree) })), ...(worktrees.length > 0 ? [{ value: createWorktreeValue, label: "Create new worktree" }] : [])]
    : launchWorktree ? [{ value: existingWorktreeValue(launchWorktree), label: target?.worktree_label?.trim() || `${baseName(launchWorktree)} / detached` }] : []
  // A workspace that is no repository (or has no commit yet) has no worktrees to choose; Rooms start in the workspace itself, as in the classic dialog.
  const worktree = worktreesUnavailable ? (canInitGit && picks.worktree === initGitValue ? initGitValue : inWorkspace ? existingWorktreeValue(inWorkspace) : null) : worktreeOptions.find(option => option.value === picks.worktree)?.value
    ?? worktreeOptions.find(option => option.value === (launchWorktree ? existingWorktreeValue(launchWorktree) : ""))?.value
    ?? (worktrees?.find(item => item.current) ? existingWorktreeValue(worktrees.find(item => item.current)!.path) : undefined)
    ?? worktreeOptions[0]?.value ?? null

  const choice = (key: NewRoomRowKey, label: string, options: readonly NewRoomOption[], value: string | null): NewRoomRow => ({
    key, label, options, value: value ?? "", display: value === null ? null : options.find(option => option.value === value)?.label ?? value,
  })
  const text = (key: NewRoomRowKey, label: string, display: string | null): NewRoomRow => ({ key, label, options: [], value: "", display })
  const accountOptions = profiles.map(profile => ({ value: profile.profile_id, label: providerAccountOptionLabel(profile, input.now, model?.id) }))
  const slicesUnavailableReason = input.slicesUnavailableReason?.trim() || null
  // The kernel makes a new worktree after the Room exists, so a slice, which belongs to a worktree that exists, waits for it.
  const slice = worktree === createWorktreeValue ? "off" : picks.slice ?? "off"
  // Keep an explicit slice pick visible and block Create until the person chooses Off, so a late unavailability answer never starts a plain Room against their choice.
  const unavailableSliceChosen = slicesUnavailableReason !== null && slice !== "off"
  const sliceOptions: NewRoomOption[] = slicesUnavailableReason
    ? (unavailableSliceChosen ? [{ value: "off", label: "Off" }] : [])
    : worktree === createWorktreeValue ? [{ value: "off", label: "Off" }] : [{ value: "off", label: "Off" }, { value: "new-headless", label: "New headless" }, { value: "new-headed", label: "New headed" },
      ...(input.slices ?? []).filter(slice => slice.workspaceId === workspaceId && slice.worktreeId === worktree?.slice("existing:".length)).map(slice => ({ value: `existing:${slice.id}`, label: `Reuse ${slice.name}` }))]
  const explicitSliceLabel = slice === "new-headless" ? "New headless" : slice === "new-headed" ? "New headed" : slice.startsWith("existing:") ? "Selected slice" : slice
  const initGit = worktree === initGitValue
  // Only a folder the kernel found empty offers to become a private repository; ticking it has the Room initialize Git and publish.
  const canPublish = canInitGit && launch.worktrees?.workspaceId === workspaceId && launch.worktrees.empty
  const publish = canPublish && picks.publish === true

  // What the kernel has said it lacks reads as such in the row; only what it has not said yet is a placeholder. A kernel whose
  // catalog arrived before its defaults has said nothing about its provider yet.
  const noProvider = provider === null && knownProvider
  const noModel = model === null && (noProvider || provider !== null && modelCatalog !== null)
  const freeOpenCodeNoAccount = provider === "opencode" && isFreeOpenCodeModel(model?.id) && profiles.length === 0
  const multiServiceModels = provider !== null && providerHostsThirdPartyModels(provider) && new Set(models.map(option => option.providerId)).size > 1
  const modelOptions: NewRoomOption[] = models.map(option => {
    const service = multiServiceModels && provider ? modelOptionServiceLabel(option, provider) : undefined
    return { value: option.id, label: service ? `${option.label} · ${service}` : option.label }
  })
  const rows: NewRoomRow[] = [
    text("machine", "Machine", input.kernelName),
    choice("project", "Project", projectOptions, launch.projects === null ? null : project),
    noProvider ? text("provider", "Provider", "No provider") : choice("provider", "Provider", providerOptions.map(option => ({ value: option, label: formatBackendProviderLabel(option) })), provider),
    accounts === null && account !== null ? text("account", "Account", "Default") : freeOpenCodeNoAccount ? text("account", "Account", FREE_OPENCODE_ACCOUNT_LABEL) : account !== null && profiles.length === 0 || noProvider ? text("account", "Account", "No accounts") : choice("account", "Account", accountOptions, account),
    noModel ? text("model", "Model", "No model") : choice("model", "Model", modelOptions, model?.id ?? null),
    noModel || model !== null && !model.variants.length ? text("variant", "Variant", "None") : choice("variant", "Variant", variants.map(option => ({ value: option, label: variantLabel(option) })), variant),
    ...(input.supportsServiceTier !== false && serviceTierOptions.length > 0 ? [choice("serviceTier", "Speed", serviceTierOptions, serviceTier)] : []),
    choice("mode", "Mode", modes, mode),
    choice("permission", "Permissions", permissions, permission),
    text("alias", "Room name", input.alias.trim() || (input.autoAlias ? `Auto (${input.autoAlias})` : "Auto")),
    text("agentName", "Agent name", (input.agentName ?? "").trim() || defaultAgentName),
    text("workspace", "Workspace", launch.projects === null ? null : workspaceChanged ? chosenFolder || "No workspace" : target?.directory?.trim() || workspaceId || "No workspace"),
    worktreesUnavailable && !canInitGit ? text("worktree", "Worktree", workspaceChanged ? "Workspace directory" : repository === "unborn" ? "No commits yet" : "Not a repository") : choice("worktree", "Worktree", worktreeOptions, worktree),
    ...(canPublish ? [{ key: "publish" as const, label: "Initialize as a private repository", options: [], value: "", display: "", checked: publish }] : []),
    slicesUnavailableReason
      ? unavailableSliceChosen
        ? { key: "slice", label: "Slice", options: sliceOptions, value: slice, display: explicitSliceLabel }
        : { ...text("slice", "Slice", "Unavailable"), detail: slicesUnavailableReason }
      : choice("slice", "Slice", sliceOptions, slice),
    text("collaborations", "Collaborations", String(picks.collaborators?.length ?? 0)),
  ]

  const blocker = ((): { readonly reason: string; readonly action?: NewRoomUnreadyAction } | null => {
    if (catalog === null || (!knownProvider && defaults === null) || launch.projects === null) return { reason: `Connecting to ${input.kernelName}…` }
    if (project === "new" && !projectName) return { reason: "Name the new Project" }
    if (unavailableSliceChosen) return { reason: slicesUnavailableReason }
    if (!slicesUnavailableReason && !sliceOptions.some(option => option.value === slice)) return { reason: "Choose an available slice" }
    if (provider === null) return { reason: "No provider is signed in on this machine", action: "accounts" }
    if (accounts !== null && profiles.length === 0 && !freeOpenCodeNoAccount) return { reason: `${formatBackendProviderLabel(provider)} has no account on this machine. Sign in to it there first`, action: "accounts" }
    if (modelCatalog === null) return { reason: provider && account ? launch.accountCatalogProblems?.[launchCatalogScopeKey({ provider, account })] ?? "Reading this account’s models…" : "Reading this account’s models…" }
    if (model === null) return { reason: `${formatBackendProviderLabel(provider)} offers no model on this machine` }
    if (fallbackProvider && accounts !== null && account !== null && picks.account === undefined) {
      const signedOut = signedOutAccountWarning(provider, accounts, account, model.id)
      if (signedOut) return { reason: signedOut, action: "accounts" }
    }
    if (!workspaceId || !worktree) return { reason: "This machine has no workspace ready for a new Room" }
    if (account === null) return { reason: `Connecting to ${input.kernelName}…` }
    return null
  })()
  const reason = blocker?.reason ?? null
  const create: NewRoomCreate = reason !== null || provider === null || model === null || account === null || variant === null || workspaceId === null || worktree === null
    ? { ready: false, reason: reason ?? `Connecting to ${input.kernelName}…` }
    : {
        ready: true,
        projectName: project === "default" ? auto?.name ?? null : project === "new" ? projectName : named.find(item => `existing:${item.id}` === project)?.name ?? null,
        options: {
          alias: input.alias.trim(), agentName: (input.agentName ?? "").trim(), provider, model: modelIdForBackend(model.id, provider), effort,
          ...(serviceTier ? { serviceTier } : {}),
          accountProfile: account, mode, permission, project: projectChoice, workspaceId,
          ...(workspaceChanged && selectedDirectory ? { workspaceDirectory: selectedDirectory } : {}),
          worktree: worktree === createWorktreeValue ? { kind: "create", from: worktrees?.find(item => item.current)?.path ?? launchWorktree ?? workspaceId } : { kind: "existing", path: worktree === initGitValue ? inWorkspace ?? workspaceId : worktree.slice("existing:".length) },
          ...(initGit || publish ? { initGit: true as const } : {}),
          ...(publish ? { publish: true as const } : {}),
          ...(slice === "off" ? {} : { slice: slice === "new-headless" || slice === "new-headed" ? { kind: "new" as const, display: slice === "new-headed" ? "headed" as const : "headless" as const } : { kind: "existing" as const, id: slice.slice("existing:".length) } }),
          ...(picks.collaborators?.length ? { collaborators: picks.collaborators } : {}),
          ...(followsKernelDefault ? { followsKernelDefault: true as const } : {}),
        },
      }
  return blocker?.action ? { rows, create, createAction: blocker.action } : { rows, create }
}
