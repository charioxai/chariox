// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Which voice the person's agent has on calls: a live voice model, or speech to text, the agent and the machine's own voice.
import { memo, useEffect, useMemo, useRef, useState } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { callHistoryRequest, readPhoneHistoryResponse } from "@chariox/terminal-domain/phone"
import { runtimeCardCopy } from "@chariox/kernel-client/runtime-card-copy"
import { ChoiceRow } from "../../choice-row.js"
import { readLiveVoice, saveLiveVoice, type LiveVoiceChoice, type LiveVoiceStatus } from "../../data/live-voice.js"
import { useOptimisticAction } from "../../data/use-action.js"
import { useSpeechStatus } from "../../data/use-speech-status.js"
import { reportUiError } from "../../ui-error.js"

type Mode = LiveVoiceChoice["mode"]
const options: readonly { readonly value: Mode; readonly label: string }[] = [
  { value: "auto", label: "Live" },
  { value: "off", label: "Standard" },
]
const labelOf = (mode: Mode | undefined) => options.find(option => option.value === mode)?.label

// Strictly in-memory per navigator instance (GC'd with navigator, never persisted or shared across sessions).
const lastLiveFailureCache = new WeakMap<object, Map<string, string | null>>()

function readCachedLiveFailure(navigator: object, key: string): string | null {
  return lastLiveFailureCache.get(navigator)?.get(key) ?? null
}

function writeCachedLiveFailure(navigator: object, key: string, value: string | null): void {
  let byKey = lastLiveFailureCache.get(navigator)
  if (!byKey) {
    byKey = new Map()
    lastLiveFailureCache.set(navigator, byKey)
  }
  byKey.set(key, value)
}

/** Why the live voice did not talk in the last call of the agent, in the machine's words; null when it did or was not tried. */
function useLastLiveFailure(navigator: Pick<Navigator, "requestKernel">, kernelId: KernelId, openCalls: number): string | null {
  const cacheKey = `${kernelId}\0${openCalls}`
  const [entry, setEntry] = useState<{ readonly navigator: object; readonly key: string; readonly value: string | null }>(() => ({
    navigator,
    key: cacheKey,
    value: readCachedLiveFailure(navigator, cacheKey),
  }))
  useEffect(() => {
    let current = true
    void navigator.requestKernel(kernelId, callHistoryRequest(20)).then(response => {
      const last = readPhoneHistoryResponse(response)
        .filter(call => call.handler.kind === "agent" && call.answered_at_ms !== undefined)
        .reduce<{ readonly started_at_ms: number; readonly voice_fallback?: string } | null>((newest, call) => newest && newest.started_at_ms >= call.started_at_ms ? newest : call, null)
      // Other words say what was missing before the call (a key, the open Vault); the row knows that for now.
      const reason = last?.voice_fallback
      const resolved = reason?.startsWith("Live voice ") ? reason : null
      writeCachedLiveFailure(navigator, cacheKey, resolved)
      if (current) {
        setEntry(previous => (
          previous.navigator === navigator && previous.key === cacheKey && previous.value === resolved
            ? previous
            : { navigator, key: cacheKey, value: resolved }
        ))
      }
    }).catch((error: unknown) => { if (current) reportUiError("call.history", error) })
    return () => { current = false }
  }, [navigator, kernelId, openCalls, cacheKey])
  return entry.navigator === navigator && entry.key === cacheKey ? entry.value : readCachedLiveFailure(navigator, cacheKey)
}

export const CallVoiceRow = memo(function CallVoiceRow({ navigator, kernelId, machineName, openVault, openCalls }: {
  readonly navigator: Pick<Navigator, "requestKernel">
  readonly kernelId: KernelId
  readonly machineName?: string | null | undefined
  readonly openVault?: (() => void) | undefined
  readonly openCalls: number
}) {
  const source = useMemo(() => ({ status: (id: KernelId) => readLiveVoice(navigator, id) }), [navigator])
  const { status, setStatus, pause, refresh } = useSpeechStatus<LiveVoiceStatus & { readonly model?: never }>(source, kernelId, "voice.status", navigator)
  const failure = useLastLiveFailure(navigator, kernelId, openCalls)
  const [predicted, setPredicted] = useState<Mode | null>(null)
  const alive = useRef(true)
  useEffect(() => { alive.current = true; return () => { alive.current = false } }, [])
  const saved = useRef(status)
  saved.current = status
  const choose = useOptimisticAction<[LiveVoiceChoice], LiveVoiceChoice>("voice.setup", {
    apply: next => {
      pause()
      setPredicted(next.mode)
      return () => { if (alive.current) { setPredicted(null); refresh() } }
    },
    send: next => saveLiveVoice(navigator, kernelId, next),
    onConfirmed: kept => {
      setStatus(previous => previous && { ...previous, choice: kept })
      if (!alive.current) return
      setPredicted(null)
      refresh()
    },
    failureMessage: "Couldn’t change the agent’s voice in calls",
    failureDetails: () => ({ machineName, revertedTo: labelOf(saved.current?.choice?.mode) }),
  })
  const choice = status?.choice
  if (!status || !choice) return null
  const mode = predicted ?? choice.mode
  const locked = status.key === "locked", missing = status.key === "missing"
  const lastCall = status.key === "saved" ? failure : null
  const note = locked ? "Vault locked" : missing ? "no API key" : lastCall?.includes("no API credit") ? "no credit" : undefined
  return <>
    <ChoiceRow
      label="Agent voice in calls"
      value={mode}
      note={mode === "auto" ? note : undefined}
      disabled={false}
      options={options}
      change={next => { if (next !== mode) void choose.run({ ...choice, mode: next as Mode }) }}
    />
    <p className="call-agent-settings-note" data-call-agent-voice-scope>Also used when you talk with an agent.</p>
    {mode === "off" ? null : locked ? <>
      <p className="call-agent-settings-note" data-call-agent-voice-note>Standard is used until the Vault is unlocked.</p>
      {openVault ? <button type="button" className="button-secondary" data-action="unlock-call-voice-vault" onClick={openVault}>{runtimeCardCopy.vault_unlock.phone_unlock}</button> : null}
    </> : missing ? <p className="call-agent-settings-note" data-call-agent-voice-note>Standard is used until your {status.service} API key is saved.</p>
      : lastCall ? <p className="call-agent-settings-note" data-call-agent-voice-note>Last call: {lastCall}</p> : null}
  </>
})
