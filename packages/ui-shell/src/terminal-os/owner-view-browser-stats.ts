// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 652: what this viewer delivers for each Room Browser pane it shows, read only by the owner view while an agent watches.
// It counts the viewer's own display timing events; it measures nothing new and never touches input.
import { composedFrame } from "../kernel-browser/composed-frame.js"
import { lastBrowserPictureOfDocument } from "../kernel-browser/last-picture.js"
import type { LinkCarrier } from "./link-developer-tool.js"

export type OwnerViewPath = LinkCarrier["carrier"]
export interface OwnerViewPaneStats {
  readonly tab_id: string
  readonly mode: string
  readonly received_fps: number
  readonly painted_fps: number
  readonly region_painted_fps: number
  readonly dropped_fps: number
  readonly still_updates_fps: number
  readonly input_to_paint_ms?: { readonly p50: number; readonly max: number; readonly count: number }
  readonly totals: { readonly received: number; readonly painted: number; readonly dropped: number; readonly still_updates: number }
}
export interface OwnerViewBrowserStats {
  readonly viewer: { readonly kind: "owner_tab" | "headless"; readonly device_pixel_ratio: number }
  readonly window_ms: number
  readonly panes: readonly OwnerViewPaneStats[]
}
export interface OwnerViewSnapshot { readonly tab_id: string; readonly source: "viewer_canvas" | "document_picture" | "region_video"; readonly jpeg_base64: string }

type Count = { received: number; painted: number; region: number; dropped: number; still: number }
type Pane = { window: Count; totals: Count; inputAt: number | null; latencies: number[] }
const paneSelector = "[data-browser-tab]"
const maxPanes = 32
const label = /^[A-Za-z0-9._:-]{1,64}$/
const snapshotBytes = 512 * 1024
const zero = (): Count => ({ received: 0, painted: 0, region: 0, dropped: 0, still: 0 })
const round = (value: number) => Math.round(value * 10) / 10
// A mirrored page's frame is another realm: its elements fail `instanceof Element` here.
const elementOf = (target: unknown): Element | null =>
  target !== null && typeof target === "object" && typeof (target as Element).closest === "function" ? target as Element : null

/** Counts per pane from the moment an agent watches; `sample` reports the rates since the previous sample. */
export function ownerViewBrowserStats(document: Document, now: () => number = () => performance.now()) {
  const view = document.defaultView
  const panes = new Map<string, Pane>()
  const listened = new Set<Document>()
  let since = now()
  let last: OwnerViewBrowserStats | null = null
  const pane = (tab: string): Pane | null => {
    if (!label.test(tab)) return null
    let found = panes.get(tab)
    if (!found && panes.size < maxPanes) panes.set(tab, found = { window: zero(), totals: zero(), inputAt: null, latencies: [] })
    return found ?? null
  }
  const shown = () => [...document.querySelectorAll<HTMLElement>(paneSelector)].filter(element => element.isConnected && element.getClientRects().length > 0)
  // A region driver canvas is detached: its event reaches the document, not a pane. It belongs to the one mirrored pane shown, if there is one.
  const tabOf = (event: Event): string | null => {
    const element = elementOf(event.target)?.closest<HTMLElement>(paneSelector)
    if (element) return element.dataset.browserTab ?? null
    let mirrored: HTMLElement | null = null
    for (const candidate of document.querySelectorAll<HTMLElement>(`${paneSelector}[data-paint-mode="mirror"]`)) {
      if (!candidate.isConnected || candidate.getClientRects().length === 0) continue
      if (mirrored) return null
      mirrored = candidate
    }
    return mirrored?.dataset.browserTab ?? null
  }
  const painted = (entry: Pane) => {
    if (entry.inputAt === null) return
    const waited = now() - entry.inputAt
    entry.inputAt = null
    if (waited >= 0 && waited < 5000) entry.latencies.push(waited)
  }
  const bump = (entry: Pane, key: keyof Count) => { entry.window[key]++; entry.totals[key]++ }
  // A video pane: client_receive per frame received, client_present per frame drawn. A region video (detached driver): client_decode per
  // frame received, client_present when written to its track, client_region_present when the page presented it, the painted one.
  const onTiming = (event: Event) => {
    const detail = (event as CustomEvent<{ stage?: unknown; detached?: unknown }>).detail
    const stage = detail?.stage, region = detail?.detached === 1
    const tab = tabOf(event)
    const entry = tab ? pane(tab) : null
    if (!entry) return
    if (stage === (region ? "client_decode" : "client_receive")) bump(entry, "received")
    else if (stage === "client_present" && !region) { bump(entry, "painted"); painted(entry) }
    else if (stage === "client_region_present") { bump(entry, "painted"); bump(entry, "region"); painted(entry) }
    else if (stage === "client_present_drop") bump(entry, "dropped")
  }
  const onPainted = (event: Event) => {
    const tab = tabOf(event)
    const entry = tab ? pane(tab) : null
    if (entry) { bump(entry, "still"); painted(entry) }
  }
  // The owner's own pointer and key input on a pane starts an input-to-paint measurement. The view only listens.
  const onInput = (event: Event) => {
    const target = elementOf(event.target)
    const host = target ? target.closest<HTMLElement>(paneSelector) ?? frameHost(target) : null
    const entry = host?.dataset.browserTab ? pane(host.dataset.browserTab) : null
    if (entry && entry.inputAt === null) entry.inputAt = now()
  }
  const frameHost = (target: Element): HTMLElement | null => {
    const frame = target.ownerDocument.defaultView?.frameElement
    return elementOf(frame)?.closest<HTMLElement>(paneSelector) ?? null
  }
  const listen = (doc: Document) => {
    if (listened.has(doc)) return
    listened.add(doc)
    doc.addEventListener("pointerdown", onInput, { capture: true, passive: true })
    doc.addEventListener("keydown", onInput, { capture: true, passive: true })
  }
  listen(document)
  document.addEventListener("chariox:browser-display-timing", onTiming, { capture: true })
  document.addEventListener("chariox:browser-painted", onPainted, { capture: true })
  // A mirrored page is a frame of its own: its input does not reach this document.
  const listenFrames = (visible: readonly HTMLElement[]) => {
    for (const element of visible) for (const frame of element.querySelectorAll("iframe")) {
      try { if (frame.contentDocument) listen(frame.contentDocument) } catch { /* another origin: no input-to-paint for it */ }
    }
  }

  return {
    /** The rates since the previous sample. Kernels asking within the same second share one sample. */
    sample(): OwnerViewBrowserStats {
      const at = now()
      if (last && at - since < 900) return last
      const visible = shown()
      listenFrames(visible)
      const seconds = Math.max(0.001, (at - since) / 1000)
      since = at
      const modes = new Map(visible.map(element => [element.dataset.browserTab ?? "", element.dataset.paintMode ?? "loading"]))
      for (const tab of modes.keys()) pane(tab)
      const result: OwnerViewPaneStats[] = []
      for (const [tab, entry] of panes) {
        const mode = modes.get(tab)
        const { window } = entry
        if (mode === undefined && Object.values(window).every(count => count === 0)) continue
        const sorted = entry.latencies.sort((left, right) => left - right)
        result.push({
          tab_id: tab, mode: label.test(mode ?? "") ? mode! : "hidden",
          received_fps: round(window.received / seconds), painted_fps: round(window.painted / seconds), region_painted_fps: round(window.region / seconds),
          dropped_fps: round(window.dropped / seconds), still_updates_fps: round(window.still / seconds),
          ...(sorted.length > 0 ? { input_to_paint_ms: { p50: round(sorted[Math.floor((sorted.length - 1) / 2)]!), max: round(sorted.at(-1)!), count: sorted.length } } : {}),
          totals: { received: entry.totals.received, painted: entry.totals.painted, dropped: entry.totals.dropped, still_updates: entry.totals.still },
        })
        entry.window = zero(); entry.latencies = []
      }
      return last = {
        viewer: { kind: /HeadlessChrome/.test(view?.navigator.userAgent ?? "") ? "headless" : "owner_tab", device_pixel_ratio: round(view?.devicePixelRatio ?? 1) || 1 },
        window_ms: Math.round(seconds * 1000), panes: result,
      }
    },
    stop() {
      document.removeEventListener("chariox:browser-display-timing", onTiming, { capture: true })
      document.removeEventListener("chariox:browser-painted", onPainted, { capture: true })
      for (const doc of listened) {
        doc.removeEventListener("pointerdown", onInput, { capture: true })
        doc.removeEventListener("keydown", onInput, { capture: true })
      }
      listened.clear()
    },
  }
}

/**
 * One picture of the largest pane shown: its video canvas; for a mirrored page, the page picture the viewer holds with the region videos
 * it presents drawn at their places over it (`region_video`; without a held picture the page around them stays dark).
 */
export async function ownerViewSnapshot(document: Document): Promise<OwnerViewSnapshot | null> {
  const shown: { element: HTMLElement; box: DOMRect; area: number }[] = []
  for (const element of document.querySelectorAll<HTMLElement>(paneSelector)) {
    if (!element.isConnected) continue
    const box = element.getBoundingClientRect()
    const area = box.width * box.height
    if (area > 0) shown.push({ element, box, area })
  }
  shown.sort((left, right) => right.area - left.area)
  for (const { element, box } of shown) {
    const tab = element.dataset.browserTab ?? ""
    if (!label.test(tab)) continue
    // A video pane: the frame its display's compositor presents (the canvas alone is the repair overlay, cleared during playback).
    const canvas = element.querySelector<HTMLCanvasElement>("canvas.screenshot-kernel-browser-surface")
    const draw = canvas ? composedFrame(canvas) : null
    if (canvas && draw && element.dataset.paintMode === "video" && canvas.width > 0) {
      const composed = document.createElement("canvas")
      composed.width = canvas.width; composed.height = canvas.height
      const context = composed.getContext("2d")
      if (context) {
        draw(context)
        const jpeg = await asJpeg(document, composed)
        if (jpeg) return { tab_id: tab, source: "viewer_canvas", jpeg_base64: jpeg }
      }
    }
    const { browserDocument, browserUrl } = element.dataset
    const picture = browserDocument && browserUrl ? lastBrowserPictureOfDocument(tab, browserDocument, browserUrl) : null
    let background: ImageBitmap | null = null
    try { if (picture) background = await createImageBitmap(await (await fetch(picture)).blob()) } catch { background = null }
    const regions = ownerViewRegionVideos(element)
    if (!background && regions.length === 0) continue
    const scale = Math.min(element.ownerDocument.defaultView?.devicePixelRatio ?? 1, 2)
    const picture2d = document.createElement("canvas")
    picture2d.width = Math.max(1, Math.round(box.width * scale)); picture2d.height = Math.max(1, Math.round(box.height * scale))
    const context = picture2d.getContext("2d")
    if (!context) { background?.close(); continue }
    context.fillStyle = "#000"; context.fillRect(0, 0, picture2d.width, picture2d.height)
    if (background) { context.drawImage(background, 0, 0, picture2d.width, picture2d.height); background.close() }
    for (const { video, rect } of regions) context.drawImage(video, (rect.x - box.x) * scale, (rect.y - box.y) * scale, rect.width * scale, rect.height * scale)
    const jpeg = await asJpeg(document, picture2d)
    if (jpeg) return { tab_id: tab, source: regions.length > 0 ? "region_video" : "document_picture", jpeg_base64: jpeg }
  }
  return null
}

/**
 * The region videos a mirrored pane presents, with their places in the pane's document: in the mirror frame's tree, in open shadow
 * roots (an opaque element hosts its video there) and in nested same-origin frames (an iframe surface), at any depth. A frame of
 * another origin is skipped.
 */
type Place = { readonly x: number; readonly y: number; readonly width: number; readonly height: number }
export function ownerViewRegionVideos(pane: Element): { video: HTMLVideoElement; rect: Place }[] {
  const found: { video: HTMLVideoElement; rect: Place }[] = []
  const walk = (root: ParentNode, x: number, y: number, depth: number) => {
    if (depth > 8) return
    for (const element of root.querySelectorAll("*")) {
      if (element.localName === "video") {
        const video = element as HTMLVideoElement, rect = video.getBoundingClientRect()
        if (video.videoWidth > 0 && rect.width > 0 && rect.height > 0) found.push({ video, rect: { x: x + rect.x, y: y + rect.y, width: rect.width, height: rect.height } })
      } else if (element.localName === "iframe") {
        const frame = element as HTMLIFrameElement
        let inner: Document | null = null
        try { inner = frame.contentDocument } catch { inner = null }
        if (inner) {
          // The frame's document starts at its content box: inside its border and its padding.
          const offset = frame.getBoundingClientRect(), style = frame.ownerDocument.defaultView?.getComputedStyle(frame)
          const pad = (value: string | undefined) => Number.parseFloat(value ?? "") || 0
          walk(inner, x + offset.x + frame.clientLeft + pad(style?.paddingLeft), y + offset.y + frame.clientTop + pad(style?.paddingTop), depth + 1)
        }
      }
      if (element.shadowRoot) walk(element.shadowRoot, x, y, depth + 1)
    }
  }
  walk(pane, 0, 0, 0)
  return found
}

/** Which agents' picture requests this tab has delivered. A request stays open until a publication carrying its picture succeeds. */
export function ownerViewPictureRequests() {
  const delivered = new Map<string, number>(), capturing = new Set<string>()
  return {
    due: (kernel: string, wanted: number | null) => wanted !== null && wanted > (delivered.get(kernel) ?? 0) && !capturing.has(kernel),
    begin: (kernel: string) => { capturing.add(kernel) },
    end: (kernel: string) => { capturing.delete(kernel) },
    delivered: (kernel: string, request: number) => { delivered.set(kernel, Math.max(request, delivered.get(kernel) ?? 0)) },
  }
}

async function asJpeg(document: Document, source: HTMLCanvasElement | ImageBitmap): Promise<string | null> {
  const scale = Math.min(1, 1920 / source.width, Math.sqrt(2_000_000 / (source.width * source.height)))
  const canvas = document.createElement("canvas")
  canvas.width = Math.max(1, Math.round(source.width * scale)); canvas.height = Math.max(1, Math.round(source.height * scale))
  const context = canvas.getContext("2d")
  if (!context) return null
  context.drawImage(source, 0, 0, canvas.width, canvas.height)
  for (const quality of [0.8, 0.6, 0.4]) {
    const url = canvas.toDataURL("image/jpeg", quality)
    const data = url.slice(url.indexOf(",") + 1)
    if (url.startsWith("data:image/jpeg;base64,") && data.length * 3 / 4 <= snapshotBytes) return data
  }
  return null
}
