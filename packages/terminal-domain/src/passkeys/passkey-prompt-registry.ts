// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { kernelSudoWindowFieldsMinimumProtocolVersion } from "@chariox/kernel-transport/kernel-access-protocol"


import { passkeyPromptContext } from "./passkey-prompt-context.js"
const multidomainMinimumProtocol = 443
const alreadyAnswered = "PASSKEY_ALREADY_ANSWERED"
import type { KernelEventRecord, KernelSendOptions } from "../platform/kernel-link.js"
import { respondToInteractionRequest, type InteractionPasskeyProof, type InteractionSecretAnswer } from "@chariox/kernel-transport/interaction"
import { isKernelBegunUpdate } from "./app-install-wire.js"
import { isPaymentCardInteraction, passkeyClosuresFromEvent, passkeyLifecycleMinimumProtocolVersion, passkeyPromptsFromEvent, type PasskeyPrompt } from "./passkey-prompts.js"
import { createKernelClock, kernelTimeFromHealth, approvalExpiredMessage, type KernelClock } from "./kernel-clock.js"

export interface PasskeyPromptClient {
 onKernelEvent(handler: (event: KernelEventRecord & { readonly kernel_now_ms?: unknown; readonly closed?: unknown; readonly prompts?: unknown; readonly recoverable?: unknown }) => void): () => void
 onClose(handler: () => void): () => void
 send<T = unknown>(request: Record<string, unknown>, options?: KernelSendOptions): Promise<T>
 readonly localDaemonProtocolVersion?: number
}

export type PasskeyPopupEntry = {
  readonly key: string
  readonly prompt: PasskeyPrompt
  readonly loadContext?: () => Promise<void>
  readonly remainingMs?: number | null
  /** False while the connection that sent the prompt is recovering: the prompt is the last one known and cannot be answered yet. */
  readonly confirmed: boolean
  /** Names the kernel link that sent the prompt, as given to `bind`. */
  readonly origin?: string
  /** An App update the kernel began by itself: it waits in the Inbox, and no window opens for it until the person opens it there. */
  readonly inInbox?: "waiting" | "opened"
  /** Answers through the kernel connection that sent the prompt. */
  /** A method, so a client that only ever answers with a passkey still fits. */
  answer(choiceId: string, proof?: InteractionPasskeyProof | InteractionSecretAnswer): Promise<void>
}

export type PasskeyPopupState = {
  readonly entries: readonly PasskeyPopupEntry[]
  /** The prompt the approval dialog asked to show, once per request. */
  readonly focus: { readonly key: string; readonly nonce: number } | null
  /** The kernels (by origin) that have listed their prompts, an empty list included; a recoverable connection loss keeps it. */
  readonly listed?: readonly string[]
}

export const passkeyPromptKey = (prompt: Pick<PasskeyPrompt, "sessionId" | "interactionId">, origin?: string): string =>
  `${origin ? `${origin}\u001f` : ""}${prompt.sessionId}\u001f${prompt.interactionId}`

/** Consume the KA412+ feed (introduced at mapped403): the prompts each kernel sent this
 * browser, whatever page it shows. A kernel sends its full set on each
 * subscription; the first terminal to answer closes it everywhere. */
export class PasskeyPromptRegistry {
  private readonly prompts = new Map<PasskeyPromptClient, readonly PasskeyPrompt[]>()
  // Answered here; hidden until the kernel's set drops them too.
  private readonly answered = new Set<string>()
  private readonly expired = new Set<string>()
  // Shown on request (`show`); everything else opens by itself.
  private readonly opened = new Set<string>()
  private focus: PasskeyPopupState["focus"] = null
  private readonly listed = new Set<PasskeyPromptClient>()
  private nonce = 0
  private expiryTimer: ReturnType<typeof setTimeout> | null = null
  // This browser's own remember window; the kernel remains the authority.
  private readonly epochs = new Map<PasskeyPromptClient, number>()
  private readonly pending = new Set<string>()
  private readonly clocks = new Map<PasskeyPromptClient, KernelClock>()
  private readonly clockReads = new Map<PasskeyPromptClient, object>()
  private readonly authoritative = new Set<PasskeyPromptClient>()
  // Connections that lost their transport and have not listed again: their prompts are the last known, not confirmed.
  private readonly unconfirmed = new Set<PasskeyPromptClient>()
  private readonly notifiedClosures = new Set<string>()
  private readonly origins = new Map<PasskeyPromptClient, string>()

  constructor(
    private readonly publish: (state: PasskeyPopupState) => void,
    private readonly userAppViews: () => boolean = () => false,
    private readonly options: {
      readonly clockFactory?: (client: PasskeyPromptClient) => KernelClock
      readonly notify?: (message: string) => void
    } = {},
  ) {}

  private synchronizeClock(client: PasskeyPromptClient): void {
    let clock = this.clocks.get(client)
    if (!clock) {
      clock = this.options.clockFactory?.(client) ?? createKernelClock(async () => kernelTimeFromHealth(await client.send({GetDaemonHealth: null})))
      this.clocks.set(client, clock)
    }
    if (clock.now() !== null || this.clockReads.has(client)) return
    const request = {}
    this.clockReads.set(client, request)
    void clock.synchronize().catch(() => {}).finally(() => {
      if (this.clockReads.get(client) !== request) return
      this.clockReads.delete(client)
      if (this.clocks.get(client) === clock && clock.now() !== null) this.emit()
    })
  }

  private keyFor(client: PasskeyPromptClient, prompt: Pick<PasskeyPrompt, "sessionId" | "interactionId">): string {
    return passkeyPromptKey(prompt, this.origins.get(client))
  }

  private expire(client: PasskeyPromptClient, prompt: PasskeyPrompt): void {
    const now = this.clocks.get(client)?.now()
    const key = this.keyFor(client, prompt)
    if (now == null || prompt.expiresAtMs > now || this.pending.has(key) || this.answered.has(key) || this.expired.has(key)) return
    this.expired.add(key)
    if (!this.authoritative.has(client)) this.options.notify?.(approvalExpiredMessage(prompt.kind))
  }

  /** Follows one kernel connection's prompts until it is closed (or the
   * returned release): a retired client neither shows nor answers prompts. */
  bind(client: PasskeyPromptClient, origin?: string): () => void {
    if (origin !== undefined) this.origins.set(client, origin)
    const invalidate = (clearPrompts: boolean) => {
      this.epochs.set(client, (this.epochs.get(client) ?? 0) + 1)
      this.clocks.get(client)?.invalidate()
      this.clockReads.delete(client)
      if (clearPrompts) { this.listed.delete(client); this.update(client, []) }
      else this.emit()
    }
    const dispose = client.onKernelEvent((event) => {
      if (event.event === "passkey_prompts_changed") {
        if (client.localDaemonProtocolVersion != null && client.localDaemonProtocolVersion >= passkeyLifecycleMinimumProtocolVersion
          && typeof event.kernel_now_ms === "number" && Number.isFinite(event.kernel_now_ms) && event.kernel_now_ms >= 0) {
          this.authoritative.add(client)
          this.synchronizeClock(client)
          this.clocks.get(client)?.observe?.(event.kernel_now_ms)
          const closures = passkeyClosuresFromEvent(event.closed)
          if (closures.length > 0) {
            const existing = this.prompts.get(client)
            if (existing && existing.length > 0) {
              const existingByClosure = new Map<string, PasskeyPrompt>()
              for (const p of existing) {
                const closureKey = `${p.sessionId}\u001f${p.interactionId}\u001f${p.expiresAtMs}\u001f${p.kind}`
                if (!existingByClosure.has(closureKey)) existingByClosure.set(closureKey, p)
              }
              const origin = this.origins.get(client) ?? ""
              for (const closure of closures) {
                if (closure.reason !== "expired") continue
                const previous = existingByClosure.get(`${closure.session_id}\u001f${closure.interaction_id}\u001f${closure.expires_at_ms}\u001f${closure.kind}`)
                const key = `${origin}\u001f${closure.session_id}\u001f${closure.interaction_id}\u001f${closure.expires_at_ms}`
                if (previous && !this.notifiedClosures.has(key)) {
                  this.notifiedClosures.add(key)
                  while (this.notifiedClosures.size > 128) this.notifiedClosures.delete(this.notifiedClosures.values().next().value!)
                  this.options.notify?.(approvalExpiredMessage(closure.kind))
                }
              }
            }
          }
        }
        this.listed.add(client)
        this.unconfirmed.delete(client)
        this.update(client, passkeyPromptsFromEvent(event.prompts, client.localDaemonProtocolVersion, this.userAppViews()))
      }
      // A reconnect subscribes again, and the kernel sends its set again; until then the last set stays, unconfirmed.
      else if (event.event === "transport_closed") {
        if (event.recoverable === true) { this.unconfirmed.add(client); invalidate(false) }
        else invalidate(true)
      }
      // A subscribe can deliver its fresh feed before the resume ACK. The
      // presence window is invalid, but that fresh feed must stay visible.
      else if (event.event === "transport_resumed") invalidate(false)
    })
    const release = () => {
      dispose()
      stopOnClose()
      invalidate(true)
      this.authoritative.delete(client)
      this.unconfirmed.delete(client)
      this.listed.delete(client)
      this.clocks.delete(client)
      this.clockReads.delete(client)
      this.origins.delete(client)
    }
    const stopOnClose = client.onClose(release)
    return release
  }

  /** Shows a prompt's popup; false when no connected kernel sent it. */
  show(sessionId: string, interactionId: string, origin?: string): boolean {
    const k = passkeyPromptKey({ sessionId, interactionId }, origin)
    const target = this.entries().find(e => origin ? e.key === k : e.prompt.sessionId === sessionId && e.prompt.interactionId === interactionId)
    if (!target) return false
    this.opened.add(target.key)
    this.focus = { key: target.key, nonce: ++this.nonce }
    this.emit()
    return true
  }

  private update(client: PasskeyPromptClient, prompts: readonly PasskeyPrompt[]): void {
    const previous = this.prompts.get(client) ?? []
    for (const item of previous) this.expire(client, item)
    if (prompts.length) {
      let priorByKey: Map<string, PasskeyPrompt> | null = null
      if (previous.length > 0) {
        priorByKey = new Map()
        for (const item of previous) {
          const key = `${this.keyFor(client, item)}\u001f${item.kind}\u001f${item.expiresAtMs}`
          if (!priorByKey.has(key)) priorByKey.set(key, item)
        }
      }
      this.prompts.set(client, priorByKey ? prompts.map(prompt => {
        const prior = priorByKey.get(`${this.keyFor(client, prompt)}\u001f${prompt.kind}\u001f${prompt.expiresAtMs}`)
        return prior?.agentLabel !== undefined ? { ...prompt, agentLabel: prior.agentLabel } : prompt
      }) : prompts)
    }
    else this.prompts.delete(client)
    if (this.answered.size > 0 || this.expired.size > 0 || this.opened.size > 0) {
      const listed = new Set<string>()
      for (const [owner, items] of this.prompts) {
        for (const item of items) listed.add(this.keyFor(owner, item))
      }
      for (const key of this.answered) if (!listed.has(key)) this.answered.delete(key)
      for (const key of this.expired) if (!listed.has(key)) this.expired.delete(key)
      for (const key of this.opened) if (!listed.has(key)) this.opened.delete(key)
    }
    this.emit()
  }

  private entries(): PasskeyPopupEntry[] {
    const entries = new Map<string, PasskeyPopupEntry>()
    for (const [client, prompts] of this.prompts) {
      const now = this.clocks.get(client)?.now() ?? null
      for (const prompt of prompts) {
        const key = this.keyFor(client, prompt)
        if ((now !== null && prompt.expiresAtMs <= now && !this.pending.has(key)) || this.answered.has(key) || entries.has(key)) continue
        entries.set(key, { key, prompt, confirmed: !this.unconfirmed.has(client), origin: this.origins.get(client), ...(prompt.appInstall && isKernelBegunUpdate(prompt.appInstall.requestId) ? { inInbox: this.opened.has(key) ? "opened" as const : "waiting" as const } : {}), remainingMs: now === null ? null : Math.max(0, prompt.expiresAtMs - now), loadContext: () => this.loadContext(client, prompt), answer: (choiceId, proof) => this.answer(client, key, prompt, choiceId, proof) })
      }
    }
    return [...entries.values()]
      .sort((a, b) => a.prompt.requestedAtMs - b.prompt.requestedAtMs || a.key.localeCompare(b.key))
  }

  private async loadContext(client: PasskeyPromptClient, prompt: PasskeyPrompt): Promise<void> {
    // A detached user-domain prompt or kernel-scoped prompt ("kernel-access") has no Room session to describe.
    if (!prompt.sessionId || prompt.kernelScopedAccess) return
    try {
      const [response, access] = await Promise.all([
        client.send<Record<string, unknown>>({ GetSessionState: { session_id: prompt.sessionId } }),
        prompt.kind === "sudo" ? client.send<Record<string, unknown>>({ ListKernelAccessGrants: {} }) : Promise.resolve({}),
      ])
      const current = this.prompts.get(client)
      // A removed/replaced prompt or retired connection cannot be revived.
      const matches = (item: PasskeyPrompt) => this.keyFor(client, item) === this.keyFor(client, prompt)
        && item.kind === prompt.kind && item.expiresAtMs === prompt.expiresAtMs
      if (!current?.some(matches)) return
      this.prompts.set(client, current.map(item => matches(item) ? passkeyPromptContext(item, { ...response, ...access }) : item))
      this.emit()
    } catch {
      // Context is display-only. The kernel's complete message remains visible.
    }
  }

  private async answer(
    client: PasskeyPromptClient,
    key: string,
    prompt: PasskeyPrompt,
    choiceId: string,
    answered?: InteractionPasskeyProof | InteractionSecretAnswer,
  ): Promise<void> {
    if (this.unconfirmed.has(client)) throw new Error("PASSKEY_CONNECTION_CHANGED: the machine has not confirmed this prompt on the current connection")
    if (!this.prompts.get(client)?.some(current => this.keyFor(client, current) === key
      && current.kind === prompt.kind && current.expiresAtMs === prompt.expiresAtMs
      && current.approvalUnavailable === prompt.approvalUnavailable
      && JSON.stringify(current.requester) === JSON.stringify(prompt.requester))
      || prompt.expiresAtMs <= (this.clocks.get(client)?.now() ?? -Infinity) || this.answered.has(key) || this.pending.has(key)) {
      throw new Error("PASSKEY_ALREADY_ANSWERED: the prompt connection is no longer active")
    }
    if (choiceId !== prompt.approveChoiceId && choiceId !== prompt.refuseChoiceId) throw new Error("Invalid passkey choice")
    if (choiceId === prompt.approveChoiceId && prompt.approvalUnavailable) throw new Error(prompt.approvalUnavailable)
    // A Vault value request is answered with the value; every other prompt with a passkey.
    const secret = answered && "secret" in answered ? answered.secret : undefined
    let proof = answered && "passkey" in answered ? answered : undefined
    if (choiceId === prompt.refuseChoiceId) proof = undefined
    else if (prompt.kind === "vault_secret") {
      if (!secret) throw new Error("A value is required")
    } else if (prompt.kind === "app_install") {
      // An App install is a plain yes or no of the owner's own session; no passkey is asked or sent.
      proof = undefined
    } else if (isPaymentCardInteraction(prompt.interactionId)) {
      // Every card payment is approved with the typed passkey; it never starts a remember window.
      if (!proof?.passkey) throw new Error("PASSKEY_REQUIRED: a fresh passkey is required")
      proof = { passkey: proof.passkey }
    } else if (prompt.kind !== "critical_approval") {
      if (!proof?.passkey) throw new Error("PASSKEY_REQUIRED: a fresh passkey is required")
      proof = { passkey: proof.passkey, ...((prompt.kind !== "sudo" || ((prompt.protocolVersion ?? 0) >= kernelSudoWindowFieldsMinimumProtocolVersion && prompt.lifetimeMinutes !== undefined)) && proof.accessLifetime !== undefined ? { accessLifetime: proof.accessLifetime } : {}) }
    }
    const epoch = this.epochs.get(client) ?? 0
    this.pending.add(key)
    try {
      const detached = prompt.sessionId === ""
      if (detached && prompt.kind !== "app_install" && (!this.userAppViews() || (client.localDaemonProtocolVersion ?? 0) < multidomainMinimumProtocol)) throw new Error("User App views are disabled")
      const response = await client.send<Record<string, unknown>>(detached ? {
        AnswerUserDomainInteraction: { interaction_id: prompt.interactionId, choice_id: choiceId,
          passkey: proof?.passkey ?? null, passkey_remember_minutes: proof?.rememberMinutes ?? null },
      } : respondToInteractionRequest(prompt.sessionId, prompt.interactionId, choiceId, choiceId === prompt.refuseChoiceId ? null : secret ?? null, proof ?? null),
      // Another terminal answering first is how the race ends, not a failure.
      { expectedFailure: message => message.includes(alreadyAnswered) })
      const acknowledgement = prompt.kernelScopedAccess ? "KernelAccessDecisionResponded" : "InteractionResponded"
      if (!response || typeof response !== "object" || (detached
        ? (response.UserDomainInteractionAnswered as { interaction_id?: string } | undefined)?.interaction_id !== prompt.interactionId
        : !(acknowledgement in response))) {
        throw new Error("machine returned malformed interaction response")
      }
      if (epoch !== (this.epochs.get(client) ?? 0)) throw new Error("PASSKEY_CONNECTION_CHANGED: the machine did not confirm this answer on the current connection")
      this.answered.add(key)
      if (choiceId === prompt.refuseChoiceId && prompt.kind !== "vault_secret" && prompt.kind !== "app_install") this.options.notify?.(prompt.kind === "sudo" ? "Sudo request refused." : "Passkey request refused.")
    } catch (error) {
      if (epoch !== (this.epochs.get(client) ?? 0)) throw new Error("PASSKEY_CONNECTION_CHANGED: the machine did not confirm this answer on the current connection")
      // Another terminal answered first: this popup closes as well.
      if (error instanceof Error && error.message.includes(alreadyAnswered)) this.answered.add(key)
      throw error
    } finally {
      this.pending.delete(key)
      this.emit()
    }
  }

  private emit(): void {
    for (const [client, prompts] of this.prompts) {
      this.synchronizeClock(client)
      for (const prompt of prompts) this.expire(client, prompt)
    }
    const entries = this.entries()
    if (this.focus && !entries.some((entry) => entry.key === this.focus!.key)) this.focus = null
    if (this.expiryTimer) clearTimeout(this.expiryTimer)
    this.expiryTimer = null
    // A prompt leaves at its expiry even if its kernel says nothing more.
    if (entries.length) {
      const delay = Math.min(1_000, ...entries.map(entry => entry.remainingMs && entry.remainingMs > 0 ? entry.remainingMs + 1 : 1_000))
      this.expiryTimer = setTimeout(() => this.emit(), delay)
    }
    this.publish({ entries, focus: this.focus, listed: [...this.listed].flatMap(client => this.origins.get(client) ?? []) })
  }
}
