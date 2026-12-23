// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { CallTranscript } from "./call-transcript.js"
import { memo, useEffect, useRef, useState } from "react"
import { type CallSnapshot, type CallTranscriptLine } from "@chariox/terminal-domain"
import { formatCallDuration } from "@chariox/terminal-domain/phone"
import { Icon } from "../../icon.js"
import { useFastTouchTap } from "../../use-fast-touch-tap.js"
import { CallerAvatar, CallerHeading, HangUpButton, displayParty } from "./caller-heading.js"
import { CallVoiceFallbackBanner } from "./call-voice-fallback-banner.js"
import { PhoneKeypad } from "./phone-keypad.js"

function stateLine(call: CallSnapshot, nowMs: number): string {
  if (call.state === "ringing_in") return "Incoming call…"
  if (call.state === "dialing") return "Calling…"
  if (call.state === "ringing_out") return "Ringing…"
  if (call.state === "ended") return call.end_reason ? `Ended · ${call.end_reason}` : "Call ended"
  const elapsed = formatCallDuration(call.answered_at_ms ?? call.started_at_ms, nowMs)
  if (call.handler.kind === "agent") return `Agent on call · ${elapsed}`
  if (call.handler.kind === "message_taker") return `Taking a message · ${elapsed}`
  return elapsed
}

export const PhoneInCall = memo(function PhoneInCall({
  call,
  contactName,
  photo,
  lines,
  nowMs,
  busy,
  locked = false,
  onToggleMute,
  onToggleSpeaker,
  onSendDtmf,
  onAnswer,
  onDecline,
  onHangup,
  onTakeOver,
  canHandToAgent = false,
  onHandToAgent,
  onOpenVoiceSettings,
}: {
  readonly call: CallSnapshot
  readonly photo: string | null | undefined
  readonly contactName: string | null
  readonly lines: readonly CallTranscriptLine[]
  readonly nowMs: number
  readonly busy: boolean
  readonly locked?: boolean
  readonly onToggleMute: () => void
  readonly onToggleSpeaker: () => void
  readonly onSendDtmf: (tone: string) => void
  readonly onAnswer: () => void
  readonly onDecline: () => void
  readonly onHangup: () => void
  readonly onTakeOver: () => void
  readonly canHandToAgent?: boolean | undefined
  readonly onHandToAgent?: (() => void) | undefined
  readonly onOpenVoiceSettings?: (() => void) | undefined
}) {
  const containerRef = useRef<HTMLDivElement>(null)
  useFastTouchTap(containerRef, true, "button:not(:disabled):not(.phone-key)")
  const [keypadOpen, setKeypadOpen] = useState(false)
  const [sentTones, setSentTones] = useState("")
  useEffect(() => {
    if (locked) setKeypadOpen(false)
  }, [locked])
  const name = call.contact_name?.trim() || contactName
  const displayName = displayParty(name, call.number)
  const isRingingIn = call.state === "ringing_in"
  const allowKeypad = !locked && !isRingingIn
  const showKeypad = allowKeypad && keypadOpen
  const isAgentHandled = call.handler.kind === "agent" || call.handler.kind === "message_taker"

  return (
    <div ref={containerRef} className="phone-incall" data-phone-incall={call.call_id} data-call-state={call.state} data-locked={locked ? "true" : undefined} data-has-keypad={showKeypad ? "true" : undefined}>
      <CallerAvatar name={name} photo={photo} />
      <div className="phone-incall-head">
        <CallerHeading name={displayName} number={call.number} />
        <small className="phone-incall-state" data-call-status-line>{stateLine(call, nowMs)}</small>
      </div>

      <CallVoiceFallbackBanner voiceFallback={call.voice_fallback} onOpenVoiceSettings={onOpenVoiceSettings} />

      {!showKeypad && <CallTranscript lines={lines} />}

      {!isRingingIn ? (
        <div className="phone-incall-controls" role="group" aria-label="In-call controls">
          <button
            type="button"
            className="phone-control-btn"
            data-action="phone-mute"
            aria-pressed={call.muted}
            disabled={busy}
            onClick={onToggleMute}
          >
            <Icon name={call.muted ? "mic-off" : "mic"} />
            <span>{call.muted ? "Muted" : "Mute"}</span>
          </button>
          {allowKeypad ? (
            <button
              type="button"
              className="phone-control-btn"
              data-action="phone-keypad"
              aria-pressed={showKeypad}
              onClick={() => setKeypadOpen(open => !open)}
            >
              <Icon name="grid" />
              <span>Keypad</span>
            </button>
          ) : null}
          <button
            type="button"
            className="phone-control-btn"
            data-action="phone-speaker"
            aria-pressed={call.speaker}
            disabled={busy}
            onClick={onToggleSpeaker}
          >
            <Icon name="speaker" />
            <span>Speaker</span>
          </button>
        </div>
      ) : null}

      {showKeypad ? (
        <div data-incall-keypad>
          <div className="phone-dtmf-log" data-dtmf-sent>{sentTones}</div>
          <PhoneKeypad mode="dtmf" press={digit => {
            setSentTones(prev => (prev + digit).slice(-24))
            onSendDtmf(digit)
          }} />
        </div>
      ) : null}

      <div className={isRingingIn ? "phone-incall-primary" : "phone-incall-primary phone-conversation-actions"}>
        {isRingingIn ? (
          <>
            <button
              type="button"
              className="button-danger"
              data-solid="true"
              data-action="phone-decline"
              disabled={busy}
              onClick={onDecline}
            >
              <span>Decline</span>
            </button>
            <button
              type="button"
              className="button-success"
              data-solid="true"
              data-action="phone-answer"
              disabled={busy}
              onClick={onAnswer}
            >
              <Icon name="phone" />
              <span>Answer</span>
            </button>
          </>
        ) : (
          <>
            {isAgentHandled ? (
              <button
                type="button"
                className="button-inverted"
                data-action="phone-take-over"
                disabled={busy}
                onClick={onTakeOver}
              >
                <span>Take over</span>
              </button>
            ) : call.state === "active" && call.handler.kind === "person" && canHandToAgent && onHandToAgent ? (
              <button
                type="button"
                className="button-inverted"
                data-action="phone-hand-to-agent"
                disabled={busy}
                onClick={onHandToAgent}
              >
                <span>Assistant takes over</span>
              </button>
            ) : null}
            <HangUpButton busy={busy} onHangup={onHangup} />
          </>
        )}
      </div>
    </div>
  )
})
