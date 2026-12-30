// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useRef, useState } from "react"
import type { KernelId } from "@chariox/terminal-domain"
import { reportUiError } from "../ui-error.js"
import { pollDone, pollWhileVisible } from "../visible-poll.js"

// Neither speech service has a settings feed. Keep the selected machine current
// while Voice is open, including changes made from another client.
export function useSpeechStatus<T extends { readonly model?: { readonly state: string } }>(
  source: { status(kernelId: KernelId): Promise<T> },
  kernelId: KernelId,
  operation: "dictation.status" | "voice.status",
) {
  const [status, setStatus] = useState<T | null>(null)
  const [unreadable, setUnreadable] = useState(false)
  const [unsupported, setUnsupported] = useState(false)
  const [revision, setRevision] = useState(0)
  const generation = useRef(0)

  useEffect(() => {
    const current = ++generation.current
    let intervalMs = 1000
    const stop = pollWhileVisible(async () => {
      if (current !== generation.current) return pollDone
      try {
        const next = await source.status(kernelId)
        if (current !== generation.current) return pollDone
        intervalMs = next.model?.state === "downloading" ? 500 : 1000
        setStatus(previous => JSON.stringify(previous) === JSON.stringify(next) ? previous : next)
        setUnreadable(false)
        setUnsupported(false)
      } catch (error) {
        if (current !== generation.current) return pollDone
        const outdated = (error as { readonly failure?: unknown } | null)?.failure === "kernelOutdated"
        reportUiError(operation, error)
        setUnsupported(outdated)
        setUnreadable(true)
        if (outdated) return pollDone
        throw error
      }
    }, { get intervalMs() { return intervalMs } })
    return () => { ++generation.current; stop() }
  }, [source, kernelId, operation, revision])

  // Invalidate outstanding reads synchronously, before React paints a choice.
  const pause = () => { ++generation.current }
  const refresh = () => setRevision(value => value + 1)
  return { status, unreadable, unsupported, setStatus, pause, refresh }
}
