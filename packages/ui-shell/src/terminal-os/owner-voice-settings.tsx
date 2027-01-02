// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The person's own voice on calls from their number (Settings -> Voice), off until they record it.
import { memo, useEffect, useRef, useState } from "react"
import { DictationRecorderError, type DictationRecorder, type DictationRecording, type OutlineKernel } from "@chariox/terminal-domain"
import { dictationMessage } from "@chariox/terminal-domain/dictation"
import { VoiceServiceError, type KernelVoice, type VoiceStatus } from "@chariox/terminal-domain/voice"

import { useHeadStyle } from "./head-style.js"
import { Icon } from "./icon.js"
import { reportUiError } from "./ui-error.js"

export const ownerVoiceSettingsStyles = `
.terminal-os [data-owner-voice] [data-action="record-owner-voice"] { min-width: 17ch; justify-content: center; }
`

/** The machine needs 20 s of speech; pauses do not count. */
const ENOUGH_SECONDS = 30
const LIMIT_SECONDS = 90

function plainFailure(error: unknown): string {
  if (error instanceof DictationRecorderError) return error.failure === "aborted" || error.failure === "modelNeeded" ? "The recording stopped. Try again." : dictationMessage(error.failure)
  if (error instanceof VoiceServiceError) {
    switch (error.failure) {
      case "ownVoiceTooShort": return "Too little speech was heard. Try again and keep talking for the whole time."
      case "ownVoiceUnclear": return "That did not sound like one person all the way. Try again alone, in a quiet place."
      case "kernelUnreachable": return "This machine did not answer. Check its connection and try again."
      case "kernelOutdated": return "Update this machine to use this."
    }
  }
  return "That did not work. Please try again."
}

export const OwnerVoiceSettings = memo(function OwnerVoiceSettings({ voice, microphone, kernel, recordedAtMs, pause, refresh, changed }: {
  readonly voice: Pick<KernelVoice, "recordOwnerVoice" | "deleteOwnerVoice">
  readonly microphone: DictationRecorder | undefined
  readonly kernel: OutlineKernel
  readonly recordedAtMs: number | null
  /** Drops status reads that started before a change. */
  readonly pause: () => void
  readonly refresh: () => void
  readonly changed: (status: VoiceStatus) => void
}) {
  useHeadStyle("owner-voice-settings", ownerVoiceSettingsStyles)
  const [phase, setPhase] = useState<"idle" | "starting" | "recording" | "saving">("idle")
  const [seconds, setSeconds] = useState(0)
  const [failure, setFailure] = useState<string | null>(null)
  const recording = useRef<DictationRecording | null>(null)
  const alive = useRef(true)
  useEffect(() => {
    alive.current = true
    return () => { alive.current = false; recording.current?.abort(); recording.current = null }
  }, [])

  const failed = (error: unknown) => {
    reportUiError("voice.owner", error)
    if (alive.current) { setFailure(plainFailure(error)); setPhase("idle") }
  }
  const change = async (work: () => Promise<VoiceStatus>) => {
    pause()
    setPhase("saving")
    try {
      const next = await work()
      if (alive.current) { changed(next); setPhase("idle") }
    } catch (error) { failed(error) }
    finally { if (alive.current) refresh() }
  }
  const save = () => {
    const current = recording.current
    recording.current = null
    if (current) void change(async () => voice.recordOwnerVoice(kernel.id, await current.stop()))
  }
  const start = async () => {
    if (!microphone) return
    setFailure(null)
    setSeconds(0)
    setPhase("starting")
    try {
      const started = await microphone.begin()
      if (!alive.current) { started.abort(); return }
      recording.current = started
      setPhase("recording")
    } catch (error) { failed(error) }
  }
  const cancel = () => {
    recording.current?.abort()
    recording.current = null
    setPhase("idle")
  }
  useEffect(() => {
    if (phase !== "recording") return
    const timer = setInterval(() => setSeconds(value => value + 1), 1000)
    return () => clearInterval(timer)
  }, [phase])
  useEffect(() => { if (seconds >= LIMIT_SECONDS) save() }, [seconds])

  const left = ENOUGH_SECONDS - seconds
  const said = failure
    ?? (phase === "starting" ? "Turning on the microphone…"
      : phase === "recording" ? left > 0 ? `Read something aloud or just talk. ${left} seconds to go.` : "That is enough. Save it now."
        : phase === "saving" ? "Saving…"
          : !microphone ? "This device has no microphone Chariox can use."
            : recordedAtMs === null ? "Off" : `On since ${new Date(recordedAtMs).toLocaleDateString()}`)
  // Every state speaks in the same place and has the same rows, so nothing on the page moves.
  return <div data-owner-voice style={{ display: "grid", gap: "var(--density-gap)" }}>
    <hr className="settings-window-rule" />
    <h3 className="settings-window-section">Recognize my voice</h3>
    <p className="settings-accounts-note">Anyone can fake a phone number. If a call comes from your number but the voice is not yours, your assistant treats the caller as a stranger. The locked phone answers only your voice, if you turned that on. Your voice never unlocks anything. It stays on this machine, and the recording is not kept.</p>
    <div className="status-row" role="status"><Icon name="mic" /><span>{said}</span></div>
    <div className="dialog-actions">
      {phase === "recording" ? <>
        <button type="button" className="button-secondary" data-action="cancel-owner-voice" onClick={cancel}>Cancel</button>
        <button type="button" className="button-inverted" data-action="save-owner-voice" disabled={left > 0} onClick={save}>Save</button>
      </> : <>
        {recordedAtMs === null ? null : <button type="button" className="button-danger" data-action="delete-owner-voice" disabled={phase !== "idle"} onClick={() => { setFailure(null); void change(() => voice.deleteOwnerVoice(kernel.id)) }}>Delete my voice</button>}
        <button type="button" className="button-inverted" data-action="record-owner-voice" disabled={phase !== "idle" || !microphone} onClick={() => { void start() }}>{recordedAtMs === null ? "Record my voice" : "Record again"}</button>
      </>}
    </div>
  </div>
})
