// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// one owner-only preview after a painted document settles.
import type { KernelBrowserFrame, KernelBrowserTab } from "@chariox/kernel-client/kernel-browser"
import { visibleScreenshotSurfaces, type CaptureSurface } from "../screenshot/registry.js"

export async function osBrowserPreview(element: Element, surface: CaptureSurface, documentId: string, valid: () => boolean): Promise<string | null> {
  if (surface.source.kind !== "kernel_browser" || !surface.client) return null
  const source = surface.source, url = element.getAttribute("data-browser-url")
  if (!url) return null
  const current = () => valid() && element.isConnected && element.getAttribute("data-browser-document") === documentId && element.getAttribute("data-browser-url") === url
    && visibleScreenshotSurfaces().some(row => row.element === element && row.surface.client === surface.client && JSON.stringify(row.surface.source) === JSON.stringify(source))
  try {
    const video = element.querySelector<HTMLCanvasElement>("canvas.screenshot-kernel-browser-surface:not([hidden])")
    if (video && video.width > 0 && video.height > 0 && current()) {
      const encoded = video.toDataURL("image/jpeg", 0.8)
      if (encoded.startsWith("data:image/")) return encoded
    }
    // Row 486: a mirrored page is never asked of the kernel for its picture. A kernel screenshot held the kernel's
    // controller for 2-6 s after every mirrored paint (23 of 35 failed in a 20-Tab run) and the next Tab switch waited
    // behind it. Its picture is the one the view already has (a video canvas, or an earlier one), else none.
    if (element.getAttribute("data-paint-mode") === "mirror") return null
    type NativeState = { KernelBrowser?: { result?: { generation?: number; tabs?: KernelBrowserTab[] } } }
    const nativeMatches = (state: NativeState) => { const tab = state.KernelBrowser?.result?.tabs?.find(tab => tab.tab_id === source.tab_id); return state.KernelBrowser?.result?.generation === source.generation && tab?.document_id === documentId && tab.url === url }
    const readState = () => surface.client!.send<NativeState>({ KernelBrowser: { command: { op: "state" } } })
    if (!nativeMatches(await readState()) || !current()) return null
    const reply = await surface.client.send<{ KernelBrowser?: { result?: KernelBrowserFrame } }>({ KernelBrowser: { command: { op: "screenshot", tab_id: source.tab_id, generation: source.generation } } })
    const frame = reply.KernelBrowser?.result
    if (!current() || !frame || frame.tab_id !== source.tab_id || frame.generation !== source.generation
      || !/^image\/(png|jpeg)$/.test(frame.mime_type)) return null
    if (!nativeMatches(await readState()) || !current()) return null
    const bitmap = await createImageBitmap(await (await fetch(`data:${frame.mime_type};base64,${frame.data_base64}`)).blob())
    try {
      if (bitmap.width <= 0 || bitmap.height <= 0) return null
      const canvas = element.ownerDocument.createElement("canvas")
      const scale = Math.min(1, 1920 / bitmap.width, Math.sqrt(2_000_000 / (bitmap.width * bitmap.height)))
      canvas.width = Math.max(1, Math.round(bitmap.width * scale)); canvas.height = Math.max(1, Math.round(bitmap.height * scale))
      const ctx = canvas.getContext("2d")
      if (!ctx) return null
      ctx.drawImage(bitmap, 0, 0, canvas.width, canvas.height)
      return current() ? canvas.toDataURL("image/jpeg", 0.8) : null
    } finally {
      bitmap.close()
    }
  } catch { return null }
}
