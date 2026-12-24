// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { CallTranscript } from "./call-transcript.js"
import { memo, useEffect, useRef, useState } from "react"
import { type CallAgentUnavailable, type CallSnapshot, type CallTranscriptLine, type KernelId } from "@chariox/terminal-domain"
import { formatCallDuration } from "@chariox/terminal-domain/phone"
import { Icon } from "../../icon.js"
import { useFastTouchTap } from "../../use-fast-touch-tap.js"
import { CallerAvatar, CallerHeading, HangUpButton, displayParty, muteLabel } from "./caller-heading.js"
import { CallAgentConnecting, CallAgentWhy } from "./call-agent-why.js"
import { PhoneKeypad } from "./phone-keypad.js"

/** The machine takes no longer instruction for its call agent. */
export const handOverInstructionMaxLength = 500

function stateLine(call: CallSnapshot, nowMs: number): string {
  if (call.state === "ringing_in") return "Incoming call…"
  if (call.state === "dialing") return "Calling…"
  if (call.state === "ringing_out") return "Ringing…"
  if (call.state === "ended") return "Call ended"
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
  actionError = null,
  onClearError,
  onToggleMute,
  onToggleSpeaker,
  onSendDtmf,
  onAnswer,
  onDecline,
  onHangup,
  onTakeOver,
  handOverUnavailable,
  handingOver = false,
  locked = false,
  kernelId,
  onLeaveCall,
  onHandToAgent,
}: {
  readonly call: CallSnapshot
  readonly photo: string | null | undefined
  readonly contactName: string | null
  readonly lines: readonly CallTranscriptLine[]
  readonly nowMs: number
  readonly busy: boolean
  readonly actionError?: string | null | undefined
  readonly onClearError?: (() => void) | undefined
  readonly onToggleMute: () => void
  readonly onToggleSpeaker: () => void
  readonly onSendDtmf: (tone: string) => void
  readonly onAnswer: () => void
  readonly onDecline: () => void
  readonly onHangup: () => void
  readonly onTakeOver: () => void
  /** Why the call agent cannot take this call; null when it can, undefined while not known. */
  readonly handOverUnavailable?: CallAgentUnavailable | null | undefined
  /** The agent is starting; the person still talks. */
  readonly handingOver?: boolean | undefined
  /** The phone is locked: the button alone, no line for the agent. Its place stays empty, so nothing moves with the lock. */
  readonly locked?: boolean | undefined
  readonly kernelId?: KernelId | undefined
  readonly onLeaveCall?: (() => void) | undefined
  readonly onHandToAgent?: ((instruction: string) => Promise<boolean>) | undefined
  readonly onOpenVoiceSettings?: (() => void) | undefined
}) {
  const containerRef = useRef<HTMLDivElement>(null)
  useFastTouchTap(containerRef, true, "button:not(:disabled):not(.phone-key)")
  const [keypadOpen, setKeypadOpen] = useState(false)
  const [sentTones, setSentTones] = useState("")
  const [instruction, setInstruction] = useState("")
  const [showHandOverWhy, setShowHandOverWhy] = useState(false)
  const name = call.contact_name?.trim() || contactName
  const displayName = displayParty(name, call.number)
  const isRingingIn = call.state === "ringing_in"
  const isAgentHandled = call.handler.kind === "agent" || call.handler.kind === "message_taker"
  const personTalks = call.state === "active" && call.handler.kind === "person" && Boolean(onHandToAgent)
  const canHandOver = personTalks && handOverUnavailable === null
  const showsInstruction = canHandOver && !handingOver && !locked
  const shareSlotForError = personTalks && !showsInstruction && !(canHandOver && handingOver)

  useEffect(() => {
    if (!handOverUnavailable) setShowHandOverWhy(false)
  }, [handOverUnavailable])

  useEffect(() => {
    if (actionError) setShowHandOverWhy(false)
  }, [actionError])

  // Pressing while unavailable reveals the short reason without sending anything to the call.
  // The words stay for the next press when the agent could not start.
  const handOver = () => {
    if (busy || handingOver) return
    if (handOverUnavailable) {
      onClearError?.()
      setShowHandOverWhy(true)
      return
    }
    if (!canHandOver) return
    void onHandToAgent?.(instruction.trim()).then(done => { if (done) setInstruction("") })
  }

  return (
    <div ref={containerRef} className="phone-incall" data-phone-incall={call.call_id} data-call-state={call.state} data-has-keypad={keypadOpen && !isRingingIn ? "true" : undefined}>
      <CallerAvatar name={name} photo={photo} />
      <div className="phone-incall-head">
        <CallerHeading name={displayName} number={call.number} />
        <small className="phone-incall-state" data-call-status-line>{stateLine(call, nowMs)}</small>
      </div>

      {!keypadOpen && <CallTranscript lines={lines} />}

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
            <span>{muteLabel(call)}</span>
          </button>
          <button
            type="button"
            className="phone-control-btn"
            data-action="phone-keypad"
            aria-pressed={keypadOpen}
            onClick={() => setKeypadOpen(open => !open)}
          >
            <Icon name="grid" />
            <span>Keypad</span>
          </button>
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

      {keypadOpen && !isRingingIn ? (
        <div data-incall-keypad>
          <div className="phone-dtmf-log" data-dtmf-sent>{sentTones}</div>
          <PhoneKeypad mode="dtmf" press={digit => {
            setSentTones(prev => (prev + digit).slice(-24))
            onSendDtmf(digit)
          }} />
        </div>
      ) : null}

      {shareSlotForError && actionError ? (
        <div className="phone-hand-over phone-call-notice-slot">
          <p className="phone-call-notice" role="alert" data-phone-error>
            <span className="phone-error-text">{actionError}</span>
          </p>
        </div>
      ) : personTalks && showHandOverWhy && handOverUnavailable && kernelId ? (
        <CallAgentWhy unavailable={handOverUnavailable} kind="active" kernelId={kernelId} onLeave={onLeaveCall} />
      ) : canHandOver && handingOver ? (
        <CallAgentConnecting />
      ) : showsInstruction ? (
        <form className="phone-hand-over" onSubmit={event => { event.preventDefault(); handOver() }}>
          <input type="text" data-hand-over-instruction maxLength={handOverInstructionMaxLength} value={instruction}
            placeholder="Tell your agent what to do (optional)" aria-label="Tell your agent what to do (optional)" enterKeyHint="go"
            onChange={event => setInstruction(event.currentTarget.value)} />
        </form>
      ) : personTalks ? (
        <div className="phone-hand-over" aria-hidden="true" />
      ) : null}

      {!isRingingIn && !shareSlotForError ? (
        <div className="phone-call-notice-slot">
          {actionError ? (
            <p className="phone-call-notice" role="alert" data-phone-error>
              <span className="phone-error-text">{actionError}</span>
            </p>
          ) : null}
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
            ) : personTalks && handOverUnavailable !== undefined ? (
              <button
                type="button"
                className={handingOver ? "button-secondary" : "button-inverted"}
                data-action="phone-hand-to-agent"
                disabled={busy || handingOver}
                onClick={handOver}
              >
                <span>Let agent take over</span>
              </button>
            ) : null}
            <HangUpButton busy={busy} onHangup={onHangup} />
          </>
        )}
      </div>
    </div>
  )
})
