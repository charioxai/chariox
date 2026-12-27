// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Incoming & active agent call surface:
// One consistent surface rendered by device:
// - Incoming call (`incoming_call` kernel interaction):
//   - On the ringing phone itself: full-screen over whatever is open (caller in upper third; wide Agent answers +
//     red Decline + green Answer in bottom thumb reach; normal phone prompt area with dictation mic below to guide
//     the designated call agent).
//   - On every other device: a floating banner with the same choices and guidance.
// - Agent-placed / agent-handled call (from the kernel's live `calls` feed):
//   - Show the destination and who is calling, then the elapsed time once connected.
//     - On the phone itself: full-screen with dark Take over / red Hang up + normal phone prompt area with dictation mic.
//     - On every other device: floating banner with live guidance, Hang up and desktop audio takeover
//       + one compact prompt line with dictation mic directly beneath.
import { CallerAvatar, CallerHeading, HangUpButton, conversationMaterial, displayParty, muteLabel } from "./caller-heading.js"
import { CallAgentWhy, callAgentWhyStyles } from "./call-agent-why.js"
import { useMachinePhoneClient } from "../../data/use-phone-client.js"
import { useCallTranscript } from "../../data/use-call-transcript.js"
import { CallTranscript } from "./call-transcript.js"
import { PhoneWindow } from "./phone-window.js"
import { CompactPersonCallBanner, personCallBannerStyles } from "./person-call-banner.js"
import { CallBanners, CallDock, CallScreen } from "./call-layer.js"
import { useHeadStyle, warmHeadStyle } from "../../head-style.js"
import { useCallScreenDrawn, type CallScreenDrawn } from "./use-call-screen-drawn.js"
import { memo, useCallback, useEffect, useRef, useState, type FormEvent } from "react"
import {
  callHangupRequest,
  insertDictatedWords,
  phoneStatusResource,
  whenKernelReady,
  type CallSnapshot,
  type DictationRecorder,
  type KernelId,
  type KernelRequest,
  type Navigator,
  type OutlineKernel,
  type PersonDocDevice,
  type RoomInteraction,
  type RoomInteractionChoice,
} from "@chariox/terminal-domain"
import { runtimeCardCopy } from "@chariox/kernel-client/runtime-card-copy"
import { formatCallDuration, formatDialNumber, kernelSupportsRemoteCallAudio } from "@chariox/terminal-domain/phone"
import { agentCallAudioControlPendingKey, agentCallAudioPendingKey, agentCallHangupPendingKey, type ActiveAgentCallEntry, type ActivePersonCallEntry, type ActiveRemoteCallEntry } from "../../data/use-active-agent-calls.js"
import type { InboxEntry } from "../../data/use-person-inbox.js"
import {
  useRemoteCallAudio,
  type ActiveRemoteCallAudio,
} from "../../data/use-remote-call-audio.js"
import type { LiveAudioDriver } from "../../data/browser-live-audio.js"
import { DictationBanner } from "../../dictation-banner.js"
import { DictationWaveform } from "../../dictation-waveform.js"
import { Icon } from "../../icon.js"
import type { InteractionActions } from "../../interaction-stripes.js"
import { CenterCallBanner, renderCenterInteractionCard, type CenterCallBannerAction } from "../../notification-center/center-interaction-card.js"
import { notificationCenterStyles } from "../../notification-center/notification-center-styles.js"
import { useDictation } from "../../use-dictation.js"

export interface IncomingCallDeviceContext {
  readonly interactionKernelId: KernelId
  /** The kernel running on this client's own device when known (e.g. Chariox Desktop local phone/laptop); null in hosted browser. */
  readonly localKernelId?: KernelId | null | undefined
  readonly device: PersonDocDevice
  readonly compact: boolean
}

/** Active ringing incoming-call cards from the owner's kernel-wide PersonInbox. */
export function incomingCallEntries(entries: readonly InboxEntry[]): readonly InboxEntry[] {
  return entries.filter(
    entry => !entry.reconnecting && entry.card.kind === "needs_you" && entry.card.interaction.cardType === "incoming_call",
  )
}

/** True when this client is on the ringing/calling phone itself (full-screen) vs another device (banner). */
export function isRingingOnThisDevice({
  interactionKernelId,
  localKernelId,
  device,
  compact,
}: IncomingCallDeviceContext): boolean {
  if (localKernelId) return localKernelId === interactionKernelId
  return device === "phone" || compact
}

/** Whether the machine offers its call agent for this call; it does not while the call cuts its internet. */
const offersCallAgent = (interaction: { readonly choices: readonly { readonly id: string }[] }) =>
  interaction.choices.some(choice => choice.id === "agent_answers")

/** The card's choices; "Let agent answer" keeps its place, greyed out, while the machine says the agent cannot. */
const callChoices = (interaction: RoomInteraction): readonly RoomInteractionChoice[] =>
  interaction.call?.agentUnavailable && !offersCallAgent(interaction)
    ? [...interaction.choices, { id: "agent_answers", label: runtimeCardCopy.incoming_call.agent_answers, style: null, requiresPasskey: false, unlock: null }]
    : interaction.choices

// Survives IncomingCallSurface unmounting in index.tsx during the brief gap while the kernel
// closes the ringing card to probe live voice and re-opens it with agentUnavailable (row 2224).
const recentTriedAgentKeys: string[] = []
const MAX_RECENT_TRIED_AGENT_KEYS = 8
function rememberTriedAgentKey(key: string): void {
  const existing = recentTriedAgentKeys.indexOf(key)
  if (existing >= 0) recentTriedAgentKeys.splice(existing, 1)
  recentTriedAgentKeys.push(key)
  if (recentTriedAgentKeys.length > MAX_RECENT_TRIED_AGENT_KEYS) {
    recentTriedAgentKeys.splice(0, recentTriedAgentKeys.length - MAX_RECENT_TRIED_AGENT_KEYS)
  }
}

/** Extract the call id from an `incoming_call` interaction id (`call-ring-<call_id>`), when present. */
export function callIdFromIncomingInteraction(interactionId: string): string | null {
  const match = /^call-ring-(.+)$/.exec(interactionId.trim())
  return match?.[1]?.trim() || null
}

function agentCallHeading({ call, agentName }: ActiveAgentCallEntry, nowMs: number) {
  const primary = displayParty(call.contact_name, call.number)
  // The phone names the agent it set up "Call agent"; on a call it is "your agent", as in every other sentence.
  const who = agentName.toLowerCase() === "call agent" ? "Your agent" : agentName
  const status = call.state === "active"
    ? `${who} on call · ${formatCallDuration(call.answered_at_ms ?? call.started_at_ms, nowMs)}`
    : `${who} is calling`
  return { primary, status }
}

const noopActions: InteractionActions = {
  answer: async () => {},
  sudo: async () => {},
  passkey: () => false,
}

export const incomingCallStyles = `
.terminal-os dialog.call-layer { position: fixed; inset: 0 auto auto 0; width: 100%; height: 100%; max-width: none; max-height: none; margin: 0; padding: 0; border: 0; color: var(--ink); background: var(--paper); }
.terminal-os dialog.call-layer:focus { outline: none; }
.terminal-os dialog.call-layer.incoming-call-screen[open] { display: flex; flex-direction: column; align-items: center; justify-content: space-between; box-sizing: border-box; padding: calc(var(--density-gap) * 2 + env(safe-area-inset-top, 0px)) calc(var(--density-gap) * 2.5) calc(var(--density-gap) * 2 + env(safe-area-inset-bottom)); background: var(--paper); color: var(--ink); }
.terminal-os .incoming-call-screen-top { flex: 0 1 46%; min-height: 0; overflow: auto; width: 100%; display: grid; grid-template-columns: minmax(0, 1fr); align-content: safe center; gap: calc(var(--density-gap) * 2.5); justify-items: center; text-align: center; }
.terminal-os .incoming-call-screen-badge { display: grid; place-items: center; width: calc(var(--px) * 64); height: calc(var(--px) * 64); border-radius: calc(var(--px) * 999); border: var(--rule); background: var(--panel); color: var(--ink); }
.terminal-os .incoming-call-screen-badge > .icon { width: calc(var(--px) * 28); height: calc(var(--px) * 28); }
.terminal-os .incoming-call-screen-head { display: grid; width: 100%; min-width: 0; gap: var(--density-gap); }
.terminal-os .incoming-call-screen-kicker { color: var(--ink); font-weight: 500; }
.terminal-os dialog.call-layer.incoming-call-screen[data-agent-call-fullscreen][open] { padding-inline: calc(var(--density-gap) * 2); padding-bottom: calc(24 * var(--px) + env(safe-area-inset-bottom, 0px)); }
.terminal-os [data-agent-call-fullscreen][data-has-transcript="true"] .incoming-call-screen-top { flex-basis: 32%; }
.terminal-os [data-agent-call-fullscreen] .phone-transcript { box-sizing: border-box; width: 100%; max-width: calc(var(--px) * 420); flex: 1 1 0; max-height: none; margin-block: calc(var(--density-gap) * 2); }
.terminal-os .incoming-call-screen-bottom { flex-shrink: 0; width: 100%; max-width: calc(var(--px) * 360); display: flex; flex-direction: column; gap: calc(var(--density-gap) * 2); }
.terminal-os dialog.call-layer .center-card-actions { gap: calc(var(--density-gap) * 1.5); }
.terminal-os dialog.call-layer .center-card-actions > button.work-choice { flex: 1 1 0; height: auto; min-height: calc(var(--px) * 48); border-radius: calc(var(--density-radius) * 1.5); }
.terminal-os .incoming-call-screen-actions { width: 100%; display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: calc(var(--density-gap) * 1.5); }
.terminal-os .incoming-call-screen-actions > button,
.terminal-os .incoming-call-screen-actions > button.button-danger.button-danger,
.terminal-os .incoming-call-screen-actions > button.button-success.button-success,
.terminal-os .incoming-call-screen-actions > button.button-secondary.button-secondary { width: 100%; height: auto; min-height: calc(var(--px) * 54); justify-content: center; border-radius: calc(var(--density-radius) * 1.5); corner-shape: round; font-weight: 600; }
.terminal-os .incoming-call-screen-actions > button.button-danger.button-danger[data-solid="true"],
.terminal-os .center-view.incoming-call-banners :is(.center-card-actions, [data-call-actions]) > .button-danger.button-danger[data-solid="true"] { background: var(--call-decline-fill); color: var(--call-action-label); }
.terminal-os .incoming-call-screen-actions > button.button-danger.button-danger[data-solid="true"]:hover:not(:disabled),
.terminal-os .center-view.incoming-call-banners :is(.center-card-actions, [data-call-actions]) > .button-danger.button-danger[data-solid="true"]:hover:not(:disabled) { background: color-mix(in srgb, var(--call-decline-fill) 88%, var(--call-action-label)); }
.terminal-os .incoming-call-screen-actions > button.button-success.button-success[data-solid="true"],
.terminal-os .center-view.incoming-call-banners :is(.center-card-actions, [data-call-actions]) > .button-success.button-success[data-solid="true"] { background: var(--call-accept-fill); color: var(--call-action-label); }
.terminal-os .incoming-call-screen-actions > button.button-success.button-success[data-solid="true"]:hover:not(:disabled),
.terminal-os .center-view.incoming-call-banners :is(.center-card-actions, [data-call-actions]) > .button-success.button-success[data-solid="true"]:hover:not(:disabled) { background: color-mix(in srgb, var(--call-accept-fill) 88%, var(--call-action-label)); }
.terminal-os .incoming-call-screen-actions > button:only-child { grid-column: 1 / -1; }
.terminal-os .incoming-call-screen-actions > button.incoming-call-choice-wide { grid-column: 1 / -1; min-height: calc(var(--px) * 46); }
.terminal-os .incoming-call-screen-bar { width: 100%; display: flex; align-items: center; justify-content: flex-start; flex-shrink: 0; }
.terminal-os .incoming-call-minimize-btn { display: inline-flex; align-items: center; gap: calc(var(--px) * 6); min-height: calc(var(--px) * 36); padding: 0 calc(var(--density-pad-inline) * 1.1); border: var(--rule); border-radius: calc(var(--px) * 999); background: var(--panel); color: var(--ink); font: inherit; font-weight: 600; cursor: var(--cursor-pointer); }
.terminal-os .incoming-call-minimize-btn > .icon { width: calc(var(--px) * 16); height: calc(var(--px) * 16); flex: 0 0 auto; }
.terminal-os .incoming-call-screen .incoming-call-unlock-cue { appearance: none; border: 0; background: transparent; padding: calc(var(--density-gap) * 0.5) calc(var(--density-gap) * 2) calc(var(--px) * 4); min-height: calc(var(--px) * 44); width: 100%; display: grid; justify-items: center; gap: calc(var(--px) * 8); color: var(--muted); font: inherit; font-weight: 600; cursor: var(--cursor-pointer); }
.terminal-os .incoming-call-screen .incoming-call-home-bar { width: calc(var(--px) * 134); height: calc(var(--px) * 5); border-radius: calc(var(--px) * 999); background: color-mix(in srgb, var(--ink) 55%, transparent); }
.terminal-os .shell dialog.call-layer.incoming-call-screen .prompt-bar.call-phone-prompt,
.terminal-os .incoming-call-screen .call-phone-prompt { grid-area: auto; position: static; inset: auto; transform: none; transition: none; padding: 0; width: 100%; min-width: 0; }
.terminal-os .incoming-call-screen .call-phone-prompt .prompt-box { display: grid; grid-template-columns: minmax(0, 1fr) auto; align-items: center; gap: var(--density-pad-block); padding: calc(var(--density-pad-block) * 1.5) var(--density-pad-inline); border-radius: calc(var(--density-radius) * 2.5); }
.terminal-os .incoming-call-screen .call-phone-prompt .prompt-box[data-dictating="true"] { grid-template-columns: minmax(0, 1fr); }
.terminal-os .incoming-call-screen .call-phone-prompt .call-prompt-input { width: 100%; min-width: 0; border: 0; background: transparent; color: var(--ink); font: inherit; outline: 0; padding: calc(var(--density-pad-block) * 1.25) var(--density-pad-block); }
.terminal-os .incoming-call-screen .call-phone-prompt .call-prompt-input::placeholder { color: var(--muted); }
.terminal-os .incoming-call-screen .call-phone-prompt .call-prompt-controls { display: flex; align-items: center; gap: var(--density-pad-block); min-width: 0; }
.terminal-os .incoming-call-screen .call-phone-prompt .prompt-toolbar { display: inline-flex; align-items: center; gap: var(--density-pad-block); flex: 0 0 auto; }
.terminal-os .incoming-call-screen .call-phone-prompt .prompt-icon-button,
.terminal-os .incoming-call-screen .call-phone-prompt .send-button { width: calc(var(--px) * 32); height: calc(var(--px) * 32); border-radius: calc(var(--px) * 999); }
.terminal-os .incoming-call-screen .call-phone-prompt .prompt-icon-button[data-dictation-phase="listening"],
.terminal-os .center-view.incoming-call-banners .call-banner-guidance .prompt-icon-button[data-dictation-phase="listening"],
.terminal-os .incoming-call-screen .call-phone-prompt .prompt-icon-button[data-action="cancel-call-dictation"],
.terminal-os .center-view.incoming-call-banners .call-banner-guidance .prompt-icon-button[data-action="cancel-call-dictation"] { border: var(--rule); border-color: color-mix(in srgb, var(--ink) 16%, transparent); background: color-mix(in srgb, var(--ink) 8%, transparent); color: var(--ink); }
.terminal-os .call-guidance-note { margin: var(--density-pad-block) 0 0; color: var(--muted); text-align: center; }
.terminal-os .call-guidance-note[role="alert"] { color: var(--danger); font-weight: 500; }

.terminal-os .center-view.incoming-call-banners { --call-banners-top: calc(var(--system-row-h) + var(--density-gap) * 1.5); position: fixed; margin: 0; padding: 0; border: 0; inset: auto; overflow-x: visible; overflow-y: auto; overscroll-behavior: contain; max-height: calc(100dvh - var(--call-banners-top) - var(--density-gap) * 1.5); background: transparent; color: var(--ink); z-index: calc(var(--z-toast) + 1); top: var(--call-banners-top); right: calc(var(--density-gap) * 1.5); display: grid; align-content: start; gap: var(--density-gap); width: min(calc(var(--px) * 380), calc(100vw - var(--density-gap) * 3)); pointer-events: none; }
.terminal-os .shell[data-has-call-dock="true"] .center-view.incoming-call-banners,
.terminal-os[data-has-call-dock="true"] .center-view.incoming-call-banners { --call-banners-top: calc(var(--system-row-h) + var(--call-dock-h, calc(var(--density-row-compact) + var(--density-gap) * 1.2 + var(--px))) + var(--density-gap) * 1.5); }
@media (max-width: 700px) { .terminal-os .center-view.incoming-call-banners { --call-banners-top: calc(max(var(--system-row-h, 0px), env(safe-area-inset-top, 0px)) + var(--density-gap)); left: var(--density-gap); right: var(--density-gap); width: auto; } }
.terminal-os .center-view.incoming-call-banners > .incoming-call-banner-wrap { pointer-events: auto; }
.terminal-os .center-view.incoming-call-banners > .live-call-panel { pointer-events: auto; display: grid; gap: var(--density-gap); min-width: 0; max-height: 80dvh; overflow: auto; padding: calc(var(--density-gap) * 1.5); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); text-align: start; box-shadow: var(--window-shadow); }
.terminal-os .center-view.incoming-call-banners .center-card { box-shadow: var(--window-shadow); }
.terminal-os .center-view.incoming-call-banners .call-banner-caller { display: grid; gap: calc(var(--density-pad-block) / 2); }
.terminal-os .center-view.incoming-call-banners .call-banner-primary { display: block; color: var(--ink); font-weight: 700; overflow-wrap: anywhere; line-height: 1.3; }
.terminal-os .center-view.incoming-call-banners .call-banner-status { display: block; color: var(--muted); overflow-wrap: anywhere; font-variant-numeric: tabular-nums; line-height: 1.3; }
.terminal-os .center-view.incoming-call-banners .call-banner-note { display: block; color: var(--muted); line-height: 1.35; }
.terminal-os .call-banner-reconnecting { display: inline-flex; align-items: center; justify-self: start; padding: calc(var(--density-pad-block) / 2) var(--density-pad-inline); border: var(--rule); border-radius: calc(var(--px) * 999); background: var(--paper); color: var(--muted); font-weight: 600; line-height: 1.2; }
.terminal-os .incoming-call-screen-head .call-banner-reconnecting { justify-self: center; }
.terminal-os .center-view.incoming-call-banners [data-call-actions] { display: flex; align-items: center; gap: var(--density-gap); flex-wrap: wrap; }
.terminal-os .center-view.incoming-call-banners :is(.center-card-actions, [data-call-actions]) > :is(.button-inverted, .button-danger, .button-success) { height: var(--density-row-compact); min-height: var(--density-row-compact); padding: 0 calc(var(--density-pad-inline) + var(--density-pad-block) / 4); border-radius: calc(var(--density-radius) * 0.75); }
.terminal-os .center-view.incoming-call-banners .center-card-actions > .button-danger[aria-busy="true"],
.terminal-os .center-view.incoming-call-banners .call-banner-actions > .button-danger[aria-busy="true"] { display: inline-flex; align-items: center; gap: calc(var(--px) * 6); opacity: 1; cursor: progress; }
.terminal-os .center-view.incoming-call-banners .center-card-actions > .button-danger[aria-busy="true"]::after,
.terminal-os .center-view.incoming-call-banners .call-banner-actions > .button-danger[aria-busy="true"]::after {
  content: ""; display: inline-block; width: calc(var(--px) * 12); height: calc(var(--px) * 12); flex: 0 0 auto; border-radius: 50%;
  border: calc(var(--px) * 1.5) solid color-mix(in srgb, currentColor 25%, transparent); border-top-color: currentColor;
  animation: phone-control-spin calc(var(--ms) * 900) linear infinite; will-change: transform;
}
@media (prefers-reduced-motion: reduce) {
  .terminal-os .center-view.incoming-call-banners .center-card-actions > .button-danger[aria-busy="true"]::after,
  .terminal-os .center-view.incoming-call-banners .call-banner-actions > .button-danger[aria-busy="true"]::after {
    animation: none; border-color: currentColor;
  }
}
.terminal-os .center-view.incoming-call-banners .call-banner-guidance-wrap { display: grid; gap: var(--density-pad-block); }
.terminal-os .center-view.incoming-call-banners .call-banner-guidance { display: flex; align-items: center; gap: var(--density-pad-block); padding: calc(var(--density-pad-block) * 0.75) calc(var(--density-pad-block) * 1.25) calc(var(--density-pad-block) * 0.75) var(--density-pad-inline); border: var(--rule); border-radius: calc(var(--density-radius) * 1.25); background: var(--paper); }
.terminal-os .center-view.incoming-call-banners .call-banner-guidance[data-dictating="true"] { display: grid; grid-template-columns: minmax(0, 1fr); }
.terminal-os .center-view.incoming-call-banners .call-banner-guidance-controls { display: flex; align-items: center; gap: var(--density-pad-block); min-width: 0; }
.terminal-os .center-view.incoming-call-banners .call-banner-guidance input { flex: 1 1 0; min-width: 0; border: 0; background: transparent; color: var(--ink); font: inherit; outline: 0; height: var(--density-row-compact); padding: 0; }
.terminal-os .center-view.incoming-call-banners .call-banner-guidance input::placeholder { color: var(--muted); }
.terminal-os .center-view.incoming-call-banners .call-banner-guidance .prompt-icon-button,
.terminal-os .center-view.incoming-call-banners .call-banner-guidance .send-button { width: var(--density-row-compact); height: var(--density-row-compact); border-radius: calc(var(--px) * 999); flex: 0 0 auto; }
.terminal-os .center-view.incoming-call-banners .call-guidance-note { text-align: left; }
`

const fallbackDictationNavigator: Pick<Navigator, "dictation" | "openViewLink"> = {
  dictation: {} as Navigator["dictation"],
  openViewLink: (() => ({ close() {} })) as unknown as Navigator["openViewLink"],
}

const fallbackRemoteAudioNavigator: Pick<Navigator, "requestKernel" | "watchKernelFeed"> = {
  requestKernel: async () => { throw new Error("Machine connection unavailable.") },
  watchKernelFeed: () => () => {},
}

export interface ClaimedRemoteCall {
  readonly kernelId: KernelId
  readonly callId: string
  readonly streamId?: string
}

/** Formats caller primary + secondary lines for an active remote-audio call banner. */
export function formatRemoteCallCopy(call: CallSnapshot): { readonly primary: string; readonly subtitle: string | null } {
  const formattedNumber = call.number ? formatDialNumber(call.number) : ""
  const name = call.contact_name?.trim() || ""
  if (name) return { primary: name, subtitle: formattedNumber || null }
  return { primary: formattedNumber || "Unknown caller", subtitle: null }
}

/** How long the "Sent to call agent." confirmation stays before clearing (row 2241). */
export const callGuidanceNoteDismissMs = 4_000

const CallGuidanceComposer = memo(function CallGuidanceComposer({
  variant,
  targetKey,
  placeholder,
  disabled,
  kernelId,
  navigator,
  dictationRecorder,
  onOpenDictationSettings,
  onSubmit,
}: {
  readonly variant: "banner" | "phone"
  readonly targetKey: string
  readonly placeholder: string
  readonly disabled: boolean
  readonly kernelId: KernelId
  readonly navigator?: Pick<Navigator, "dictation" | "openViewLink"> | undefined
  readonly dictationRecorder?: DictationRecorder | undefined
  readonly onOpenDictationSettings?: ((kernelId: KernelId) => void) | undefined
  readonly onSubmit: (text: string) => void | Promise<unknown>
}) {
  const inputRef = useRef<HTMLInputElement>(null)
  const [text, setText] = useState("")
  const [note, setNote] = useState<string | null>(null)
  const [dictationProblem, setDictationProblem] = useState<string | null>(null)
  const [sending, setSending] = useState(false)
  const latestTextRef = useRef(text)
  latestTextRef.current = text
  useEffect(() => { setDictationProblem(null) }, [targetKey])
  useEffect(() => {
    if (note !== "Sent to call agent.") return
    const timer = setTimeout(() => setNote(current => current === "Sent to call agent." ? null : current), callGuidanceNoteDismissMs)
    return () => clearTimeout(timer)
  }, [note])

  const dictation = useDictation(
    {
      recorder: dictationRecorder,
      navigator: navigator ?? fallbackDictationNavigator,
      kernelId,
    },
    words => {
      const next = insertDictatedWords(latestTextRef.current, { start: latestTextRef.current.length, end: latestTextRef.current.length }, words).text
      latestTextRef.current = next
      setText(next)
    },
    message => setDictationProblem(message),
    targetKey,
    () => {
      if (onOpenDictationSettings) onOpenDictationSettings(kernelId)
      else setDictationProblem("Set up dictation in Voice settings to speak guidance.")
    },
  )

  const displayedText = dictation.partialText ? insertDictatedWords(text, { start: text.length, end: text.length }, dictation.partialText).text : text
  const dictating = dictation.phase !== "idle"
  const canSend = !disabled && !sending && (displayedText.trim().length > 0 || dictating)
  const micLabel = dictation.phase === "listening" ? "Stop dictation" : dictation.phase === "transcribing" ? "Transcribing…" : "Dictate to call agent"

  const toggleMic = () => {
    setDictationProblem(null)
    if (variant === "phone") inputRef.current?.blur()
    else inputRef.current?.focus()
    dictation.toggle()
  }

  const cancelDictation = () => {
    setDictationProblem(null)
    dictation.cancel()
  }

  const handleEdit = (value: string) => {
    if (dictation.phase !== "idle") dictation.cancel()
    setDictationProblem(null)
    setText(value)
    if (note) setNote(null)
  }

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    if (disabled || sending) return
    setSending(true)
    setNote(null)
    try {
      let payload = displayedText.trim()
      if (dictation.phase !== "idle") {
        const visiblePartial = dictation.partialText
        const finished = await dictation.finish()
        if (finished.cancelled) return
        const latest = latestTextRef.current
        if (!finished.words && visiblePartial) {
          payload = insertDictatedWords(latest, { start: latest.length, end: latest.length }, visiblePartial).text.trim()
        } else {
          payload = latest.trim()
        }
      }
      if (!payload) return
      await onSubmit(payload)
      latestTextRef.current = ""
      setText("")
      setNote("Sent to call agent.")
    } catch (err) {
      setNote(err instanceof Error ? err.message : String(err))
    } finally {
      setSending(false)
    }
  }

  const dictationErrorBanner = dictationProblem ? (
    <DictationBanner
      problem={dictationProblem}
      actionLabel={dictation.canUnmuteMic ? "Unmute" : undefined}
      actionBusy={dictation.unmuting}
      onAction={dictation.canUnmuteMic ? () => { void dictation.unmuteAndRetry() } : undefined}
      onDismiss={() => setDictationProblem(null)}
    />
  ) : null

  const micButton = (
    <button
      type="button"
      className={`prompt-icon-button${dictating ? " active" : ""}`}
      data-action="toggle-microphone"
      data-dictation-phase={dictation.phase}
      aria-label={micLabel}
      aria-pressed={dictation.phase === "listening"}
      aria-busy={dictation.phase === "transcribing" || undefined}
      disabled={disabled || sending}
      onMouseDown={event => { if (variant === "phone") event.preventDefault() }}
      onPointerDown={event => { if (variant === "phone") event.preventDefault() }}
      onClick={toggleMic}
    >
      <Icon name={dictation.phase === "listening" ? "stop" : "mic"} />
    </button>
  )

  const sendButton = (
    <button
      type="submit"
      className="send-button"
      data-action="send-call-guidance"
      aria-label="Send to call agent"
      disabled={!canSend}
    >
      <Icon name="send" />
    </button>
  )

  if (variant === "phone") {
    return (
      <div className="prompt-bar call-phone-prompt" data-phone-call-prompt>
        {dictationErrorBanner}
        <form className="prompt-box" data-dictating={dictating ? "true" : undefined} onSubmit={event => { void submit(event) }}>
          <input
            ref={inputRef}
            type="text"
            className="call-prompt-input"
            data-dictation-own
            value={displayedText}
            placeholder={placeholder}
            aria-label={placeholder}
            disabled={disabled || sending}
            onChange={event => handleEdit(event.currentTarget.value)}
          />
          {dictating ? (
            <div className="call-prompt-controls">
              <button
                type="button"
                className="prompt-icon-button"
                data-action="cancel-call-dictation"
                aria-label="Cancel dictation"
                onMouseDown={event => event.preventDefault()}
                onPointerDown={event => event.preventDefault()}
                onClick={cancelDictation}
              >
                <Icon name="close" />
              </button>
              <DictationWaveform phase={dictation.phase} levels={dictation.levels} levelFeed={dictation.levelFeed} />
              <span className="prompt-toolbar">
                {micButton}
                {sendButton}
              </span>
            </div>
          ) : (
            <span className="prompt-toolbar">
              {micButton}
              {sendButton}
            </span>
          )}
        </form>
        {note ? <p className="call-guidance-note" role="status" data-call-guidance-note><span>{note}</span></p> : null}
      </div>
    )
  }

  return (
    <div className="call-banner-guidance-wrap">
      {dictationErrorBanner}
      <form className="call-banner-guidance" data-call-banner-guidance data-dictating={dictating ? "true" : undefined} onSubmit={event => { void submit(event) }}>
        <input
          ref={inputRef}
          type="text"
          data-dictation-own
          value={displayedText}
          placeholder={placeholder}
          aria-label={placeholder}
          disabled={disabled || sending}
          onChange={event => handleEdit(event.currentTarget.value)}
        />
        {dictating ? (
          <div className="call-banner-guidance-controls">
            <button
              type="button"
              className="prompt-icon-button"
              data-action="cancel-call-dictation"
              aria-label="Cancel dictation"
              onClick={cancelDictation}
            >
              <Icon name="close" />
            </button>
            <DictationWaveform phase={dictation.phase} levels={dictation.levels} levelFeed={dictation.levelFeed} />
            {micButton}
            {sendButton}
          </div>
        ) : (
          <>
            {micButton}
            {sendButton}
          </>
        )}
      </form>
      {note ? <p className="call-guidance-note" role="status" data-call-guidance-note><span>{note}</span></p> : null}
    </div>
  )
})

const AgentTranscript = memo(function AgentTranscript({ entry, openViewLink }: {
  readonly entry: ActiveAgentCallEntry
  readonly openViewLink: Navigator["openViewLink"] | undefined
}) {
  const client = useMachinePhoneClient(openViewLink, entry.kernel.id)
  const lines = useCallTranscript(client, entry.call)
  return <CallTranscript lines={lines} />
})

const LOCKED_CALL_SWIPE_UP_PX = 48

const ActiveAgentCallScreen = memo(function ActiveAgentCallScreen({
  entry,
  currentMs,
  pending,
  hangingUp,
  reconnecting,
  audioDisabled,
  waitingAudio,
  handover,
  openViewLink,
  dictationNavigator,
  dictationRecorder,
  onOpenDictationSettings,
  onAgentCallAudioRoute,
  onAgentCallAction,
  onGuideAgentCall,
  onUnlockRequest,
  onMinimize,
  locked,
}: {
  readonly locked: boolean
  readonly entry: ActiveAgentCallEntry
  readonly currentMs: number
  readonly pending: boolean
  readonly hangingUp: boolean
  readonly reconnecting: boolean
  readonly audioDisabled: boolean
  readonly waitingAudio: "mute" | "speaker" | null
  readonly handover: ReturnType<typeof renderCenterInteractionCard> | null
  readonly openViewLink: Navigator["openViewLink"] | undefined
  readonly dictationNavigator: Pick<Navigator, "dictation" | "openViewLink"> | undefined
  readonly dictationRecorder: DictationRecorder | undefined
  readonly onOpenDictationSettings: ((kernelId: KernelId) => void) | undefined
  readonly onAgentCallAudioRoute: ((entry: ActiveAgentCallEntry, muted: boolean, speaker: boolean) => void) | undefined
  readonly onAgentCallAction: ((entry: ActiveAgentCallEntry, action: "hangup" | "take_over", onThisDevice: boolean) => void) | undefined
  readonly onGuideAgentCall: ((entry: ActiveAgentCallEntry, text: string) => void | Promise<unknown>) | undefined
  readonly onUnlockRequest?: ((initialDigit?: string) => void) | undefined
  readonly onMinimize?: (() => void) | undefined
}) {
  const copy = agentCallHeading(entry, currentMs)
  const client = useMachinePhoneClient(openViewLink, entry.kernel.id)
  // The kernel gives a locked phone no words of a call; they are read once it is unlocked.
  const lines = useCallTranscript(locked ? null : client, locked ? null : entry.call)
  const swipeStartYRef = useRef<number | null>(null)
  const startsOnCallControl = (target: EventTarget | null) =>
    Boolean(target && typeof (target as Element).closest === "function" && (target as Element).closest("button:not([data-action='lock-swipe-unlock']), input, textarea"))
  const finishSwipe = (endY: number) => {
    const startY = swipeStartYRef.current
    swipeStartYRef.current = null
    if (locked && onUnlockRequest && startY !== null && startY - endY >= LOCKED_CALL_SWIPE_UP_PX) {
      onUnlockRequest()
    }
  }
  return (
    <CallScreen
      className="incoming-call-screen"
      role="dialog"
      aria-modal="true"
      aria-label={copy.primary}
      data-agent-call-fullscreen={entry.call.call_id}
      data-over-lock={locked ? "true" : undefined}
      data-reconnecting={reconnecting ? "true" : undefined}
      data-has-transcript={lines.length > 0 ? "true" : undefined}
      onPointerDown={event => {
        if (!locked || !onUnlockRequest || startsOnCallControl(event.target)) return
        swipeStartYRef.current = event.clientY
      }}
      onPointerUp={event => {
        if (!locked || !onUnlockRequest) return
        finishSwipe(event.clientY)
      }}
      onTouchStart={event => {
        if (!locked || !onUnlockRequest || event.touches.length !== 1 || startsOnCallControl(event.target)) return
        swipeStartYRef.current = event.touches[0]!.clientY
      }}
      onTouchEnd={event => {
        if (!locked || !onUnlockRequest || event.changedTouches.length === 0) return
        finishSwipe(event.changedTouches[0]!.clientY)
      }}
      onKeyDown={event => {
        if (!locked || !onUnlockRequest || event.metaKey || event.ctrlKey || event.altKey) return
        if (event.key === "ArrowUp") {
          event.preventDefault()
          onUnlockRequest()
        } else if (event.key >= "0" && event.key <= "9") {
          event.preventDefault()
          onUnlockRequest(event.key)
        }
      }}
    >
      {!locked && onMinimize ? (
        <div className="incoming-call-screen-bar">
          <button
            type="button"
            className="incoming-call-minimize-btn"
            data-action="minimize-agent-call"
            onClick={onMinimize}
          >
            <Icon name="down" />
            <span>Use phone</span>
          </button>
        </div>
      ) : null}
      <div className="incoming-call-screen-top" data-incoming-call-caller>
        <CallerAvatar name={entry.call.contact_name} />
        <div className="incoming-call-screen-head">
          <CallerHeading name={copy.primary} number={entry.call.number} />
          <small className="incoming-call-screen-kicker" data-call-status-line>{copy.status}</small>
          {reconnecting ? <small className="call-banner-reconnecting" data-call-reconnecting>Reconnecting</small> : null}
        </div>
      </div>
      <CallTranscript lines={lines} />
      <div className="incoming-call-screen-bottom">
        {handover}
        <div className="phone-incall-controls" role="group" aria-label="In-call controls">
          <button
            type="button"
            className="phone-control-btn"
            data-action="phone-mute"
            aria-pressed={entry.call.muted}
            aria-busy={waitingAudio === "mute" || undefined}
            disabled={audioDisabled}
            onClick={() => onAgentCallAudioRoute?.(entry, !entry.call.muted, entry.call.speaker)}
          >
            <Icon name={entry.call.muted ? "mic-off" : "mic"} />
            <span>{muteLabel(entry.call)}</span>
          </button>
          <button
            type="button"
            className="phone-control-btn"
            data-action="phone-speaker"
            aria-pressed={entry.call.speaker}
            aria-busy={waitingAudio === "speaker" || undefined}
            disabled={audioDisabled}
            onClick={() => onAgentCallAudioRoute?.(entry, entry.call.muted, !entry.call.speaker)}
          >
            <Icon name="speaker" />
            <span>Speaker</span>
          </button>
        </div>
        {entry.actionError ? (
          <p className="call-guidance-note" role="alert" data-call-action-error>
            {entry.actionError}
          </p>
        ) : null}
        {entry.audioError ? (
          <p className="call-guidance-note" role="status" data-call-audio-error>
            {entry.audioError}
          </p>
        ) : null}
        {locked ? null : <CallGuidanceComposer
          variant="phone"
          targetKey={`agent-phone:${entry.key}`}
          placeholder="Guide your agent…"
          disabled={pending}
          kernelId={entry.kernel.id}
          navigator={dictationNavigator}
          dictationRecorder={dictationRecorder}
          onOpenDictationSettings={onOpenDictationSettings}
          onSubmit={text => onGuideAgentCall?.(entry, text)}
        />}
        <div className="incoming-call-screen-actions phone-conversation-actions" data-incoming-call-actions>
          {!handover ? <button
            type="button"
            className="button-inverted"
            data-choice-id="take_over"
            disabled={pending}
            onClick={() => onAgentCallAction?.(entry, "take_over", true)}
          >
            Take over
          </button> : null}
          {/* On the right in every state of a call: a second press in the same place never ends it. */}
          <HangUpButton busy={hangingUp} onHangup={() => onAgentCallAction?.(entry, "hangup", true)} />
        </div>
        {locked && onUnlockRequest ? (
          <button
            type="button"
            className="incoming-call-unlock-cue"
            data-action="lock-swipe-unlock"
            onClick={() => onUnlockRequest()}
          >
            <span>Swipe up to unlock</span>
            <span className="incoming-call-home-bar" aria-hidden="true" />
          </button>
        ) : null}
      </div>
    </CallScreen>
  )
})

const incomingCallSurfaceStyles = notificationCenterStyles + incomingCallStyles + conversationMaterial + personCallBannerStyles + callAgentWhyStyles
warmHeadStyle("incoming-call-surface", incomingCallSurfaceStyles)

export const IncomingCallSurface = memo(function IncomingCallSurface({
  entries,
  agentCalls = [],
  answered = [],
  remoteCalls = [],
  claimedRemoteCall = null,
  remoteAudioOverride,
  audioDriver,
  device,
  compact,
  locked = false,
  lockOwnedCallId = null,
  lockPlacingEmergency = false,
  suppressLockedAgentCallId = null,
  minimizedAgentCallId: controlledMinimizedAgentCallId,
  onMinimizedAgentCallIdChange,
  onUnlockLockedAgentCall,
  localKernelId = null,
  pendingKeys,
  requestedAgentKeys,
  incomingActionErrors,
  pendingAgentCallKeys = new Set(),
  navigator,
  dictationRecorder,
  onOpenDictationSettings,
  onAnswer,
  onGuideIncoming,
  onAgentCallAction,
  onAgentCallAudioRoute,
  onGuideAgentCall,
  onClearClaimedRemoteCall,
  onRemoteAudioAction,
  onCallScreenDrawn,
  now = Date.now,
}: {
  readonly entries: readonly InboxEntry[]
  readonly answered?: readonly ActivePersonCallEntry[]
  readonly agentCalls?: readonly ActiveAgentCallEntry[] | undefined
  readonly remoteCalls?: readonly ActiveRemoteCallEntry[] | undefined
  readonly claimedRemoteCall?: ClaimedRemoteCall | null | undefined
  readonly remoteAudioOverride?: ActiveRemoteCallAudio | null | undefined
  readonly audioDriver?: LiveAudioDriver | undefined
  readonly device: PersonDocDevice
  readonly compact: boolean
  readonly locked?: boolean | undefined
  readonly lockOwnedCallId?: string | null | undefined
  readonly lockPlacingEmergency?: boolean | undefined
  /** Hides the locked agent call overlay while the person enters their PIN on the lock screen (Row 2390). */
  readonly suppressLockedAgentCallId?: string | null | undefined
  /** Keeps an unlocked agent call docked in CallDock so the open phone stays usable (Row 2390). */
  readonly minimizedAgentCallId?: string | null | undefined
  readonly onMinimizedAgentCallIdChange?: ((callId: string | null) => void) | undefined
  readonly onUnlockLockedAgentCall?: ((callId: string, initialDigit?: string) => void) | undefined
  readonly localKernelId?: KernelId | null | undefined
  readonly pendingKeys: ReadonlySet<string>
  /** Incoming calls where the person already asked the agent to answer, surviving a brief optimistic dismiss before a refusal card returns. */
  readonly requestedAgentKeys?: ReadonlySet<string> | undefined
  readonly incomingActionErrors?: ReadonlyMap<string, string> | undefined
  readonly pendingAgentCallKeys?: ReadonlySet<string> | undefined
  readonly navigator?: Partial<Pick<Navigator, "dictation" | "openViewLink" | "requestKernel" | "watchKernelFeed" | "kernels">> | undefined
  readonly dictationRecorder?: DictationRecorder | undefined
  readonly onOpenDictationSettings?: ((kernelId: KernelId) => void) | undefined
  readonly onAnswer: (entry: InboxEntry, choiceId: string, onThisDevice: boolean) => void
  readonly onGuideIncoming?: ((entry: InboxEntry, text: string, onThisDevice: boolean) => void | Promise<unknown>) | undefined
  readonly onAgentCallAction?: ((entry: ActiveAgentCallEntry, action: "hangup" | "take_over", onThisDevice: boolean) => void) | undefined
  readonly onAgentCallAudioRoute?: ((entry: ActiveAgentCallEntry, muted: boolean, speaker: boolean) => void) | undefined
  readonly onGuideAgentCall?: ((entry: ActiveAgentCallEntry, text: string) => void | Promise<unknown>) | undefined
  readonly onClearClaimedRemoteCall?: (() => void) | undefined
  readonly onRemoteAudioAction?: ((action: "mute" | "unmute" | "switch_to_phone" | "hangup") => void) | undefined
  /** The full-screen ringing screen is drawn and its Answer button can be pressed. */
  readonly onCallScreenDrawn?: CallScreenDrawn | undefined
  readonly now?: (() => number) | undefined
}) {
  useHeadStyle("incoming-call-surface", incomingCallSurfaceStyles)
  const audioNavigator: Pick<Navigator, "requestKernel" | "watchKernelFeed"> =
    navigator?.requestKernel && navigator?.watchKernelFeed
      ? { requestKernel: navigator.requestKernel, watchKernelFeed: navigator.watchKernelFeed }
      : fallbackRemoteAudioNavigator
  const dictationNavigator: Pick<Navigator, "dictation" | "openViewLink"> | undefined =
    navigator?.dictation && navigator?.openViewLink
      ? { dictation: navigator.dictation, openViewLink: navigator.openViewLink }
      : undefined
  const remoteAudioController = useRemoteCallAudio(audioNavigator, audioDriver)
  const effectiveRemoteAudio = remoteAudioOverride !== undefined ? remoteAudioOverride : remoteAudioController.active

  const matchedClaimedRemote = claimedRemoteCall
    ? remoteCalls.find(
      entry => entry.kernel.id === claimedRemoteCall.kernelId && entry.call.call_id === claimedRemoteCall.callId,
    ) ?? null
    : null

  const claimedStreamId = claimedRemoteCall?.streamId ?? matchedClaimedRemote?.streamId ?? null
  useEffect(() => {
    if (remoteAudioOverride !== undefined) return
    if (!claimedRemoteCall || !claimedStreamId) return
    void remoteAudioController.attach(claimedRemoteCall.kernelId, claimedRemoteCall.callId, claimedStreamId)
  }, [remoteAudioOverride, claimedRemoteCall?.kernelId, claimedRemoteCall?.callId, claimedStreamId, remoteAudioController.attach])

  const hadLiveRemoteRef = useRef(false)
  const hadActiveAudioRef = useRef(false)
  const lastClaimKeyRef = useRef<string | null>(null)
  const claimKey = claimedRemoteCall ? `${claimedRemoteCall.kernelId}\n${claimedRemoteCall.callId}\n${claimedStreamId ?? ""}` : null
  useEffect(() => {
    if (remoteAudioOverride !== undefined) return
    if (lastClaimKeyRef.current !== claimKey) {
      lastClaimKeyRef.current = claimKey
      hadLiveRemoteRef.current = false
      hadActiveAudioRef.current = false
    }
    if (!claimedRemoteCall) {
      remoteAudioController.stop()
      return
    }
    if (remoteAudioController.active) hadActiveAudioRef.current = true
    if (matchedClaimedRemote) hadLiveRemoteRef.current = true
    if ((hadLiveRemoteRef.current && !matchedClaimedRemote) || (hadActiveAudioRef.current && !remoteAudioController.active)) {
      hadLiveRemoteRef.current = false
      hadActiveAudioRef.current = false
      remoteAudioController.stop()
      onClearClaimedRemoteCall?.()
    }
  }, [remoteAudioOverride, claimKey, remoteAudioController.active, remoteAudioController.stop, claimedRemoteCall, matchedClaimedRemote, onClearClaimedRemoteCall])

  const onThisDevice = (kernel: OutlineKernel) => isRingingOnThisDevice({ interactionKernelId: kernel.id, localKernelId, device, compact })

  // Row 1268: deduplicate every active call strictly by call_id across all banner buckets
  // so one call renders at most once per client (precedence: remote audio > agent call > person call > ringing).
  const seenBannerCallIds = new Set<string>()
  const bannerRemoteCalls: ActiveRemoteCallEntry[] = []
  for (const entry of remoteCalls) {
    if (onThisDevice(entry.kernel)) continue
    if (!effectiveRemoteAudio) continue
    if (effectiveRemoteAudio.kernelId !== entry.kernel.id || effectiveRemoteAudio.callId !== entry.call.call_id) continue
    if (seenBannerCallIds.has(entry.call.call_id)) continue
    seenBannerCallIds.add(entry.call.call_id)
    bannerRemoteCalls.push(entry)
  }

  const [minimizedPersonCallId, setMinimizedPersonCallId] = useState<string | null>(null)
  const [uncontrolledMinimizedAgentCallId, setUncontrolledMinimizedAgentCallId] = useState<string | null>(null)
  const minimizedAgentCallId = controlledMinimizedAgentCallId !== undefined ? controlledMinimizedAgentCallId : uncontrolledMinimizedAgentCallId
  const setMinimizedAgentCallId = (next: string | null) => {
    if (onMinimizedAgentCallIdChange) onMinimizedAgentCallIdChange(next)
    else setUncontrolledMinimizedAgentCallId(next)
  }
  // A ringing call whose reason led to a settings page rings on as a banner above it.
  const [minimizedIncomingKey, setMinimizedIncomingKey] = useState<string | null>(null)
  const [revealedWhyKeys, setRevealedWhyKeys] = useState<ReadonlySet<string>>(() => new Set())
  const previousUnavailableRef = useRef<ReadonlySet<string>>(new Set())
  const [pendingRemoteHangups, setPendingRemoteHangups] = useState<ReadonlySet<string>>(() => new Set())
  const queuedRemoteHangupsRef = useRef<Map<string, { readonly callId: string; readonly run: () => Promise<void> }>>(new Map())
  const unmountedRef = useRef(false)
  useEffect(() => {
    unmountedRef.current = false
    return () => { unmountedRef.current = true }
  }, [])
  const remoteCallKeySummary = bannerRemoteCalls.map(entry => `${entry.key}:${entry.reconnecting ? "1" : "0"}`).join("\n")
  // Prop-driven fallback for callers/tests without navigator.kernels/requestKernel; when navigator.kernels
  // and navigator.requestKernel are present, queued remote hangups await whenKernelReady + fresh Call.status.
  useEffect(() => {
    if (navigator?.kernels && navigator?.requestKernel) return
    if (queuedRemoteHangupsRef.current.size === 0) return
    const byKey = new Map(bannerRemoteCalls.map(entry => [entry.key, entry]))
    const droppedKeys: string[] = []
    for (const [entryKey, queued] of queuedRemoteHangupsRef.current) {
      const current = byKey.get(entryKey)
      if (!current) {
        queuedRemoteHangupsRef.current.delete(entryKey)
        droppedKeys.push(entryKey)
        continue
      }
      if (current.reconnecting !== true && current.call.call_id === queued.callId) {
        queuedRemoteHangupsRef.current.delete(entryKey)
        void queued.run().finally(() => {
          setPendingRemoteHangups(prev => {
            if (!prev.has(entryKey)) return prev
            const next = new Set(prev)
            next.delete(entryKey)
            return next
          })
        })
      }
    }
    if (droppedKeys.length > 0) {
      setPendingRemoteHangups(prev => {
        const next = new Set(prev)
        for (const k of droppedKeys) next.delete(k)
        return next
      })
    }
  }, [navigator?.kernels, navigator?.requestKernel, remoteCallKeySummary, bannerRemoteCalls])
  const [triedAgentKeys, setTriedAgentKeys] = useState<ReadonlySet<string>>(() => new Set(recentTriedAgentKeys))
  const markTriedAgentKey = (key: string) => {
    rememberTriedAgentKey(key)
    setTriedAgentKeys(new Set(recentTriedAgentKeys))
  }
  const incomingKeys = entries.map(entry => entry.key).join("\n")
  const unavailableIncomingKeys = entries
    .filter(entry => entry.card.kind === "needs_you" && Boolean(entry.card.interaction.call?.agentUnavailable))
    .map(entry => entry.key)
    .join("\n")
  const revealWhy = useCallback((key: string) => {
    setRevealedWhyKeys(current => current.has(key) ? current : new Set(current).add(key))
  }, [])
  const isWhyRevealed = (key: string) => revealedWhyKeys.has(key) || triedAgentKeys.has(key) || Boolean(requestedAgentKeys?.has(key))
  useEffect(() => {
    const activeIncoming = new Set(incomingKeys.split("\n").filter(Boolean))
    if (minimizedIncomingKey && !activeIncoming.has(minimizedIncomingKey)) setMinimizedIncomingKey(null)
  }, [minimizedIncomingKey, incomingKeys])
  useEffect(() => {
    const activeKeys = new Set(incomingKeys.split("\n").filter(Boolean))
    const stillUnavailable = new Set(unavailableIncomingKeys.split("\n").filter(Boolean))
    const previouslyUnavailable = previousUnavailableRef.current
    previousUnavailableRef.current = stillUnavailable
    setRevealedWhyKeys(current => {
      if (current.size === 0) return current
      let changed = false
      for (const key of current) {
        if (!activeKeys.has(key) || (previouslyUnavailable.has(key) && !stillUnavailable.has(key))) {
          changed = true
          break
        }
      }
      if (!changed) return current
      const next = new Set<string>()
      for (const key of current) {
        if (activeKeys.has(key) && !(previouslyUnavailable.has(key) && !stillUnavailable.has(key))) {
          next.add(key)
        }
      }
      return next
    })
  }, [incomingKeys, unavailableIncomingKeys])
  const allAnsweredCallIdsKey = answered.map(entry => entry.callId).join("\n")
  useEffect(() => {
    if (!minimizedPersonCallId) return
    if (!allAnsweredCallIdsKey.split("\n").includes(minimizedPersonCallId)) {
      setMinimizedPersonCallId(null)
    }
  }, [minimizedPersonCallId, allAnsweredCallIdsKey])

  const allAgentCallIdsKey = agentCalls.map(entry => entry.call.call_id).join("\n")
  useEffect(() => {
    if (!minimizedAgentCallId) return
    if (!allAgentCallIdsKey.split("\n").includes(minimizedAgentCallId)) {
      if (onMinimizedAgentCallIdChange) onMinimizedAgentCallIdChange(null)
      else setUncontrolledMinimizedAgentCallId(null)
    }
  }, [minimizedAgentCallId, allAgentCallIdsKey, onMinimizedAgentCallIdChange])

  const fullScreenAgentCalls: ActiveAgentCallEntry[] = []
  const dockedAgentCalls: ActiveAgentCallEntry[] = []
  const bannerAgentCalls: ActiveAgentCallEntry[] = []
  for (const entry of agentCalls) {
    if (onThisDevice(entry.kernel)) {
      if (locked && suppressLockedAgentCallId === entry.call.call_id) continue
      if (!locked && minimizedAgentCallId === entry.call.call_id && !entry.handover) {
        dockedAgentCalls.push(entry)
      } else {
        fullScreenAgentCalls.push(entry)
      }
    } else if (!seenBannerCallIds.has(entry.call.call_id)) {
      seenBannerCallIds.add(entry.call.call_id)
      bannerAgentCalls.push(entry)
    }
  }

  const answeredHere = answered.find(entry =>
    onThisDevice(entry.kernel)
    && minimizedPersonCallId !== entry.callId
    && (!locked || (
      entry.callId !== lockOwnedCallId
      && !(lockPlacingEmergency && entry.call?.direction === "outbound" && entry.call.state !== "active")
    )),
  )
  const answeredElsewhere: ActivePersonCallEntry[] = []
  for (const entry of answered) {
    if (onThisDevice(entry.kernel) && minimizedPersonCallId !== entry.callId) continue
    if (seenBannerCallIds.has(entry.callId)) continue
    seenBannerCallIds.add(entry.callId)
    answeredElsewhere.push(entry)
  }

  const fullScreenIncoming: InboxEntry[] = []
  const bannerIncoming: InboxEntry[] = []
  for (const entry of entries) {
    if (onThisDevice(entry.kernel) && (locked || minimizedIncomingKey !== entry.key)) {
      fullScreenIncoming.push(entry)
    } else {
      const cid = entry.card.kind === "needs_you" ? callIdFromIncomingInteraction(entry.card.interaction.id) : null
      if (cid && seenBannerCallIds.has(cid)) continue
      if (cid) seenBannerCallIds.add(cid)
      bannerIncoming.push(entry)
    }
  }

  const [expandedPersonCalls, setExpandedPersonCalls] = useState<ReadonlySet<string>>(() => new Set())
  const answeredIdsKey = answeredElsewhere.map(entry => entry.callId).join("\n")
  useEffect(() => {
    const activeIds = new Set(answeredIdsKey.split("\n").filter(Boolean))
    setExpandedPersonCalls(previous => {
      let changed = false
      for (const id of previous) {
        if (!activeIds.has(id)) { changed = true; break }
      }
      if (!changed) return previous
      const next = new Set<string>()
      for (const id of previous) if (activeIds.has(id)) next.add(id)
      return next
    })
  }, [answeredIdsKey])
  const setPersonCallExpanded = (callId: string, nextExpanded: boolean) => {
    setExpandedPersonCalls(previous => {
      if (previous.has(callId) === nextExpanded) return previous
      const next = new Set(previous)
      if (nextExpanded) next.add(callId)
      else next.delete(callId)
      return next
    })
  }
  const dockedPersonCalls = answeredElsewhere.filter(entry => !expandedPersonCalls.has(entry.callId))
  const overlayPersonCalls = answeredElsewhere.filter(entry => expandedPersonCalls.has(entry.callId))

  const hasConnectedCall = agentCalls.some(entry => entry.call.state === "active")
    || bannerRemoteCalls.length > 0
    || answeredElsewhere.some(entry => entry.call?.state === "active")
  const [clockMs, setClockMs] = useState(now)
  useEffect(() => {
    if (!hasConnectedCall) return
    let timer: ReturnType<typeof setInterval> | undefined
    const start = () => {
      if (timer || (typeof document !== "undefined" && document.hidden)) return
      timer = setInterval(() => setClockMs(now()), 1000)
    }
    const stop = () => {
      if (!timer) return
      clearInterval(timer)
      timer = undefined
    }
    const onVisibility = () => {
      if (typeof document !== "undefined" && document.hidden) stop()
      else { setClockMs(now()); start() }
    }
    setClockMs(now())
    if (typeof document !== "undefined") document.addEventListener("visibilitychange", onVisibility)
    start()
    return () => {
      if (typeof document !== "undefined") document.removeEventListener("visibilitychange", onVisibility)
      stop()
    }
  }, [hasConnectedCall, now])

  const activeFullIncoming = fullScreenIncoming[0] ?? null
  useCallScreenDrawn(
    activeFullIncoming?.answerable && activeFullIncoming.card.kind === "needs_you" ? activeFullIncoming.card.interaction.id : null,
    onCallScreenDrawn,
  )

  if (entries.length === 0 && agentCalls.length === 0 && answered.length === 0 && bannerRemoteCalls.length === 0) return null
  const activeFullAgent = activeFullIncoming ? null : (fullScreenAgentCalls[0] ?? null)
  const currentMs = hasConnectedCall ? clockMs : now()

  // Only an actual handover request gets interaction actions. The call stays live while the person decides.
  const handoverCard = (call: ActiveAgentCallEntry, here: boolean) => {
    const entry = call.handover
    if (!entry || entry.card.kind !== "needs_you") return null
    const { interaction } = entry.card
    return renderCenterInteractionCard({
      interaction: here ? interaction : { ...interaction, choices: interaction.choices.filter(choice => choice.id !== "take_over") },
      failed: null,
      now: currentMs,
      pending: pendingKeys.has(entry.key),
      onRead: () => {},
      onSend: choice => onAnswer(entry, choice.id, here),
      onChooseFiles: () => {},
    }, {
      held: !entry.answerable,
      actions: noopActions,
      menu: () => null,
      summary: <span>{interaction.message}</span>,
    })
  }

  return (
    <>
      {answeredHere && dictationNavigator && !activeFullIncoming && !activeFullAgent ?
        <CallScreen aria-label="Phone call" data-over-lock={locked ? "true" : undefined}>
          <PhoneWindow
            navigator={dictationNavigator}
            initial={answeredHere.kernel.id}
            kernels={[answeredHere.kernel]}
            liveCallId={answeredHere.callId}
            locked={locked}
            onLeaveCall={() => setMinimizedPersonCallId(answeredHere.callId)}
            onOpenVoiceSettings={onOpenDictationSettings ? kernelId => {
              setMinimizedPersonCallId(answeredHere.callId)
              onOpenDictationSettings(kernelId)
            } : undefined}
          />
        </CallScreen> : null}
      {activeFullIncoming && activeFullIncoming.card.kind === "needs_you" ? (() => {
        const { interaction } = activeFullIncoming.card
        const caller = displayParty(interaction.call?.contactName, interaction.call?.number)
        const pending = pendingKeys.has(activeFullIncoming.key) || !activeFullIncoming.answerable
        const decline = interaction.choices.find(choice => choice.id === "decline" || choice.style === "danger")
        const answer = interaction.choices.find(choice => choice.id === "answer" || choice.style === "primary")
        const why = interaction.call?.agentUnavailable
        const extras = callChoices(interaction).filter(choice =>
          choice.id !== decline?.id
          && choice.id !== answer?.id
          && (!locked || choice.id === "agent_answers"),
        )
        const ordered = [
          ...extras,
          ...(decline ? [decline] : []),
          ...(answer && answer.id !== decline?.id ? [answer] : []),
        ]
        return (
          <CallScreen
            className="incoming-call-screen"
            role="dialog"
            aria-modal="true"
            aria-label={`Incoming call from ${caller}`}
            data-incoming-call-fullscreen={interaction.id}
            data-over-lock={locked ? "true" : undefined}
          >
            <div className="incoming-call-screen-top" data-incoming-call-caller>
              <div className="incoming-call-screen-badge" aria-hidden="true">
                <Icon name="phone" />
              </div>
              <div className="incoming-call-screen-head">
                <CallerHeading name={caller} />
                <small className="incoming-call-screen-kicker" data-incoming-call-kicker>{interaction.message}</small>
              </div>
            </div>
            <div className="incoming-call-screen-bottom">
              {incomingActionErrors?.get(activeFullIncoming.key) ? (
                <p className="call-guidance-note" role="alert" data-call-action-error>
                  {incomingActionErrors.get(activeFullIncoming.key)}
                </p>
              ) : null}
              <div className="incoming-call-screen-actions" data-incoming-call-actions>
                {ordered.map(choice => {
                  const isDanger = choice.style === "danger" || choice.id === "decline"
                  const isPrimary = choice.style === "primary" || choice.id === "answer"
                  const isWide = !isDanger && !isPrimary
                  return (
                    <button
                      key={choice.id}
                      type="button"
                      className={`${isDanger ? "button-danger" : isPrimary ? "button-success" : "button-secondary"}${isWide ? " incoming-call-choice-wide" : ""}`}
                      data-solid={isDanger || isPrimary ? "true" : undefined}
                      data-choice-id={choice.id}
                      disabled={pending}
                      onClick={() => {
                        if (choice.id === "agent_answers") {
                          markTriedAgentKey(activeFullIncoming.key)
                          if (why) return
                        }
                        onAnswer(activeFullIncoming, choice.id, true)
                      }}
                    >
                      {choice.label}
                    </button>
                  )
                })}
              </div>
              {!locked && offersCallAgent(interaction) ? (
                <CallGuidanceComposer
                  variant="phone"
                  targetKey={`incoming-phone:${activeFullIncoming.key}`}
                  placeholder="Tell your agent…"
                  disabled={pending}
                  kernelId={activeFullIncoming.kernel.id}
                  navigator={dictationNavigator}
                  dictationRecorder={dictationRecorder}
                  onOpenDictationSettings={onOpenDictationSettings}
                  onSubmit={text => {
                    revealWhy(activeFullIncoming.key)
                    markTriedAgentKey(activeFullIncoming.key)
                    return onGuideIncoming
                      ? onGuideIncoming(activeFullIncoming, text, true)
                      : onAnswer(activeFullIncoming, "agent_answers", true)
                  }}
                />
              ) : why && isWhyRevealed(activeFullIncoming.key) ? (
                <CallAgentWhy
                  unavailable={locked ? { reason: why.reason } : why}
                  kind="ringing"
                  kernelId={activeFullIncoming.kernel.id}
                  onLeave={locked ? undefined : () => setMinimizedIncomingKey(activeFullIncoming.key)}
                />
              ) : why ? (
                <div className="incoming-call-why-slot" aria-hidden="true" />
              ) : null}
            </div>
          </CallScreen>
        )
      })() : null}

      {activeFullAgent ? (() => {
        const reconnecting = activeFullAgent.reconnecting === true
        const pending = pendingAgentCallKeys.has(activeFullAgent.key)
        const hangingUp = pendingAgentCallKeys.has(agentCallHangupPendingKey(activeFullAgent.key))
        const controlsDisabled = pending || reconnecting
        const audioSupported = activeFullAgent.call.state === "dialing"
          || activeFullAgent.call.state === "ringing_out"
          || activeFullAgent.call.state === "active"
        const audioDisabled = controlsDisabled || pendingAgentCallKeys.has(agentCallAudioPendingKey(activeFullAgent.key)) || !audioSupported
        const waitingAudio: "mute" | "speaker" | null = pendingAgentCallKeys.has(agentCallAudioControlPendingKey(activeFullAgent.key, "mute"))
          ? "mute"
          : pendingAgentCallKeys.has(agentCallAudioControlPendingKey(activeFullAgent.key, "speaker"))
            ? "speaker"
            : null
        return (
          <ActiveAgentCallScreen
            locked={locked}
            key={activeFullAgent.key}
            entry={activeFullAgent}
            currentMs={currentMs}
            pending={controlsDisabled}
            hangingUp={hangingUp}
            reconnecting={reconnecting}
            audioDisabled={audioDisabled}
            waitingAudio={waitingAudio}
            handover={handoverCard(activeFullAgent, true)}
            openViewLink={navigator?.openViewLink}
            dictationNavigator={dictationNavigator}
            dictationRecorder={dictationRecorder}
            onOpenDictationSettings={onOpenDictationSettings}
            onAgentCallAudioRoute={onAgentCallAudioRoute}
            onAgentCallAction={onAgentCallAction}
            onGuideAgentCall={onGuideAgentCall}
            onUnlockRequest={locked && onUnlockLockedAgentCall ? digit => onUnlockLockedAgentCall(activeFullAgent.call.call_id, digit) : undefined}
            onMinimize={!locked ? () => setMinimizedAgentCallId(activeFullAgent.call.call_id) : undefined}
          />
        )
      })() : null}

      {((dictationNavigator && dockedPersonCalls.length > 0) || dockedAgentCalls.length > 0) ? (
        <CallDock>
          {dockedAgentCalls.map(entry => {
            const copy = agentCallHeading(entry, currentMs)
            const pending = pendingAgentCallKeys.has(entry.key) || entry.reconnecting === true
            return (
              <div
                key={entry.key}
                className="person-call-banner"
                role="region"
                aria-label={copy.primary}
                data-agent-call-dock={entry.call.call_id}
              >
                <div className="person-call-banner-row">
                  <button
                    type="button"
                    className="person-call-banner-head"
                    data-action="expand-agent-call"
                    onClick={() => setMinimizedAgentCallId(null)}
                  >
                    <span className="person-call-banner-badge" aria-hidden="true">
                      <Icon name="phone" />
                    </span>
                    <span className="person-call-banner-copy">
                      <strong className="person-call-banner-caller">{copy.primary}</strong>
                      <small className="person-call-banner-meta">
                        <span className="person-call-banner-timer">{copy.status}</span>
                      </small>
                    </span>
                    <span className="person-call-banner-chevron" aria-hidden="true">
                      <Icon name="chevron" />
                    </span>
                  </button>
                  <div className="person-call-banner-actions">
                    <button
                      type="button"
                      className="button-danger"
                      data-solid="true"
                      data-action="dock-agent-hangup"
                      aria-label="Hang up"
                      disabled={pending}
                      onClick={() => onAgentCallAction?.(entry, "hangup", true)}
                    >
                      <Icon name="phone" />
                    </button>
                  </div>
                </div>
                {entry.actionError ? (
                  <p className="call-guidance-note" role="alert" data-call-action-error>
                    {entry.actionError}
                  </p>
                ) : null}
              </div>
            )
          })}
          {dictationNavigator ? dockedPersonCalls.map(({ kernel, callId, call, reconnecting }) => (
            <CompactPersonCallBanner
              key={`${kernel.id}:${callId}`}
              navigator={dictationNavigator}
              requestKernel={navigator?.requestKernel}
              kernelsStore={navigator?.kernels}
              kernel={kernel}
              callId={callId}
              initialCall={call}
              reconnecting={reconnecting}
              nowMs={currentMs}
              now={now}
              expanded={false}
              onOpenVoiceSettings={onOpenDictationSettings}
              onExpandedChange={next => {
                if (next && minimizedPersonCallId === callId) {
                  setMinimizedPersonCallId(null)
                } else {
                  setPersonCallExpanded(callId, next)
                }
              }}
            />
          )) : null}
        </CallDock>
      ) : null}
      {bannerIncoming.length > 0 || bannerAgentCalls.length > 0 || overlayPersonCalls.length > 0 || bannerRemoteCalls.length > 0 ? (
        <CallBanners>
          {bannerIncoming.map(entry => {
            if (entry.card.kind !== "needs_you") return null
            const { interaction } = entry.card
            const caller = displayParty(interaction.call?.contactName, interaction.call?.number)
            const machine = interaction.call?.machineName ?? entry.kernel.name
            const status = `${interaction.message} on ${machine}`
            const why = interaction.call?.agentUnavailable
            const pending = pendingKeys.has(entry.key) || !entry.answerable
            const actionError = incomingActionErrors?.get(entry.key)
            return (
              <div key={entry.key} className="incoming-call-banner-wrap" data-incoming-call-banner={interaction.id}>
                {renderCenterInteractionCard(
                  {
                    interaction: { ...interaction, choices: callChoices(interaction), title: caller, customChoice: null },
                    failed: null,
                    now: currentMs,
                    pending,
                    onRead: () => {},
                    onSend: choice => {
                      if (choice.id === "agent_answers") {
                        markTriedAgentKey(entry.key)
                        if (why) return
                      }
                      onAnswer(entry, choice.id, onThisDevice(entry.kernel))
                    },
                    onChooseFiles: () => {},
                  },
                  {
                    held: !entry.answerable,
                    actions: noopActions,
                    menu: () => null,
                    useDangerButton: true,
                    useSuccessButton: true,
                    summary: (
                      <span className="call-banner-caller">
                        <strong className="call-banner-primary">{caller}</strong>
                        <small className="call-banner-status">{status}</small>
                      </span>
                    ),
                    footer: (actionError || (why && isWhyRevealed(entry.key)) || offersCallAgent(interaction)) ? (
                      <>
                        {actionError ? (
                          <p className="call-guidance-note" role="alert" data-call-action-error>
                            {actionError}
                          </p>
                        ) : null}
                        {offersCallAgent(interaction) ? (
                          <CallGuidanceComposer
                            variant="banner"
                            targetKey={`incoming-banner:${entry.key}`}
                            placeholder="Tell your agent…"
                            disabled={pending}
                            kernelId={entry.kernel.id}
                            navigator={dictationNavigator}
                            dictationRecorder={dictationRecorder}
                            onOpenDictationSettings={onOpenDictationSettings}
                            onSubmit={text => {
                              revealWhy(entry.key)
                              markTriedAgentKey(entry.key)
                              return onGuideIncoming
                                ? onGuideIncoming(entry, text, false)
                                : onAnswer(entry, "agent_answers", false)
                            }}
                          />
                        ) : why && isWhyRevealed(entry.key) ? <CallAgentWhy unavailable={why} kind="ringing" kernelId={entry.kernel.id} /> : null}
                      </>
                    ) : null,
                  },
                )}
              </div>
            )
          })}
          {bannerAgentCalls.map(entry => {
            const copy = agentCallHeading(entry, currentMs)
            const reconnecting = entry.reconnecting === true
            const localCall = onThisDevice(entry.kernel)
            const canTakeOver = localCall || kernelSupportsRemoteCallAudio(entry.kernel)
            const takeOverHint = `Take over on ${entry.kernel.name}`
            const pending = pendingAgentCallKeys.has(entry.key)
            const hangingUp = pendingAgentCallKeys.has(agentCallHangupPendingKey(entry.key))
            const controlsDisabled = pending || reconnecting
            return (
              <div
                key={entry.key}
                className="live-call-panel"
                role="region"
                aria-label={copy.primary}
                aria-busy={pending}
                data-agent-call-banner={entry.call.call_id}
                data-reconnecting={reconnecting ? "true" : undefined}
              >
                <span className="call-banner-caller">
                  <strong className="call-banner-primary">{copy.primary}</strong>
                  <small className="call-banner-status" data-call-status-line>{copy.status}</small>
                  {reconnecting ? <small className="call-banner-reconnecting" data-call-reconnecting>Reconnecting</small> : null}
                  {!reconnecting && !canTakeOver && <small className="call-banner-note" data-agent-call-takeover-hint>{takeOverHint}</small>}
                </span>
                {handoverCard(entry, localCall)}
                <div className="call-banner-actions" data-call-actions>
                  {canTakeOver && <button type="button" className="button-inverted" data-choice-id="take_over"
                    disabled={controlsDisabled} onClick={() => onAgentCallAction?.(entry, "take_over", localCall)}>Take over</button>}
                  <button type="button" className="button-danger" data-solid="true" data-choice-id="hangup"
                    aria-busy={hangingUp || undefined}
                    disabled={hangingUp} onClick={() => onAgentCallAction?.(entry, "hangup", localCall)}>Hang up</button>
                </div>
                {entry.actionError ? (
                  <p className="call-guidance-note" role="alert" data-call-action-error>
                    {entry.actionError}
                  </p>
                ) : null}
                <AgentTranscript entry={entry} openViewLink={navigator?.openViewLink} />
                <CallGuidanceComposer
                  variant="banner"
                  targetKey={`agent-banner:${entry.key}`}
                  placeholder="Guide your agent…"
                  disabled={controlsDisabled}
                  kernelId={entry.kernel.id}
                  navigator={dictationNavigator}
                  dictationRecorder={dictationRecorder}
                  onOpenDictationSettings={onOpenDictationSettings}
                  onSubmit={text => onGuideAgentCall?.(entry, text)}
                />
              </div>
            )
          })}
          {bannerRemoteCalls.map(entry => {
            const copy = formatRemoteCallCopy(entry.call)
            const reconnecting = entry.reconnecting === true
            const elapsed = formatCallDuration(entry.call.answered_at_ms ?? entry.call.started_at_ms, currentMs)
            const muted = effectiveRemoteAudio?.muted ?? entry.call.muted
            const audioNote = effectiveRemoteAudio?.micError
              ? effectiveRemoteAudio.micError
              : effectiveRemoteAudio?.state === "connecting"
                ? "Connecting call audio…"
                : muted
                  ? "Muted · audio on this device"
                  : "Audio on this device"
            const remoteHangingUp = pendingRemoteHangups.has(entry.key)
            const clearPendingRemote = () => {
              if (unmountedRef.current) return
              setPendingRemoteHangups(prev => {
                if (!prev.has(entry.key)) return prev
                const next = new Set(prev)
                next.delete(entry.key)
                return next
              })
            }
            const runRemoteHangupDirect = async () => {
              if (onRemoteAudioAction) {
                await Promise.resolve(onRemoteAudioAction("hangup"))
                return
              }
              remoteAudioController.stop()
              onClearClaimedRemoteCall?.()
              if (navigator?.requestKernel) {
                await navigator.requestKernel(entry.kernel.id, callHangupRequest(entry.call.call_id)).catch(() => {})
              } else {
                await remoteAudioController.hangup()
              }
            }
            const handleAction = (action: "mute" | "unmute" | "switch_to_phone" | "hangup") => {
              if (action === "hangup") {
                if (remoteHangingUp || queuedRemoteHangupsRef.current.has(entry.key)) return
                setPendingRemoteHangups(prev => new Set(prev).add(entry.key))
                if (reconnecting) {
                  if (navigator?.kernels && navigator?.requestKernel) {
                    const kernelId = entry.kernel.id
                    const callId = entry.call.call_id
                    const kernelsStore = navigator.kernels
                    const requestKernel = navigator.requestKernel
                    queuedRemoteHangupsRef.current.set(entry.key, { callId, run: runRemoteHangupDirect })
                    void (async () => {
                      try {
                        const statusReq: KernelRequest = { Call: { command: { op: "status" } } }
                        let fresh: ReturnType<typeof phoneStatusResource.sanitize> = undefined
                        for (let attempt = 0; attempt < 12; attempt++) {
                          await whenKernelReady(kernelsStore, kernelId)
                          if (unmountedRef.current) return
                          try {
                            const response = await requestKernel(kernelId, statusReq)
                            if (unmountedRef.current || !response || typeof response !== "object" || !("Call" in response)) return
                            fresh = phoneStatusResource.sanitize((response as { readonly Call: unknown }).Call)
                            break
                          } catch {
                            if (attempt < 11) await new Promise(resolve => setTimeout(resolve, 300))
                          }
                        }
                        if (!fresh || unmountedRef.current) return
                        const stillOpen = fresh.open_calls.some(c => c.call_id === callId && c.state !== "ended")
                        if (!stillOpen) return
                        await runRemoteHangupDirect()
                      } catch {
                        // Drop cleanly if the link could not confirm the call after reconnect.
                      } finally {
                        queuedRemoteHangupsRef.current.delete(entry.key)
                        clearPendingRemote()
                      }
                    })()
                    return
                  }
                  queuedRemoteHangupsRef.current.set(entry.key, { callId: entry.call.call_id, run: runRemoteHangupDirect })
                  return
                }
                void runRemoteHangupDirect().finally(clearPendingRemote)
                return
              }
              if (onRemoteAudioAction) {
                onRemoteAudioAction(action)
                return
              }
              if (action === "mute") void remoteAudioController.setMuted(true)
              else if (action === "unmute") void remoteAudioController.setMuted(false)
              else if (action === "switch_to_phone") {
                void remoteAudioController.switchToPhone().finally(() => onClearClaimedRemoteCall?.())
              }
            }
            const actions: CenterCallBannerAction[] = [
              { id: muted ? "unmute" : "mute", label: muted ? "Unmute" : "Mute", tone: "secondary", disabled: reconnecting, onClick: () => handleAction(muted ? "unmute" : "mute") },
              { id: "switch_to_phone", label: "Switch to phone", tone: "secondary", disabled: reconnecting, onClick: () => handleAction("switch_to_phone") },
              { id: "hangup", label: "Hang up", tone: "danger", disabled: remoteHangingUp, busy: remoteHangingUp, onClick: () => handleAction("hangup") },
            ]
            return (
              <div
                key={entry.key}
                className="incoming-call-banner-wrap"
                data-remote-call-banner={entry.call.call_id}
                data-reconnecting={reconnecting ? "true" : undefined}
              >
                <CenterCallBanner
                  kind="On call"
                  origin={entry.kernel.name}
                  requestedAtMs={entry.call.answered_at_ms ?? entry.call.started_at_ms}
                  now={currentMs}
                  ariaLabel="On call"
                  actions={actions}
                  body={
                    <span className="call-banner-caller">
                      <strong className="call-banner-primary">{copy.primary}</strong>
                      {copy.subtitle ? <span className="call-banner-sub">{copy.subtitle}</span> : null}
                      <span className="call-banner-status" data-remote-call-timer>{elapsed}</span>
                      {reconnecting ? <small className="call-banner-reconnecting" data-call-reconnecting>Reconnecting</small> : null}
                      <span className="call-banner-note" data-remote-call-audio-note>{audioNote}</span>
                    </span>
                  }
                />
              </div>
            )
          })}
          {dictationNavigator && overlayPersonCalls.map(({ kernel, callId, call, reconnecting }) => (
            <CompactPersonCallBanner
              key={`${kernel.id}:${callId}`}
              navigator={dictationNavigator}
              requestKernel={navigator?.requestKernel}
              kernelsStore={navigator?.kernels}
              kernel={kernel}
              callId={callId}
              initialCall={call}
              reconnecting={reconnecting}
              nowMs={currentMs}
              now={now}
              expanded={true}
              onOpenVoiceSettings={onOpenDictationSettings}
              onExpandedChange={next => setPersonCallExpanded(callId, next)}
            />
          ))}
        </CallBanners>
      ) : null}
    </>
  )
})
