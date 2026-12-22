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

/** The wallpaper on screen, with its file when that is not at the URL. A region capture embeds it, and refuses every other image background. */
export type ShownLandscape = { readonly url: string; readonly file: Blob | undefined }
let shown: ShownLandscape | undefined
export const shownLandscape = () => shown

export function mountLandscape(host: HTMLElement) {
  const view = host.ownerDocument.defaultView
  if (!view?.matchMedia || !view.Image.prototype.decode) return () => {}
  const phone = view.matchMedia(phoneMediaQuery)
  const reduced = view.matchMedia("(prefers-reduced-transparency: reduce)")
  let pending: AbortController | undefined
  let current: string | undefined
  function clear() {
    pending?.abort()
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
        shown = { url: image.src, file }
        if (current) URL.revokeObjectURL(current)
        current = url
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
  const observer = new view.MutationObserver(update)
  observer.observe(host, { attributes: true, attributeFilter: ["data-look"] })
  for (const media of [phone, reduced]) media.addEventListener("change", update)
  view.addEventListener("online", update)
  update()
  return () => {
    observer.disconnect()
    for (const media of [phone, reduced]) media.removeEventListener("change", update)
    view.removeEventListener("online", update)
    clear()
  }
}
