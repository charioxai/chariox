// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { DictationServiceError, type DictationCalls, type DictationStatus } from "./kernel-dictation.js"

export type DictationModelView =
  | { readonly kind: "checking" }
  | { readonly kind: "ask"; readonly sizeBytes: number }
  | { readonly kind: "downloading"; readonly percent: number }
  | { readonly kind: "ready" }
  | { readonly kind: "failed"; readonly reason: string }

const pollMs = 500

export function viewOfStatus(status: DictationStatus): DictationModelView {
  if (status.service !== "local") return { kind: "ready" }
  switch (status.model.state) {
    case "notDownloaded": return { kind: "ask", sizeBytes: status.modelSizeBytes }
    case "downloading": return { kind: "downloading", percent: Math.min(100, Math.floor(status.model.receivedBytes * 100 / Math.max(1, status.model.totalBytes))) }
    case "ready": return { kind: "ready" }
    case "failed": return { kind: "failed", reason: status.model.reason }
  }
}

/**
 * Reports the kernel's model state to the first-use dialog and keeps polling while it downloads.
 * `agree` starts the download; call it only from the person's explicit choice.
 */
export function followDictationModel(options: {
  readonly calls: Pick<DictationCalls, "status" | "downloadModel">
  readonly onView: (view: DictationModelView) => void
  readonly onError: (error: DictationServiceError) => void
  readonly schedule?: (run: () => void, ms: number) => () => void
}): { readonly agree: () => void; readonly stop: () => void } {
  const { calls } = options
  const schedule = options.schedule ?? ((run, ms) => { const timer = setTimeout(run, ms); return () => clearTimeout(timer) })
  let stopped = false
  let cancel: (() => void) | null = null
  const show = (status: DictationStatus) => {
    if (stopped) return
    const view = viewOfStatus(status)
    options.onView(view)
    if (view.kind === "downloading") cancel = schedule(poll, pollMs)
  }
  const failed = (error: unknown) => { if (!stopped) options.onError(error instanceof DictationServiceError ? error : new DictationServiceError("kernelUnreachable", String(error))) }
  const poll = () => { cancel = null; void calls.status().then(show, failed) }
  options.onView({ kind: "checking" })
  poll()
  return {
    agree: () => { if (!stopped) void calls.downloadModel().then(show, failed) },
    stop: () => { stopped = true; cancel?.() },
  }
}
