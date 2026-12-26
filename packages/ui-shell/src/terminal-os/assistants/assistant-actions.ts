// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy user-triggered assistant actions (Row 1135) — deferred out of the cold-Room initial bundle.
import { catalogModelOptions, defaultCatalogBackendProvider, isFreeOpenCodeModel, launchOf, plainFailureText, preferredLaunchProvider, providerAccountProfilesForProvider, providerCatalogBackendOptions, selectConfiguredModel, signedOutAccountWarning, type AssistantsController, type KernelId, type Navigator, type OutlineKernel, type PersonAssistantRow, type PromptDraft, type ProviderAccountProfile } from "@chariox/terminal-domain"
import { tabsForFrame, type Desk, type ShellState, type WindowFrame } from "@chariox/terminal-os-model"
import { featureId } from "../programs/open-program.js"
import type { EnsureDefaultAssistantInput } from "../prompt-bar.js"
import { reportUiError } from "../ui-error.js"

/** What the person reads for a failed assistant action: the machine's own sentence, else `fallback`; the raw text is logged. */
const failure = (scope: string, error: unknown, fallback: string): string => {
  reportUiError(scope, error)
  return plainFailureText(error, fallback)
}

/** Plain refusal sentence for a prompt an assistant could not accept; the raw failure is already logged by the composer. */
export const assistantSendFailureMessage = (error: unknown): string =>
  plainFailureText(error, "Could not send to the assistant. Your words are kept; try again.")

/**
 * Picks the account profile a new assistant on this machine should run on: an explicit choice only while
 * authenticated, else the provider family's authenticated default, else any authenticated profile in that family.
 */
function assistantAccountProfile(
  provider: string,
  accounts: readonly ProviderAccountProfile[] | null | undefined,
  preferred?: string | null,
): string | null {
  if (!accounts) return null
  const profiles = providerAccountProfilesForProvider(provider, accounts)
  if (profiles.length === 0) return null
  const picked = preferred ? profiles.find(entry => entry.profile_id === preferred) : undefined
  if (picked?.auth_state === "authenticated") return picked.profile_id
  const readyDefault = profiles.find(entry => entry.is_default && entry.auth_state === "authenticated")
  if (readyDefault) return readyDefault.profile_id
  const anyReady = profiles.find(entry => entry.auth_state === "authenticated")
  if (anyReady) return anyReady.profile_id
  return (picked ?? profiles.find(entry => entry.is_default) ?? profiles[0])?.profile_id ?? null
}

export const NO_MODEL_AVAILABLE_MESSAGE = "No model is available on this machine. Sign in to a provider in Settings > Accounts."

const ASSISTANT_LAUNCH_WARM_TIMEOUT_MS = 5000

/**
 * Waits briefly when a live kernel's provider catalog or defaults are still warming so the
 * very first prompt uses the arriving provider (such as free OpenCode models) instead of
 * falling through to a signed-out fallback. Returns immediately when launch data is already
 * settled or no refresh is in flight.
 */
export async function waitForAssistantLaunch(
  navigator: Pick<Navigator, "launch" | "warmLaunch">,
  machineId: KernelId,
  timeoutMs = ASSISTANT_LAUNCH_WARM_TIMEOUT_MS,
): Promise<ReturnType<typeof launchOf>> {
  const ready = (current: ReturnType<typeof launchOf>): boolean => {
    if (current.catalog === null || current.defaults === null) return false
    if (current.refreshing && providerCatalogBackendOptions(current.catalog.catalog).length === 0) return false
    return true
  }
  let current = launchOf(navigator.launch.get(), machineId)
  if (ready(current)) return current
  navigator.warmLaunch?.(machineId)
  current = launchOf(navigator.launch.get(), machineId)
  if (ready(current) || !current.refreshing) return current
  return await new Promise(resolve => {
    let settled = false
    const finish = () => {
      if (settled) return
      settled = true
      clearTimeout(timer)
      unsubscribe()
      resolve(launchOf(navigator.launch.get(), machineId))
    }
    const timer = setTimeout(finish, timeoutMs)
    const unsubscribe = navigator.launch.subscribe(() => {
      const next = launchOf(navigator.launch.get(), machineId)
      if (ready(next) || !next.refreshing) finish()
    })
  })
}

export async function runCreateAssistant(options: {
  readonly machineId: KernelId | null
  readonly outline: readonly OutlineKernel[]
  readonly selectedKernel: OutlineKernel | null | undefined
  readonly navigator: Navigator
  readonly controller: AssistantsController
  readonly existingCount: number
  readonly openAssistant: (row: PersonAssistantRow) => void
  readonly announce: (message: string) => void
}): Promise<void> {
  const target = (options.machineId ? options.outline.find(kernel => kernel.id === options.machineId) : null)
    ?? options.selectedKernel ?? options.outline[0]
  if (!target) {
    options.announce("Connect a machine before creating an assistant.")
    return
  }
  const launch = launchOf(options.navigator.launch.get(), target.id)
  const catalog = launch.catalog?.catalog ?? null
  const preferred = preferredLaunchProvider(catalog, launch.catalog?.accounts)
  const provider = launch.defaults?.provider ?? preferred.provider ?? defaultCatalogBackendProvider(catalog) ?? (launch.catalog ? null : "claude")
  if (!provider) {
    options.announce(NO_MODEL_AVAILABLE_MESSAGE)
    return
  }
  const model = launch.defaults?.model ?? (
    preferred.freeOpenCode && provider === preferred.freeOpenCode
      ? catalogModelOptions(catalog, provider).find(candidate => isFreeOpenCodeModel(candidate.id))?.id
      : undefined
  )
  const accountProfile = assistantAccountProfile(provider, launch.catalog?.accounts)
  try {
    const created = await options.controller.create({
      kernelId: target.id,
      machineName: target.name,
      provider,
      ...(model ? { model } : {}),
      accountProfile,
      makeDefault: options.existingCount === 0,
    })
    options.openAssistant(created)
  } catch (error) {
    options.announce(failure("assistants.create", error, "Could not make the assistant. Try again."))
  }
}

export async function runEnsureDefaultAssistant(options: {
  readonly draft: EnsureDefaultAssistantInput
  readonly outline: readonly OutlineKernel[]
  readonly controller: AssistantsController
  readonly announce: (message: string) => void
}): Promise<PersonAssistantRow | null> {
  const machineName = options.outline.find(kernel => kernel.id === options.draft.kernelId)?.name ?? options.draft.kernelId
  try {
    const ensured = await options.controller.ensureDefault({
      kernelId: options.draft.kernelId,
      machineName,
      provider: options.draft.provider,
      ...(options.draft.model ? { model: options.draft.model } : {}),
      accountProfile: options.draft.accountProfile ?? null,
      effort: options.draft.effort ?? null,
    })
    return ensured.assistant
  } catch (error) {
    options.announce(failure("assistants.ensure", error, "Could not start the assistant. Your words are kept; try again."))
    return null
  }
}

export async function runAssistantMutation(
  action: () => Promise<void> | void,
  announce: (message: string) => void,
): Promise<void> {
  try {
    await action()
  } catch (error) {
    announce(failure("assistants.change", error, "Could not change the assistant. Try again."))
  }
}

export async function resolveAndEnsureDefaultAssistant(options: {
  readonly machineId: KernelId
  readonly launch?: ReturnType<typeof launchOf>
  readonly formRows: readonly { readonly key: string; readonly value: string }[] | undefined
  readonly picks: { readonly provider?: string; readonly model?: string; readonly account?: string }
  readonly ensure: (draft: EnsureDefaultAssistantInput) => Promise<PersonAssistantRow | null>
  /** Tells the person why no Assistant was started; their words stay in the composer. */
  readonly refuse: (reason: string) => void
}): Promise<PersonAssistantRow | null> {
  const rowValue = (key: string) => options.formRows?.find(row => row.key === key)?.value
  const catalogLoaded = options.launch?.catalog !== null && options.launch?.catalog !== undefined
  const catalog = options.launch?.catalog?.catalog ?? null
  const accounts = options.launch?.catalog?.accounts
  const preferred = preferredLaunchProvider(catalog, accounts)
  const provider = rowValue("provider")
    || options.picks.provider
    || options.launch?.defaults?.provider
    || preferred.provider
    || defaultCatalogBackendProvider(catalog)
    || (catalogLoaded ? "" : "claude")
  if (!provider) {
    options.refuse(NO_MODEL_AVAILABLE_MESSAGE)
    return null
  }
  let model = rowValue("model") || options.picks.model || options.launch?.defaults?.model || undefined
  if (!model && catalog) {
    const models = catalogModelOptions(catalog, provider)
    const configured = selectConfiguredModel(catalog, "", provider)
    model = (preferred.freeOpenCode && provider === preferred.freeOpenCode && (!configured || !isFreeOpenCodeModel(configured.id))
      ? models.find(candidate => isFreeOpenCodeModel(candidate.id))
      : configured)?.id ?? models[0]?.id
  }
  const preferredAccount = rowValue("account") || options.picks.account || null
  const accountProfile = accounts ? assistantAccountProfile(provider, accounts, preferredAccount) : null
  // As in the New Room form, a provider nobody chose never starts the Assistant on a signed-out account (tracker#387).
  const chosen = Boolean(options.picks.provider || options.picks.account || options.launch?.defaults?.provider)
  const signedOut = !chosen && accounts && accountProfile ? signedOutAccountWarning(provider, accounts, accountProfile, model) : null
  if (signedOut) {
    options.refuse(signedOut)
    return null
  }
  if (catalogLoaded && !chosen && !model && catalogModelOptions(catalog, provider).length === 0) {
    options.refuse(NO_MODEL_AVAILABLE_MESSAGE)
    return null
  }
  return options.ensure({
    kernelId: options.machineId,
    provider,
    ...(model ? { model } : {}),
    accountProfile,
  })
}

/** Switches the single Assistants window tab to show another assistant's thread with structural sharing (0 structuredClone). */
export function selectTabAssistant(state: ShellState, windowId: string, tabId: string, assistantKey: string | null): ShellState {
  for (let deskIndex = 0; deskIndex < state.desks.length; deskIndex++) {
    const desk = state.desks[deskIndex]!
    const frameIndex = desk.windows.findIndex(candidate => candidate.id === windowId)
    if (frameIndex === -1) continue
    const frame = desk.windows[frameIndex]!
    const normalizedKey = assistantKey || null
    let nextFrame: WindowFrame
    if (frame.tabs) {
      const tabIndex = frame.tabs.findIndex(candidate => candidate.id === tabId)
      if (tabIndex === -1) return state
      const tab = frame.tabs[tabIndex]!
      if (featureId(tab) !== "assistants") return state
      const currentFeature = tab.feature as { assistantKey?: unknown }
      if ((typeof currentFeature.assistantKey === "string" && currentFeature.assistantKey.length > 0 ? currentFeature.assistantKey : null) === normalizedKey) {
        return state
      }
      const { assistantKey: _prev, ...feature } = currentFeature
      const nextFeature = normalizedKey ? { ...feature, id: "assistants", assistantKey: normalizedKey } : { ...feature, id: "assistants" }
      const tabs = [...frame.tabs]
      tabs[tabIndex] = { ...tab, feature: nextFeature }
      nextFrame = { ...frame, tabs }
    } else {
      const tab = tabsForFrame(frame).find(candidate => candidate.id === tabId)
      if (!tab || featureId(tab) !== "assistants") return state
      const currentFeature = tab.feature as { assistantKey?: unknown }
      if ((typeof currentFeature.assistantKey === "string" && currentFeature.assistantKey.length > 0 ? currentFeature.assistantKey : null) === normalizedKey) {
        return state
      }
      const { assistantKey: _prev, ...feature } = currentFeature
      const nextFeature = normalizedKey ? { ...feature, id: "assistants", assistantKey: normalizedKey } : { ...feature, id: "assistants" }
      nextFrame = { ...frame, feature: nextFeature }
    }
    const windows = [...desk.windows]
    windows[frameIndex] = nextFrame
    const desks = [...state.desks] as [Desk, ...Desk[]]
    desks[deskIndex] = { ...desk, windows }
    return { ...state, desks }
  }
  return state
}

/**
 * Row 1135: what was written for the first assistant (`source`, before there was one) becomes the assistant's draft
 * (`target`) as one draft, with its dictation anchors and any file still being read. With a send in flight, words typed
 * since it went keep their place after what the assistant already holds; an untouched send is kept for a refusal to
 * restore. Answers whether the composer keeps its draft.
 */
export function handoffInitialDraft(
  c: {
    readonly source: string
    readonly target: string
    readonly latestId: string
    readonly alias: (id: string) => void
    readonly anchors: readonly { current: { readonly id: string } | null }[]
    readonly loading: Set<string>
    readonly moved: Map<string, string>
    readonly read: (key: string) => PromptDraft
    readonly put: (key: string, draft: PromptDraft, persist?: boolean) => void
    readonly edits: (key: string) => number
  },
  pendingSend?: { readonly preEnsureEdits: number; readonly sent: PromptDraft },
): { readonly preserveDraft: boolean } {
  const { source, target } = c
  if (c.latestId === source || c.latestId === target) c.alias(target)
  for (const anchor of c.anchors) if (anchor.current?.id === source) anchor.current = { ...anchor.current, id: target }
  const hadLoading = c.loading.has(source)
  if (hadLoading) {
    c.moved.set(source, target)
    c.loading.delete(source)
    c.loading.add(target)
  }
  const existingTarget = c.read(target)
  const hasExistingTarget = Boolean(existingTarget.text || existingTarget.attachments.length > 0)
  const sourceDraft = c.read(source)
  const editedSinceSend = pendingSend ? c.edits(source) !== pendingSend.preEnsureEdits : true
  const hasSourceDraft = Boolean(sourceDraft.text || sourceDraft.attachments.length > 0)
  if (hasSourceDraft || pendingSend) c.put(source, { text: "", attachments: [] })
  if (editedSinceSend && hasSourceDraft) {
    c.put(target, hasExistingTarget
      ? { text: [sourceDraft.text, existingTarget.text].filter(Boolean).join("\n\n"), attachments: [...sourceDraft.attachments, ...existingTarget.attachments] }
      : sourceDraft)
    return { preserveDraft: true }
  }
  if (pendingSend && !editedSinceSend && !hasExistingTarget && !hadLoading) c.put(target, pendingSend.sent, false)
  return { preserveDraft: editedSinceSend || hasExistingTarget || hadLoading }
}

/**
 * Row 1135 rule (b): a first prompt is a snapshot of (recipient, text). Its answer completes only that send: it takes the
 * first-assistant draft along only while that very request is still the draft's recipient (`adopt`); otherwise it sends
 * its snapshot and the person's newer words stay where they are. It holds its machine's line (`hold`) until its own send
 * has left, so an assistant send on that machine the person made meanwhile follows it.
 */
export async function sendFirstAssistantPrompt(c: {
  readonly request: number | null
  readonly preEnsureEdits: number
  readonly draft: PromptDraft
  readonly hold: { readonly before: Promise<unknown>; readonly release: () => void }
  readonly ensuring: (on: boolean) => void
  readonly ensure: () => Promise<PersonAssistantRow | null>
  readonly adopt: (request: number, row: PersonAssistantRow) => boolean
  /** Empties the first-assistant draft if nobody touched it since it was sent. */
  readonly clearIfUntouched: (edits: number) => void
  readonly handoff: (row: PersonAssistantRow, pendingSend: { readonly preEnsureEdits: number; readonly sent: PromptDraft }) => Promise<{ readonly preserveDraft: boolean }>
  readonly redraw: () => void
  readonly deliver: (row: PersonAssistantRow, sent: PromptDraft, preserveDraft: boolean, after: Promise<unknown>) => Promise<void>
}): Promise<void> {
  try {
    let made: PersonAssistantRow | null
    try { made = await c.ensure() } finally { c.ensuring(false) }
    if (!made?.session_id || !made.agent_id) return
    let preserveDraft = true
    if (c.request !== null && c.adopt(c.request, made)) preserveDraft = (await c.handoff(made, { preEnsureEdits: c.preEnsureEdits, sent: c.draft })).preserveDraft
    else c.clearIfUntouched(c.preEnsureEdits)
    c.redraw()
    await c.deliver(made, c.draft, preserveDraft, c.hold.before)
  } finally {
    c.hold.release()
  }
}
