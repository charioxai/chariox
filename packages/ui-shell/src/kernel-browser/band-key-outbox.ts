// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelBrowserInput } from "../kernel/kernel-types-kernel-browser.js"
import { STRIP_HEIGHT, type UnplacedClick } from "./band-gestures.js"

/** A dropped click's keys end where the typing does: this long without a key, the next one is meant for what the person sees. */
const QUIET_MS = 1000

/** input taken while the band display reconnects waits here (bounded in count and age)
 * and goes out in order once it is back. A primary click waits with the band size it aimed at and only
 * briefly: it replays when the reconnected band has that size, else it is dropped together with the keys
 * typed after it, which were meant for the focus it would have set (never into the page behind it). A click taken
 * before the band's first frame waits the same way and is placed at that frame's size. */
export class BandKeyOutbox {
  private held: { input: KernelBrowserInput | UnplacedClick; at: number; aim?: string }[] = []
  /** A click was dropped: keys typed for the focus it would have set must not reach the previous one. Ends with the next
   * click, once typing pauses for QUIET_MS after the band is back (`quietSince`; before that the person sees no reason
   * to stop), or maxAgeMs after the drop, so it never blocks the keyboard for good. */
  private lost: { at: number; quietSince?: number } | undefined
  /** When and where each input was first taken: a refused delivery that comes back keeps its original deadline. */
  private readonly origins = new WeakMap<KernelBrowserInput, { at: number; aim?: string }>()

  constructor(private readonly options: { now(): number; maxAgeMs: number; max: number; pointerMaxAgeMs?: number }) {}

  /** Input still waiting, or a dropped click whose keys are still being typed (an entry past the age bound stops
   * counting, so a refusal that never clears cannot hold the band forever). */
  get pending(): boolean {
    this.prune()
    return this.held.length > 0 || this.lost !== undefined
  }

  clear(): void { this.held = []; this.lost = undefined }

  /** The band's display is gone: a pause from here on says nothing until the next drain.
   * A late away() (e.g. under load after a second display loss) must not let quietSince
   * drop the fence before clearing it; only the overall maxAgeMs bound applies here. */
  away(): void {
    if (this.held.length === 0 && !this.lost) return
    const now = this.options.now(), oldest = now - this.options.maxAgeMs
    if (this.lost) this.lost = this.lost.at < oldest ? undefined : { at: this.lost.at }
    if (this.held.length > 0) {
      const keep = this.held.findIndex(entry => entry.at >= oldest)
      this.evict(keep < 0 ? this.held.length : keep)
    }
  }

  private evict(count: number): void {
    if (count <= 0) return
    const limit = Math.min(count, this.held.length)
    for (let i = 0; i < limit; i += 1) {
      if (this.held[i]!.aim !== undefined) this.lost = { at: this.options.now() }
    }
    this.held.splice(0, limit)
    if (!this.lost) return
    const next = this.held.findIndex(entry => entry.aim !== undefined)
    this.held.splice(0, next < 0 ? this.held.length : next)
    if (next >= 0) this.lost = undefined
  }

  private prune(): void {
    if (this.held.length === 0 && !this.lost) return
    const now = this.options.now(), oldest = now - this.options.maxAgeMs
    if (this.lost && (this.lost.at < oldest || now - (this.lost.quietSince ?? now) >= QUIET_MS)) this.lost = undefined
    const keep = this.held.findIndex(entry => entry.at >= oldest)
    this.evict(keep < 0 ? this.held.length : keep)
  }

  push(input: KernelBrowserInput, aim?: string): boolean {
    const click = input.kind === "click" && !input.button && aim !== undefined
    if (input.kind !== "text" && input.kind !== "key" && !click) return false
    this.prune()
    if (click) this.lost = undefined
    else if (this.lost) { // meant for a click that is gone
      if (this.lost.quietSince !== undefined) this.lost.quietSince = this.options.now()
      return true
    }
    const origin = this.origins.get(input) ?? { at: this.options.now(), aim: click ? aim : undefined }
    this.origins.set(input, origin)
    this.held.push({ input, ...origin })
    if (this.held.length > this.options.max) this.evict(this.held.length - this.options.max)
    return true
  }

  /** Re-queues items from an interrupted drain ahead of fresher input while preserving original deadlines.
   * `lostClick`: the click before them failed for good, so the keys up to the next click go with it. */
  prepend(items: readonly KernelBrowserInput[], aim?: string, lostClick = false): boolean {
    if (items.length === 0 && !lostClick) return true
    this.prune()
    if (lostClick) this.lost = { at: this.options.now() }
    const existing = this.held
    this.held = []
    let accepted = true
    for (const item of items) accepted = this.push(item, aim) && accepted
    for (const entry of existing) {
      if (typeof entry.input === "function") this.place(entry.input)
      else this.push(entry.input, entry.aim)
    }
    return accepted
  }

  /** A primary click with no band size yet (`aim` ""): the keys typed after it wait behind it. */
  place(click: UnplacedClick): void {
    this.prune()
    this.lost = undefined
    this.held.push({ input: click, at: this.options.now(), aim: "" })
    if (this.held.length > this.options.max) this.evict(this.held.length - this.options.max)
  }

  drain(aim?: string): KernelBrowserInput[] {
    this.prune()
    const now = this.options.now(), out: KernelBrowserInput[] = []
    let aimed = !this.lost
    for (const { input, at, aim: was } of this.held) {
      const target = typeof input === "function" ? placed(input, aim) : was === undefined ? input : reaim(input, was, aim)
      if (was !== undefined) {
        aimed = !!target && now - at <= (this.options.pointerMaxAgeMs ?? 2000)
        this.lost = aimed ? undefined : { at: now }
      }
      // A re-aimed click is a new object: if the band refuses it again it keeps the first click's deadline.
      if (target && target !== input) this.origins.set(target, { at, aim })
      if (aimed && target && now - at <= this.options.maxAgeMs) out.push(target)
    }
    this.held = []
    if (this.lost) this.lost.quietSince ??= now
    return out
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
