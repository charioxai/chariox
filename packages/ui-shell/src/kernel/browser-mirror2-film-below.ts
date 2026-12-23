// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/**
 * Row 1363: a video that lies below the page. On the phone's own screen Chariox can hand a video's pictures straight to
 * the screen program, which shows them wherever the page paints one agreed colour: the hole. The page decodes and paints
 * nothing meanwhile, so a 60 picture video costs the phone far less.
 *
 * The page's own pictures stay the ordinary way and come back at once: when a person scrolls (a film cannot follow the
 * finger without a dark edge), when the video moves on the page or a menu covers it, and whenever Chariox ends the film. A picture that
 * arrives while the hole is open always means that; nothing else has to be told.
 */
export type FilmSpot = { place: [number, number, number, number]; view: [number, number] }
export type FilmAnswer = { film?: boolean; refused?: string; pictures?: number }
export type FilmHole = {
  /** Where the hole lies in the whole page of this window, or undefined where a film cannot. */
  spot(): FilmSpot | undefined
  open(): void
  /** Resolves once the page without its hole is on screen: a film that goes sooner leaves the hole dark. */
  close(): Promise<void>
  /** Resolves once the page's own newest picture is on screen. */
  painted(): Promise<void>
  /** Hears when the hole may lie elsewhere, and when a person scrolls or drags. */
  watch(moved: () => void, scrolls: () => void): () => void
}

/** The screen program leaves out exactly this colour. */
export const FILM_KEY_COLOUR = '#020102'
/** On the window's root element while a hole is open: menus and the like then cast no shadow (material-surface-styles.ts). */
export const FILM_BELOW_ATTRIBUTE = 'data-chariox-film-below'
/** A film is for a video that runs: this many pictures, none later than the gap after the one before. */
const PICTURES = 12
const GAP_MS = 110
/** Nothing moved on the page this long. */
const QUIET_MS = 700
/** An open hole looks this often whether something moved it that sends no event. */
const LOOK_MS = 500
/** Every so many looks it asks whether its film still runs, and how many pictures it showed. */
const LOOKS_PER_ASK = 6
/** A picture of the page's own comes within this time; without one the hole closes over the page's last picture. */
const OWN_MS = 1200
/** A picture sent before the film began may still arrive this long after it. */
const EARLY_MS = 150
/** A smaller video is not worth a film. */
const MIN_SIDE = 120
const RETRY_MS = 5000
const RETRY_MAX_MS = 60_000
/** A film that stood this long ends a series of refusals. */
const STEADY_MS = 10_000
/** Refusals that no later request on this page changes. `not_this_screen` is not one: a locked phone gives it too. */
const NEVER = new Set(['no_native_region', 'unsupported', 'retire pipe'])

const same = (a: FilmSpot, b: FilmSpot): boolean => [...a.place, ...a.view].every((value, index) => Math.abs(value - [...b.place, ...b.view][index]!) < 0.25)

export class Mirror2FilmBelow {
  /** `film`: the hole is open. `leaving`: the page's own pictures are on their way. */
  private state: 'pictures' | 'asking' | 'film' | 'leaving' | 'closed' = 'pictures'
  private streak = 0
  private pictureAt = -Infinity
  private movedAt = -Infinity
  private openedAt = 0
  private retryAt = -Infinity
  private retry = RETRY_MS
  private spot?: FilmSpot
  private seen?: FilmSpot
  private looks = 0
  private checking = false
  private timer?: ReturnType<typeof setInterval>
  private late?: ReturnType<typeof setTimeout>
  private readonly unwatch: () => void
  /** One film at a time: the screen program shows one. */
  private static holder?: Mirror2FilmBelow
  /** `moving` is told of a film's pictures as of the page's own (at most ten at once): the phone stays awake for a running video. */
  constructor(private readonly hole: FilmHole, private readonly request: (spot?: FilmSpot) => Promise<FilmAnswer>, private readonly moving: () => void = () => {}, private readonly now: () => number = () => performance.now()) {
    this.unwatch = hole.watch(() => this.moved(), () => this.scrolls())
  }
  get below(): boolean { return this.state === 'film' }
  /** One of the page's own pictures was presented. */
  presented(): void {
    const now = this.now()
    this.streak = now - this.pictureAt <= GAP_MS ? this.streak + 1 : 1
    this.pictureAt = now
    if (this.state === 'film' && now - this.openedAt < EARLY_MS) { void this.check(); return }
    if (this.state === 'film' || this.state === 'leaving') { void this.back(); return }
    if (this.state !== 'pictures' || Mirror2FilmBelow.holder || this.streak < PICTURES || now < this.retryAt || now - this.movedAt < QUIET_MS) return
    const spot = this.hole.spot()
    if (spot && spot.place[2] >= MIN_SIDE && spot.place[3] >= MIN_SIDE) void this.ask(spot)
    // Covered or too small: looking costs layout, so not again with every picture.
    else this.movedAt = now
  }
  /** Resolves once its film may go. */
  close(): Promise<void> {
    if (this.state !== 'closed') { this.state = 'closed'; this.stop(); this.unwatch(); this.free() }
    return this.hole.close()
  }
  private free(): void { if (Mirror2FilmBelow.holder === this) Mirror2FilmBelow.holder = undefined }
  private stop(): void { clearInterval(this.timer); clearTimeout(this.late); this.timer = this.late = undefined }
  private async ask(spot: FilmSpot): Promise<void> {
    this.state = 'asking'
    Mirror2FilmBelow.holder = this
    const asked = this.now()
    let answer: FilmAnswer
    try { answer = await this.request(spot) } catch { answer = { refused: 'failed' } }
    if (this.closed()) return
    this.streak = 0
    if (answer.film !== true) {
      this.state = 'pictures'; this.free()
      this.later(NEVER.has(answer.refused ?? ''))
      return
    }
    this.spot = spot; this.openedAt = this.now()
    // Moved while Chariox was asked: the hole would lie beside its film.
    const at = this.hole.spot()
    if (this.movedAt >= asked || !at || !same(at, spot)) { this.leave(); return }
    this.state = 'film'
    this.hole.open()
    this.looks = 0
    this.timer = setInterval(() => { this.look() }, LOOK_MS)
  }
  private later(never = false): void {
    this.retryAt = never ? Infinity : this.now() + this.retry
    this.retry = Math.min(this.retry * 2, RETRY_MAX_MS)
  }
  private closed(): boolean { return this.state === 'closed' }
  private look(): void {
    this.moved()
    this.looks += 1
    if (this.state === 'film' && this.looks % LOOKS_PER_ASK === 0) void this.check()
  }
  private async check(): Promise<void> {
    const spot = this.spot
    if (this.state !== 'film' || !spot || this.checking) return
    this.checking = true
    let answer: FilmAnswer
    try { answer = await this.request(spot) } catch { answer = {} }
    this.checking = false
    if (this.state !== 'film') return
    // Its film is gone already: the page's last picture is better than an empty hole.
    if (answer.film !== true) { void this.back(); return }
    for (let count = Math.min(answer.pictures ?? 0, 10); count > 0; count -= 1) this.moving()
  }
  private moved(): void {
    // A scroll is known already, and asking for the place costs layout.
    if (this.closed() || this.now() - this.movedAt < GAP_MS) return
    const at = this.hole.spot(), before = this.state === 'film' ? this.spot : this.seen
    this.seen = at
    if (at && before && same(at, before)) return
    this.scrolls()
  }
  private scrolls(): void {
    this.movedAt = this.now()
    if (this.state === 'film') this.leave()
  }
  /** Asks for the page's own pictures. The film stays below the hole until the first one is shown. */
  private leave(): void {
    if (this.closed()) return
    this.state = 'leaving'
    this.stop()
    this.request().catch(() => {})
    this.late = setTimeout(() => { if (this.state === 'leaving') void this.back() }, OWN_MS)
  }
  /** The page has its own picture again: it closes the hole once that is on screen, and then lets the film go. */
  private async back(): Promise<void> {
    const ended = this.state === 'film'
    this.state = 'asking'
    this.stop()
    await this.hole.painted().catch(() => {})
    if (this.closed()) return
    await this.hole.close()
    if (this.closed()) return
    this.spot = undefined
    this.streak = 0
    if (this.now() - this.openedAt >= STEADY_MS) this.retry = RETRY_MS
    if (ended) this.later()
    await this.request().catch(() => {})
    this.free()
    if (!this.closed()) this.state = 'pictures'
  }
}
