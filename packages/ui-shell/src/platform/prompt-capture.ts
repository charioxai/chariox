// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { CaptureDeps, mountScreenshotCapture, startScreenshotCapture } from "../screenshot/overlay.js"
import type { openScreenshotEditor } from "../screenshot/editor/dialog.js"
import type { originalImage, ScreenshotVersion } from "../screenshot/editor/version.js"
import { screenshotCancelGeneration, subscribeScreenshotCancel } from "../screenshot/cancel-state.js"

type OverlayModule = typeof import("../screenshot/overlay.js")
let overlayModule: OverlayModule | null = null
let overlayLoading: Promise<OverlayModule> | null = null
let pendingStart: { readonly event: Event; readonly generation: number } | null = null

subscribeScreenshotCancel(() => { pendingStart = null })

/** Loads the region capture overlay chunk after first paint (called by mount and idle prefetch). */
export const loadScreenshotCapture = (): Promise<OverlayModule> =>
  overlayLoading ??= import("../screenshot/overlay.js").then(module => { overlayModule = module; return module }, error => { overlayLoading = null; throw error })

export type PromptCaptureHost = {
  readonly mount: typeof mountScreenshotCapture
  readonly start: typeof startScreenshotCapture
  readonly edit: typeof openScreenshotEditor
  readonly original: (...args: Parameters<typeof originalImage>) => ScreenshotVersion | Promise<ScreenshotVersion>
}

/** The same product capture overlay and picture editor used by the classic Prompt bar; both load after the first paint. */
export const promptCaptureHost: PromptCaptureHost = {
  mount(deps: CaptureDeps) {
    let disposed = false
    let unmount: (() => void) | undefined
    const attach = (module: OverlayModule) => {
      if (disposed) return
      unmount = module.mountScreenshotCapture(deps)
      if (pendingStart) {
        const queued = pendingStart
        pendingStart = null
        if (queued.generation === screenshotCancelGeneration()) module.startScreenshotCapture(queued.event)
      }
    }
    if (overlayModule) attach(overlayModule)
    else void loadScreenshotCapture().then(attach, () => {})
    return () => {
      disposed = true
      pendingStart = null
      unmount?.()
    }
  },
  start(event: Event) {
    if (!event.isTrusted) return false
    if (overlayModule) return overlayModule.startScreenshotCapture(event)
    pendingStart = { event, generation: screenshotCancelGeneration() }
    void loadScreenshotCapture().catch(() => {})
    return true
  },
  edit: (...args) => import("../screenshot/editor/dialog.js").then(({ openScreenshotEditor }) => openScreenshotEditor(...args)),
  original: (...args) => import("../screenshot/editor/version.js").then(({ originalImage }) => originalImage(...args)),
}
