// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { phoneMediaQuery, type PersonLook, type PersonLookBackground } from "@chariox/terminal-os-model"
import { landscapeAssets } from "./landscape-assets.js"

declare const __CHARIOX_LANDSCAPE_BASE__: string
const base = typeof __CHARIOX_LANDSCAPE_BASE__ === "string" ? __CHARIOX_LANDSCAPE_BASE__ : "/assets/landscapes/"

type CacheWrite = { readonly path: string; readonly blob: Blob }

type PreloadedResult = {
  readonly image: HTMLImageElement
  readonly src: string
  readonly file: Blob | undefined
  readonly revokeUrl: boolean
  readonly cacheWrite?: CacheWrite
}
type PreloadedLandscape = {
  readonly url: string
  readonly cacheOnly: boolean
  readonly promise: Promise<PreloadedResult | null>
  resolved?: PreloadedResult | null
  taken?: boolean
  superseded?: boolean
}
const PRELOAD_KEY = "__charioxLandscapePreload"

function setLowFetchPriority(image: HTMLImageElement): void {
  ;(image as HTMLImageElement & { fetchPriority?: string }).fetchPriority = "low"
}

async function fetchCropBlob(
  url: string,
  signal: AbortSignal | undefined,
  priority?: "low",
): Promise<Blob> {
  const init: RequestInit & { priority?: "high" | "low" | "auto" } = {
    credentials: "omit",
    redirect: "error",
    ...(signal ? { signal } : {}),
    ...(priority ? { priority } : {}),
  }
  const response = await fetch(url, init)
  if (!response.ok || !response.headers.get("content-type")?.startsWith("image/webp")) {
    throw new Error("Cannot load landscape " + url)
  }
  return await response.blob()
}

async function saveCropCache(view: Window, path: string, blob: Blob): Promise<void> {
  try {
    const cache = await view.caches?.open("chariox-landscapes-v1")
    if (!cache) return
    await cache.put(path, new Response(blob, { headers: { "content-type": "image/webp" } }))
  } catch {
    // Background offline cache write is best-effort; never affects paint.
  }
}

/**
 * Starts decoding a built-in full crop before mount so `landscape.prepare` reuses the decoded image with 0 ms wait.
 * With `cacheOnly: true`, reads only browser Cache Storage and issues no network requests so boot JS bundles never contend with wallpaper bytes.
 */
export function preloadLandscape(
  view: Window | null | undefined,
  theme: string,
  compact: boolean,
  options?: { readonly cacheOnly?: boolean },
): void {
  const ctor = (view as (Window & typeof globalThis) | null | undefined)?.Image
  if (!view || !ctor?.prototype?.decode) return
  if (view.matchMedia?.("(prefers-reduced-transparency: reduce)")?.matches) return
  const assets = landscapeAssets(theme, compact)
  if (!assets) return
  const url = base + assets.full
  const cacheOnly = Boolean(options?.cacheOnly)
  const holder = view as unknown as Record<string, PreloadedLandscape | undefined>
  const existing = holder[PRELOAD_KEY]
  if (existing?.url === url && (cacheOnly || !existing.cacheOnly)) return
  if (existing) {
    existing.superseded = true
    if (existing.resolved?.revokeUrl) URL.revokeObjectURL(existing.resolved.src)
    delete holder[PRELOAD_KEY]
  }
  const entry: PreloadedLandscape = { url, cacheOnly, promise: Promise.resolve(null) }
  if (cacheOnly) {
    const promise = (async (): Promise<PreloadedResult | null> => {
      let blobUrl: string | undefined
      try {
        const cache = await view.caches?.open("chariox-landscapes-v1")
        const hit = await cache?.match(url)
        const file = hit ? await hit.blob() : null
        if (!file || (entry.superseded && !entry.taken)) {
          entry.resolved = null
          return null
        }
        blobUrl = URL.createObjectURL(file)
        const image = new ctor()
        image.src = blobUrl
        await image.decode()
        if (entry.superseded && !entry.taken) {
          URL.revokeObjectURL(blobUrl)
          entry.resolved = null
          return null
        }
        const result: PreloadedResult = { image, src: blobUrl, file, revokeUrl: true }
        entry.resolved = result
        return result
      } catch {
        if (blobUrl) URL.revokeObjectURL(blobUrl)
        entry.resolved = null
        return null
      }
    })()
    holder[PRELOAD_KEY] = Object.assign(entry, { promise })
    return
  }
  if (assets.preview) {
    // On-demand crops are downloaded once via fetch so the same bytes are both displayed and cached offline.
    const promise = (async (): Promise<PreloadedResult | null> => {
      let blobUrl: string | undefined
      try {
        const file = await fetchCropBlob(url, undefined, "low")
        if (entry.superseded && !entry.taken) {
          entry.resolved = null
          return null
        }
        blobUrl = URL.createObjectURL(file)
        const image = new ctor()
        image.src = blobUrl
        await image.decode()
        if (entry.superseded && !entry.taken) {
          URL.revokeObjectURL(blobUrl)
          entry.resolved = null
          return null
        }
        const result: PreloadedResult = { image, src: blobUrl, file, revokeUrl: true, cacheWrite: { path: url, blob: file } }
        entry.resolved = result
        return result
      } catch {
        if (blobUrl) URL.revokeObjectURL(blobUrl)
        entry.resolved = null
        return null
      }
    })()
    holder[PRELOAD_KEY] = Object.assign(entry, { promise })
    return
  }
  const image = new ctor()
  setLowFetchPriority(image)
  image.src = url
  const promise = image.decode().then(
    (): PreloadedResult => {
      const result: PreloadedResult = { image, src: url, file: undefined, revokeUrl: false }
      entry.resolved = result
      return result
    },
    () => {
      entry.resolved = null
      return null
    },
  )
  holder[PRELOAD_KEY] = Object.assign(entry, { promise })
}

function takePreloaded(view: Window, url: string): PreloadedLandscape | null {
  const holder = view as unknown as Record<string, PreloadedLandscape | undefined>
  const entry = holder[PRELOAD_KEY]
  if (!entry || entry.url !== url) return null
  entry.taken = true
  delete holder[PRELOAD_KEY]
  return entry
}

async function cachedCrop(view: Window, path: string, signal: AbortSignal): Promise<Blob | null> {
  try {
    const cache = await view.caches?.open("chariox-landscapes-v1")
    signal.throwIfAborted()
    const hit = await cache?.match(path)
    return hit ? await hit.blob() : null
  } catch {
    return null
  }
}

/** The wallpaper on screen, with its file when that is not at the URL. A region capture embeds it and its frosted copy, and refuses every other image background. */
export type ShownLandscape = { readonly url: string; readonly file: Blob | undefined; readonly type: string }
let shown: ShownLandscape | undefined
let frosted: ShownLandscape | undefined
export const shownLandscapes = () => [shown, frosted].filter(picture => picture !== undefined)

export type PreparedLandscape =
  | { readonly kind: "none" }
  | { readonly kind: "deferred" }
  | { readonly kind: "failed" }
  | {
      readonly kind: "ready"
      readonly quality: "preview" | "full"
      readonly url: string
      readonly file: Blob | undefined
      readonly image: HTMLImageElement
      readonly type: string
      readonly revokeUrl: boolean
      readonly cacheWrite?: CacheWrite
    }

export interface LandscapeController {
  /** True when this environment can decode landscape images (`Image.prototype.decode` + `matchMedia`). */
  readonly supported: boolean
  /** Returns an already-decoded preloaded background synchronously when available (0 ms wait), or null if async `prepare()` is needed. */
  takePreparedSync(look: Pick<PersonLook, "theme" | "background">): PreparedLandscape | null
  /** Fetches and decodes `look`'s full background (person-asset file or built-in crop) without touching the DOM yet. */
  prepare(
    look: Pick<PersonLook, "theme" | "background">,
    signal: AbortSignal,
    options?: {
      readonly cacheOnly?: boolean
      readonly onPreview?: (prepared: PreparedLandscape) => void
    },
  ): Promise<PreparedLandscape>
  /** Commits a prepared background onto `host` synchronously (atomic with `paintLook`), revoking any prior object URL. */
  commit(prepared: PreparedLandscape, look: Pick<PersonLook, "theme" | "background">): void
  /** Starts deferred post-paint frost and offline cache work after the shell's first revealed frame has painted. */
  onRevealed(): void
  /** Disposes a prepared background that was aborted/superseded before commit. */
  discard(prepared: PreparedLandscape): void
  dispose(): void
}

/** The wallpaper as it lies behind glass, worked out once. A small picture is enough under a blur. Null where a canvas cannot blur. */
async function blurred(view: Window, image: HTMLImageElement, radius: number): Promise<Blob | null> {
  const canvas = view.document.createElement("canvas"), context = canvas.getContext("2d")
  if (!context || !("filter" in context)) return null
  const size = Math.min(1 / 2, 960 / view.innerWidth)
  canvas.width = Math.ceil(view.innerWidth * size)
  canvas.height = Math.ceil(view.innerHeight * size)
  const cover = Math.max(canvas.width / image.naturalWidth, canvas.height / image.naturalHeight)
  const width = image.naturalWidth * cover, height = image.naturalHeight * cover
  // The second picture lies on the first, so the blur does not fade out along the edge of the screen.
  for (const filter of ["none", `blur(${radius * size}px)`]) {
    context.filter = filter
    context.drawImage(image, (canvas.width - width) / 2, (canvas.height - height) / 2, width, height)
  }
  return new Promise(resolve => canvas.toBlob(resolve, "image/png"))
}

export function createLandscape(
  host: HTMLElement,
  options: {
    readonly backgroundBlob?: (reference: PersonLookBackground) => Promise<Blob | null>
    /** Hold offscreen frost canvas blur and offline cache writes until after `onRevealed()` paints the first visible frame. */
    readonly deferPostPaint?: boolean
  } = {},
): LandscapeController {
  const view = host.ownerDocument.defaultView
  const supported = Boolean(view?.matchMedia && view.Image?.prototype?.decode)
  if (!supported || !view) {
    return {
      supported: false,
      takePreparedSync: () => ({ kind: "none" }),
      prepare: () => Promise.resolve({ kind: "none" }),
      commit: () => {},
      onRevealed: () => {},
      discard: () => {},
      dispose: () => {},
    }
  }
  const phone = view.matchMedia(phoneMediaQuery)
  const reduced = view.matchMedia("(prefers-reduced-transparency: reduce)")
  let current: string | undefined
  let currentQuality: "none" | "preview" | "full" = "none"
  let picture: HTMLImageElement | undefined
  let committedLook: Pick<PersonLook, "theme" | "background"> | null = null
  let mediaPending: AbortController | undefined
  let mediaEpoch = 0
  let mediaAbort = new AbortController()
  const preparedEpoch = new WeakMap<PreparedLandscape, number>()
  const stamp = <T extends PreparedLandscape>(prepared: T, epoch: number): T => {
    preparedEpoch.set(prepared, epoch)
    return prepared
  }
  let frostOf = ""
  let resized: number | undefined
  let disposed = false
  let revealed = !options.deferPostPaint
  let pendingRevealReload = false
  let postPaintReady = !options.deferPostPaint
  let pendingFrost = false
  const pendingCacheWrites = new Map<string, Blob>()
  let postPaintRaf: number | undefined
  let postPaintTimer: number | undefined
  let postPaintFallback: number | undefined

  function clearFrost() {
    frostOf = ""
    delete host.dataset.frosted
    host.style.removeProperty("--landscape-frosted")
    if (frosted) URL.revokeObjectURL(frosted.url)
    frosted = undefined
  }
  /** Gives the glass that lies on nothing but the wallpaper a still copy, so a video beside it does not blur the wallpaper again for every picture. */
  async function frost() {
    // Only a plain blur has a copy; any other glass stays live.
    const radius = Number(/^blur\(([\d.]+)px\)$/.exec(view!.getComputedStyle(host).getPropertyValue("--frost").trim())?.[1] ?? 0)
    const wanted = picture && radius > 0 ? [picture.src, radius, view!.innerWidth, view!.innerHeight].join(" ") : ""
    if (wanted === frostOf) return
    clearFrost()
    if (!picture || !wanted) return
    frostOf = wanted
    let url: string | undefined
    try {
      const file = await blurred(view!, picture, radius)
      if (!file || frostOf !== wanted) return
      url = URL.createObjectURL(file)
      const copy = new view!.Image()
      copy.src = url
      await copy.decode()
      if (frostOf !== wanted) return URL.revokeObjectURL(url)
      frosted = { url, file, type: "image/png" }
      host.style.setProperty("--landscape-frosted", 'url("' + url + '")')
      host.dataset.frosted = ""
    } catch (error) {
      if (url) URL.revokeObjectURL(url)
      console.warn("Cannot prepare the frosted landscape", error)
    }
  }
  function resize() {
    if (!picture) return
    // The copy fits one window size. Until the size stands still, the glass is live.
    clearFrost()
    if (!postPaintReady) {
      pendingFrost = true
      return
    }
    view!.clearTimeout(resized)
    resized = view!.setTimeout(() => void frost(), 200)
  }
  function cancelPostPaintTimers() {
    if (postPaintRaf !== undefined) view!.cancelAnimationFrame?.(postPaintRaf)
    if (postPaintTimer !== undefined) view!.clearTimeout(postPaintTimer)
    if (postPaintFallback !== undefined) view!.clearTimeout(postPaintFallback)
    postPaintRaf = undefined
    postPaintTimer = undefined
    postPaintFallback = undefined
  }
  function flushPostPaint() {
    cancelPostPaintTimers()
    if (disposed || postPaintReady) return
    postPaintReady = true
    const writes = [...pendingCacheWrites.entries()]
    const runFrost = pendingFrost
    pendingCacheWrites.clear()
    pendingFrost = false
    for (const [path, blob] of writes) void saveCropCache(view!, path, blob)
    if (runFrost && picture) void frost()
  }
  function onRevealed() {
    revealed = true
    if (pendingRevealReload && !disposed) {
      pendingRevealReload = false
      reload()
    }
    if (disposed || postPaintReady || postPaintRaf !== undefined || postPaintTimer !== undefined || postPaintFallback !== undefined) return
    // A window opened in the background receives no animation frames; flush immediately via timer so the frosted
    // wallpaper is already ready before the person switches to it. When visible, wait one paint frame with a
    // bounded fallback timer in case the tab becomes hidden before the frame arrives.
    if (!host.ownerDocument.hidden && typeof view!.requestAnimationFrame === "function") {
      postPaintFallback = view!.setTimeout(flushPostPaint, 150)
      postPaintRaf = view!.requestAnimationFrame(() => {
        postPaintRaf = undefined
        if (disposed || postPaintReady) return
        if (postPaintFallback !== undefined) { view!.clearTimeout(postPaintFallback); postPaintFallback = undefined }
        postPaintTimer = view!.setTimeout(flushPostPaint, 0)
      })
    } else {
      postPaintTimer = view!.setTimeout(flushPostPaint, 0)
    }
  }
  let currentRevokable = false
  function clearDisplayed() {
    picture = undefined
    currentQuality = "none"
    pendingFrost = false
    clearFrost()
    host.style.removeProperty("--landscape")
    shown = undefined
    if (current && currentRevokable) URL.revokeObjectURL(current)
    current = undefined
    currentRevokable = false
  }
  function takePreparedSync(look: Pick<PersonLook, "theme" | "background">): PreparedLandscape | null {
    const epoch = mediaEpoch
    if (reduced.matches) return stamp({ kind: "none" }, epoch)
    if (look.background) return null
    const assets = landscapeAssets(look.theme, phone.matches)
    if (!assets) return stamp({ kind: "none" }, epoch)
    const url = base + assets.full
    const holder = view as unknown as Record<string, PreloadedLandscape | undefined>
    const entry = holder[PRELOAD_KEY]
    if (!entry || entry.url !== url || !entry.resolved) return null
    entry.taken = true
    delete holder[PRELOAD_KEY]
    const result = entry.resolved
    return stamp({
      kind: "ready",
      quality: "full",
      url: result.src,
      file: result.file,
      image: result.image,
      type: "image/webp",
      revokeUrl: result.revokeUrl,
      ...(result.cacheWrite ? { cacheWrite: result.cacheWrite } : {}),
    }, epoch)
  }
  async function prepare(
    look: Pick<PersonLook, "theme" | "background">,
    signal: AbortSignal,
    prepareOptions?: {
      readonly cacheOnly?: boolean
      readonly onPreview?: (prepared: PreparedLandscape) => void
    },
  ): Promise<PreparedLandscape> {
    const epoch = mediaEpoch
    if (reduced.matches) return stamp({ kind: "none" }, epoch)
    const mediaSignal = mediaAbort.signal
    const run = new AbortController()
    const abortRun = () => run.abort()
    if (signal.aborted || mediaSignal.aborted) run.abort()
    else {
      signal.addEventListener("abort", abortRun, { once: true })
      mediaSignal.addEventListener("abort", abortRun, { once: true })
    }
    const active = run.signal
    let blobUrl: string | undefined
    try {
      active.throwIfAborted()
      if (look.background) {
        const file = (await options.backgroundBlob?.(look.background)) ?? null
        if (!file) return stamp({ kind: "failed" }, epoch)
        active.throwIfAborted()
        blobUrl = URL.createObjectURL(file)
        const image = new view!.Image()
        image.src = blobUrl
        await image.decode()
        active.throwIfAborted()
        return stamp({ kind: "ready", quality: "full", url: blobUrl, file, image, type: look.background.type, revokeUrl: true }, epoch)
      }
      const assets = landscapeAssets(look.theme, phone.matches)
      if (!assets) return stamp({ kind: "none" }, epoch)
      const url = base + assets.full
      const preloaded = takePreloaded(view!, url)
      if (preloaded) {
        const result = preloaded.resolved !== undefined ? preloaded.resolved : await preloaded.promise
        if (active.aborted) {
          if (result?.revokeUrl) URL.revokeObjectURL(result.src)
          active.throwIfAborted()
        }
        if (result) {
          return stamp({
            kind: "ready",
            quality: "full",
            url: result.src,
            file: result.file,
            image: result.image,
            type: "image/webp",
            revokeUrl: result.revokeUrl,
            ...(result.cacheWrite ? { cacheWrite: result.cacheWrite } : {}),
          }, epoch)
        }
      }
      // Full crop already stored in Cache Storage: decode locally at once with zero network requests and no preview.
      if (!preloaded || !preloaded.cacheOnly) {
        const cached = await cachedCrop(view!, url, active)
        if (cached) {
          active.throwIfAborted()
          blobUrl = URL.createObjectURL(cached)
          const image = new view!.Image()
          image.src = blobUrl
          await image.decode()
          active.throwIfAborted()
          return stamp({ kind: "ready", quality: "full", url: blobUrl, file: cached, image, type: "image/webp", revokeUrl: true }, epoch)
        }
      }
      if (prepareOptions?.cacheOnly) {
        return stamp({ kind: "deferred" }, epoch)
      }
      if (assets.preview) {
        let fullSettled = false
        if (prepareOptions?.onPreview) {
          const previewUrl = base + assets.preview
          const onPreview = prepareOptions.onPreview
          void (async () => {
            let previewBlobUrl: string | undefined
            try {
              const cachedPreview = await cachedCrop(view!, previewUrl, active)
              const previewBlob = cachedPreview ?? await fetchCropBlob(previewUrl, active)
              if (active.aborted || fullSettled) return
              previewBlobUrl = URL.createObjectURL(previewBlob)
              const previewImage = new view!.Image()
              previewImage.src = previewBlobUrl
              await previewImage.decode()
              if (active.aborted || fullSettled) {
                URL.revokeObjectURL(previewBlobUrl)
                return
              }
              onPreview(stamp({
                kind: "ready",
                quality: "preview",
                url: previewBlobUrl,
                file: previewBlob,
                image: previewImage,
                type: "image/webp",
                revokeUrl: true,
                ...(!cachedPreview ? { cacheWrite: { path: previewUrl, blob: previewBlob } } : {}),
              }, epoch))
            } catch {
              if (previewBlobUrl) URL.revokeObjectURL(previewBlobUrl)
            }
          })()
        }
        // Single network download for the sharp full crop: the same bytes are both displayed and saved to Cache Storage.
        // Because this runs strictly after reveal when the person is waiting to see the picture, keep default (main) priority.
        const file = await fetchCropBlob(url, active)
        active.throwIfAborted()
        blobUrl = URL.createObjectURL(file)
        const image = new view!.Image()
        image.src = blobUrl
        await image.decode()
        active.throwIfAborted()
        fullSettled = true
        return stamp({
          kind: "ready",
          quality: "full",
          url: blobUrl,
          file,
          image,
          type: "image/webp",
          revokeUrl: true,
          cacheWrite: { path: url, blob: file },
        }, epoch)
      }
      const image = new view!.Image()
      image.src = url
      await image.decode()
      active.throwIfAborted()
      return stamp({ kind: "ready", quality: "full", url, file: undefined, image, type: "image/webp", revokeUrl: false }, epoch)
    } catch (error) {
      if (blobUrl) URL.revokeObjectURL(blobUrl)
      if (!active.aborted) console.warn("Cannot display landscape", error)
      return stamp({ kind: "failed" }, epoch)
    } finally {
      signal.removeEventListener("abort", abortRun)
      mediaSignal.removeEventListener("abort", abortRun)
    }
  }
  function discard(prepared: PreparedLandscape) {
    if (prepared.kind === "ready" && prepared.revokeUrl) URL.revokeObjectURL(prepared.url)
  }
  function commit(prepared: PreparedLandscape, look: Pick<PersonLook, "theme" | "background">) {
    const epoch = preparedEpoch.get(prepared)
    if (epoch !== undefined && epoch !== mediaEpoch) {
      discard(prepared)
      return
    }
    if (prepared.kind === "ready" && prepared.quality === "preview") {
      // A late preview must never replace a sharp picture or another look.
      if (committedLook !== look || currentQuality !== "none") {
        discard(prepared)
        return
      }
      clearFrost()
      host.style.setProperty("--landscape", 'url("' + prepared.url + '")')
      shown = { url: prepared.image.src, file: prepared.file, type: prepared.type }
      current = prepared.url
      currentRevokable = prepared.revokeUrl
      currentQuality = "preview"
      picture = prepared.image
      if (postPaintReady) {
        if (prepared.cacheWrite) void saveCropCache(view!, prepared.cacheWrite.path, prepared.cacheWrite.blob)
        void frost()
      } else {
        if (prepared.cacheWrite) pendingCacheWrites.set(prepared.cacheWrite.path, prepared.cacheWrite.blob)
        pendingFrost = true
      }
      return
    }
    // A try that failed takes nothing from its own look: neither a picture that is there nor a newer try.
    if (prepared.kind === "failed" && committedLook === look) return
    mediaPending?.abort()
    mediaPending = undefined
    committedLook = look
    if (prepared.kind === "deferred") {
      clearDisplayed()
      if (revealed) {
        pendingRevealReload = false
        reload()
      } else {
        pendingRevealReload = true
      }
      return
    }
    pendingRevealReload = false
    if (prepared.kind !== "ready") {
      clearDisplayed()
      return
    }
    const previous = current
    const previousRevokable = currentRevokable
    clearFrost()
    host.style.setProperty("--landscape", 'url("' + prepared.url + '")')
    shown = { url: prepared.image.src, file: prepared.file, type: prepared.type }
    current = prepared.url
    currentRevokable = prepared.revokeUrl
    currentQuality = "full"
    picture = prepared.image
    if (previous && previousRevokable && previous !== prepared.url) URL.revokeObjectURL(previous)
    if (postPaintReady) {
      if (prepared.cacheWrite) void saveCropCache(view!, prepared.cacheWrite.path, prepared.cacheWrite.blob)
      void frost()
    } else {
      if (prepared.cacheWrite) pendingCacheWrites.set(prepared.cacheWrite.path, prepared.cacheWrite.blob)
      pendingFrost = true
    }
  }
  function reload() {
    if (!committedLook) return
    const target = committedLook
    mediaPending?.abort()
    const controller = new AbortController()
    mediaPending = controller
    void prepare(
      target,
      controller.signal,
      revealed
        ? {
            onPreview: preview => {
              if (controller.signal.aborted || committedLook !== target) discard(preview)
              else commit(preview, target)
            },
          }
        : { cacheOnly: true },
    ).then(prepared => {
      if (controller.signal.aborted || committedLook !== target) { discard(prepared); return }
      if (prepared.kind === "ready" || prepared.kind === "none" || prepared.kind === "deferred") commit(prepared, target)
    })
  }
  function onMediaChange() {
    mediaEpoch += 1
    mediaAbort.abort()
    mediaAbort = new AbortController()
    clearDisplayed()
    reload()
  }
  let customFrost = ""
  const observer = new view.MutationObserver(() => {
    const custom = host.style.getPropertyValue("--glass-frost") + host.style.getPropertyValue("--frost")
    if (custom !== customFrost) {
      customFrost = custom
      if (postPaintReady) void frost()
      else if (picture) pendingFrost = true
    }
  })
  observer.observe(host, { attributes: true, attributeFilter: ["style"] })
  view.addEventListener("resize", resize)
  for (const media of [phone, reduced]) media.addEventListener("change", onMediaChange)
  // A wall that stayed plain or only showed a preview without a line gets its sharp picture when the line is back.
  const onOnline = () => { if (currentQuality !== "full") reload() }
  view.addEventListener("online", onOnline)
  return {
    supported: true,
    takePreparedSync,
    prepare,
    commit,
    onRevealed,
    discard,
    dispose() {
      disposed = true
      pendingRevealReload = false
      pendingCacheWrites.clear()
      mediaEpoch += 1
      mediaAbort.abort()
      mediaPending?.abort()
      cancelPostPaintTimers()
      observer.disconnect()
      view.removeEventListener("resize", resize)
      view.clearTimeout(resized)
      for (const media of [phone, reduced]) media.removeEventListener("change", onMediaChange)
      view.removeEventListener("online", onOnline)
      clearDisplayed()
    },
  }
}

export function mountLandscape(host: HTMLElement) {
  const controller = createLandscape(host)
  if (!controller.supported) return () => {}
  const view = host.ownerDocument.defaultView!
  let pending: AbortController | undefined
  const refresh = () => {
    pending?.abort()
    const abort = new AbortController()
    pending = abort
    const look = { theme: host.dataset.look ?? "" }
    controller.commit({ kind: "none" }, look)
    void controller.prepare(look, abort.signal, {
      onPreview: preview => {
        if (abort.signal.aborted) controller.discard(preview)
        else controller.commit(preview, look)
      },
    }).then(prepared => {
      if (abort.signal.aborted) { controller.discard(prepared); return }
      controller.commit(prepared, look)
    })
  }
  const observer = new view.MutationObserver(() => refresh())
  observer.observe(host, { attributes: true, attributeFilter: ["data-look"] })
  refresh()
  return () => {
    pending?.abort()
    observer.disconnect()
    controller.dispose()
  }
}
