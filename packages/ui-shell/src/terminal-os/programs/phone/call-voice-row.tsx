// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Which voice the person's agent has on calls: a live voice model, or speech to text, the agent and the machine's own voice.
import { memo, useEffect, useState } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { callHistoryRequest, readPhoneHistoryResponse } from "@chariox/terminal-domain/phone"
import { LiveVoiceRow } from "../../live-voice-row.js"
import { reportUiError } from "../../ui-error.js"

/** Why the live voice did not talk in the last call of the agent, in the machine's words; null when it did or was not tried. */
function useLastLiveFailure(navigator: Pick<Navigator, "requestKernel">, kernelId: KernelId, openCalls: number): string | null {
  const [failure, setFailure] = useState<string | null>(null)
  useEffect(() => {
    let current = true
    void navigator.requestKernel(kernelId, callHistoryRequest(20)).then(response => {
      const last = readPhoneHistoryResponse(response)
        .filter(call => call.handler.kind === "agent" && call.answered_at_ms !== undefined)
        .reduce<{ readonly started_at_ms: number; readonly voice_fallback?: string } | null>((newest, call) => newest && newest.started_at_ms >= call.started_at_ms ? newest : call, null)
      // Other words say what was missing before the call (a key, the open Vault); the row knows that for now.
      const reason = last?.voice_fallback
      if (current) setFailure(reason?.startsWith("Live voice ") ? reason : null)
    }).catch((error: unknown) => { if (current) reportUiError("call.history", error) })
    return () => { current = false }
  }, [navigator, kernelId, openCalls])
  return failure
}

export const CallVoiceRow = memo(function CallVoiceRow({ navigator, kernelId, machineName, openVault, openCalls }: {
  readonly navigator: Pick<Navigator, "requestKernel">
  readonly kernelId: KernelId
  readonly machineName?: string | null | undefined
  readonly openVault?: (() => void) | undefined
  readonly openCalls: number
}) {
  const failure = useLastLiveFailure(navigator, kernelId, openCalls)
  return <LiveVoiceRow
    scope="call"
    label="Agent voice in calls"
    failureMessage="Couldn’t change the agent’s voice in calls"
    noteAttr="data-call-agent-voice-note"
    unlockAction="unlock-call-voice-vault"
    navigator={navigator}
    kernelId={kernelId}
    machineName={machineName}
    openVault={openVault}
    lastCallFailure={failure}
  />
})
