// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useMemo, useState } from "react"
import type { CallSnapshot, CallTranscriptLine, KernelPhoneClient } from "@chariox/terminal-domain"
import { reportBackgroundReadError } from "../ui-error.js"

type Lines = readonly CallTranscriptLine[]
const empty: Lines = []

// The initial read can finish after several live lines. A final line replaces a partial with the same sequence.
// A live call shows speech only; the text of an ended call also shows what the person told the agent, and its notes.
function mergeLines(older: Lines, newer: Lines, speechOnly: boolean): Lines {
  const spoken = new Map<number, CallTranscriptLine>()
  for (const lines of [older, newer]) {
    for (const line of lines) {
      if (speechOnly && line.speaker !== "caller" && line.speaker !== "agent") continue
      if (line.final || !spoken.get(line.seq)?.final) spoken.set(line.seq, line)
    }
  }
  return [...spoken.values()].sort((a, b) => a.seq - b.seq)
}

const mergeSpeech = (older: Lines, newer: Lines) => mergeLines(older, newer, true)
const mergeAll = (older: Lines, newer: Lines) => mergeLines(older, newer, false)

export function useCallTranscript(client: KernelPhoneClient | null, call: CallSnapshot | null): Lines {
  const callId = call?.call_id
  const active = call?.state === "active"
  const [live, setLive] = useState<{ client: KernelPhoneClient; callId: string; lines: Lines } | null>(null)
  useEffect(() => {
    if (!client || !callId) {
      setLive(null)
      return
    }
    let closed = false
    const update = (incoming: Lines, history = false) => {
      if (closed) return
      setLive(previous => {
        const lines = previous?.client === client && previous.callId === callId ? previous.lines : empty
        return { client, callId, lines: history ? mergeSpeech(incoming, lines) : mergeSpeech(lines, incoming) }
      })
    }
    const stop = client.onEvent(event => {
      if (event.kind === "call_transcript" && event.call_id === callId) update([event.line])
    })
    if (active) void client.readCall(callId).then(result => {
      if (result.detail.call.call_id === callId) update(result.detail.lines, true)
    }, error => {
      if (!closed) reportBackgroundReadError("phone.transcript", error)
    })
    return () => { closed = true; stop() }
  }, [client, callId, active])

  const lines = live?.client === client && live.callId === callId ? live.lines : empty
  return useMemo(() => mergeSpeech(call?.lines ?? empty, lines), [call?.lines, lines])
}

export interface RecentCallDetail {
  readonly call: CallSnapshot | null
  readonly lines: Lines
  readonly loaded: boolean
  /** The call was deleted, before or while its page was open. */
  readonly gone: boolean
}

/** One ended call with its text; `entry` is what the list already has of it. It is read again when the phone's count of deletions or its Vault changes. */
export function useRecentCallDetail(client: KernelPhoneClient | null, callId: string | null, entry: CallSnapshot | null, deletedCalls = 0, textsLocked = false): RecentCallDetail {
  const [fetched, setFetched] = useState<{
    readonly client: KernelPhoneClient
    readonly callId: string
    readonly call: CallSnapshot
    readonly lines: Lines
  } | null>(null)
  const [goneCall, setGoneCall] = useState<string | null>(null)

  useEffect(() => {
    if (!client || !callId) {
      setFetched(null)
      setGoneCall(null)
      return
    }
    let closed = false
    let attempt = 0
    const load = () => {
      const current = ++attempt
      void client.readCall(callId).then(
        result => {
          if (closed || current !== attempt) return
          const detail = result?.detail
          if (detail?.call?.call_id !== callId) return
          const nextLines = Array.isArray(detail.lines) ? mergeAll(empty, detail.lines) : empty
          setFetched({ client, callId, call: detail.call, lines: nextLines })
        },
        error => {
          if (closed || current !== attempt) return
          if ((error as { code?: unknown } | null)?.code === "call_not_found") setGoneCall(callId)
          else reportBackgroundReadError("phone.callDetail", error)
        },
      )
    }
    const stop = client.onEvent(event => {
      if (event.kind === "resync") load()
    })
    load()
    return () => { closed = true; stop() }
  }, [client, callId, deletedCalls, textsLocked])

  const matched = fetched !== null && fetched.client === client && fetched.callId === callId
  const call = matched ? fetched.call : entry
  const lines = useMemo(
    () => mergeAll(entry?.lines ?? empty, matched ? fetched.lines : empty),
    [entry?.lines, matched, fetched],
  )
  return { call, lines, loaded: matched, gone: callId !== null && goneCall === callId }
}
