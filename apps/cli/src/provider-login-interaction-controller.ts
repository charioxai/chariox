import {
  PROVIDER_LOGIN_CODE_CHOICE_ID,
  providerLoginName,
  providerLoginProblem,
  providerLoginView,
  type ProviderLoginView,
} from "@chariox/kernel-client/provider-login-projection"
import type { ProviderAccountProfile, ProviderLoginStatus, RuntimeInteraction } from "./cli-types.js"

/** The kernel ends a provider login 10 minutes after it starts. */
const PROVIDER_LOGIN_TIMEOUT_MS = 10 * 60_000
const POLL_MS = 1_000

type FooterTone = "info" | "error"
type NoticeTone = "muted" | "warning"

export type ProviderLoginRef = { login_id: string; provider: string; account_profile: string; kernel_id?: string }

export type ProviderLoginStripState = {
  view: ProviderLoginView
  /** When the kernel ends the login, if known. */
  deadlineMs: number | null
  /** A code was sent and the kernel has not answered yet. */
  checking: boolean
  /** What the provider or kernel last reported going wrong. */
  problem: string | null
}

export type ProviderLoginInteractionControllerDeps = {
  getKernelId: () => Promise<string>
  getLoginStatus: (loginId: string) => Promise<ProviderLoginStatus>
  getAccountProfile: (provider: string, accountProfile: string) => Promise<Pick<ProviderAccountProfile, "identity_summary">>
  accountLabel: (provider: string, accountProfile: string) => string
  localDesktop: () => boolean
  openUrl: (url: string) => Promise<boolean>
  copyUrl: (url: string) => Promise<string>
  appendNotice: (message: string, tone?: NoticeTone) => void
  flashFooter: (message: string, tone: FooterTone) => void
  render: () => void
  now?: () => number
  setTimer?: (callback: () => void, ms: number) => unknown
  clearTimer?: (timer: unknown) => void
}

type TrackedLogin = {
  ref: ProviderLoginRef
  status: ProviderLoginStatus | null
  timer: unknown
  /** Output and problem when the last code was sent; a new problem answers it. */
  sentOutput: string | null
  sentProblem: string | null
  sentMessage: string | null
  sentInteractionAt: number | null
  problem: string | null
  submission: number
  projectionOnly: boolean
}

/** MP-08/MP-11: the TUI side of a kernel-owned provider login. It follows the
 * kernel's own login status, so whichever client sends the code, every
 * attached TUI shows the same progress and the same final result. */
export function createProviderLoginInteractionController(deps: ProviderLoginInteractionControllerDeps) {
  const now = deps.now ?? Date.now
  const setTimer = deps.setTimer ?? ((callback, ms) => setTimeout(callback, ms))
  const clearTimer = deps.clearTimer ?? ((timer) => clearTimeout(timer as ReturnType<typeof setTimeout>))
  const tracked = new Map<string, TrackedLogin>()
  const finished = new Set<string>()
  let disposed = false
  const keyOf = (ref: ProviderLoginRef) => JSON.stringify([ref.kernel_id ?? "", ref.login_id])

  const subject = (ref: ProviderLoginRef) =>
    `${providerLoginName(ref.provider)} · ${deps.accountLabel(ref.provider, ref.account_profile)}`

  const finish = async (login: TrackedLogin, status: ProviderLoginStatus) => {
    const { ref } = login
    const key = keyOf(ref)
    tracked.delete(key)
    finished.add(key)
    if (finished.size > 256) {
      const oldest = finished.values().next().value
      if (oldest !== undefined) finished.delete(oldest)
    }
    clearTimer(login.timer)
    if (disposed) return
    const label = deps.accountLabel(ref.provider, ref.account_profile)
    if (status.state === "succeeded") {
      const auth = await deps.getAccountProfile(ref.provider, ref.account_profile).catch(() => null)
      if (disposed) return
      const message = `Signed in to ${providerLoginName(ref.provider)}${auth?.identity_summary ? ` as ${auth.identity_summary}` : ""} · saved to ${label}`
      deps.appendNotice(message)
      deps.flashFooter(message, "info")
    } else {
      const message = status.state === "cancelled"
        ? `${subject(ref)}: sign-in cancelled`
        : `${subject(ref)}: sign-in failed — ${status.message ?? providerLoginProblem(status.terminal_output_base64, true)
          ?? "the provider did not report a reason"}`
      deps.appendNotice(`${message}\nRetry: /provider login ${ref.provider} ${label}`, "warning")
      deps.flashFooter(message, "error")
    }
    deps.render()
  }

  const updateProblem = (login: TrackedLogin, output: string, message: string | null | undefined, freshMessage = false) => {
    const problem = message?.trim() || providerLoginProblem(output)
    if (login.sentOutput !== null) {
      const messageChanged = Boolean(message && (freshMessage || message !== login.sentMessage))
      const outputChanged = output !== login.sentOutput && Boolean(problem && problem !== login.sentProblem)
      if (!messageChanged && !outputChanged) return false
      login.sentOutput = null
    }
    const changed = login.problem !== problem
    login.problem = problem
    return changed && problem !== null
  }

  const poll = async (login: TrackedLogin) => {
    if (disposed || tracked.get(keyOf(login.ref)) !== login) return
    let status: ProviderLoginStatus
    const submission = login.submission
    try {
      if (login.ref.kernel_id && login.ref.kernel_id !== await deps.getKernelId()) {
        login.projectionOnly = true
        login.timer = null
        return
      }
      status = await deps.getLoginStatus(login.ref.login_id)
    } catch {
      // A failed read leaves the outcome unknown: the kernel's login monitor
      // continues while this client is disconnected. Reconcile after reconnect.
      if (tracked.get(keyOf(login.ref)) !== login) return
      login.timer = setTimer(() => { void poll(login) }, POLL_MS)
      return
    }
    if (tracked.get(keyOf(login.ref)) !== login) return
    login.status = status
    if (status.state !== "running") {
      await finish(login, status)
      return
    }
    if (submission === login.submission && updateProblem(login, status.terminal_output_base64, status.message, true)) {
      deps.flashFooter(`${subject(login.ref)}: ${login.problem}`, "error")
    }
    // Every poll also advances the visible countdown.
    deps.render()
    login.timer = setTimer(() => { void poll(login) }, POLL_MS)
  }

  const track = (ref: ProviderLoginRef) => {
    if (disposed) return
    const key = keyOf(ref)
    const unscopedKey = keyOf({ login_id: ref.login_id, provider: ref.provider, account_profile: ref.account_profile })
    if (!ref.login_id || tracked.has(key) || finished.has(key) || finished.has(unscopedKey)) return
    // A slash command starts on the attached kernel before its interaction
    // carries that kernel's ID. Adopt the projection without a second watcher.
    const started = ref.kernel_id ? tracked.get(unscopedKey) : undefined
    if (started && started.ref.provider === ref.provider && started.ref.account_profile === ref.account_profile) {
      tracked.delete(unscopedKey)
      started.ref = ref
      tracked.set(key, started)
      return
    }
    const login: TrackedLogin = { ref, status: null, timer: null, sentOutput: null, sentProblem: null, sentMessage: null, sentInteractionAt: null, problem: null, submission: 0, projectionOnly: false }
    tracked.set(key, login)
    login.timer = setTimer(() => { void poll(login) }, 0)
  }

  const refOf = (interaction: RuntimeInteraction): ProviderLoginRef | null => {
    const login = interaction.provider_login?.login
    return login?.login_id ? { login_id: login.login_id, provider: login.provider, account_profile: login.account_profile, kernel_id: interaction.provider_login!.kernel_id } : null
  }

  /** The strip state of a provider login interaction, or null for others. */
  const stripState = (interaction: RuntimeInteraction): ProviderLoginStripState | null => {
    const projection = interaction.provider_login
    if (!projection) return null
    const ref = refOf(interaction)
    if (ref) track(ref)
    // Ordinary terminal logins need the official CLI's provider/method prompts
    // throughout the flow, including after it prints an authorization URL.
    if (projection.login.login_kind === "terminal") return null
    const view = providerLoginView(
      projection,
      interaction.custom_choice?.id,
      deps.accountLabel(projection.login.provider, projection.login.account_profile),
      interaction.title,
    )
    // Retry and Vault phases belong to the kernel. An old authorization URL
    // must not hide their message, choices or passphrase field.
    if (projection.login.login_kind === "terminal_setup_token" && !view.takesCode) return null
    // A code prompt shows its steps before the provider prints the link.
    if (!view.url && !view.takesCode) return null
    const login = ref ? tracked.get(keyOf(ref)) : undefined
    if (login) {
      const newRequest = login.sentOutput !== null && login.sentInteractionAt !== interaction.requested_at_ms
      if (login.projectionOnly || !login.status || newRequest) {
        updateProblem(login, projection.terminal_output_base64, projection.problem, newRequest)
      }
    }
    const startedAt = login?.status?.started_at_ms
    const finiteStartedAt = typeof startedAt === "number" && Number.isFinite(startedAt) && startedAt > 0
      ? startedAt
      : null
    const finiteTimeoutSec = typeof interaction.timeout_sec === "number" && Number.isFinite(interaction.timeout_sec) && interaction.timeout_sec > 0
      ? interaction.timeout_sec
      : null
    const finiteRequestedAt = typeof interaction.requested_at_ms === "number" && Number.isFinite(interaction.requested_at_ms)
      ? interaction.requested_at_ms
      : null
    return {
      view,
      deadlineMs: finiteStartedAt !== null
        ? finiteStartedAt + PROVIDER_LOGIN_TIMEOUT_MS
        : finiteTimeoutSec !== null && finiteRequestedAt !== null ? finiteRequestedAt + finiteTimeoutSec * 1_000 : null,
      checking: Boolean(login && login.sentOutput !== null),
      problem: login?.problem ?? null,
    }
  }

  return {
    track,
    stripState,

    /** Records that this TUI sent the code; the kernel's status answers it. */
    codeSent(interaction: RuntimeInteraction) {
      const ref = refOf(interaction)
      if (!ref || interaction.custom_choice?.id !== PROVIDER_LOGIN_CODE_CHOICE_ID) return false
      track(ref)
      const login = tracked.get(keyOf(ref))
      if (login) {
        login.submission++
        login.sentOutput = login.status?.terminal_output_base64 ?? interaction.provider_login?.terminal_output_base64 ?? ""
        login.sentInteractionAt = interaction.requested_at_ms
        login.sentMessage = login.status?.message ?? interaction.message
        login.sentProblem = login.sentMessage?.trim() || providerLoginProblem(login.sentOutput)
        login.problem = null
      }
      deps.flashFooter(`${subject(ref)}: checking the code…`, "info")
      deps.render()
      return true
    },

    async openLink(interaction: RuntimeInteraction) {
      const state = stripState(interaction)
      if (!state?.view.url) return
      try {
        if (deps.localDesktop() && await deps.openUrl(state.view.url)) {
          deps.flashFooter("Opened the link in your browser", "info")
          return
        }
        deps.flashFooter("Cmd-click the link (Terminal.app: Cmd-double-click) to open it, or drag-select it and press Cmd-C", "info")
      } catch (error) {
        deps.flashFooter(`Could not show the link: ${error instanceof Error ? error.message : String(error)}`, "error")
      }
      deps.render()
    },

    async copyLink(interaction: RuntimeInteraction) {
      const url = stripState(interaction)?.view.url
      if (url) deps.flashFooter(`Link: ${await deps.copyUrl(url)}`, "info")
    },

    dispose() {
      disposed = true
      for (const login of tracked.values()) clearTimer(login.timer)
      tracked.clear()
    },
  }
}

export type ProviderLoginInteractionController = ReturnType<typeof createProviderLoginInteractionController>
