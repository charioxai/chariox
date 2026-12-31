// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useRef, useState } from "react"
import type { KernelId } from "@chariox/terminal-domain"
import { reportUiError } from "../ui-error.js"
import { usePanelVisibility } from "../panel-visibility.js"
import { pollDone, pollWhileVisible } from "../visible-poll.js"

const DOWNLOADING_POLL_MS = 500
const IDLE_POLL_MS = 1_000

type SpeechStatusShape = {
  readonly model?: { readonly state: string }
  readonly better?: { readonly model?: { readonly state: string } } | null
}

const isDownloading = (status: SpeechStatusShape): boolean =>
  status.model?.state === "downloading" || status.better?.model?.state === "downloading"

// Neither speech service has a settings feed. Keep the selected machine current at main's
// cadence (500 ms while a speech model downloads, 1 s otherwise) while the panel is visible,
// and stop polling whenever the panel or page is not seen.
export function useSpeechStatus<T extends SpeechStatusShape>(
  source: { status(kernelId: KernelId): Promise<T> },
  kernelId: KernelId,
  operation: "dictation.status" | "voice.status",
) {
  const [status, setStatus] = useState<T | null>(null)
  const [unreadable, setUnreadable] = useState(false)
  const [revision, setRevision] = useState(0)
  const generation = useRef(0)
  const visibility = usePanelVisibility()

  useEffect(() => {
    const current = ++generation.current
    let intervalMs = IDLE_POLL_MS
    const stop = pollWhileVisible(async () => {
      if (current !== generation.current) return pollDone
      try {
        const next = await source.status(kernelId)
        if (current !== generation.current) return pollDone
        intervalMs = isDownloading(next) ? DOWNLOADING_POLL_MS : IDLE_POLL_MS
        setStatus(previous => JSON.stringify(previous) === JSON.stringify(next) ? previous : next)
        setUnreadable(false)
      } catch (error) {
        if (current !== generation.current) return pollDone
        intervalMs = IDLE_POLL_MS
        reportUiError(operation, error)
        setUnreadable(true)
        throw error
      }
    }, { get intervalMs() { return intervalMs }, visibility })
    return () => { ++generation.current; stop() }
  }, [source, kernelId, operation, revision, visibility])

  // Invalidate outstanding reads synchronously, before React paints a choice.
  const pause = () => { ++generation.current }
  const refresh = () => setRevision(value => value + 1)
  return { status, unreadable, setStatus, pause, refresh }
}
