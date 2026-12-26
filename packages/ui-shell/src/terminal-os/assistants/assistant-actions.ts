// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy user-triggered assistant actions (Row 1135) — deferred out of the cold-Room initial bundle.
import { kernelConnectivity, launchOf, plainFailureText, providerAccountProfilesForProvider, resolveNewRoom, signedOutAccountWarning, type AssistantsController, type KernelId, type KernelLaunch, type Navigator, type OutlineKernel, type PersonAssistantRow, type PromptDraft, type ProviderAccountProfile } from "@chariox/terminal-domain"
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

const NO_PROVIDER_SIGN_IN_MESSAGE = "No provider is signed in on this machine. Sign in through Accounts."

/**
 * Resolves the provider, model, and account for a new or default assistant using the same
 * `resolveNewRoom` rules as the prompt bar, never inventing a hardcoded provider such as `claude`.
 */
function resolveAssistantProviderAndModel(
  machineId: KernelId,
  launch: KernelLaunch | undefined,
  formRows: readonly { readonly key: string; readonly value: string }[] | undefined,
  picks: { readonly provider?: string; readonly model?: string; readonly account?: string },
): { readonly provider: string | null; readonly model: string | undefined; readonly accountFromRows: string | undefined } {
  const rows = formRows ?? (launch
    ? resolveNewRoom({ kernelId: machineId, kernelName: "", launch, alias: "", picks, now: Date.now() }).rows
    : undefined)
  const rowValue = (key: string) => rows?.find(row => row.key === key)?.value || undefined
  const provider = rowValue("provider") ?? picks.provider ?? null
  if (!provider) {
    return { provider: null, model: undefined, accountFromRows: undefined }
  }
  const model = rowValue("model") ?? picks.model ?? undefined
  return { provider, model, accountFromRows: rowValue("account") }
}

/**
 * Waits once for a connected machine's initial launch catalog and defaults to arrive
 * before resolving the first default assistant's provider and model (Row 2580).
 */
export function waitForLaunchReady(
  navigator: Pick<Navigator, "launch" | "kernels" | "warmLaunch">,
  machineId: KernelId,
  timeoutMs = 15_000,
): Promise<KernelLaunch> {
  const ready = (current: KernelLaunch) => current.catalog !== null && current.defaults !== null
  const initial = launchOf(navigator.launch.get(), machineId)
  if (ready(initial)) return Promise.resolve(initial)
  const canWait = () => {
    const entry = navigator.kernels.get().byId[machineId]
    if (!entry) return false
    const state = kernelConnectivity(entry).state
    return state === "connected" || state === "connecting" || state === "reconnecting"
  }
  if (!canWait()) return Promise.resolve(initial)
  navigator.warmLaunch(machineId)
  return new Promise(resolve => {
    let done = false
    const finish = () => {
      if (done) return
      done = true
      clearTimeout(timer)
      stopLaunch()
      stopKernels()
      resolve(launchOf(navigator.launch.get(), machineId))
    }
    const check = () => {
      if (ready(launchOf(navigator.launch.get(), machineId)) || !canWait()) finish()
    }
    const stopLaunch = navigator.launch.subscribe(check)
    const stopKernels = navigator.kernels.subscribe(check)
    const timer = setTimeout(finish, timeoutMs)
    check()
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
  const launch = await waitForLaunchReady(options.navigator, target.id)
  const { provider, model } = resolveAssistantProviderAndModel(target.id, launch, undefined, {})
  if (!provider) {
    options.announce(NO_PROVIDER_SIGN_IN_MESSAGE)
    return
  }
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
  const { provider, model, accountFromRows } = resolveAssistantProviderAndModel(options.machineId, options.launch, options.formRows, options.picks)
  if (!provider) {
    options.refuse(NO_PROVIDER_SIGN_IN_MESSAGE)
    return null
  }
  const preferredAccount = accountFromRows || options.picks.account || null
  const accounts = options.launch?.catalog?.accounts
  const accountProfile = accounts ? assistantAccountProfile(provider, accounts, preferredAccount) : null
  // As in the New Room form, a provider nobody chose never starts the Assistant on a signed-out account (tracker#387).
  const chosen = Boolean(options.picks.provider || options.picks.account || options.launch?.defaults?.provider)
  const signedOut = !chosen && accounts && accountProfile ? signedOutAccountWarning(provider, accounts, accountProfile, model) : null
  if (signedOut) {
    options.refuse(signedOut)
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
