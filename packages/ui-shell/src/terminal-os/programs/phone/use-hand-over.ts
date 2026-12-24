// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useRef, useState } from "react"
import type { PhoneActionOutcome } from "@chariox/terminal-domain"
import { reportUiError } from "../../ui-error.js"

type HandOver = () => Promise<PhoneActionOutcome>

/**
 * The agent takes seconds to start: meanwhile the person talks, mutes and hangs up as before.
 * The wait belongs to its call: another call in those seconds neither shows it nor waits for it, and hears nothing of
 * how it ended (`stillShown`).
 */
export function useHandOver(callId: string | null, perform: (handOver: HandOver, stillShown: () => boolean) => Promise<void>) {
  const shown = useRef(callId)
  useEffect(() => { shown.current = callId }, [callId])
  const running = useRef(new Set<string>())
  const [connecting, setConnecting] = useState<readonly string[]>([])
  return {
    busy: callId !== null && connecting.includes(callId),
    run: async (handOver: HandOver): Promise<boolean> => {
      if (callId === null || running.current.has(callId)) return false
      running.current.add(callId)
      setConnecting([...running.current])
      try {
        await perform(handOver, () => shown.current === callId)
        return true
      } catch (error) {
        reportUiError("phone.hand-over", error)
        return false
      } finally {
        running.current.delete(callId)
        setConnecting([...running.current])
      }
    },
  }
}
