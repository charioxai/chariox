// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { BrowserNetworkError } from "@chariox/kernel-transport/errors"
import { BrowserKernelRequestError } from "@chariox/kernel-transport/browser-kernel-errors"
import { staysOnSite } from "./mirror-input-page.js"

/** (BROWSER-OUTAGE-RECOVERY): typing the mirror could not deliver because the link was down waits here, in order,
 * and goes out through the live mirror once the link is back. A kernel refusal is not an interrupted link: it is not held.
 * Everything typed while something waits queues behind it, so keys never overtake one another. */
export type TypingAction =
  | { kind: "text"; text: string } | { kind: "key"; key: string; modifiers?: number }
  // A range the next edit replaces: it is part of that edit and travels with it.
  | { kind: "selection"; anchor_id: string; anchor_offset: number; focus_id: string; focus_offset: number }
/** Moves the kernel's focus: never ahead of typing that waits, since replay resolves keys against the live focus. */
export type FocusAction = { kind: "click"; node_id: string; x: number; y: number } | { kind: "focus"; node_id: string } | { kind: "blur"; node_id: string }
export type HeldAction = TypingAction | FocusAction
export type VideoAction = Exclude<TypingAction, { kind: "selection" }> | ({ kind: "click" } & PagePoint)
/** Node ids restart with every kernel snapshot: where a node sits in the replica, so the same node can be found in the replacement mirror. */
export type NodeLocator = {
  path: number[]; type: number; name: string; id?: string
  /** What an element without an id of its own looks like (its identifying attributes, or a text node's start). */
  sig?: string
  /** An id several elements had when this one was located, and how many. */
  sharedId?: { id: string; count: number }
  /** How many siblings looked like it (identical signature): a shifted neighbour among fewer or more twins is not it. */
  twins?: number
  /** Its identifying attributes matched just one element in the original tree. */
  unique?: boolean
  /** The path starts in a shadow root or child document: where that root's host element sits in the outer tree. */
  scope?: 'shadow' | 'frame'; root?: NodeLocator
}
/** Where a click fell on the visible page, as shares of its width and height: the video has no nodes to find it by. */
export type PagePoint = { x: number; y: number }
/** Re-addresses a held action to the live mirror's ids; null when its nodes are gone. */
export type Pin = (resolve: (locator: NodeLocator) => string | null, frame?: HTMLIFrameElement) => HeldAction | null | undefined
const kindOf = (action: unknown) => (action as { kind?: unknown } | null)?.kind
export const isTyping = (action: unknown): action is TypingAction => {
  const k = kindOf(action)
  return k === "text" || k === "key" || k === "selection"
}
export const isFocusChange = (action: unknown): action is FocusAction => {
  const k = kindOf(action)
  return k === "click" || k === "focus" || k === "blur"
}
export const isHeldAction = (action: unknown): action is HeldAction => isTyping(action) || isFocusChange(action)

export type TypingSend<T=unknown> = (()=>Promise<T>) & {
  written?():boolean
  /** The same request with the same identity through another view's client. */
  through?(client: TypingClient): TypingSend
  /** The browser start the request names. */
  generation?: number
}
export type TypingClient = { send(request: unknown, options: { commandIdentity: { commandId: string }; timeoutMs: number; retryOnTimeout: false; onWritten?: () => void }): Promise<unknown> }

/** One input request that keeps its identity, so the kernel can match a second try with the first one. */
export function typingRequest(client: TypingClient, request: unknown, options: Parameters<TypingClient['send']>[1], generation?: number, sent = false): TypingSend {
  let written = sent
  return Object.assign(() => client.send(request, { ...options, onWritten: () => { written = true; options.onWritten?.() } }), {
    written: () => written, generation,
    // The first view's `onWritten` belongs to a mirror that is gone.
    through: (next: TypingClient) => typingRequest(next, request, { ...options, onWritten: undefined }, generation, written),
  })
}

/** How long input waits for its node to appear in the replacement mirror before it is dropped. */
const PLACE_MS = 3000
/** Maximum consecutive stale-reference/epoch replay retries on the same document before dropping. */
const MAX_STALE_RETRIES = 6

export type HeldInput = { action: HeldAction; at: number; ticket: number; page?: string; retry?: TypingSend; pin?: Pin; spot?: PagePoint; unplacedAt?: number; staleRetries?: number; stalePage?: string }

export class MirrorTypingHold {
  private held: HeldInput[] = []
  /** Typing is ordered by when it was typed, never by when it failed: tickets are taken in send order. */
  private ticket = 0
  private readonly inflight = new Set<number>()
  private readonly slowTimers = new Set<ReturnType<typeof setTimeout>>()
  private readonly awaited = new WeakSet<Promise<void>>()
  private timer: ReturnType<typeof setTimeout> | null = null
  private flushing = false
  private closed = false

  constructor(private readonly options: {
    now(): number
    maxAgeMs: number
    max: number
    retryMs: number
    /** Typing unanswered for this long counts as a stalled link: the view says so before the request times out. */
    slowMs?: number
    /** Drill/diagnostic marks: counts and ticket numbers only, never what was typed. */
    trace?(event: string, detail: number): void
    /** A live mirror and an answered link are needed before retrying. */
    ready(): boolean
    /** The document that takes input now. */
    page(): string | undefined
    /** Bind an unattempted action once. Every uncertain retry uses this exact request and identity. */
    prepare(action: HeldAction): TypingSend
    /** This view's client: a request another view already tried goes on through it. */
    client?(): TypingClient
    /** The browser start of the mirror that is live now: it goes up each time the browser starts. */
    generation?(): number | undefined
    /** Where an action's nodes sit in the mirror that is live now, taken before it is sent (ids die with that mirror). */
    pin?(action: HeldAction): Pin | undefined
    /** Finds a pinned node in the mirror that is live now. */
    resolve?(locator: NodeLocator): string | null
    /** Whether a resolved node in the live mirror is a text-editable field that may take cross-document focus. */
    isTextEditable?(nodeId: string): boolean
    /** Painted replacement for clicks made on the native window pixels. */
    frame?(): HTMLIFrameElement | undefined
    /** Where a click falls on the page the person sees, taken before it is sent (its node dies with that mirror). */
    point?(action: HeldAction): PagePoint | undefined
    /** Where input goes while live video is the view and no mirror is live (a page over the copy's size may get none for
     * minutes): undefined while there is no such video. */
    video?(): ((action: VideoAction, page: string | undefined) => void) | undefined
    /** Called when typing starts or stops waiting (the view shows it is reconnecting). */
    changed?(waiting: boolean): void
    /** `lossFollows`: letters went with it and `lost` reports them next, so the person is not told twice. */
    refused?(error: BrowserKernelRequestError, lossFollows?: boolean): void
    /** So many typed keys were thrown away without reaching the page: the person must be told, nobody else knows. */
    lost?(count: number): void
  }) {}
  private reported = false
  private slow = 0
  private report(): void {
    if (!this.held.length) for (const waiter of this.waiters.splice(0)) waiter.settle()
    const waiting = this.held.length > 0 || this.slow > 0
    if (waiting === this.reported) return
    this.reported = waiting
    this.options.changed?.(waiting)
  }

  get waiting(): number { return this.held.length }

  /** Retained input (a selection included) is not applied until it is replayed: a barrier on the selection waits for that. */
  drained(ms: number): Promise<void> {
    if (!this.held.length) return Promise.resolve()
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => { this.waiters = this.waiters.filter(w => w !== waiter); reject(new Error('Browser selection unavailable while reconnecting')) }, ms)
      const waiter = { settle: () => { clearTimeout(timer); resolve() }, fail: () => { clearTimeout(timer); reject(new Error('Browser selection unavailable while reconnecting')) } }
      this.waiters.push(waiter)
    })
  }
  private waiters: { settle(): void; fail(): void }[] = []

  /** `held` is the reply the caller sees for typing that waits (it is delivered later, in order). */
  /** `pin` is where the action's nodes sit in the mirror that issued it (ids die with that mirror); the live one is not asked. */
  async send<T, H>(action: unknown, send: TypingSend<T>, held: H, page: string | undefined, issuedPin?: Pin): Promise<T | H> {
    if (!isHeldAction(action) || this.closed) return send()
    // Focus changes queue behind waiting input. Sent alone they go out at once; one the link failed to deliver is kept too.
    if (isFocusChange(action) && !this.held.length) {
      const pin = issuedPin ?? this.options.pin?.(action), point = this.options.point?.(action), ticket = ++this.ticket
      this.inflight.add(ticket)
      let queued = false
      try { return await send() } catch (error) {
        const staleWhileHeld = staleMirrorRefusal(error) && this.held.length > 0
        if (!isTypingLinkFailure(error) && !unappliedMirrorInput(error) && !staleWhileHeld) {
          if (!this.closed) this.dropDependentsOf(ticket, error)
          throw error
        }
        // One the link may have taken keeps its request: the replay reconciles that command's receipt and never clicks twice.
        queued = true
        this.add(action, ticket, page, unappliedMirrorInput(error) || staleWhileHeld || send.written?.() === false ? undefined : send, pin, point)
        return held
      } finally {
        this.inflight.delete(ticket)
        if (!queued && !this.closed) this.poke()
      }
    }
    const ticket = ++this.ticket, pin = issuedPin ?? this.options.pin?.(action), point = this.options.point?.(action)
    if (this.held.length) { this.add(action, ticket, page, undefined, pin, point); return held }
    this.inflight.add(ticket)
    let queued = false
    let countedSlow = false
    let slowTimer: ReturnType<typeof setTimeout> | null = this.options.slowMs ? setTimeout(() => {
      if (slowTimer) this.slowTimers.delete(slowTimer)
      slowTimer = null
      if (this.closed) return
      countedSlow = true
      this.slow++
      this.report()
    }, this.options.slowMs) : null
    if (slowTimer) this.slowTimers.add(slowTimer)
    try { return await send() } catch (error) {
      if (error instanceof BrowserKernelRequestError && !unappliedMirrorInput(error) && !isTypingLinkFailure(error)) {
        if (!this.closed && action.kind === 'selection') this.dropDependentsOf(ticket, error)
        throw error
      }
      queued = true
      this.add(action, ticket, page, unappliedMirrorInput(error) || send.written?.() === false ? undefined : send, pin, point)
      return held
    } finally {
      this.inflight.delete(ticket)
      if (slowTimer) { clearTimeout(slowTimer); this.slowTimers.delete(slowTimer) }
      else if (countedSlow && !this.closed) { this.slow = Math.max(0, this.slow - 1); this.report() }
      if (!queued && !this.closed) this.poke()
    }
  }

  /** Typing taken where no mirror was live to send it (the frame between two mirrors): it waits like the rest, in typed order. */
  hold(action: HeldAction, page: string | undefined, pin?: Pin, point?: PagePoint): void {
    if (this.closed) return
    this.options.trace?.('captured', this.held.length + 1)
    this.add(action, ++this.ticket, page, undefined, pin, point)
  }

  private lose(entries: { action: HeldAction }[]): void {
    const typed = entries.filter(({ action }) => action.kind === 'text' || action.kind === 'key').length
    if (typed && !this.closed) this.options.lost?.(typed)
  }

  /** A click, focus change or range the retiring mirror wrote whose outcome has not come back. The typing handed over after it
   * waits for that outcome: released when it is accepted, discarded (up to the next focus change or selection) when it is
   * refused, since sent alone it would land in the field or range that is still focused. It is never sent again.
   * One outcome is registered once, at the queue position of its first handoff: handing the same outcome over again changes nothing. */
  awaiting(outcome: Promise<void>): void {
    if (this.closed || this.awaited.has(outcome)) return
    this.awaited.add(outcome)
    const ticket = ++this.ticket
    this.inflight.add(ticket)
    void outcome.then(() => undefined, (error: unknown) => error ?? new Error('refused')).then(refusal => {
      this.inflight.delete(ticket)
      if (refusal !== undefined) this.dropDependentsOf(ticket, refusal)
      this.poke()
    })
  }

  /** What still waits when the view ends. The next view of the same tab takes it over with `adopt`, under the same limits. */
  release(): HeldInput[] {
    const waiting = this.held
    this.held = []
    this.report()
    return waiting
  }
  adopt(waiting: HeldInput[]): void {
    if (this.closed || !waiting.length) return
    // The view that ended refuses everything sent through its own client, so a request it tried would block what waits behind it.
    const client = this.options.client?.()
    this.held.unshift(...waiting.map(input => ({ ...input, retry: client && input.retry?.through?.(client) || input.retry, ticket: ++this.ticket, unplacedAt: undefined, staleRetries: undefined, stalePage: undefined })))
    this.report()
    this.arm()
  }

  /** The view shows a live packet: the link works, try the waiting typing now. */
  poke(): void { if (this.held.length) void this.flush() }

  close(): void {
    this.closed = true
    this.held = []
    this.slow = 0
    for (const timer of this.slowTimers) clearTimeout(timer)
    this.slowTimers.clear()
    this.report()
    for (const waiter of this.waiters.splice(0)) waiter.fail()
    if (this.timer) clearTimeout(this.timer)
    this.timer = null
  }

  private add(action: HeldAction, ticket: number, page: string | undefined, retry?: TypingSend, pin?: Pin, spot?: PagePoint): void {
    if(this.closed)return
    let at = this.held.length
    while (at > 0 && this.held[at - 1]!.ticket > ticket) at--
    this.held.splice(at, 0, { action, at: this.options.now(), ticket, page, retry, pin, spot })
    this.options.trace?.('held', this.held.length)
    const evicted = this.held.length > this.options.max ? this.evict(this.held.length - this.options.max) : []
    this.report()
    this.lose(evicted)
    this.arm(!retry && this.options.video?.() ? 0 : this.options.retryMs)
  }

  /** Drops the first entry that cannot go out (its node is gone, or the kernel refused it) and the typing that was made for it,
   * up to the next focus change or selection: replayed alone that typing would land in whatever is focused or selected. */
  private dropDependents(error: BrowserKernelRequestError, lossReported = false): void {
    let end = 1
    while (end < this.held.length && isTyping(this.held[end]!.action) && this.held[end]!.action.kind !== 'selection') end++
    const letters = this.held.splice(0, end).some(({ action }) => action.kind === 'text' || action.kind === 'key')
    this.options.trace?.('dropped', end)
    this.report()
    this.options.refused?.(error, lossReported && letters)
  }

  private dropDependentsOf(ticket: number, refusal: unknown): void {
    let start = -1
    for (let i = 0; i < this.held.length; i++) {
      if (this.held[i]!.ticket > ticket) { start = i; break }
    }
    if (start < 0) return
    let end = start
    while (end < this.held.length && isTyping(this.held[end]!.action) && this.held[end]!.action.kind !== 'selection') end++
    if (end === start) return
    this.held.splice(start, end - start)
    this.options.trace?.('dropped', end - start)
    this.report()
    this.options.refused?.(new BrowserKernelRequestError({ code: 'mirror_focus_refused', message: refusal instanceof Error ? refusal.message : 'The click or selection this input was typed for was refused' }))
  }

  /** Removes the oldest `count` entries. When they carried a focus change or a selection, the typing queued after it was made
   * for that field or range and goes too (up to the next focus change or selection): replayed alone it would land in whatever
   * is focused, or replace whatever the kernel's caret last covered. */
  private evict(count: number): { action: HeldAction }[] {
    if (count <= 0) return []
    const boundary = (entry: { action: HeldAction }) => isFocusChange(entry.action) || entry.action.kind === 'selection'
    let end = count
    const limit = count < this.held.length ? count : this.held.length
    let hasBoundary = false
    for (let i = 0; i < limit; i++) {
      if (boundary(this.held[i]!)) { hasBoundary = true; break }
    }
    if (hasBoundary) {
      while (end < this.held.length && !boundary(this.held[end]!)) end++
    }
    return this.held.splice(0, end)
  }

  private prune(): void {
    const oldest = this.options.now() - this.options.maxAgeMs
    let keep = -1
    for (let i = 0; i < this.held.length; i++) {
      if (this.held[i]!.at >= oldest) { keep = i; break }
    }
    const dropped = this.evict(keep < 0 ? this.held.length : keep)
    if (dropped.length) this.options.trace?.('expired', dropped.length)
    this.report()
    this.lose(dropped)
  }

  private arm(ms = this.options.retryMs): void {
    if (this.timer || this.closed) return
    this.timer = setTimeout(() => { this.timer = null; void this.flush() }, ms)
  }

  private async flush(): Promise<void> {
    if (this.flushing || this.closed) return
    this.flushing = true
    try {
      for (;;) {
        this.prune()
        const next = this.held[0]
        if (!next) return
        // A key typed before this one that has not been answered yet may still come back to be held: it goes first.
        for (const ticket of this.inflight) if (ticket < next.ticket) return
        // The document of the copy that takes input now; none while the video is the view.
        const page = this.options.ready() ? this.options.page() : undefined
        if (!this.options.ready()) {
          const video = this.options.video?.()
          if (!video) { this.options.trace?.('no_mirror', this.held.length); return }
          // A request the retired mirror may have taken is settled by its own receipt below; everything else goes on here.
          if (!next.retry) {
            const action = next.action
            if ((action.kind === 'key' || action.kind === 'text' && !(action as { node_id?: string }).node_id) && !next.pin) {
              this.held.shift(); this.report()
              this.options.trace?.('to_video', next.ticket)
              video(action, next.page)
            } else if (action.kind === 'click' && next.spot) {
              this.held.shift(); this.report()
              this.options.trace?.('to_video', next.ticket)
              video({ kind: 'click', ...next.spot }, next.page)
            } else if (action.kind === 'blur' || action.kind === 'focus' && !this.held.slice(1).some(entry => isTyping(entry.action))) {
              // It moved the focus of a copy that is gone, and nothing was typed for it.
              this.held.shift(); this.report()
            } else {
              // What was typed for a place in the copy that is gone goes nowhere, and the person is told.
              const waiting = [...this.held]
              this.dropDependents(new BrowserKernelRequestError({ code: 'mirror_node_gone', message: 'The page changed to video before this input went out' }), true)
              this.lose(waiting.filter(entry => !this.held.includes(entry)))
            }
            continue
          }
        } else {
          // The browser started again since: it takes no request that names an earlier start. The input itself is bound to the page that is back.
          const started = this.options.generation?.()
          if (next.retry?.generation !== undefined && started !== undefined && next.retry.generation !== started) next.retry = undefined
          // A request already prepared names its own document, and the kernel refuses it on any other.
          if (!next.retry && !staysOnSite(next.page, page)) { this.held.shift(); this.options.trace?.('other_site', next.ticket); this.report(); this.lose([next]); continue }
          if (!next.retry && next.pin) {
            const bound = next.pin(locator => this.options.resolve?.(locator) ?? null, this.options.frame?.())
            if (bound === undefined) return // layout has not painted yet; no missing-node timeout
            // Its node is gone: the edits made for it must not be applied to whatever else has focus.
            if (!bound) {
              // The replacement may still be building the page: give its nodes a moment before dropping the input made for them.
              next.unplacedAt ??= this.options.now()
              if (this.options.now() - next.unplacedAt < PLACE_MS) { this.options.trace?.('unplaced', this.held.length); return }
              this.dropDependents(new BrowserKernelRequestError({ code: 'mirror_node_gone', message: 'The field this input was for is no longer on the page' })); continue
            }
            // A click waits for its own document only. On another page of the site it presses nothing and
            // converts to focus only when the replacement node is a text-editable field; otherwise drop the
            // click and its dependent typing so keys never redirect onto a button or link.
            if (bound.kind === 'click' && next.page !== page) {
              if (this.options.isTextEditable?.(bound.node_id) !== true) {
                this.dropDependents(new BrowserKernelRequestError({ code: 'mirror_focus_refused', message: 'The clicked target on the replacement page is not a text field' }))
                continue
              }
              next.action = { kind: 'focus', node_id: bound.node_id }
            } else {
              next.action = bound
            }
          }
        }
        const hadRetry = !!next.retry
        next.retry ??= this.options.prepare(next.action)
        try { await next.retry() } catch (error) {
          // Only a definitive pre-dispatch refusal proves the old request did not apply.
          // An uncertain timeout always reconciles the same kernel command receipt.
          if (unappliedMirrorInput(error) || next.retry.written?.() === false) next.retry = undefined
          else if (staleMirrorRefusal(error)) {
            if (hadRetry && next.page !== page) {
              next.retry = undefined
              this.options.trace?.('replay_failed', next.ticket)
              continue
            }
            if (next.stalePage !== page) { next.stalePage = page; next.staleRetries = 0 }
            const retries = (next.staleRetries ?? 0) + 1
            if (retries <= MAX_STALE_RETRIES) {
              next.staleRetries = retries
              next.retry = undefined
              this.options.trace?.('replay_failed', next.ticket); return
            }
            if (isTyping(next.action) && next.action.kind !== 'selection') { this.held.shift(); this.report(); this.options.refused?.(error) } else this.dropDependents(error)
            continue
          }
          else if (error instanceof BrowserKernelRequestError && !isTypingLinkFailure(error)) {
            // A refused focus change or selection leaves the kernel where it was: the edits queued for it must not go there.
            if (isTyping(next.action) && next.action.kind !== 'selection') { this.held.shift(); this.report(); this.options.refused?.(error) } else this.dropDependents(error)
            continue
          }
          this.options.trace?.('replay_failed', next.ticket); return
        }
        this.options.trace?.('replayed', next.ticket)
        if (next.action.kind === 'click') this.options.trace?.('replayed_click', next.ticket)
        if (this.held[0] === next) this.held.shift()
        this.report()
      }
    } finally {
      this.flushing = false
      if (this.held.length) this.arm()
    }
  }
}

/** These kernel checks precede all input effects. Do not infer non-delivery from a probe or a timeout. */
function unappliedMirrorInput(error: unknown): boolean {
  return error instanceof BrowserKernelRequestError && error.code === 'local_transport_error'
    && (/stale (?:or foreign mirror|mirror input epoch|mirror input document|mirror subscription)\b/.test(error.message)
      // The installed controller exports the same pre-input check as a safe label.
      || /\bmirror_subscription_retired\b/.test(error.message)
      // Focus inside a cross-origin frame whose mirror is being rebuilt: refused before any key is dispatched.
      || /\binput_focus_unavailable\b|unavailable native text focus/.test(error.message)
      // The stream is taking a new snapshot (its protection policy was replaced): the input waits for that snapshot.
      || /\bmirror_policy_stale\b|stale mirror protection policy/.test(error.message)
      // The copy ended while the kernel was about to carry out an input it had admitted. A click, a key and a text are checked
      // for this for the last time right before they are sent to the page; a focus or a selection made twice is the same one.
      || /\binput_policy_stale\b/.test(error.message))
}

/** Kernel stale-reference and stale-epoch checks precede all input effects. */
function staleMirrorRefusal(error: unknown): error is BrowserKernelRequestError {
  return error instanceof BrowserKernelRequestError
    && (error.code === 'user_domain_stale_reference' || error.code === 'user_domain_stale_epoch')
}

/** A transport refusal does not establish whether the kernel applied an input. */
export function isTypingLinkFailure(error: unknown): boolean {
  if (error instanceof BrowserNetworkError) return true
  if (error instanceof BrowserKernelRequestError) {
    const code = error.code
    return code === 'cloud_network_unavailable' || code === 'target_disconnected' || code === 'target_not_connected'
  }
  return error instanceof Error && /kernel request timed out|kernel client closed|control socket|websocket|connection.*closed|cloud network|input expired while waiting for the kernel/i.test(error.message)
}
