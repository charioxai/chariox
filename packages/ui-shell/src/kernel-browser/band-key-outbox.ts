// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelBrowserInput } from "../kernel/kernel-types-kernel-browser.js"
import { STRIP_HEIGHT, type UnplacedClick } from "./band-gestures.js"

function isBandControlKey(input: KernelBrowserInput): boolean {
  if (input.kind !== "key") return false
  if (input.key === "Escape") return true
  const modifiers = "modifiers" in input && typeof input.modifiers === "number" ? input.modifiers : 0
  return (modifiers & 7) !== 0
}

/** input taken while the band display reconnects waits here (bounded in count and age)
 * and goes out in order once it is back. A primary click waits with the band size it aimed at and only
 * briefly: it replays when the reconnected band has that size, else it is dropped together with the keys
 * typed after it, which were meant for the focus it would have set (never into the page behind it). A click taken
 * before the band's first frame waits the same way and is placed at that frame's size. */
export class BandKeyOutbox {
  private held: { input: KernelBrowserInput | UnplacedClick; at: number; aim?: string }[] = []
  /** Deadline until which unmodified typing after an evicted or dropped click is suppressed so it never reaches the previous focus. */
  private lostUntil: number | null = null
  /** When and where each input was first taken: a refused delivery that comes back keeps its original deadline. */
  private readonly origins = new WeakMap<KernelBrowserInput, { at: number; aim?: string }>()

  constructor(private readonly options: { now(): number; maxAgeMs: number; max: number; pointerMaxAgeMs?: number }) {}

  /** True while queued inputs are waiting for the band to drain (an entry past the age bound stops counting,
   * so a refusal that never clears cannot hold the band forever). */
  get pending(): boolean {
    this.prune()
    return this.held.length > 0
  }

  clear(): void { this.held = []; this.lostUntil = null }

  private evict(count: number): void {
    if (count <= 0) return
    const limit = Math.min(count, this.held.length)
    let lostClickUntil = this.lostUntil
    for (let i = 0; i < limit; i += 1) {
      const entry = this.held[i]!
      if (entry.aim !== undefined) {
        const until = entry.at + this.options.maxAgeMs
        lostClickUntil = lostClickUntil === null ? until : Math.max(lostClickUntil, until)
      }
    }
    this.held.splice(0, limit)
    if (lostClickUntil === null) return
    this.lostUntil = lostClickUntil
    const next = this.held.findIndex(entry => entry.aim !== undefined || (typeof entry.input !== "function" && isBandControlKey(entry.input)))
    this.held.splice(0, next < 0 ? this.held.length : next)
    if (next >= 0) this.lostUntil = null
  }

  private prune(): void {
    const now = this.options.now()
    if (this.held.length > 0) {
      const oldest = now - this.options.maxAgeMs
      const keep = this.held.findIndex(entry => entry.at >= oldest)
      this.evict(keep < 0 ? this.held.length : keep)
    }
    if (this.lostUntil !== null && now > this.lostUntil) this.lostUntil = null
  }

  push(input: KernelBrowserInput, aim?: string): boolean {
    const click = input.kind === "click" && !input.button && aim !== undefined
    if (input.kind !== "text" && input.kind !== "key" && !click) return false
    this.prune()
    if (click || isBandControlKey(input)) this.lostUntil = null
    else if (this.lostUntil !== null) return true // meant for a click that is gone
    const origin = this.origins.get(input) ?? { at: this.options.now(), aim: click ? aim : undefined }
    this.origins.set(input, origin)
    this.held.push({ input, ...origin })
    if (this.held.length > this.options.max) this.evict(this.held.length - this.options.max)
    return true
  }

  /** A primary click with no band size yet (`aim` ""): the keys typed after it wait behind it. */
  place(click: UnplacedClick): void {
    this.prune()
    this.lostUntil = null
    this.held.push({ input: click, at: this.options.now(), aim: "" })
    if (this.held.length > this.options.max) this.evict(this.held.length - this.options.max)
  }

  drain(aim?: string): KernelBrowserInput[] {
    this.prune()
    const now = this.options.now(), out: KernelBrowserInput[] = []
    const pointerMaxAgeMs = this.options.pointerMaxAgeMs ?? 2000
    let aimed = true
    for (const { input, at, aim: was } of this.held) {
      const target = typeof input === "function" ? placed(input, aim) : was === undefined ? input : reaim(input, was, aim)
      if (was !== undefined) {
        aimed = !!target && now - at <= pointerMaxAgeMs
        this.lostUntil = aimed ? null : now + pointerMaxAgeMs
      } else if (target && isBandControlKey(target)) {
        aimed = true
        this.lostUntil = null
      }
      // A re-aimed click is a new object: if the band refuses it again it keeps the first click's deadline.
      if (target && target !== input) this.origins.set(target, { at, aim })
      if (aimed && now - at <= this.options.maxAgeMs) out.push(target!)
    }
    this.held = []
    return out
  }

  /** True when a live, ready band should deliver `input` immediately. Clicks, drags, scrolls and
   *  band control shortcuts always go through (and primary clicks / control shortcuts clear any
   *  post-drop suppression), while trailing unmodified keys/text after a dropped click stay suppressed
   *  until the bounded window expires. */
  acceptLive(input: KernelBrowserInput): boolean {
    this.prune()
    if (this.lostUntil === null) return true
    if (input.kind === "click") {
      if (!input.button) this.lostUntil = null
      return true
    }
    if (input.kind !== "text" && input.kind !== "key") return true
    if (isBandControlKey(input)) {
      this.lostUntil = null
      return true
    }
    return false
  }
}

function parseAimSize(aim: string | undefined): { width: number; height: number } | null {
  if (!aim) return null
  const sep = aim.indexOf("x")
  if (sep <= 0 || sep === aim.length - 1) return null
  const width = Number(aim.slice(0, sep))
  const height = Number(aim.slice(sep + 1))
  return Number.isFinite(width) && Number.isFinite(height) ? { width, height } : null
}

function placed(click: UnplacedClick, aim: string | undefined): KernelBrowserInput | null {
  const size = parseAimSize(aim)
  return size ? click(size) : null
}

/** A click aimed at a band of another width (a live resize re-bound it) lands on the same control only where that is
 * certain: Chrome's toolbar keeps its left controls in place and its right ones anchored to the right edge, so a click
 * left of both bands' middles stays and one right of both moves with the edge. The tab strip reflows its Tabs with the
 * width and a click between the two middles could be either side: those are dropped, with the keys typed after them.
 * Another height is another band. */
function reaim(input: KernelBrowserInput, was: string, aim: string | undefined): KernelBrowserInput | null {
  if (was === aim) return input
  if (input.kind !== "click" || input.y < STRIP_HEIGHT) return null
  const from = parseAimSize(was), to = parseAimSize(aim)
  if (!from || !to || from.height !== to.height) return null
  const before = from.width, after = to.width, moved = input.x + after - before
  if (input.x < Math.min(before, after) / 2) return input
  return input.x >= before / 2 && moved >= after / 2 && moved < after ? { ...input, x: moved } : null
}

/** A refusal worth waiting out: the band's Tab or window epoch just retired, or its window is re-binding after a
 * resize. A native shortcut the kernel's policy denies stays denied. */
export function queueableRefusal(reason: string, input: KernelBrowserInput): boolean {
  if (reason === "user_domain_stale_epoch" || reason === "user_domain_stale_reference") return true
  return reason === "user_domain_not_granted" && !(input.kind === "key" && ((input.modifiers ?? 0) & 7) !== 0)
}

/** An input-failure notice ends with the next input the kernel accepts: a late kernel is not a reason to reopen Browser. */
export function inputNotice(set: (message: string) => void): { failed(message: string): void; accepted(): void } {
  let shown = false
  return { failed(message) { shown = true; set(message) }, accepted() { if (shown) { shown = false; set("") } } }
}

/** A display interruption is told only when it outlasts `ms`: a reconnect that heals first stays silent. */
export function interruptionNotice(set: (message: string) => void, ms = 3000): { raised(message: string): void; healed(): void } {
  let timer: ReturnType<typeof setTimeout> | undefined, shown = false, latest = ""
  return {
    raised(message) { latest = message; timer ??= shown ? undefined : setTimeout(() => { timer = undefined; shown = true; set(latest) }, ms) },
    healed() { clearTimeout(timer); timer = undefined; if (shown) { shown = false; set("") } },
  }
}
