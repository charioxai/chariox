// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1268: compact desktop/non-phone banner for an active person call on another machine (phone).
// Shows caller, live timer, origin phone name, and direct Mute / Speaker / Hang up controls without covering the workspace;
// expands in place on click to reuse the full PhoneWindow / PhoneInCall view (glass c#1557).
import { memo, useEffect, useRef, useState } from "react"
import { ActionButton } from "../../../design-system/ActionButton.js"
import { OpenArea } from "../../../design-system/OpenArea.js"
import { ToolbarButton } from "../../../design-system/ToolbarButton.js"
import {
  callHandOverUnavailable,
  type CallSnapshot,
  type KernelId,
  type KernelsState,
  type Navigator,
  type OutlineKernel,
  type PhoneActionOutcome,
  type Store,
} from "@chariox/terminal-domain"
import { formatCallDuration, isCallMovedOn } from "@chariox/terminal-domain/phone"
import { useAction } from "../../data/use-action.js"
import { useCallBannerActions, usePhoneData } from "../../data/use-phone-client.js"
import { Icon } from "../../icon.js"
import { displayParty, muteLabel } from "./caller-heading.js"
import { CallAgentConnecting, CallAgentWhy } from "./call-agent-why.js"
import { handOverInstructionMaxLength } from "./phone-in-call.js"
import { audioRouteFailureMessage, callActionErrorDismissMs, isStickyCallAudioWarning, phoneActionFailureMessage, PhoneWindow } from "./phone-window.js"
import { useHandOver } from "./use-hand-over.js"

export const personCallBannerStyles = `
.terminal-os .shell.variant-a:not(.browser-popout-shell)[data-has-call-dock="true"] { grid-template-areas: "system system" "dock call-bar" "dock desktop" "dock prompt"; grid-template-rows: var(--system-row-h) auto minmax(0, 1fr) auto; }
.terminal-os .shell.browser-popout-shell[data-has-call-dock="true"] { grid-template: "call-bar" auto "desktop" minmax(0, 1fr) "prompt" auto / minmax(0, 1fr); }
.terminal-os .shell.self-hosted[data-has-call-dock="true"] { grid-template: "system" var(--system-row-h) "call-bar" auto "desktop" minmax(0, 1fr) / minmax(0, 1fr); }
@media (max-width: 700px) {
  .terminal-os .shell.variant-a[data-has-call-dock="true"] { grid-template: "system" var(--system-row-h) "call-bar" auto "desktop" minmax(0, 1fr) "prompt" auto / minmax(0, 1fr); }
}
.terminal-os .person-call-dock { grid-area: call-bar; min-height: calc(var(--density-row-compact) + var(--density-gap) * 1.2 + var(--px)); min-width: 0; pointer-events: none; }
.terminal-os .person-call-dock-layer { position: fixed; inset: auto; margin: 0; padding: 0; border: 0; top: var(--system-row-h); left: 0; right: 0; z-index: var(--z-call); display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--px); min-width: 0; overflow: visible; background: var(--line); border-bottom: var(--rule); color: var(--ink); }
.terminal-os .person-call-dock-layer > .person-call-banner { display: grid; grid-template-columns: minmax(0, 1fr); gap: calc(var(--density-gap) * 0.5); min-width: 0; padding: calc(var(--density-gap) * 0.6) calc(var(--density-gap) * 1.4); background: var(--panel); color: var(--ink); text-align: start; }
.terminal-os .person-call-banner-row { display: flex; align-items: center; justify-content: space-between; gap: calc(var(--density-gap) * 1.25); width: 100%; min-width: 0; flex-wrap: wrap; }
.terminal-os .center-view.incoming-call-banners > .person-call-banner { pointer-events: auto; display: grid; gap: calc(var(--density-gap) * 0.85); min-width: 0; padding: calc(var(--density-gap) * 1.1) calc(var(--density-gap) * 1.25); border: var(--rule); border-color: color-mix(in srgb, var(--line) 84%, var(--ink)); border-radius: calc(var(--density-radius) * 1.25); background: var(--panel); color: var(--ink); text-align: start; box-shadow: var(--window-shadow) !important; }
.terminal-os .center-view.incoming-call-banners > .person-call-banner[data-call-banner-mode="expanded"] { max-height: min(80dvh, calc(100dvh - var(--call-banners-top, calc(var(--system-row-h) + var(--density-gap) * 1.5)) - var(--density-gap) * 1.5)); overflow: auto; gap: var(--density-gap); padding: calc(var(--density-gap) * 1.25); }
.terminal-os .person-call-banner-head { display: inline-flex; align-items: center; gap: calc(var(--density-gap) * 0.85); flex: 1 1 auto; min-width: 0; padding: 0; border: 0; background: transparent; color: inherit; font: inherit; text-align: start; cursor: var(--cursor-pointer); }
.terminal-os .person-call-banner-head:focus-visible { outline: calc(var(--px) * 2) solid var(--accent); outline-offset: calc(var(--px) * 2); border-radius: calc(var(--density-radius) * 0.75); }
.terminal-os .person-call-banner-badge { display: grid; place-items: center; width: calc(var(--px) * 26); height: calc(var(--px) * 26); border-radius: calc(var(--px) * 999); background: color-mix(in srgb, var(--status-idle) 18%, var(--paper)); color: var(--status-idle); flex: 0 0 auto; }
.terminal-os .person-call-banner-badge > .icon { width: calc(var(--px) * 14); height: calc(var(--px) * 14); }
.terminal-os .person-call-banner-copy { display: flex; align-items: center; gap: calc(var(--px) * 8); min-width: 0; flex-wrap: nowrap; }
.terminal-os .person-call-banner-caller { display: block; flex: 0 1 auto; min-width: 0; color: var(--ink); font-weight: 700; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; line-height: 1.25; }
.terminal-os .person-call-banner-meta { display: inline-flex; align-items: center; gap: calc(var(--px) * 6); min-width: 0; color: var(--muted); line-height: 1.25; white-space: nowrap; }
.terminal-os .person-call-banner-timer, .terminal-os .person-call-banner-meta [data-call-reconnecting] { flex: 0 0 auto; }
.terminal-os .person-call-banner-timer { font-variant-numeric: tabular-nums; font-weight: 600; color: var(--ink); }
.terminal-os .person-call-banner-origin { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .person-call-banner-chevron { display: grid; place-items: center; width: calc(var(--px) * 24); height: calc(var(--px) * 24); border-radius: calc(var(--px) * 999); color: var(--muted); flex: 0 0 auto; }
.terminal-os .person-call-banner-head:hover .person-call-banner-chevron { background: var(--surface-hover); color: var(--ink); }
.terminal-os .person-call-banner-chevron > .icon { width: calc(var(--px) * 14); height: calc(var(--px) * 14); }
.terminal-os .person-call-banner-actions { display: inline-flex; align-items: center; gap: calc(var(--density-gap) * 0.65); flex: 0 0 auto; }
.terminal-os .person-call-banner-actions > button { display: inline-flex; align-items: center; justify-content: center; gap: calc(var(--px) * 5); height: var(--density-row-compact); min-height: var(--density-row-compact); padding: 0 calc(var(--density-pad-inline) + var(--px) * 3); border-radius: calc(var(--density-radius) * 0.85); font-weight: 600; white-space: nowrap; }
.terminal-os .person-call-banner-actions > .person-call-control { border: var(--rule); background: var(--paper); color: var(--ink); cursor: var(--cursor-pointer); }
.terminal-os .person-call-banner-actions > .person-call-control[aria-pressed="true"] { background: color-mix(in srgb, var(--accent) 16%, var(--paper)); border-color: color-mix(in srgb, var(--accent) 45%, var(--line)); }
.terminal-os .person-call-banner-actions > .person-call-control > .icon,
.terminal-os .person-call-banner-actions > .button-danger > .icon { width: calc(var(--px) * 14); height: calc(var(--px) * 14); flex: 0 0 auto; }
.terminal-os .person-call-banner-actions > .button-danger[data-solid="true"] .icon-phone { transform: rotate(135deg); }
.terminal-os .person-call-banner-hand-over { flex: 1 1 calc(var(--px) * 180); max-width: calc(var(--px) * 420); min-width: 0; }
/* The caller and the line for the agent share what the buttons leave. Why the agent cannot take over stands in the
   line's place; when it does not fit it hangs below the bar as a bubble, so the desk never moves. */
.terminal-os .person-call-banner-lead { display: flex; flex: 1 1 calc(var(--px) * 410); flex-wrap: wrap; align-items: center; gap: calc(var(--density-gap) * 0.5) calc(var(--density-gap) * 1.25); min-width: 0; }
.terminal-os .person-call-banner-row[data-hand-over-blocked] { container: person-call-row / inline-size; }
.terminal-os .person-call-banner-lead[data-hand-over-blocked] { height: var(--density-row-compact); row-gap: calc(var(--density-gap) * 1.2); }
.terminal-os .person-call-banner-lead > .call-agent-why { flex: 0 1 auto; width: auto; max-width: 100%; min-height: var(--density-row-compact); margin-inline-start: auto; padding-block: 0; background: var(--panel); }
.terminal-os .person-call-banner-lead > button.call-agent-why:hover { background: linear-gradient(var(--surface-hover), var(--surface-hover)), var(--panel); }
@container person-call-row (max-width: 870px) { .terminal-os .person-call-banner-lead > .call-agent-why { position: absolute; top: calc(100% + var(--density-gap) * 0.6 + var(--px) * 2); right: 0; } }
.terminal-os .person-call-banner-actions > .person-call-control:disabled:not([aria-busy="true"]) { opacity: 0.5; cursor: var(--cursor-default); }
.terminal-os .person-call-banner-actions > .person-call-control[aria-busy="true"] { cursor: var(--cursor-progress); border-color: color-mix(in srgb, var(--accent) 55%, var(--line)); }
.terminal-os .person-call-banner-actions > .person-call-control[aria-busy="true"]::after,
.terminal-os .person-call-banner-actions > .button-danger[data-action="phone-hangup"][aria-busy="true"]::after {
  content: ""; display: inline-block; width: calc(var(--px) * 12); height: calc(var(--px) * 12); flex: 0 0 auto; border-radius: 50%;
  border: calc(var(--px) * 1.5) solid color-mix(in srgb, currentColor 25%, transparent); border-top-color: currentColor;
  animation: phone-control-spin calc(var(--ms) * 900) linear infinite; will-change: transform;
}
.terminal-os .person-call-banner-actions > .button-danger[data-action="phone-hangup"][aria-busy="true"] { opacity: 1; cursor: var(--cursor-progress); }
@media (prefers-reduced-motion: reduce) {
  .terminal-os .person-call-banner-actions > .person-call-control[aria-busy="true"]::after,
  .terminal-os .person-call-banner-actions > .button-danger[data-action="phone-hangup"][aria-busy="true"]::after {
    animation: none; border-color: currentColor;
  }
}
.terminal-os .person-call-banner-error { display: block; margin: 0; color: var(--danger); line-height: 1.3; }
.terminal-os .person-call-banner-expanded-bar { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); padding-bottom: calc(var(--density-gap) * 0.6); border-bottom: var(--rule); }
.terminal-os .person-call-banner-expanded-origin { display: inline-flex; align-items: center; gap: calc(var(--px) * 6); min-width: 0; color: var(--muted); font-weight: 600; }
.terminal-os .person-call-banner-expanded-origin > .icon { width: calc(var(--px) * 14); height: calc(var(--px) * 14); color: var(--status-idle); flex: 0 0 auto; }
.terminal-os .person-call-banner-collapse { display: inline-flex; align-items: center; gap: calc(var(--px) * 4); height: calc(var(--px) * 26); padding: 0 calc(var(--px) * 10); border: var(--rule); border-radius: calc(var(--density-radius) * 0.75); background: var(--paper); color: var(--ink); font: inherit; font-weight: 600; cursor: var(--cursor-pointer); }
@media (max-width: 700px) {
  .terminal-os .person-call-dock-layer > .person-call-banner { padding-inline: var(--density-gap); }
  .terminal-os .person-call-banner-row { flex-direction: column; align-items: stretch; gap: calc(var(--px) * 6); }
  .terminal-os .person-call-banner-row[data-hand-over-blocked] { container: none; }
  .terminal-os .person-call-banner-lead { display: contents; }
  .terminal-os .person-call-banner-head { order: 0; flex: 0 0 auto; width: 100%; min-height: var(--density-row-compact); }
  .terminal-os .person-call-banner-lead > .person-call-banner-hand-over { order: 2; flex: 0 0 auto; width: 100%; max-width: 100%; }
  .terminal-os .person-call-banner-lead > .call-agent-why { order: 2; position: static; flex: 0 0 auto; width: 100%; margin-inline-start: 0; padding: calc(var(--density-pad-block) * 0.75) var(--density-pad-inline); background: transparent; text-align: center; }
  .terminal-os .person-call-banner-lead > button.call-agent-why { min-height: var(--touch-target); }
  /* Fixed tracks keep Mute, Speaker, hand-over, and Hang up at stable coordinates across label/busy/blocked/reconnect changes from 320px up, so another control can never slide into Hang up's place. */
  .terminal-os .person-call-banner-actions { order: 1; display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); width: 100%; min-width: 0; gap: calc(var(--px) * 6); }
  .terminal-os [data-person-call-banner] .person-call-banner-actions { grid-template-rows: repeat(3, minmax(var(--touch-target), auto)); }
  .terminal-os .person-call-banner-actions > button,
  .terminal-os .person-call-banner-actions > button.button-danger.button-danger { width: 100%; max-width: 100%; box-sizing: border-box; height: auto; min-height: var(--touch-target); min-width: var(--touch-target); padding: 0 calc(var(--px) * 4); gap: calc(var(--px) * 4); overflow: hidden; }
  .terminal-os .person-call-banner-actions > .person-call-control[data-action="phone-hand-to-agent"],
  .terminal-os .person-call-banner-actions > .button-danger[data-action="phone-hangup"] { grid-column: 1 / -1; }
  .terminal-os .person-call-banner-actions > .person-call-control[data-action="phone-mute"] { grid-column: 1; grid-row: 1; }
  .terminal-os .person-call-banner-actions > .person-call-control[data-action="phone-speaker"] { grid-column: 2; grid-row: 1; }
  .terminal-os .person-call-banner-actions > .person-call-control[data-action="phone-hand-to-agent"] { grid-row: 2; }
  .terminal-os .person-call-banner-actions > .button-danger[data-action="phone-hangup"] { grid-row: 3; }
  .terminal-os .person-call-banner-actions > button > span { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .terminal-os .person-call-banner-collapse { height: auto; min-height: var(--touch-target); }
}
`

export const CompactPersonCallBanner = memo(function CompactPersonCallBanner({
  navigator,
  requestKernel,
  kernelsStore,
  kernel,
  callId,
  initialCall,
  reconnecting = false,
  nowMs,
  now = Date.now,
  expanded: controlledExpanded,
  onExpandedChange,
  onOpenVoiceSettings,
}: {
  readonly navigator: Pick<Navigator, "openViewLink">
  readonly requestKernel?: Navigator["requestKernel"] | undefined
  readonly kernelsStore?: Store<KernelsState> | undefined
  readonly kernel: OutlineKernel
  readonly callId: string
  readonly initialCall?: CallSnapshot | undefined
  readonly reconnecting?: boolean | undefined
  readonly nowMs: number
  readonly now?: (() => number) | undefined
  readonly expanded?: boolean | undefined
  readonly onExpandedChange?: ((expanded: boolean) => void) | undefined
  readonly onOpenVoiceSettings?: ((kernelId: KernelId) => void) | undefined
}) {
  const [uncontrolledExpanded, setUncontrolledExpanded] = useState(false)
  const expanded = controlledExpanded ?? uncontrolledExpanded
  const setExpanded = (next: boolean) => {
    if (onExpandedChange) onExpandedChange(next)
    else setUncontrolledExpanded(next)
  }
  const [actionError, setActionError] = useState<{ readonly message: string; readonly nonce: number } | null>(null)
  const showActionError = (message: string) => setActionError(current => ({ message, nonce: (current?.nonce ?? 0) + 1 }))
  const [showHandOverWhy, setShowHandOverWhy] = useState(false)
  const [endedCallId, setEndedCallId] = useState<string | null>(null)
  const [waitingAudio, setWaitingAudio] = useState<"mute" | "speaker" | null>(null)
  const {
    client,
    status,
    activeCall: liveCall,
    applyOutcome,
    resync,
    syncCount,
  } = usePhoneData(navigator, kernel.id, [kernel], undefined, callId)
  const bannerActions = useCallBannerActions(requestKernel, kernelsStore, kernel.id, client)
  const [instruction, setInstruction] = useState("")
  const liveHandOverUnavailable = callHandOverUnavailable(status)
  const lastHandOverRef = useRef<{ readonly kernelId: KernelId; readonly value: typeof liveHandOverUnavailable } | null>(null)
  if (liveHandOverUnavailable !== undefined) {
    lastHandOverRef.current = { kernelId: kernel.id, value: liveHandOverUnavailable }
  } else if (lastHandOverRef.current && lastHandOverRef.current.kernelId !== kernel.id) {
    lastHandOverRef.current = null
  }
  const handOverUnavailable = liveHandOverUnavailable !== undefined
    ? liveHandOverUnavailable
    : (reconnecting && lastHandOverRef.current?.kernelId === kernel.id ? lastHandOverRef.current.value : undefined)

  const activeCall = endedCallId === callId ? null : (liveCall ?? initialCall ?? null)
  const activeCallId = activeCall?.call_id ?? null
  const shownCallRef = useRef<string | null>(activeCallId)
  shownCallRef.current = activeCallId

  useEffect(() => {
    setEndedCallId(null)
  }, [callId])

  useEffect(() => {
    setActionError(null)
    setShowHandOverWhy(false)
  }, [activeCallId, syncCount])

  useEffect(() => {
    if (!handOverUnavailable) setShowHandOverWhy(false)
  }, [handOverUnavailable])

  useEffect(() => {
    if (!actionError || isStickyCallAudioWarning(actionError.message)) return
    const timer = setTimeout(() => setActionError(null), callActionErrorDismissMs)
    return () => clearTimeout(timer)
  }, [actionError])

  const perform = async (
    action: () => Promise<PhoneActionOutcome | null>,
    stillShown = () => true,
    fallback = "Couldn’t update the call",
  ) => {
    setActionError(null)
    try {
      const outcome = await action()
      if (!stillShown() || !outcome) return
      if (outcome.detail.call.state === "ended") setEndedCallId(outcome.detail.call.call_id)
      const notice = applyOutcome(outcome)
      if (notice) showActionError(notice)
    } catch (err) {
      if (!stillShown()) return
      if (isCallMovedOn(err)) {
        await bannerActions.resyncStatus().catch(() => {})
        await resync()
        return
      }
      showActionError(phoneActionFailureMessage(err, fallback))
      throw err
    }
  }
  const callAction = useAction("phone.banner-action", (action: () => Promise<PhoneActionOutcome>, stillShown?: () => boolean) => perform(action, stillShown, "Couldn’t update the call"))
  const hangupAction = useAction("phone.banner-hangup", (action: () => Promise<PhoneActionOutcome | null>, stillShown?: () => boolean) => perform(action, stillShown, "Couldn’t end the call"))
  const handOverAction = useHandOver(activeCallId, perform)

  if (!activeCall) return null

  const caller = displayParty(activeCall.contact_name, activeCall.number)
  const statusLine = activeCall.state === "dialing"
    ? "Calling…"
    : activeCall.state === "ringing_out"
      ? "Ringing…"
      : formatCallDuration(activeCall.answered_at_ms ?? activeCall.started_at_ms, nowMs)
  // Row 1268: compact banner controls stay enabled while reconnecting so useCallBannerActions queues them until the link recovers.
  const controlsDisabled = callAction.busy
  const personTalks = activeCall.state === "active" && activeCall.handler.kind === "person"
  const canHandOver = personTalks && handOverUnavailable === null
  const lineIsText = personTalks && ((showHandOverWhy && Boolean(handOverUnavailable)) || handOverAction.busy)
  const handOver = () => {
    if (controlsDisabled || handOverAction.busy) return
    if (handOverUnavailable) {
      setActionError(null)
      setShowHandOverWhy(true)
      return
    }
    if (!canHandOver) return
    // The words stay for the next press when the agent could not start.
    void handOverAction.run(() => bannerActions.handToAgent(activeCall.call_id, instruction.trim() || undefined)).then(done => { if (done) setInstruction("") })
  }

  if (expanded) {
    return (
      <div
        className="person-call-banner"
        role="region"
        aria-label={`Call with ${caller} on ${kernel.name}`}
        data-person-call-banner={callId}
        data-call-banner-mode="expanded"
        data-reconnecting={reconnecting ? "true" : undefined}
      >
        <div className="person-call-banner-expanded-bar">
          <small className="person-call-banner-expanded-origin" data-call-origin={kernel.name}>
            <Icon name="phone" />
            <span>On {kernel.name}</span>
          </small>
          {reconnecting ? <small className="call-banner-reconnecting" data-call-reconnecting>Reconnecting</small> : null}
          <ToolbarButton
            className="person-call-banner-collapse"
            data-action="collapse-call-banner"
            aria-expanded="true"
            label="Collapse call panel"
            onClick={() => setExpanded(false)}
          >
            Collapse
          </ToolbarButton>
        </div>
        <PhoneWindow
          navigator={navigator}
          initial={kernel.id}
          kernels={[kernel]}
          liveCallId={callId}
          now={now}
          onLeaveCall={() => setExpanded(false)}
          onOpenVoiceSettings={onOpenVoiceSettings ? kernelId => {
            setExpanded(false)
            onOpenVoiceSettings(kernelId)
          } : undefined}
        />
      </div>
    )
  }

  return (
    <div
      className="person-call-banner"
      role="region"
      aria-label={`Call with ${caller} on ${kernel.name}`}
      data-person-call-banner={callId}
      data-call-banner-mode="compact"
      data-reconnecting={reconnecting ? "true" : undefined}
    >
      <div className="person-call-banner-row" data-hand-over-blocked={lineIsText ? "" : undefined}>
        <div className="person-call-banner-lead" data-hand-over-blocked={lineIsText ? "" : undefined}>
          <ToolbarButton
            className="person-call-banner-head"
            data-action="expand-call-banner"
            aria-expanded="false"
            label={`Expand call with ${caller} on ${kernel.name}`}
            title="Expand call controls and keypad"
            onClick={() => setExpanded(true)}
          >
            <span className="person-call-banner-badge" aria-hidden="true">
              <Icon name="phone" />
            </span>
            <span className="person-call-banner-copy">
              <strong className="person-call-banner-caller">{caller}</strong>
              <small className="person-call-banner-meta">
                <span className="person-call-banner-timer" data-call-status-line>{statusLine}</span>
                <span aria-hidden="true">·</span>
                <span className="person-call-banner-origin" data-call-origin={kernel.name}>On {kernel.name}</span>
                {reconnecting ? (
                  <>
                    <span aria-hidden="true">·</span>
                    <span data-call-reconnecting>Reconnecting</span>
                  </>
                ) : null}
              </small>
            </span>
            <span className="person-call-banner-chevron" aria-hidden="true">
              <Icon name="down" />
            </span>
          </ToolbarButton>

          {canHandOver && handOverAction.busy ? <CallAgentConnecting /> : canHandOver ? (
            <form className="person-call-banner-hand-over" onSubmit={event => { event.preventDefault(); handOver() }}>
              <input type="text" data-hand-over-instruction maxLength={handOverInstructionMaxLength} value={instruction}
                placeholder="Tell your agent what to do (optional)" aria-label="Tell your agent what to do (optional)" enterKeyHint="go"
                onChange={event => setInstruction(event.currentTarget.value)} />
            </form>
          ) : personTalks && showHandOverWhy && handOverUnavailable ? <CallAgentWhy unavailable={handOverUnavailable} kind="active" kernelId={kernel.id} /> : null}
        </div>

        <div className="person-call-banner-actions" role="group" aria-label="Call controls">
          <OpenArea
            className="person-call-control"
            data-action="phone-mute"
            aria-pressed={activeCall.muted}
            aria-busy={waitingAudio === "mute" || undefined}
            disabled={controlsDisabled}
            onClick={() => {
              const targetId = activeCall.call_id
              void callAction.run(async () => {
                setWaitingAudio("mute")
                try {
                  return await bannerActions.setAudioRoute(targetId, !activeCall.muted, activeCall.speaker)
                } catch (err) {
                  if (isCallMovedOn(err)) throw err
                  const fresh = await bannerActions.resyncStatus().catch(() => null)
                  const actual = fresh?.open_calls.find(call => call.call_id === targetId) ?? activeCall
                  throw new Error(audioRouteFailureMessage(err, "mute", actual))
                } finally {
                  setWaitingAudio(current => current === "mute" ? null : current)
                }
              }, () => shownCallRef.current === targetId)
            }}
          >
            <Icon name={activeCall.muted ? "mic-off" : "mic"} />
            <span>{muteLabel(activeCall)}</span>
          </OpenArea>
          <OpenArea
            className="person-call-control"
            data-action="phone-speaker"
            aria-pressed={activeCall.speaker}
            aria-busy={waitingAudio === "speaker" || undefined}
            disabled={controlsDisabled}
            onClick={() => {
              const targetId = activeCall.call_id
              void callAction.run(async () => {
                setWaitingAudio("speaker")
                try {
                  return await bannerActions.setAudioRoute(targetId, activeCall.muted, !activeCall.speaker)
                } catch (err) {
                  if (isCallMovedOn(err)) throw err
                  const fresh = await bannerActions.resyncStatus().catch(() => null)
                  const actual = fresh?.open_calls.find(call => call.call_id === targetId) ?? activeCall
                  throw new Error(audioRouteFailureMessage(err, "speaker", actual))
                } finally {
                  setWaitingAudio(current => current === "speaker" ? null : current)
                }
              }, () => shownCallRef.current === targetId)
            }}
          >
            <Icon name="speaker" />
            <span>Speaker</span>
          </OpenArea>
          {personTalks && handOverUnavailable !== undefined ? (
            <OpenArea
              className="person-call-control"
              data-action="phone-hand-to-agent"
              disabled={controlsDisabled || handOverAction.busy}
              onClick={handOver}
            >
              <span>Let agent take over</span>
            </OpenArea>
          ) : null}
          <ActionButton
            kind="danger"
            data-solid="true"
            data-action="phone-hangup"
            aria-busy={hangupAction.busy || undefined}
            disabled={hangupAction.busy}
            onClick={() => {
              const targetId = activeCall.call_id
              void hangupAction.run(() => bannerActions.hangup(targetId), () => shownCallRef.current === targetId)
            }}
          >
            <Icon name="phone" />
            <span>Hang up</span>
          </ActionButton>
        </div>
      </div>

      {actionError ? <small className="person-call-banner-error" role="alert">{actionError.message}</small> : null}
    </div>
  )
})
