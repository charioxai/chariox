// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { BrowserBinding } from '../kernel-browser/display.js'
import type { KernelBrowserInput } from './kernel-types-kernel-browser.js'
import { Mirror2FilmBelow, type FilmAnswer, type FilmHole, type FilmSpot } from './browser-mirror2-film-below.js'
import { Mirror2VideoMotion } from './browser-mirror2-video-motion.js'

const isStaleDisplayReference = (error: unknown): boolean => {
  const code = typeof error === 'object' && error !== null && 'code' in error && typeof error.code === 'string' ? error.code : ''
  return code === 'user_domain_stale_reference' || (error instanceof Error && error.message.includes('user_domain_stale_reference'))
}

// Kernel push-pump retirement (e.g. geometry_size on scroll) ends display_ack with push:"failed"/"stopped"/"ended",
// which presenter.mjs turns into `MD-DISPLAY: push pump <status>` without a stale_reference code.
const isPushPumpStopped = (error: unknown): boolean =>
  error instanceof Error && /^MD-DISPLAY: push pump (?:failed|stopped|ended)\b/.test(error.message)

const isLocalSurfaceReopen = (error: unknown): boolean =>
  typeof error === 'object' && error !== null && (error as { localSurfaceReopen?: unknown }).localSurfaceReopen === true

// page consumer only. The shared presenter/519 kernel lease
// own crop admission, decoding, ACKs, masking and input binding.
export const pageRegionMinimumProtocolVersion = 529
/** Sends a claimed region input; resolves with the kernel's acceptance, rejects when it is refused. */
export type Mirror2RegionSend = () => Promise<void>
export type Mirror2RegionGeometry = { x: number; y: number; width: number; height: number; scale: 1 | 2; layered?: true }
export type Mirror2RegionPresentation = {sequence:number;stream:number;exact?:boolean;receivedAt?:number;decodedAt?:number;writtenAt?:number;mediaTimestamp?:number;videoFrame?:VideoFrame;snapshot?:(context:CanvasRenderingContext2D)=>boolean|void;writeFrame?:(frame:VideoFrame)=>void}
export type Mirror2RegionSurface = {
  canvas: HTMLCanvasElement
  present(source: HTMLCanvasElement, geometry: Mirror2RegionGeometry, presentation?:Mirror2RegionPresentation): void
  readonly failed?:Promise<never>
  /** Shown as a patch at the on-screen rect: its pixels are in screen space, so lease input stays on the node path. */
  readonly composited?:boolean
  /** Optional rebindable MediaStreamTrackGenerator writable factory for worker-direct video writes. */
  readonly sinkFactory?:()=>WritableStream<VideoFrame>
  /** Optional full CSS slot size [width, height] so the decode worker pads cropped frames off the main thread. */
  readonly sinkSlotSize?: readonly [number, number]
  /** Optional compositor backpressure hook for high-density pushed region streams. */
  readonly beforeAck?:()=>Promise<void>|void
  /** Row 1363: the hole through which a film below the page shows, in place of this surface. */
  readonly hole?: FilmHole
  close(preserveFrame?: boolean): void
}
export type Mirror2RegionSlot = {
  mirror_subscription_id: string; region_id: string; document_id: string; sequence: number; size: [number, number]; device_scale_factor: 1 | 2
  /** The page's own `<video>`, not a canvas, plugin or framed page. */
  readonly video?: boolean
  open(signal?: AbortSignal): Promise<Mirror2RegionSurface>
}
export type Mirror2RegionBinding = {
  source_kind: string; binding_id: string; generation: number; document_id: string; sequence: number
  device_scale_factor: number; css_width: number; css_height: number; region_offset?: { x: number; y: number }
  /** The pixels are cut out of the screen: what the page draws over the region is in them. */
  layers_included?: boolean
}
type RegionDisplay = {
  readonly region?: Mirror2RegionBinding
  input(input: KernelBrowserInput): Promise<unknown>
  next?(): Promise<unknown>
  film?(spot?: FilmSpot): Promise<FilmAnswer>
  close(options?: { skipRemote?: boolean }): Promise<void>
}
/** Row 497: a refusal no retry can change: the kernel's browser has no display of its own, or its native codec library
 * does not load on the kernel's host (an FFmpeg major its build did not use). A failed codec setup
 * (`native_worker_native_codec_unavailable`: probe timeout, OpenH264 download) can pass and is retried. */
export const regionNeverBinds = (error: unknown): boolean =>
  error instanceof Error && /\b(?:region_video_no_display|native_worker_native_codec_incompatible)\b/.test(error.message)
/** The machine's owner has H.264 off, and a Tab's own video is H.264 only. */
export const tabVideoIsOff = (error: unknown): boolean => error instanceof Error && /\btab_video_h264_off\b/.test(error.message)
const hostNeverBinds = (error: unknown): boolean =>
  error instanceof Error && /\bnative_worker_native_codec_incompatible\b/.test(error.message)
const MAX_REGION_DISPLAYS = 6
type Entry = { abort: AbortController; slot: Mirror2RegionSlot; sequence: number; surface?: Mirror2RegionSurface; display?: RegionDisplay; film?: Mirror2FilmBelow; geometry?: Mirror2RegionGeometry; done: Promise<void>; retryAt: number; retired: boolean; presented: boolean; attaching?: boolean; leaseToken?: object; releasing?: Promise<void> }

function geometry(binding: Mirror2RegionBinding | undefined, entry: Entry, tab: BrowserBinding): Mirror2RegionGeometry {
  const offset = binding?.region_offset, [width, height] = entry.slot.size
  if (!binding || binding.source_kind !== 'region' || !binding.binding_id || binding.generation !== tab.generation ||
      binding.document_id !== entry.slot.document_id || binding.sequence !== entry.sequence || binding.device_scale_factor !== entry.slot.device_scale_factor ||
      !offset || !Number.isFinite(offset.x) || !Number.isFinite(offset.y) || !Number.isFinite(binding.css_width) || !Number.isFinite(binding.css_height) || offset.x < 0 || offset.y < 0 ||
      binding.css_width <= 0 || binding.css_height <= 0 || offset.x + binding.css_width > width || offset.y + binding.css_height > height)
    throw Error('invalid page region placement')
  return { x: offset.x, y: offset.y, width: binding.css_width, height: binding.css_height, scale: entry.slot.device_scale_factor, ...(binding.layers_included ? { layered: true as const } : {}) }
}

export class Mirror2RegionConsumer {
  private entries = new Map<Mirror2RegionSlot, Entry>()
  private backoff = new Map<string, { until: number; delay: number; at: number; stale?: boolean; fastStale?: boolean; sequence?: number; signature?: string }>()
  private retiring = new Set<Promise<void>>()
  private retiringByKey = new Map<string, Set<Promise<void>>>()
  // Strict 6-display cap: every in-flight, active, or retiring display holds its token until remote close completes.
  private reservedDisplays = new Set<object>()
  private capacityWaiters = new Set<() => void>()
  private lastSlots: readonly Mirror2RegionSlot[] = []
  private retryTimer?: ReturnType<typeof setTimeout>
  private retryAt = Infinity
  private closed = false
  // A kernel whose native codec library cannot load on its host refuses every region permanently.
  // A per-document `region_video_no_display` refusal (e.g. page-specific headless encoder refusal)
  // stops retries for that document only so subsequent navigations still bind region video (row 1218).
  private displayless = false
  private displaylessDocuments = new Set<string>()
  private motion: Mirror2VideoMotion
  constructor(private tab: BrowserBinding, private attach: (binding: BrowserBinding, canvas: HTMLCanvasElement, presented: (binding?: Mirror2RegionBinding, presentation?:Mirror2RegionPresentation) => void, sinkFactory?: () => WritableStream<VideoFrame>, beforeAck?: () => Promise<void> | void, sinkSlotSize?: readonly [number, number]) => Promise<RegionDisplay>, private failure: (error: unknown) => void = () => {}, videoMoves: (moving: boolean) => void = () => {}) { this.motion = new Mirror2VideoMotion(videoMoves) }
  private backoffKey(slot: Mirror2RegionSlot): string { return `${slot.document_id}:${slot.region_id}` }
  private documentBlocked(slot: Mirror2RegionSlot): boolean { return this.displaylessDocuments.has(slot.document_id) }
  private slotSignature(slot: Mirror2RegionSlot): string {
    const size = Array.isArray(slot.size) ? `${slot.size[0]}x${slot.size[1]}` : ''
    return `${slot.mirror_subscription_id}:${size}:${slot.device_scale_factor}`
  }
  private clearRetry(): void {
    if (this.retryTimer !== undefined) { clearTimeout(this.retryTimer); this.retryTimer = undefined }
    this.retryAt = Infinity
  }
  // A transient refusal during navigation (e.g. stale_reference while the page settles) puts the slot in backoff;
  // settled pages emit no further Mirror2 packets, so schedule a wakeup for the earliest pending backoff deadline.
  private scheduleRetry(): void {
    if (this.closed || this.displayless) { this.clearRetry(); return }
    const now = performance.now()
    let earliest = Infinity
    for (const slot of this.lastSlots) {
      if (this.documentBlocked(slot)) continue
      const previous = this.entries.get(slot)
      if (previous && !previous.retired) continue
      const wait = this.backoff.get(this.backoffKey(slot))
      const entryRetry = previous?.retired && Number.isFinite(previous.retryAt) ? previous.retryAt : -Infinity
      const waitUntil = wait && Number.isFinite(wait.until) ? wait.until : -Infinity
      const until = Math.max(entryRetry, waitUntil)
      if (Number.isFinite(until) && until < earliest) earliest = until
    }
    if (!Number.isFinite(earliest)) { this.clearRetry(); return }
    if (this.retryTimer !== undefined && earliest >= this.retryAt) return
    this.clearRetry()
    this.retryAt = earliest
    this.retryTimer = setTimeout(() => {
      this.retryTimer = undefined
      this.retryAt = Infinity
      if (!this.closed && !this.displayless) this.update(this.lastSlots)
    }, Math.max(1, Math.ceil(earliest - now)))
    ;(this.retryTimer as unknown as { unref?: () => void })?.unref?.()
  }
  update(slots: readonly Mirror2RegionSlot[]): void {
    if (this.closed || this.displayless) return
    this.lastSlots = slots
    if (!slots.length) this.clearRetry()
    // Slots arrive in visible-area order; make room for a newly important canvas before retaining old glyph leases.
    const keep = new Set<Mirror2RegionSlot>()
    const kept: Mirror2RegionSlot[] = []
    const limit = Math.min(slots.length, 6)
    for (let i = 0; i < limit; i += 1) {
      const slot = slots[i]!
      if (!keep.has(slot)) {
        keep.add(slot)
        kept.push(slot)
      }
    }
    this.lastSlots = kept
    for (const [slot, entry] of this.entries) if (!keep.has(slot)) { this.entries.delete(slot); this.retire(entry) }
    // The kernel admits eight displays total; leave room for the native band
    // and another consumer. Refused/unavailable slots keep their PNG still.
    const now = performance.now()
    for (const slot of keep) {
      if (this.documentBlocked(slot)) continue
      const previous = this.entries.get(slot)
      if (previous && !previous.retired) continue
      const wait = this.backoff.get(this.backoffKey(slot))
      if (wait && wait.stale && !wait.fastStale && (slot.sequence > (wait.sequence ?? -1) || this.slotSignature(slot) !== wait.signature)) {
        const until = Math.min(wait.until, wait.at + 60)
        wait.until = until
        wait.delay = 60
        wait.fastStale = true
        if (previous && previous.retired && previous.retryAt > until) previous.retryAt = until
      }
      if (previous && now < previous.retryAt) { continue }
      if (wait && now < wait.until) { continue }
      if (!previous && this.entries.size >= 6) break
      const entry: Entry = { abort: new AbortController(), slot, sequence: slot.sequence, done: Promise.resolve(), retryAt: Infinity, retired: false, presented: false }
      this.entries.set(slot, entry)
      entry.done = this.run(entry)
    }
    this.scheduleRetry()
  }
  private current(entry: Entry): boolean { return !this.closed && !entry.retired && this.entries.get(entry.slot) === entry }
  private notifyCapacity(): void {
    if (!this.capacityWaiters.size) return
    const waiters = [...this.capacityWaiters]
    this.capacityWaiters.clear()
    for (const wake of waiters) wake()
  }
  private releaseLeaseToken(entry: Entry): void {
    if (!entry.leaseToken) return
    const deleted = this.reservedDisplays.delete(entry.leaseToken)
    entry.leaseToken = undefined
    if (deleted) this.notifyCapacity()
  }
  private trackRetiring(key: string, task: Promise<void>): void {
    this.retiring.add(task)
    let bucket = this.retiringByKey.get(key)
    if (!bucket) { bucket = new Set(); this.retiringByKey.set(key, bucket) }
    bucket.add(task)
    const cleanup = () => {
      this.retiring.delete(task)
      const current = this.retiringByKey.get(key)
      if (current) {
        current.delete(task)
        if (current.size === 0) this.retiringByKey.delete(key)
      }
    }
    void task.then(cleanup, cleanup)
  }
  private waitForDisplaySlot(signal: AbortSignal): Promise<void> {
    if (this.reservedDisplays.size < MAX_REGION_DISPLAYS || signal.aborted) return Promise.resolve()
    return new Promise<void>(resolve => {
      const onFree = () => {
        signal.removeEventListener('abort', onAbort)
        resolve()
      }
      const onAbort = () => {
        this.capacityWaiters.delete(onFree)
        resolve()
      }
      this.capacityWaiters.add(onFree)
      signal.addEventListener('abort', onAbort, { once: true })
    })
  }
  private async run(entry: Entry): Promise<void> {
    const slot = entry.slot
    const key = this.backoffKey(slot)
    let shouldRetry = false
    let releasing: Promise<void> | undefined
    try {
      // Wait only for a prior teardown of this SAME region (preventing surface/unsubscribe races),
      // or for a free display slot if active + retiring displays are already at the 6-display cap.
      while (true) {
        const sameKey = this.retiringByKey.get(key)
        if (sameKey && sameKey.size > 0) {
          await Promise.allSettled([...sameKey])
          if (!this.current(entry)) return
          continue
        }
        if (this.reservedDisplays.size >= MAX_REGION_DISPLAYS) {
          await this.waitForDisplaySlot(entry.abort.signal)
          if (!this.current(entry)) return
          continue
        }
        break
      }
      // Recheck per-region backoff after any wait so continuous resize supersessions coalesce cleanly.
      const wait = this.backoff.get(key)
      if (wait && performance.now() < wait.until) {
        entry.retryAt = wait.until
        entry.retired = true
        this.scheduleRetry()
        return
      }
      const token = {}
      entry.leaseToken = token
      this.reservedDisplays.add(token)
      entry.surface = await slot.open(entry.abort.signal)
      if (!this.current(entry)) return
      // Refresh sequence from the still-current slot right before attach (apply() mutates
      // slot.sequence in place during teardown/open), then pin entry.sequence for validation.
      entry.sequence = slot.sequence
      const target = { kind: 'region' as const, mirror_subscription_id: slot.mirror_subscription_id, document_id: slot.document_id, sequence: entry.sequence, region_id: slot.region_id }
      entry.attaching = true
      entry.display = await this.attach({ ...this.tab, device_scale_factor: slot.device_scale_factor, target }, entry.surface.canvas, (binding,presentation) => {
        if (!this.current(entry)) return
        entry.presented = true
        this.backoff.delete(this.backoffKey(slot))
        entry.geometry = geometry(binding ?? entry.display?.region, entry, this.tab)
        entry.surface!.present(entry.surface!.canvas, entry.geometry,presentation)
        if (slot.video) this.motion.frame(slot, entry.geometry)
        entry.film?.presented()
      }, entry.surface.sinkFactory, slot.device_scale_factor > 1 ? entry.surface.beforeAck : undefined, entry.surface.sinkSlotSize)
      entry.attaching = false
      if (!this.current(entry)) return
      entry.geometry = geometry(entry.display.region, entry, this.tab)
      const { hole } = entry.surface, { film } = entry.display
      if (slot.video && hole && film) entry.film = new Mirror2FilmBelow(hole, spot => film(spot), () => { if (entry.geometry) this.motion.frame(slot, entry.geometry) })
      if (entry.display.next) {
        const read=async()=>{while(this.current(entry))await entry.display!.next!()}
        await (entry.surface.failed?Promise.race([read(),entry.surface.failed]):read())
      }
      else return // supplementary adapters may drive presentation directly
    } catch (error) {
      const wasAttaching = entry.attaching === true
      entry.attaching = false
      const current = this.current(entry)
      const aborted = entry.abort.signal.aborted && error instanceof Error && error.name === 'AbortError'
      // A local surface mode switch (e.g. unclipped worker-direct <video> clipped by scroll) reopens immediately without refusal backoff.
      if (!aborted && current && isLocalSurfaceReopen(error)) {
        entry.retryAt = 0
      } else if (!aborted && (current || (wasAttaching && !this.closed))) {
        if (current) this.failure(error)
        if (hostNeverBinds(error)) this.displayless = true
        else if (regionNeverBinds(error)) {
          this.displaylessDocuments.add(slot.document_id)
          if (this.displaylessDocuments.size > 64) this.displaylessDocuments.delete(this.displaylessDocuments.values().next().value!)
        }
        const prev = this.backoff.get(key)
        const stale = isStaleDisplayReference(error)
        const signature = this.slotSignature(slot)
        const latest = this.lastSlots.find(s => this.backoffKey(s) === key)
        const latestMoved = Boolean(latest && (latest !== slot || latest.sequence > entry.sequence || this.slotSignature(latest) !== signature))
        const liveRetired = !wasAttaching && (stale || isPushPumpStopped(error))
        const fastStale = liveRetired || (stale && (latestMoved || prev?.fastStale === true))
        const delay = fastStale
          ? (prev ? Math.min(prev.delay * 2, 1000) : 60)
          : entry.presented && !prev ? 250 : (prev ? Math.min(prev.delay * 2, 8000) : 1000)
        const now = performance.now()
        const until = now + delay
        this.backoff.set(key, { until, delay, at: now, stale: stale || liveRetired, fastStale, sequence: entry.sequence, signature })
        if (this.backoff.size > 128) this.backoff.delete(this.backoff.keys().next().value!)
        if (current) { entry.retryAt = until; shouldRetry = !this.displayless }
      }
      entry.retired = true
      releasing = this.release(entry, { skipRemote: !wasAttaching && isStaleDisplayReference(error) })
      this.scheduleRetry()
    } finally {
      entry.attaching = false
      if (!this.current(entry)) await (releasing ?? this.release(entry))
      if (shouldRetry && !this.closed && !this.displayless && this.entries.get(slot) === entry) this.scheduleRetry()
    }
  }
  /** Claims an input for a live, non-composited region; the caller sends it in its own order and sees the kernel's receipt. */
  input(id: string, input: KernelBrowserInput): Mirror2RegionSend | false {
    let entry: Entry | undefined
    for (const candidate of this.entries.values()) {
      if (candidate.slot.region_id === id && this.current(candidate)) { entry = candidate; break }
    }
    const g = entry?.geometry
    if (!entry?.display || !g || entry.surface?.composited || (input.kind !== 'click' && input.kind !== 'scroll') || !('x' in input) || input.x < g.x || input.y < g.y || input.x >= g.x + g.width || input.y >= g.y + g.height) return false
    const point = { x: Math.floor(input.x - g.x), y: Math.floor(input.y - g.y) }
    const local: KernelBrowserInput = input.kind === 'scroll' ? { kind: 'scroll', ...point, delta_x: input.delta_x, delta_y: input.delta_y } : { kind: 'click', ...point }
    const display = entry.display
    // A refused action is never replayed through the ordinary mirror path.
    return async () => {
      if (!this.current(entry)) throw Error('region closed before its input was sent')
      try { await display.input(local) } catch (error) { if (this.current(entry)) { this.failure(error); this.retire(entry) } throw error }
    }
  }
  private release(entry: Entry, { preserveFrame = false, skipRemote = false }: { preserveFrame?: boolean; skipRemote?: boolean } = {}): Promise<void> {
    this.motion.drop(entry.slot)
    const film = entry.film?.close(); entry.film = undefined
    const display = entry.display; entry.display = undefined; entry.geometry = undefined
    // Stop presenting immediately, including while unsubscribe is in flight.
    const surface = entry.surface; entry.surface = undefined
    const prior = entry.releasing
    if (!display && !surface) {
      if (prior) return prior
      if (!entry.attaching) this.releaseLeaseToken(entry)
      return Promise.resolve()
    }
    let task!: Promise<void>
    task = (async () => {
      try {
        try { surface?.close(preserveFrame && entry.presented) } catch { /* surface teardown errors never block display close */ }
        // The film stays below the page until the hole has left the screen.
        await film
        await display?.close(skipRemote ? { skipRemote: true } : undefined).catch(() => {})
        await prior
      } finally {
        if (entry.releasing === task) entry.releasing = undefined
        if (!entry.attaching && !entry.display && !entry.surface && !entry.releasing) this.releaseLeaseToken(entry)
      }
    })()
    entry.releasing = task
    this.trackRetiring(this.backoffKey(entry.slot), task)
    return task
  }
  private retire(entry: Entry, preserveFrame = false): void {
    entry.retired = true; entry.abort.abort()
    const done = this.release(entry, { preserveFrame }).then(() => entry.done).catch(error => this.failure(error))
    this.trackRetiring(this.backoffKey(entry.slot), done)
  }
  async close(preserveFrame = false): Promise<void> {
    this.closed = true
    this.motion.close()
    this.clearRetry()
    this.lastSlots = []
    for (const entry of this.entries.values()) this.retire(entry, preserveFrame)
    this.entries.clear()
    this.backoff.clear()
    this.displaylessDocuments.clear()
    while (this.retiring.size > 0) await Promise.allSettled([...this.retiring])
  }
}
