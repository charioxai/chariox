// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { phoneMediaQuery } from "@chariox/terminal-os-model"
import { landscapeAssets } from "./landscape-assets.js"

declare const __CHARIOX_LANDSCAPE_BASE__: string
const base = typeof __CHARIOX_LANDSCAPE_BASE__ === "string" ? __CHARIOX_LANDSCAPE_BASE__ : "/assets/landscapes/"

// Original is in the public shell cache. Keep selected crops available offline
// even when the first selection preceded service worker activation.
async function selectedCrop(path: string, signal: AbortSignal): Promise<Blob> {
  let cache: Cache | undefined
  try {
    cache = await window.caches?.open("chariox-landscapes-v1")
    const hit = await cache?.match(path)
    if (hit) return await hit.blob()
  } catch (error) {
    console.warn("Landscape storage unavailable", error)
  }
  signal.throwIfAborted()
  const response = await fetch(path, { credentials: "omit", redirect: "error", signal })
  if (!response.ok || !response.headers.get("content-type")?.startsWith("image/webp")) {
    throw new Error("Cannot load landscape " + path)
  }
  const blob = await response.blob()
  if (cache) void cache.put(path, new Response(blob)).catch(error => console.warn("Cannot save landscape", error))
  return blob
}

/** The wallpaper on screen, with its file when that is not at the URL. A region capture embeds it and its frosted copy, and refuses every other image background. */
export type ShownLandscape = { readonly url: string; readonly file: Blob | undefined; readonly type: "image/webp" | "image/png" }
let shown: ShownLandscape | undefined
let frosted: ShownLandscape | undefined
export const shownLandscapes = () => [shown, frosted].filter(picture => picture !== undefined)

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

export function mountLandscape(host: HTMLElement) {
  const view = host.ownerDocument.defaultView
  if (!view?.matchMedia || !view.Image.prototype.decode) return () => {}
  const phone = view.matchMedia(phoneMediaQuery)
  const reduced = view.matchMedia("(prefers-reduced-transparency: reduce)")
  let pending: AbortController | undefined
  let current: string | undefined
  let picture: HTMLImageElement | undefined
  let frostOf = ""
  let resized: number | undefined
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
      const copy = new Image()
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
    view!.clearTimeout(resized)
    resized = view!.setTimeout(() => void frost(), 200)
  }
  function clear() {
    pending?.abort()
    picture = undefined
    clearFrost()
    host.style.removeProperty("--landscape")
    shown = undefined
    if (current) URL.revokeObjectURL(current)
    current = undefined
  }
  function update() {
    clear()
    const assets = landscapeAssets(host.dataset.look ?? "", phone.matches)
    if (!assets || reduced.matches) return
    pending = new AbortController()
    const { signal } = pending
    async function show(name: string, cached: boolean) {
      let url: string | undefined
      try {
        const file = cached ? await selectedCrop(base + name, signal) : undefined
        url = file ? URL.createObjectURL(file) : base + name
        signal.throwIfAborted()
        const image = new Image()
        image.src = url
        await image.decode()
        signal.throwIfAborted()
        host.style.setProperty("--landscape", 'url("' + url + '")')
        shown = { url: image.src, file, type: "image/webp" }
        if (current) URL.revokeObjectURL(current)
        current = url
        picture = image
        void frost()
      } catch (error) {
        if (url) URL.revokeObjectURL(url)
        // Keep the preview or theme colour until connectivity returns.
        if (!signal.aborted) console.warn("Cannot display landscape", error)
      }
    }
    const { preview, full } = assets
    if (preview) void show(preview, true).then(() => { if (!signal.aborted) void show(full, true) })
    else void show(full, false)
  }
  let customFrost = ""
  const observer = new view.MutationObserver(changes => {
    const custom = host.style.getPropertyValue("--glass-frost") + host.style.getPropertyValue("--frost")
    if (changes.some(change => change.attributeName === "data-look")) update()
    else if (custom !== customFrost) void frost()
    customFrost = custom
  })
  observer.observe(host, { attributes: true, attributeFilter: ["data-look", "style"] })
  view.addEventListener("resize", resize)
  for (const media of [phone, reduced]) media.addEventListener("change", update)
  view.addEventListener("online", update)
  update()
  return () => {
    observer.disconnect()
    view.removeEventListener("resize", resize)
    view.clearTimeout(resized)
    for (const media of [phone, reduced]) media.removeEventListener("change", update)
    view.removeEventListener("online", update)
    clear()
  }
}
