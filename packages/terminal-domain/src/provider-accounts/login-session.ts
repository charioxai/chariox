// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createStore, type Store } from "../store.js"
import type { ProviderAccountsModel } from "./model.js"
import { providerLoginAuthorizationUrl, providerLoginMenuText, providerLoginOutputText } from "./enrollment.js"
import { providerAccountFailure, ProviderAccountActionError } from "./failure.js"
import type { ProviderLoginStart, ProviderLoginStatus } from "./types.js"

export interface ProviderLoginState {
  readonly phase: "running" | ProviderLoginStatus["state"]
  /** The provider's own instructions, for the person only: never log or persist them. */
  readonly output: string
  readonly url: string | null
  readonly userCode: string | null
  /** A terminal sign-in that waits for something the person types, such as a pasted code or Vault passphrase. */
  readonly input: { readonly label: string | null; readonly placeholder: string | null; readonly preserveWhitespace?: true } | null
  /** True from the moment input is submitted until sign-in settles, errors, or asks for a new step. */
  readonly checking: boolean
  readonly message: string | null
  readonly error: string | null
}

const pollMs = 1_500
const checkingPollMs = 500

/** Follows one provider sign-in the kernel started: its instructions, whether it finished, and the person's input or cancel. */
export class ProviderLoginSession {
  readonly state: Store<ProviderLoginState>
  private stopped = false
  private sendingInput = false
  private submittedClaudeUrl: string | null = null
  /** Which question the kernel asks now, and which one the submitted Claude code answered. */
  private question: string | null = null
  private submittedQuestion: string | null = null
  private waitingForChallenge = false
  private checkingUrl: string | null = null
  private checkingMenu: string | null = null
  private timer: ReturnType<typeof setTimeout> | null = null

  constructor(private readonly model: ProviderAccountsModel, readonly login: ProviderLoginStart, private readonly schedule: (run: () => void, delayMs: number) => ReturnType<typeof setTimeout> = setTimeout, private readonly unschedule: (timer: ReturnType<typeof setTimeout>) => void = clearTimeout) {
    this.state = createStore<ProviderLoginState>({ phase: "running", output: "", url: login.verification_url ?? login.auth_url ?? null, userCode: login.user_code ?? null, input: null, checking: false, message: null, error: null })
    if (login.login_id) void this.poll(login.login_id)
  }

  async sendInput(value: string): Promise<void> {
    const loginId = this.login.login_id
    const { phase, url, output, checking } = this.state.get()
    if (!loginId || phase !== "running" || this.sendingInput || this.waitingForChallenge || checking) return
    this.sendingInput = true
    const answered = this.question
    this.checkingUrl = url
    this.checkingMenu = this.login.provider === "opencode" ? providerLoginMenuText(output) || null : null
    this.state.update(state => ({ ...state, checking: true, message: null, error: null }))
    try {
      const bytes = new TextEncoder().encode(`${value}\r`)
      await this.model.loginInput(loginId, btoa(Array.from(bytes, byte => String.fromCharCode(byte)).join("")))
      this.state.update(state => {
        if (state.phase !== "running") return { ...state, checking: false }
        // A poll may have received the next challenge while the write was in flight.
        if (this.login.provider === "claude" && url && state.url === url) {
          this.submittedClaudeUrl = url
          this.submittedQuestion = answered
          this.waitingForChallenge = true
          return { ...state, url: null, input: null, checking: true, message: null, error: null }
        }
        return { ...state, checking: true, message: null, error: null }
      })
    } catch (error) {
      const message = providerAccountFailure(error, "Could not send the code. Try again.")
      this.checkingUrl = null
      this.checkingMenu = null
      this.state.update(state => ({ ...state, checking: false, error: message }))
      throw new ProviderAccountActionError(message)
    } finally {
      this.sendingInput = false
    }
  }

  /** The kernel types the Vault entry's value into the sign-in; this side never sees it. */
  async useVaultEntry(credentialId: string): Promise<void> {
    const loginId = this.login.login_id
    const { phase, url, output, checking } = this.state.get()
    if (!loginId || phase !== "running" || this.sendingInput || checking) return
    this.sendingInput = true
    this.checkingUrl = url
    this.checkingMenu = this.login.provider === "opencode" ? providerLoginMenuText(output) || null : null
    this.state.update(state => ({ ...state, checking: true, message: null, error: null }))
    try {
      await this.model.loginVaultEntry(loginId, credentialId)
      this.state.update(state => ({ ...state, checking: state.phase === "running", message: null, error: null }))
    } catch (error) {
      const message = providerAccountFailure(error, "Could not use the Vault entry. Try again.")
      this.checkingUrl = null
      this.checkingMenu = null
      this.state.update(state => ({ ...state, checking: false, error: message }))
      throw new ProviderAccountActionError(message)
    } finally {
      this.sendingInput = false
    }
  }

  /** Ends a sign-in still running; one that already finished only closes. */
  async cancel(): Promise<void> {
    const loginId = this.login.login_id
    const running = this.state.get().phase === "running"
    this.close()
    if (loginId && running) await this.model.cancelLogin(loginId)
  }

  close(): void {
    this.stopped = true
    const { unschedule } = this
    if (this.timer !== null) unschedule(this.timer)
    this.timer = null
  }

  private async poll(loginId: string): Promise<void> {
    if (this.stopped) return
    try {
      const status = await this.model.loginStatus(loginId)
      if (this.stopped) return
      const running = status.state === "running"
      const output = status.terminal_output_base64 ? providerLoginOutputText(status.terminal_output_base64) : ""
      const url = running
        ? (this.login.login_kind.startsWith("terminal") ? providerLoginAuthorizationUrl(output) : this.login.verification_url ?? this.login.auth_url ?? null)
        : null
      const choice = running ? status.interaction?.custom_choice ?? null : null
      const linkUsed = running && this.submittedClaudeUrl !== null && (!url || url === this.submittedClaudeUrl)
      if (!linkUsed) this.submittedClaudeUrl = null
      this.question = choice?.id ?? null
      // After the code the kernel may ask something else without a new link: the Vault passphrase that stores a setup token.
      const waitingForChallenge = linkUsed && (this.question === null || this.question === this.submittedQuestion)
      this.waitingForChallenge = waitingForChallenge
      const input = running && this.login.login_kind.startsWith("terminal") && !waitingForChallenge
        ? { label: choice?.label ?? null, placeholder: choice?.placeholder ?? null, ...(choice?.id === "passphrase" ? { preserveWhitespace: true as const } : {}) } : null
      const failedError = status.state === "failed" ? (status.message ?? "Sign-in did not finish. Try again.") : null
      this.state.update(state => {
        const nextMenu = this.login.provider === "opencode" ? providerLoginMenuText(output) || null : null
        const newChallenge = Boolean(url && url !== this.checkingUrl)
        const newMenuStep = Boolean(this.login.provider === "opencode" && nextMenu && nextMenu !== this.checkingMenu)
        const retryNotice = Boolean(status.message && status.message.trim().length > 0)
        const stillChecking = running && state.checking && !newChallenge && !newMenuStep && !retryNotice
        if (!stillChecking) {
          this.checkingUrl = null
          this.checkingMenu = null
        }
        return {
          ...state,
          phase: status.state,
          output,
          url: !running || linkUsed ? null : url ?? state.url,
          userCode: running ? state.userCode : null,
          input,
          checking: stillChecking,
          message: status.state === "failed" ? null : status.message ?? null,
          error: status.state === "failed" ? failedError : running ? state.error : null,
        }
      })
      if (!running) return
    } catch {
      if (this.stopped) return
      // Background polling keeps the last usable sign-in step and retries silently.
    }
    // Called detached: a browser's setTimeout throws "Illegal invocation" on any other receiver.
    const { schedule } = this
    const delay = this.state.get().checking ? checkingPollMs : pollMs
    if (!this.stopped) this.timer = schedule(() => void this.poll(loginId), delay)
  }
}
