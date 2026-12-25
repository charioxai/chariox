// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelBrowserInput } from "../kernel/kernel-types-kernel-browser.js"
import { STRIP_HEIGHT, type UnplacedClick } from "./band-gestures.js"

/** A dropped click's keys end where the typing does: this long without a key, the next one is meant for what the person sees. */
const QUIET_MS = 1000

type Entry = { input: KernelBrowserInput | UnplacedClick; at: number; seq: number; aim?: string }

const isPointer = (input: KernelBrowserInput) => input.kind === "click" || input.kind === "drag"
/** Input that decides where the keys after it go: every click and drag but a middle click, which only closes a Tab. */
export const setsFocus = (input: KernelBrowserInput | UnplacedClick) =>
  typeof input === "function" || input.kind === "drag" || input.kind === "click" && input.button !== "middle"

/** input taken while the band display reconnects waits here (bounded in count and age)
 * and goes out in the order the person made it once it is back, also when a refusal brings an earlier input back
 * after later ones. A click or drag waits with the band size it aimed at and only
 * briefly: it replays when the reconnected band has that size, else it is dropped together with the keys
 * typed after it, which were meant for the focus it would have set (never into the page behind it). A click taken
 * before the band's first frame waits the same way and is placed at that frame's size. */
export class BandKeyOutbox {
  /** Sorted by `seq`. */
  private held: Entry[] = []
  /** A click was dropped: keys typed for the focus it would have set must not reach the previous one. Ends with the next
   * click, once typing pauses for QUIET_MS after the band is back (`quietSince`; before that the person sees no reason
   * to stop), or maxAgeMs after the drop, so it never blocks the keyboard for good. */
  private lost: { at: number; seq: number; quietSince?: number } | undefined
  /** When and where each input was first held: a refused delivery that comes back keeps its original deadline. */
  private readonly origins = new WeakMap<KernelBrowserInput, { at: number; aim?: string }>()
  private readonly order = new WeakMap<KernelBrowserInput, number>()
  private last = 0

  constructor(private readonly options: { now(): number; maxAgeMs: number; max: number; pointerMaxAgeMs?: number }) {}

  /** Input still waiting, or a dropped click whose keys are still being typed (an entry past the age bound stops
   * counting, so a refusal that never clears cannot hold the band forever). */
  get pending(): boolean {
    this.prune()
    return this.held.length > 0 || this.lost !== undefined
  }

  clear(): void { this.held = []; this.lost = undefined }

  /** Gives an input its place in the person's order, when it is first taken. */
  take(input: KernelBrowserInput): number {
    let seq = this.order.get(input)
    if (seq === undefined) this.order.set(input, seq = ++this.last)
    return seq
  }

  /** The band's display is gone: a pause from here on says nothing until the next drain.
   * A late away() (e.g. under load after a second display loss) must not let quietSince
   * drop the fence before clearing it; only the overall maxAgeMs bound applies here. */
  away(): void {
    if (this.held.length === 0 && !this.lost) return
    const oldest = this.options.now() - this.options.maxAgeMs
    if (this.lost) this.lost = this.lost.at < oldest ? undefined : { at: this.lost.at, seq: this.lost.seq }
    this.expire(oldest)
  }

  /** This click failed for good: the keys after it, up to the next click, go with it. */
  lose(input: KernelBrowserInput): void {
    if (setsFocus(input)) this.fence(this.take(input))
  }

  private fence(seq: number): void {
    const next = this.held.find(entry => entry.seq > seq && setsFocus(entry.input))
    this.held = this.held.filter(entry => entry.seq < seq || entry.aim !== undefined || next !== undefined && entry.seq > next.seq)
    if (!next && (!this.lost || this.lost.seq <= seq)) this.lost = { at: this.options.now(), seq }
  }

  private evict(count: number): void {
    if (count <= 0) return
    const gone = this.held.splice(0, count).filter(entry => setsFocus(entry.input)).at(-1)
    if (gone) this.fence(gone.seq)
  }

  private expire(oldest: number): void {
    if (this.held.length === 0) return
    const keep = this.held.findIndex(entry => entry.at >= oldest)
    this.evict(keep < 0 ? this.held.length : keep)
  }

  private prune(): void {
    if (this.held.length === 0 && !this.lost) return
    const now = this.options.now(), oldest = now - this.options.maxAgeMs
    if (this.lost && (this.lost.at < oldest || now - (this.lost.quietSince ?? now) >= QUIET_MS)) this.lost = undefined
    this.expire(oldest)
  }

  private hold(entry: Entry): void {
    if (setsFocus(entry.input)) { if (this.lost && this.lost.seq < entry.seq) this.lost = undefined }
    else if (entry.aim === undefined && this.lost && this.lost.seq < entry.seq) { // meant for a click that is gone
      if (this.lost.quietSince !== undefined) this.lost.quietSince = this.options.now()
      return
    }
    let index = this.held.length
    while (index > 0 && this.held[index - 1]!.seq > entry.seq) index -= 1
    if (index === this.held.length) this.held.push(entry)
    else this.held.splice(index, 0, entry)
    this.evict(this.held.length - this.options.max)
  }

  push(input: KernelBrowserInput, aim?: string): boolean {
    const pointer = isPointer(input)
    if (pointer ? aim === undefined : input.kind !== "text" && input.kind !== "key") return false
    this.prune()
    const origin = this.origins.get(input) ?? { at: this.options.now(), aim: pointer ? aim : undefined }
    this.origins.set(input, origin)
    this.hold({ input, seq: this.take(input), ...origin })
    return true
  }

  /** A primary click with no band size yet (`aim` ""): the keys typed after it wait behind it. */
  place(click: UnplacedClick): void {
    this.prune()
    this.hold({ input: click, at: this.options.now(), seq: ++this.last, aim: "" })
  }

  /** What goes out now, in order: everything, or up to and including the first input `last` names; the rest stays. */
  drain(aim?: string, last?: (input: KernelBrowserInput) => boolean): KernelBrowserInput[] {
    this.prune()
    const now = this.options.now(), out: KernelBrowserInput[] = [], rest: Entry[] = []
    let lost: number | undefined, full = false
    for (const { input, at, seq, aim: was } of this.held) {
      const pointer = was !== undefined
      const target = typeof input === "function" ? placed(input, aim) : pointer ? reaim(input, was, aim) : input
      const alive = !!target && now - at <= (pointer ? this.options.pointerMaxAgeMs ?? 2000 : this.options.maxAgeMs)
      if (setsFocus(input)) lost = alive ? undefined : seq
      if (!target || !alive || !pointer && lost !== undefined) continue
      // A re-aimed click is a new object: if the band refuses it again it keeps the first click's place and deadline.
      if (target !== input) { this.origins.set(target, { at, aim }); this.order.set(target, seq) }
      if (full) rest.push({ input: target, at, seq, aim: pointer ? aim : undefined })
      else { out.push(target); full = last?.(target) ?? false }
    }
    this.held = rest
    if (lost !== undefined && !(this.lost && this.lost.seq > lost)) this.lost = { at: now, seq: lost }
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
