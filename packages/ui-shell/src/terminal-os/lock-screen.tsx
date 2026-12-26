// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Full-screen iOS-style Chariox lock screen (Row 1013 + Row 1156).
// Lazy-loaded only when a connected >= 1040 kernel reports `locked && enforced_for_client`.
// PIN digits live only in component memory while mounted and are cleared immediately on submit/unlock.
import { OpenArea } from "../design-system/OpenArea.js"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { ActionButton } from "../design-system/ActionButton.js"
import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState, type FormEvent, type KeyboardEvent, type PointerEvent, type TouchEvent } from "react"
import { OnGlass } from "./glass-mark.js"
import { useHeadStyle, warmHeadStyle } from "./head-style.js"
import {
  IconBell,
  IconCamera,
  IconLock,
  IconMessage,
  IconMicrophone,
  IconMusic,
  IconPhone,
  IconPhoneOff,
  IconPlayerPauseFilled,
  IconPlayerPlayFilled,
  IconPlayerStop,
  IconUrgent,
  IconVolume,
} from "@tabler/icons-react"
import { clockTime } from "@chariox/terminal-domain"
import type {
  DeviceLockState,
  KernelId,
  LockNotificationKind,
  LockNotificationSummary,
  LockScreenCard,
  LockScreenCardKind,
  LockTalk,
  Navigator,
} from "@chariox/terminal-domain"
// Its own entry, not the package index: the index is in the first load, and only the lock screen checks these cards.
import { parseLockScreenCards, parseLockScreenSound } from "@chariox/terminal-domain/device-lock-cards"
import { deviceLockRequest } from "@chariox/terminal-domain"
import { useAction } from "./data/use-action.js"
import { DictationWaveform } from "./dictation-waveform.js"
import { useDeviceLock, useLockEmergencyCall } from "./data/use-device-lock.js"
import { PinKeypad, pinPadStyles } from "./pin-keypad.js"
import { lockScreenStyles } from "./lock-screen-styles.js"
import { formatRecentTimestamp } from "./recent-timestamp.js"
import { outOfReach } from "./out-of-reach.js"
import {
  isPhoneSwipeTelemetryEnabled,
  notePhoneLockWake,
  PHONE_SWIPE_NO_END_MS,
  reportPhoneSwipe,
  type PhoneBlankSource,
  type PhoneSwipeOutcome,
} from "./phone-swipe-telemetry.js"

warmHeadStyle("lock-screen", lockScreenStyles)
warmHeadStyle("pin-keypad", pinPadStyles)

const MIN_PIN_LEN = 4
const MAX_PIN_LEN = 12
const SWIPE_UP_THRESHOLD_PX = 48
const LOCK_FOCUSABLE = 'button:not(:disabled), [href], [tabindex]:not([tabindex="-1"])'
// Row 1387: return the visible cover sheet to pure AMOLED black after ~6 s with no action;
// give the person longer (30 s) while actively entering a PIN so typed digits are not wiped mid-entry.
const LOCK_IDLE_BLANK_MS = 6_000
const LOCK_PIN_IDLE_BLANK_MS = 30_000
const TALK_ANSWER_MS = 2_000

type LockStage = "cover" | "pin" | "emergency"

const EMERGENCY_KEYS: readonly { readonly key: string; readonly letters: string }[] = [
  { key: "1", letters: "" },
  { key: "2", letters: "ABC" },
  { key: "3", letters: "DEF" },
  { key: "4", letters: "GHI" },
  { key: "5", letters: "JKL" },
  { key: "6", letters: "MNO" },
  { key: "7", letters: "PQRS" },
  { key: "8", letters: "TUV" },
  { key: "9", letters: "WXYZ" },
  { key: "*", letters: "" },
  { key: "0", letters: "+" },
  { key: "#", letters: "" },
]

let lockDateFormat: Intl.DateTimeFormat | null = null

function formatClock(now: Date): { readonly time: string; readonly date: string } {
  const time = clockTime(now)
  const date = (lockDateFormat ??= new Intl.DateTimeFormat(undefined, { weekday: "long", month: "long", day: "numeric" })).format(now)
  return { time, date }
}

function formatSummaryTime(ms: number | undefined, nowMs: number): string | null {
  return ms === undefined ? null : formatRecentTimestamp(ms, nowMs)
}

function notificationCopy(item: LockNotificationSummary): {
  readonly title: string
  readonly body: string
} {
  if (item.kind === "messages") {
    return {
      title: "Messages",
      body: item.count === 1 ? "1 new message · Unlock to view" : `${item.count} new messages · Unlock to view`,
    }
  }
  if (item.kind === "missed_calls") {
    return {
      title: "Phone",
      body: item.count === 1 ? "1 missed call · Unlock to view" : `${item.count} missed calls · Unlock to view`,
    }
  }
  return {
    title: "Chariox",
    body: item.count === 1 ? "1 notification · Unlock to view" : `${item.count} notifications · Unlock to view`,
  }
}

const LOCK_CARD_META: Record<LockScreenCardKind, { readonly label: string }> = {
  needs_you: { label: "Needs you" },
  message: { label: "Messages" },
  call: { label: "Phone" },
  notice: { label: "Chariox" },
}

/** Row 1386: show the kernel-supplied non-PII source label (`origin_label`: Call agent, Assistant, App name) when present; never render private `title` or `body` while locked (Row 1156). */
export function lockCardOriginLabel(card: Pick<LockScreenCard, "kind" | "origin_label">): string {
  const origin = card.origin_label?.trim()
  if (origin) return origin
  return LOCK_CARD_META[card.kind].label
}

export type LockScreenNotificationTarget =
  | { readonly kind: "card_kind"; readonly cardKind: LockScreenCardKind; readonly cardId: string; readonly originLabel: string }
  | { readonly kind: "summary_kind"; readonly summaryKind: LockNotificationKind; readonly originLabel: string }

export interface LockNotificationTargetHandlers {
  readonly openMessages: (kernelId: KernelId, threadId?: string) => void
  readonly openPhone: (kernelId: KernelId) => void
  readonly openNotifications: () => void
  readonly openCard?: (kernelId: KernelId, cardId: string, cardKind: LockScreenCardKind) => void
}

interface LockNotifItem {
  readonly id: string
  readonly originLabel: string
  readonly originKind: string
  readonly subline: string
  readonly timeMs?: number | undefined
  readonly count: number
  readonly cardId?: string | undefined
  readonly cardKind?: LockScreenCardKind | undefined
  readonly summaryKind?: LockNotificationKind | undefined
  readonly isMessage: boolean
  readonly target: LockScreenNotificationTarget
}

const LockCardGlyph = memo(function LockCardGlyph({ kind }: { readonly kind?: LockScreenCardKind | LockNotificationKind }) {
  if (kind === "message" || kind === "messages") return <IconMessage size={18} stroke={1.8} aria-hidden="true" />
  if (kind === "call" || kind === "missed_calls") return <IconPhone size={18} stroke={1.8} aria-hidden="true" />
  return <IconBell size={18} stroke={1.8} aria-hidden="true" />
})

function redactedCardSubline(kind: LockScreenCardKind): string {
  if (kind === "message") return "New message · Unlock to view"
  if (kind === "call") return "Missed call · Unlock to view"
  if (kind === "needs_you") return "Needs you · Unlock to view"
  return "Notification · Unlock to view"
}

function openLockNotificationTarget(
  target: LockScreenNotificationTarget,
  kernelId: KernelId,
  handlers: LockNotificationTargetHandlers | undefined,
): void {
  if (!handlers) return
  if (target.kind === "card_kind" && handlers.openCard) {
    handlers.openCard(kernelId, target.cardId, target.cardKind)
    return
  }
  if ((target.kind === "card_kind" && target.cardKind === "message") || (target.kind === "summary_kind" && target.summaryKind === "messages")) {
    handlers.openMessages(kernelId)
    return
  }
  if ((target.kind === "card_kind" && target.cardKind === "call") || (target.kind === "summary_kind" && target.summaryKind === "missed_calls")) {
    handlers.openPhone(kernelId)
    return
  }
  handlers.openNotifications()
}

/** Row 1764: what plays on this device, with the one button that needs no PIN. The lock state's feed says when it changed. */
const LockSound = memo(function LockSound({ navigator, kernelId, value }: {
  readonly navigator: Navigator
  readonly kernelId: KernelId
  readonly value: unknown
}) {
  const [refused, setRefused] = useState<string | null>(null)
  // A press while another is on its way is no failure: only the request itself says so, and only of what was shown then.
  const press = useAction("device.lock.sound", async (action: "pause_sound" | "resume_sound", shown: string) => {
    setRefused(null)
    try { await navigator.requestKernel(kernelId, deviceLockRequest({ action }) as unknown as Record<string, unknown>) }
    catch (error) { setRefused(shown); throw error }
  })
  const sound = parseLockScreenSound(value), shown = JSON.stringify(sound), failed = refused === shown
  // What changed since is not refused, also when the same comes back later.
  if (refused !== null && !failed) setRefused(null)
  if (!sound) return null
  const line = failed ? (sound.playing ? "Not paused: no answer" : "Not started: no answer") : sound.line
  return (
    <section className="device-lock-notif-card device-lock-sound" aria-label="Now playing" data-lock-sound={sound.playing ? "playing" : "paused"}>
      <span className="device-lock-notif-icon" aria-hidden="true"><IconMusic size={20} stroke={1.8} /></span>
      <span className="device-lock-notif-body">
        <span className="device-lock-notif-title"><span className="device-lock-notif-origin-name">{sound.title}</span></span>
        {line ? <small className="device-lock-notif-sub" role={failed ? "alert" : undefined}>{line}</small> : null}
      </span>
      <button
        type="button"
        className="device-lock-shortcut device-lock-sound-button"
        data-action="lock-sound"
        aria-label={sound.playing ? "Pause" : "Play"}
        onClick={() => { void press.run(sound.playing ? "pause_sound" : "resume_sound", shown) }}
      >
        {sound.playing ? <IconPlayerPauseFilled size={20} aria-hidden="true" /> : <IconPlayerPlayFilled size={20} aria-hidden="true" />}
      </button>
    </section>
  )
})

/** What the phone does after a double press of the power key. Only the first text may say that it listens: it records then. */
function talkStatus(state: LockTalk["state"]): string {
  if (state === "listening") return "Listening"
  if (state === "understanding") return "Understanding…"
  if (state === "heard") return "You said"
  if (state === "thinking") return "Thinking…"
  if (state === "answering" || state === "answered") return "Answer"
  if (state === "waits_for_unlock") return "Enter your PIN to continue."
  if (state === "nothing_heard") return "Nothing heard."
  if (state === "no_microphone") return "The microphone gives no sound. Check that it is not muted."
  if (state === "no_speech_model") return "Unlock, then set up speech recognition in Settings → Voice."
  if (state === "no_agent") return "There is nobody to talk to yet. Unlock, then create an Assistant."
  if (state === "turned_off") return "Unlock, then turn on Talk while locked in Settings → Lock screen."
  if (state === "voice_not_recorded") return "Unlock, then record your voice in Settings\u00a0→\u00a0Voice."
  if (state === "another_voice") return "That did not sound like you. Try again, or unlock."
  return "That did not work."
}

/** From the double press until the answer was said. */
const talkRunsIn = (state: LockTalk["state"] | undefined) =>
  state === "listening" || state === "understanding" || state === "heard" || state === "thinking" || state === "answering"

/** The person has to do something first: talking again would only say the same. */
const talkNeedsUnlock = (state: LockTalk["state"]) =>
  state === "no_speech_model" || state === "no_agent" || state === "turned_off" || state === "voice_not_recorded" || state === "waits_for_unlock"

/** Tells the phone, once this is on the glass, that the screen says what it does: it stays lit meanwhile. */
const ListensMark = () => <OnGlass surface="listens" />

const talkBars = 36
const restingLevels: readonly number[] = Array.from({ length: talkBars }, () => 0)

function LockTalkPanel({ talk, time, asked, onPhone, onStop }: {
  readonly talk: LockTalk
  readonly time: string
  /** What the person pressed last, until the phone does it. */
  readonly asked: string | null
  readonly onPhone: boolean
  readonly onStop: () => void
}) {
  const listening = talk.state === "listening"
  const answers = talk.state === "thinking" || talk.state === "answering"
  const text = useRef<HTMLDivElement>(null)
  // What is said now is in view.
  useLayoutEffect(() => { if (text.current) text.current.scrollTop = talk.answer ? text.current.scrollHeight : 0 }, [talk.answer])
  const levels = useMemo(() => talk.levels?.length ? talk.levels.map(level => level / 100) : restingLevels, [talk.levels])
  return (
    <div className="device-lock-talk" data-lock-talk={talk.state}>
      {talkRunsIn(talk.state) ? <ListensMark /> : null}
      <header className="device-lock-talk-top">
        <div className="device-lock-glyph" role="img" aria-label="Locked"><IconLock size={16} stroke={2} /></div>
        <span className="device-lock-talk-time" data-lock-clock>{time}</span>
      </header>
      <button
        type="button"
        className="device-lock-talk-mic"
        data-action="lock-talk-stop"
        aria-label={answers ? "Stop" : "Done speaking"}
        disabled={!(listening || answers) || asked !== null}
        onClick={onStop}
      >
        {answers ? <IconPlayerStop size={28} stroke={1.8} aria-hidden="true" /> : <IconMicrophone size={28} stroke={1.8} aria-hidden="true" />}
      </button>
      {talk.agent ? <h1 className="device-lock-talk-agent">{talk.agent}</h1> : null}
      <p className="device-lock-talk-status" role="status">{asked ?? talkStatus(talk.state)}</p>
      <div className="device-lock-talk-level" aria-hidden="true">
        {listening ? <DictationWaveform phase="listening" levels={levels} /> : null}
      </div>
      <div ref={text} className="device-lock-talk-text" data-has-answer={talk.answer ? "true" : undefined}>
        <p className="device-lock-talk-words" data-lock-talk-words>{talk.words}</p>
        <p className="device-lock-talk-words" data-lock-talk-answer aria-live="polite">{talk.answer}</p>
      </div>
      <small className="device-lock-talk-hint">
        {answers ? onPhone ? "Press the power button or tap to stop." : "Tap to stop." : !listening ? null : onPhone ? "Tap the microphone when done. Press the power button to cancel." : "Tap the microphone when done."}
      </small>
    </div>
  )
}

export const DeviceLockScreen = memo(function DeviceLockScreen({
  navigator,
  kernelId,
  machineName: _machineName,
  initialState,
  notificationTargets,
  onPhone = false,
  onOpenCamera,
  onUnlocked,
  onEmergencyCallChange,
  callActive = false,
  idleBlankMs,
}: {
  readonly navigator: Navigator
  readonly kernelId: KernelId
  readonly machineName: string
  readonly initialState: DeviceLockState
  readonly notificationTargets?: LockNotificationTargetHandlers | undefined
  /** The page runs on a phone's own screen: there is a power button to press. */
  readonly onPhone?: boolean | undefined
  /** Opens Row 1157's Camera app once registered; omitted until then so the button stays hidden. */
  readonly onOpenCamera?: (() => void) | undefined
  readonly onUnlocked?: (options: { readonly startTalk: boolean; readonly target?: LockScreenNotificationTarget }) => void
  readonly onEmergencyCallChange?: ((state: { readonly callId: string | null; readonly placing: boolean }) => void) | undefined
  /** True while an incoming or active call renders over the lock screen, keeping the status bar unblanked (Row 1554). */
  readonly callActive?: boolean | undefined
  /** Optional override for the locked-screen idle-to-black delay (ms); defaults to 6000 ms. */
  readonly idleBlankMs?: number | undefined
}) {
  useHeadStyle("lock-screen", lockScreenStyles)
  useHeadStyle("pin-keypad", pinPadStyles)
  const lock = useDeviceLock(navigator, kernelId, false)
  const state = lock.state ?? initialState
  const [stage, setStage] = useState<LockStage>("cover")
  const [pin, setPin] = useState("")
  const [error, setError] = useState<string | null>(null)
  const [talkMode, setTalkMode] = useState(false)
  const [notificationsExpanded, setNotificationsExpanded] = useState(false)
  const [pendingTarget, setPendingTarget] = useState<LockScreenNotificationTarget | null>(null)
  const [now, setNow] = useState(() => new Date())
  const [idleBlanked, setIdleBlanked] = useState(false)
  const [localWokeKernelBlank, setLocalWokeKernelBlank] = useState(false)
  const [activityTick, setActivityTick] = useState(0)
  const [backoffUntilMs, setBackoffUntilMs] = useState<number>(() => (
    state.retry_after_ms ? Date.now() + state.retry_after_ms : 0
  ))
  const [remainingSecs, setRemainingSecs] = useState<number>(() => (
    state.retry_after_ms ? Math.ceil(state.retry_after_ms / 1000) : 0
  ))
  // Emergency dialer state (Stage 3)
  const emergency = useLockEmergencyCall(navigator, kernelId)
  const [emergencyDigits, setEmergencyDigits] = useState("")

  const dialogRef = useRef<HTMLDivElement>(null)
  const submittingRef = useRef(false)
  const swipeStartRef = useRef<{ readonly x: number; readonly y: number; readonly touchId?: number } | null>(null)
  const multiTouchActiveRef = useRef(false)
  const wokeOnPointerRef = useRef(false)
  const wokeBlankSourceRef = useRef<PhoneBlankSource | undefined>(undefined)
  const telemetrySwipeRef = useRef<{
    readonly touchId: number | null
    readonly startX: number
    readonly startY: number
    readonly startMs: number
    readonly skipReason: PhoneSwipeOutcome | null
    readonly blankSource?: PhoneBlankSource
    noEndTimer: number | null
  } | null>(null)
  const prevKernelBlankedRef = useRef(state.screen_blanked)
  const focusDialog = () => { dialogRef.current?.focus({ preventScroll: true }) }

  const emergencyCallId = emergency.activeCall?.call_id ?? null
  const emergencyPlacing = emergency.placing
  useEffect(() => {
    onEmergencyCallChange?.({ callId: emergencyCallId, placing: emergencyPlacing })
  }, [emergencyCallId, emergencyPlacing, onEmergencyCallChange])
  useEffect(() => () => {
    onEmergencyCallChange?.({ callId: null, placing: false })
  }, [onEmergencyCallChange])

  const emergencyActive = Boolean(emergency.activeCall)
  const holdingScreen = emergencyActive || callActive
  const blankSource: PhoneBlankSource | undefined = holdingScreen
    ? undefined
    : idleBlanked
      ? "idle"
      : state.screen_blanked && !localWokeKernelBlank
        ? "kernel"
        : undefined
  const blanked = blankSource !== undefined

  useEffect(() => {
    if (!blanked) notePhoneLockWake()
  }, [blanked])

  const swipeNow = () => (typeof performance !== "undefined" && typeof performance.now === "function" ? performance.now() : Date.now())

  const clearTelemetrySwipe = () => {
    const pending = telemetrySwipeRef.current
    telemetrySwipeRef.current = null
    if (pending?.noEndTimer !== null && pending?.noEndTimer !== undefined) {
      window.clearTimeout(pending.noEndTimer)
    }
    return pending
  }

  useEffect(() => () => { clearTelemetrySwipe() }, [])

  const beginTelemetrySwipe = (
    x: number,
    y: number,
    touchId: number | null,
    skipReason: PhoneSwipeOutcome | null,
    skipBlankSource?: PhoneBlankSource,
  ) => {
    if (!isPhoneSwipeTelemetryEnabled()) return
    const prev = clearTelemetrySwipe()
    if (prev) {
      reportPhoneSwipe({
        surface: "lock",
        outcome: "no_end",
        upwardPx: 0,
        sidewaysPx: 0,
        durationMs: swipeNow() - prev.startMs,
        blankSource: prev.blankSource,
      })
    }
    const startMs = swipeNow()
    const entry: {
      readonly touchId: number | null
      readonly startX: number
      readonly startY: number
      readonly startMs: number
      readonly skipReason: PhoneSwipeOutcome | null
      readonly blankSource?: PhoneBlankSource
      noEndTimer: number | null
    } = {
      touchId,
      startX: x,
      startY: y,
      startMs,
      skipReason,
      ...(skipBlankSource ? { blankSource: skipBlankSource } : {}),
      noEndTimer: null,
    }
    entry.noEndTimer = window.setTimeout(() => {
      if (telemetrySwipeRef.current !== entry) return
      telemetrySwipeRef.current = null
      reportPhoneSwipe({
        surface: "lock",
        outcome: "no_end",
        upwardPx: 0,
        sidewaysPx: 0,
        durationMs: swipeNow() - entry.startMs,
        blankSource: entry.blankSource,
      })
    }, PHONE_SWIPE_NO_END_MS)
    telemetrySwipeRef.current = entry
  }

  // Wake and keep the lock screen's idle timer clear while a call renders over the lock screen (Row 1554).
  useEffect(() => {
    if (!holdingScreen) return
    setIdleBlanked(false)
    setActivityTick(tick => tick + 1)
  }, [holdingScreen])
  const talk = holdingScreen ? undefined : state.talk
  const [talkAsked, setTalkAsked] = useState<string | null>(null)
  const askTalk = async (on: boolean) => {
    setTalkAsked(on ? "Starting…" : talk?.state === "listening" ? "Understanding…" : "Stopping…")
    const result = await lock.talk(on)
    if (!result.ok) setTalkAsked(result.refusal?.message ?? "That did not work.")
  }
  // The phone answers with a new state. Without one the last state counts again: it is still true.
  useEffect(() => { setTalkAsked(null) }, [talk?.state])
  useEffect(() => {
    if (talkAsked === null) return
    const timer = window.setTimeout(() => setTalkAsked(null), TALK_ANSWER_MS)
    return () => window.clearTimeout(timer)
  }, [talkAsked])
  const talkRuns = talkRunsIn(talk?.state)

  // Follow kernel display power state: screen_blanked=true blanks immediately and clears partial PIN;
  // screen_blanked=false wakes straight to Cover Sheet and re-arms the idle-to-black timer.
  useEffect(() => {
    if (prevKernelBlankedRef.current === state.screen_blanked) return
    prevKernelBlankedRef.current = state.screen_blanked
    setLocalWokeKernelBlank(false)
    setIdleBlanked(false)
    if (!state.screen_blanked) {
      setNow(new Date())
      setActivityTick(tick => tick + 1)
    }
  }, [state.screen_blanked])

  // Whenever blanked becomes active (including after a remote-ended emergency call), clear partial PIN/dialer
  // state and reset to Cover Sheet so waking never lands on the Emergency dialer or stale digits.
  useEffect(() => {
    if (!blanked) return
    setPin("")
    setError(null)
    setTalkMode(false)
    setEmergencyDigits("")
    setStage("cover")
  }, [blanked])

  // Mirror blanked state onto the .terminal-os host so sibling PhoneStatusBar blanks cleanly and unmounts its clock.
  useLayoutEffect(() => {
    const host = dialogRef.current?.closest<HTMLElement>(".terminal-os")
    const EventCtor = host?.ownerDocument.defaultView?.Event
    if (!host || !EventCtor) return
    if (blanked) host.setAttribute("data-lock-blanked", "true")
    else host.removeAttribute("data-lock-blanked")
    host.dispatchEvent(new EventCtor("chariox:lock-blanked"))
    return () => {
      host.removeAttribute("data-lock-blanked")
      host.dispatchEvent(new EventCtor("chariox:lock-blanked"))
    }
  }, [blanked])

  // Auto-blank the visible lock screen to pure black after idle delay without action (Row 1387).
  const effectiveIdleBlankMs = idleBlankMs ?? (stage === "pin" ? LOCK_PIN_IDLE_BLANK_MS : LOCK_IDLE_BLANK_MS)
  useEffect(() => {
    if (blanked || holdingScreen || talkRuns || lock.busy || effectiveIdleBlankMs <= 0) return
    const timer = window.setTimeout(() => {
      setPin("")
      setError(null)
      setTalkMode(false)
      setStage("cover")
      setIdleBlanked(true)
    }, effectiveIdleBlankMs)
    return () => window.clearTimeout(timer)
  }, [blanked, holdingScreen, talkRuns, lock.busy, effectiveIdleBlankMs, activityTick])

  // A double press shows the panel whatever was on the lock screen before: nothing may cover the word "Listening".
  useLayoutEffect(() => {
    if (talk?.state !== "listening") return
    setPin("")
    setError(null)
    setTalkMode(false)
    setIdleBlanked(false)
    setLocalWokeKernelBlank(true)
    setStage("cover")
  }, [talk?.state])

  // Keep clock fresh on the minute boundary only while awake; zero timer wakeups while blanked.
  useEffect(() => {
    if (blanked) return
    const msToNextMinute = Math.max(1000, 60_000 - (Date.now() % 60_000))
    const timer = window.setTimeout(() => setNow(new Date()), msToNextMinute)
    return () => window.clearTimeout(timer)
  }, [now, blanked])

  // Sync backoff deadline when kernel pushes retry_after_ms.
  useEffect(() => {
    if (state.retry_after_ms && state.retry_after_ms > 0) {
      const deadline = Date.now() + state.retry_after_ms
      setBackoffUntilMs(deadline)
      setRemainingSecs(Math.ceil(state.retry_after_ms / 1000))
    } else if (!state.retry_after_ms) {
      setBackoffUntilMs(0)
      setRemainingSecs(0)
    }
  }, [state.retry_after_ms, state.failed_attempts])

  // Tick local backoff display once per second only while awake; recompute immediately on wake.
  useEffect(() => {
    if (blanked || backoffUntilMs <= 0) return
    const left = backoffUntilMs - Date.now()
    if (left <= 0) {
      setBackoffUntilMs(0)
      setRemainingSecs(0)
      setError(null)
      return
    }
    const current = Math.max(0, Math.ceil(left / 1000))
    if (current !== remainingSecs) setRemainingSecs(current)
    const timer = window.setTimeout(() => {
      const next = Math.max(0, Math.ceil((backoffUntilMs - Date.now()) / 1000))
      setRemainingSecs(next)
      if (next === 0) {
        setBackoffUntilMs(0)
        setError(null)
      }
    }, Math.min(1000, left))
    return () => window.clearTimeout(timer)
  }, [blanked, backoffUntilMs, remainingSecs])

  // Clear PIN buffer if unmounted.
  useEffect(() => () => { setPin("") }, [])

  // Focus the non-editable dialog on mount, blank transition, and stage/mode switch so hardware keys work
  // both while blanked (row 1387) and awake without summoning a mobile OSK (row 1357), and reclaim focus
  // if anything outside the lock screen tries to take it (row 1356).
  useEffect(() => {
    focusDialog()
  }, [blanked, stage, state.chariox_locked, talkMode])

  useEffect(() => {
    const doc = dialogRef.current?.ownerDocument ?? document
    const onFocusIn = (event: FocusEvent) => {
      const dialog = dialogRef.current
      const target = event.target as HTMLElement | null
      if (!dialog || !target || dialog.contains(target)) return
      if (target.closest?.('[role="dialog"][aria-modal="true"]') && !target.closest?.(outOfReach)) return
      dialog.focus({ preventScroll: true })
    }
    doc.addEventListener("focusin", onFocusIn, true)
    return () => doc.removeEventListener("focusin", onFocusIn, true)
  }, [])

  const rateLimited = remainingSecs > 0
  const pinConfigured = state.pin_configured === true
  const shellOnlyLock = state.shell_locked && !state.chariox_locked
  const clock = formatClock(now)
  const targetPinLength = state.pin_length && state.pin_length >= MIN_PIN_LEN && state.pin_length <= MAX_PIN_LEN
    ? state.pin_length
    : MIN_PIN_LEN
  const isFourDigit = targetPinLength === MIN_PIN_LEN

  // When a spoken turn asks for the PIN, wake the screen and open the number pad directly so the
  // person enters their PIN and the held action runs immediately without repeating the request.
  useLayoutEffect(() => {
    if (talk?.state !== "waits_for_unlock" || !pinConfigured || shellOnlyLock) return
    setError(null)
    setTalkMode(false)
    setIdleBlanked(false)
    setLocalWokeKernelBlank(true)
    setStage("pin")
  }, [talk?.state, pinConfigured, shellOnlyLock])

  const unlockWithoutPin = async (opts?: {
    readonly talk?: boolean
    readonly target?: LockScreenNotificationTarget | null
    readonly swipe?: { readonly upwardPx: number; readonly sidewaysPx: number; readonly durationMs: number }
  }) => {
    if (submittingRef.current || lock.busy || shellOnlyLock) {
      if (opts?.swipe) {
        const outcome: PhoneSwipeOutcome = submittingRef.current ? "submitting" : lock.busy ? "busy" : "shell_only_lock"
        reportPhoneSwipe({ surface: "lock", outcome, ...opts.swipe })
      }
      return
    }
    submittingRef.current = true
    setError(null)
    try {
      const result = await lock.unlock("")
      if (result.ok) {
        if (opts?.swipe) reportPhoneSwipe({ surface: "lock", outcome: "unlocked", ...opts.swipe })
        const startTalk = opts?.talk ?? false
        const target = opts?.target ?? null
        setTalkMode(false)
        setPendingTarget(null)
        setNotificationsExpanded(false)
        setStage("cover")
        if (!startTalk && target) openLockNotificationTarget(target, kernelId, notificationTargets)
        onUnlocked?.({ startTalk, ...(target ? { target } : {}) })
        return
      }
      if (opts?.swipe) reportPhoneSwipe({ surface: "lock", outcome: "refused", ...opts.swipe })
      setError(result.refusal?.message ?? "Could not unlock. Try again.")
      focusDialog()
    } finally {
      submittingRef.current = false
    }
  }

  const openPinStage = (opts?: {
    readonly talk?: boolean
    readonly initialDigit?: string
    readonly target?: LockScreenNotificationTarget | null
    readonly swipe?: { readonly upwardPx: number; readonly sidewaysPx: number; readonly durationMs: number }
  }) => {
    if (shellOnlyLock) {
      if (opts?.swipe) reportPhoneSwipe({ surface: "lock", outcome: "shell_only_lock", ...opts.swipe })
      return
    }
    if (!pinConfigured) {
      void unlockWithoutPin(opts)
      return
    }
    if (opts?.swipe) reportPhoneSwipe({ surface: "lock", outcome: "pin_stage_opened", ...opts.swipe })
    setError(null)
    if (opts?.talk !== undefined) setTalkMode(opts.talk)
    if (opts?.target !== undefined) setPendingTarget(opts.target)
    else if (opts?.talk) setPendingTarget(null)
    if (opts?.initialDigit && !lock.busy && !rateLimited) {
      setPin(current => (current.length >= MAX_PIN_LEN ? current : `${current}${opts.initialDigit}`))
    }
    setStage("pin")
  }

  const returnToCover = () => {
    if (talk?.state === "waits_for_unlock") {
      void lock.talk(false)
    }
    setPin("")
    setError(null)
    setTalkMode(false)
    setPendingTarget(null)
    emergency.clearError()
    setStage("cover")
  }

  const openEmergency = () => {
    setPin("")
    setError(null)
    setTalkMode(false)
    setPendingTarget(null)
    emergency.clearError()
    setStage("emergency")
  }

  const appendDigit = (digit: string) => {
    if (lock.busy || rateLimited || shellOnlyLock || submittingRef.current) return
    setError(null)
    const next = pin.length >= MAX_PIN_LEN ? pin : `${pin}${digit}`
    setPin(next)
    if (isFourDigit && next.length === MIN_PIN_LEN) {
      void submitUnlock(undefined, next)
    }
  }

  const backspace = () => {
    if (lock.busy || shellOnlyLock) return
    setError(null)
    if (pin.length <= 1) focusDialog()
    setPin(current => current.slice(0, -1))
  }

  const clearPin = () => {
    if (lock.busy || shellOnlyLock) return
    setError(null)
    setPin("")
    focusDialog()
  }

  const submitUnlock = async (event?: FormEvent, explicitAttempt?: string) => {
    event?.preventDefault()
    if (submittingRef.current || lock.busy || rateLimited || shellOnlyLock) return
    const attempt = explicitAttempt ?? pin
    setPin("")
    if (attempt.length < MIN_PIN_LEN) {
      setError(`Enter at least ${MIN_PIN_LEN} digits.`)
      focusDialog()
      return
    }
    submittingRef.current = true
    setError(null)
    try {
      const result = await lock.unlock(attempt)
      if (result.ok) {
        const startTalk = talkMode
        const target = pendingTarget
        setTalkMode(false)
        setPendingTarget(null)
        setNotificationsExpanded(false)
        setStage("cover")
        if (!startTalk && target) openLockNotificationTarget(target, kernelId, notificationTargets)
        onUnlocked?.({ startTalk, ...(target ? { target } : {}) })
        return
      }
      const refusal = result.refusal
      if (refusal?.code === "pin_rate_limited") {
        setError(refusal.message)
        void lock.refresh()
      } else {
        setError(refusal?.message ?? "Wrong PIN. Try again.")
      }
      focusDialog()
    } finally {
      submittingRef.current = false
    }
  }

  const placeEmergencyCall = async (targetNumber?: string) => {
    const dial = (targetNumber ?? emergencyDigits).trim()
    if (!dial || emergency.busy) return
    await emergency.place(dial)
  }

  const hangupEmergencyCall = async () => {
    if (!emergency.activeCall || emergency.hangingUp) return
    const ended = await emergency.hangup()
    if (ended) {
      setEmergencyDigits("")
      setStage("cover")
    }
  }

  const toggleEmergencyAudio = async (nextMuted: boolean, nextSpeaker: boolean) => {
    if (!emergency.activeCall || emergency.busy) return
    await emergency.setAudioRoute(nextMuted, nextSpeaker)
  }

  const wakeFromBlank = () => {
    swipeStartRef.current = null
    setIdleBlanked(false)
    if (state.screen_blanked) setLocalWokeKernelBlank(true)
    setPin("")
    setError(null)
    setTalkMode(false)
    setEmergencyDigits("")
    setStage("cover")
    setNow(new Date())
    setActivityTick(tick => tick + 1)
  }

  const wakeFromBlankRef = useRef(wakeFromBlank)
  wakeFromBlankRef.current = wakeFromBlank
  const blankedRef = useRef(blanked)
  blankedRef.current = blanked

  // Allow taps on the sibling kiosk PhoneStatusBar strip to wake the blanked lock screen.
  useEffect(() => {
    const host = dialogRef.current?.closest<HTMLElement>(".terminal-os")
    if (!host) return
    const onWake = () => { if (blankedRef.current) wakeFromBlankRef.current() }
    host.addEventListener("chariox:lock-wake", onWake)
    return () => host.removeEventListener("chariox:lock-wake", onWake)
  }, [])

  const noteActivity = () => {
    setActivityTick(tick => tick + 1)
  }

  const onPointerDownCapture = (event: PointerEvent<HTMLDivElement>) => {
    if (blanked) {
      wokeOnPointerRef.current = true
      wokeBlankSourceRef.current = blankSource
      event.preventDefault()
      event.stopPropagation()
      wakeFromBlank()
      return
    }
    wokeOnPointerRef.current = false
    wokeBlankSourceRef.current = undefined
    noteActivity()
  }

  const onPointerUpCapture = (event: PointerEvent<HTMLDivElement>) => {
    if (!wokeOnPointerRef.current) return
    swipeStartRef.current = null
    event.stopPropagation()
  }

  const onClickCapture = (event: { preventDefault(): void; stopPropagation(): void }) => {
    if (wokeOnPointerRef.current) {
      wokeOnPointerRef.current = false
      event.preventDefault()
      event.stopPropagation()
      return
    }
    if (blanked) {
      event.preventDefault()
      event.stopPropagation()
      wakeFromBlank()
    }
  }

  const lockSwipeBlock = (): { readonly outcome: PhoneSwipeOutcome; readonly blankSource?: PhoneBlankSource } | null => {
    if (blanked || wokeOnPointerRef.current) {
      const source = blankSource ?? wokeBlankSourceRef.current
      return source ? { outcome: "woke", blankSource: source } : { outcome: "woke" }
    }
    if (stage !== "cover") return { outcome: "not_cover" }
    if (shellOnlyLock) return { outcome: "shell_only_lock" }
    if (holdingScreen) return { outcome: "holding_screen" }
    return null
  }

  const startSwipe = (x: number, y: number, target: EventTarget | null, touchId?: number) => {
    const blocked = lockSwipeBlock()
    if (blocked) {
      swipeStartRef.current = null
      beginTelemetrySwipe(x, y, touchId ?? null, blocked.outcome, blocked.blankSource)
      return
    }
    const talkStopButton = target && "closest" in target ? (target as Element).closest<HTMLElement>("[data-action='lock-talk-stop']") : null
    if (talkStopButton) {
      swipeStartRef.current = null
      return
    }
    const list = target && "closest" in target ? (target as Element).closest<HTMLElement>("[data-lock-notifications]") : null
    if (list && list.scrollHeight - list.clientHeight - list.scrollTop > 1) {
      swipeStartRef.current = null
      beginTelemetrySwipe(x, y, touchId ?? null, "list_scroll")
      return
    }
    swipeStartRef.current = touchId === undefined ? { x, y } : { x, y, touchId }
    beginTelemetrySwipe(x, y, touchId ?? null, null)
  }

  const endSwipe = (endX: number, endY: number) => {
    const start = swipeStartRef.current
    swipeStartRef.current = null
    const pending = clearTelemetrySwipe()
    const durationMs = pending ? swipeNow() - pending.startMs : 0
    if (pending?.skipReason) {
      reportPhoneSwipe({
        surface: "lock",
        outcome: pending.skipReason,
        upwardPx: pending.startY - endY,
        sidewaysPx: Math.abs(endX - pending.startX),
        durationMs,
        blankSource: pending.blankSource,
      })
      return
    }
    if (!start) {
      reportPhoneSwipe({
        surface: "lock",
        outcome: "no_start",
        upwardPx: pending ? pending.startY - endY : 0,
        sidewaysPx: pending ? Math.abs(endX - pending.startX) : 0,
        durationMs,
      })
      return
    }
    const upward = start.y - endY
    const sideways = Math.abs(endX - start.x)
    const blocked = lockSwipeBlock()
    if (blocked) {
      const outcome: PhoneSwipeOutcome = blocked.outcome === "woke" ? "blanked_at_end" : blocked.outcome
      reportPhoneSwipe({
        surface: "lock",
        outcome,
        upwardPx: upward,
        sidewaysPx: sideways,
        durationMs,
        blankSource: blocked.blankSource,
      })
      return
    }
    if (upward >= SWIPE_UP_THRESHOLD_PX && upward > sideways) {
      openPinStage({ swipe: { upwardPx: upward, sidewaysPx: sideways, durationMs } })
      return
    }
    const outcome: PhoneSwipeOutcome = sideways >= SWIPE_UP_THRESHOLD_PX && sideways >= upward
      ? "sideways"
      : upward >= SWIPE_UP_THRESHOLD_PX
        ? "sideways"
        : "short"
    reportPhoneSwipe({ surface: "lock", outcome, upwardPx: upward, sidewaysPx: sideways, durationMs })
  }

  // One touch listener for the whole lock screen: browser pan-x on the cover or pan-y on the notifications list can
  // cancel pointer events mid-swipe, while touchstart/touchend still arrive. Non-touch pointers (mouse/pen) share
  // the same start/end rules.
  const onCoverTouchStart = (event: TouchEvent<HTMLDivElement>) => {
    if (event.touches.length !== 1) {
      multiTouchActiveRef.current = true
      swipeStartRef.current = null
      const prev = clearTelemetrySwipe()
      reportPhoneSwipe({
        surface: "lock",
        outcome: "multi_touch",
        upwardPx: 0,
        sidewaysPx: 0,
        durationMs: prev ? swipeNow() - prev.startMs : 0,
      })
      return
    }
    multiTouchActiveRef.current = false
    const touch = event.touches[0]!
    startSwipe(touch.clientX, touch.clientY, event.target, touch.identifier)
  }

  const onCoverTouchEnd = (event: TouchEvent<HTMLDivElement>) => {
    const start = swipeStartRef.current
    const trackedTouchId = start?.touchId ?? telemetrySwipeRef.current?.touchId ?? null
    if (trackedTouchId === null) {
      if (multiTouchActiveRef.current) {
        if (event.touches.length === 0) multiTouchActiveRef.current = false
        return
      }
      if (isPhoneSwipeTelemetryEnabled() && event.changedTouches.length > 0) {
        reportPhoneSwipe({ surface: "lock", outcome: "no_start", upwardPx: 0, sidewaysPx: 0, durationMs: 0 })
      }
      return
    }
    const touch = Array.from(event.changedTouches).find(item => item.identifier === trackedTouchId)
    if (!touch) return
    endSwipe(touch.clientX, touch.clientY)
  }

  const onCoverTouchCancel = (event: TouchEvent<HTMLDivElement>) => {
    if (event.touches.length === 0) multiTouchActiveRef.current = false
    swipeStartRef.current = null
    const pending = clearTelemetrySwipe()
    if (pending) {
      reportPhoneSwipe({
        surface: "lock",
        outcome: "cancelled",
        upwardPx: 0,
        sidewaysPx: 0,
        durationMs: swipeNow() - pending.startMs,
        blankSource: pending.blankSource,
      })
    }
  }

  const onCoverPointerDown = (event: PointerEvent<HTMLDivElement>) => {
    if (event.pointerType === "touch") return
    startSwipe(event.clientX, event.clientY, event.target)
  }

  const onCoverPointerUp = (event: PointerEvent<HTMLDivElement>) => {
    if (event.pointerType === "touch") return
    endSwipe(event.clientX, event.clientY)
  }

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (blanked) {
      event.preventDefault()
      event.stopPropagation()
      wakeFromBlank()
      return
    }
    noteActivity()
    if (event.key === "Tab") {
      const dialog = dialogRef.current
      if (!dialog) return
      const items = [...dialog.querySelectorAll<HTMLElement>(LOCK_FOCUSABLE)]
      if (items.length === 0) {
        event.preventDefault()
        dialog.focus({ preventScroll: true })
        return
      }
      const active = dialog.ownerDocument.activeElement as HTMLElement | null
      const first = items[0]!, last = items.at(-1)!
      if (!active || !dialog.contains(active) || active === dialog) {
        event.preventDefault()
        ;(event.shiftKey ? last : first).focus({ preventScroll: true })
      } else if (event.shiftKey && active === first) {
        event.preventDefault()
        last.focus({ preventScroll: true })
      } else if (!event.shiftKey && active === last) {
        event.preventDefault()
        first.focus({ preventScroll: true })
      }
      return
    }
    if (event.metaKey || event.ctrlKey || event.altKey) return
    if (stage === "cover") {
      if (pinConfigured && event.key >= "0" && event.key <= "9") {
        event.preventDefault()
        openPinStage({ initialDigit: event.key })
      } else if (event.key === "ArrowUp") {
        event.preventDefault()
        openPinStage()
      } else if ((event.key === "Enter" || event.key === " ") && !(typeof (event.target as Element | null)?.closest === "function" && (event.target as Element).closest("button"))) {
        event.preventDefault()
        openPinStage()
      }
      return
    }
    if (stage === "emergency") {
      if (event.key === "Escape" && !emergency.activeCall) {
        event.preventDefault()
        returnToCover()
      } else if (!emergency.activeCall && /^[0-9*#]$/.test(event.key)) {
        event.preventDefault()
        emergency.clearError()
        setEmergencyDigits(current => (current.length >= 20 ? current : `${current}${event.key}`))
      } else if (!emergency.activeCall && event.key === "Backspace") {
        event.preventDefault()
        emergency.clearError()
        setEmergencyDigits(current => current.slice(0, -1))
      } else if (!emergency.activeCall && event.key === "Enter" && emergencyDigits.trim().length > 0) {
        event.preventDefault()
        void placeEmergencyCall()
      }
      return
    }
    // Stage 2: PIN pad
    if (event.key >= "0" && event.key <= "9") {
      event.preventDefault()
      appendDigit(event.key)
    } else if (event.key === "Backspace") {
      event.preventDefault()
      backspace()
    } else if (event.key === "Escape") {
      event.preventDefault()
      if (pin.length > 0) clearPin()
      else returnToCover()
    } else if (event.key === "Enter" && event.target === dialogRef.current && pin.length >= MIN_PIN_LEN) {
      event.preventDefault()
      void submitUnlock()
    }
  }

  const noticeText = rateLimited
    ? `Too many wrong PINs. Wait ${remainingSecs} ${remainingSecs === 1 ? "second" : "seconds"} and try again.`
    : error
      ? error
      : talkMode
        ? "Enter your PIN to start talking."
        : pendingTarget
          ? `Enter your PIN to open ${pendingTarget.originLabel}.`
          : ""

  const suppressedByDnd = state.do_not_disturb === true
  const cards: readonly LockScreenCard[] = suppressedByDnd ? [] : parseLockScreenCards(state.cards)
  const summaries: readonly LockNotificationSummary[] = suppressedByDnd || cards.length > 0 ? [] : (state.notifications ?? [])
  const items: readonly LockNotifItem[] = cards.length > 0
    ? cards.map(card => {
      // Show source label only while locked: rely solely on the kernel's redacted device_area(lock) projection.
      const originLabel = lockCardOriginLabel(card)
      return {
        id: card.card_id,
        originLabel,
        originKind: card.kind,
        subline: redactedCardSubline(card.kind),
        timeMs: card.created_at_ms,
        count: 1,
        cardId: card.card_id,
        cardKind: card.kind,
        isMessage: card.kind === "message",
        target: { kind: "card_kind", cardKind: card.kind, cardId: card.card_id, originLabel },
      }
    })
    : summaries.map(item => {
      const copy = notificationCopy(item)
      return {
        id: `summary:${item.kind}`,
        originLabel: copy.title,
        originKind: item.kind,
        subline: copy.body,
        timeMs: item.latest_at_ms,
        count: item.count,
        summaryKind: item.kind,
        isMessage: item.kind === "messages",
        target: { kind: "summary_kind", summaryKind: item.kind, originLabel: copy.title },
      }
    })
  const hasLockNotifications = items.length > 0
  const canExpandStack = items.length > 1
  const totalNotificationCount = items.reduce((sum, item) => sum + item.count, 0)
  const hasMessageNotification = items.some(item => item.isMessage)
  const nowMs = now.getTime()
  const topNotificationStamp = items[0] ? formatSummaryTime(items[0].timeMs, nowMs) : null

  useEffect(() => {
    if (!canExpandStack && notificationsExpanded) setNotificationsExpanded(false)
  }, [canExpandStack, notificationsExpanded])

  return (
    <div
      ref={dialogRef}
      className="device-lock-screen"
      role="dialog"
      aria-modal="true"
      aria-label={blanked ? "Screen off. Touch to wake." : "Lock screen"}
      tabIndex={-1}
      data-device-lock-screen
      data-lock-stage={stage}
      data-screen-blanked={blanked ? "true" : undefined}
      data-talk-mode={talkMode ? "true" : undefined}
      data-lock-talk-shown={talk && !blanked ? "true" : undefined}
      data-lock-talk-room={talk && !blanked && (stage !== "cover" || shellOnlyLock) ? "true" : undefined}
      onKeyDown={onKeyDown}
      onPointerDownCapture={onPointerDownCapture}
      onPointerUpCapture={onPointerUpCapture}
      onClickCapture={onClickCapture}
      onPointerDown={onCoverPointerDown}
      onPointerUp={onCoverPointerUp}
      onTouchStart={onCoverTouchStart}
      onTouchEnd={onCoverTouchEnd}
      onTouchCancel={onCoverTouchCancel}
    >
      <OnGlass surface="lock" />
      {blanked ? null : <OnGlass surface="lit" />}
      {talk?.state === "listening" && !blanked && (stage !== "cover" || shellOnlyLock) ? (
        <div className="device-lock-talk-strip" role="status" data-lock-talk-strip>
          <ListensMark />
          <IconMicrophone size={16} stroke={1.9} aria-hidden="true" />
          <span>{onPhone ? "Listening. Press the power button to stop." : "Listening."}</span>
        </div>
      ) : null}
      {blanked ? null : stage === "cover" ? (
        <div className="device-lock-cover" data-lock-cover>
          {talk && !shellOnlyLock ? (
            <LockTalkPanel
              talk={talk}
              time={clock.time}
              asked={talkAsked}
              onPhone={onPhone}
              onStop={() => { void askTalk(false) }}
            />
          ) : <>
          <header className="device-lock-hero">
            <div className="device-lock-glyph" aria-hidden="true">
              <IconLock size={16} stroke={2} />
            </div>
            <div className="device-lock-date" data-lock-date>{clock.date}</div>
            <h1 className="device-lock-time" data-lock-clock>{clock.time}</h1>
          </header>

          {shellOnlyLock ? (
            <div className="device-lock-shell-only" role="status" data-lock-shell-only>
              <p>Locked by the phone shell. Unlock on the device screen.</p>
            </div>
          ) : hasLockNotifications ? (
            <div
              className="device-lock-notifications"
              data-lock-notifications
              aria-label="Notifications"
            >
              {canExpandStack && !notificationsExpanded ? (
                <div
                  className="device-lock-notif-stack"
                  data-lock-notif-stack="collapsed"
                  data-lock-message={hasMessageNotification ? "" : undefined}
                >
                  {items.length >= 3 ? <span className="device-lock-notif-peek device-lock-notif-peek-2" aria-hidden="true" /> : null}
                  <span className="device-lock-notif-peek device-lock-notif-peek-1" aria-hidden="true" />
                  <OpenArea
                    className="device-lock-notif-card device-lock-notif-stack-top"
                    data-action="lock-expand-notifications"
                    aria-expanded="false"
                    onClick={() => { setNotificationsExpanded(true) }}
                  >
                    <span className="device-lock-notif-icon">
                      <LockCardGlyph kind={items[0]!.cardKind ?? items[0]!.summaryKind} />
                    </span>
                    <span className="device-lock-notif-body">
                      <span className="device-lock-notif-title">
                        <span className="device-lock-notif-origin-name">{items[0]!.originLabel}</span>
                        {topNotificationStamp ? <small className="device-lock-notif-time">{topNotificationStamp}</small> : null}
                      </span>
                      <small className="device-lock-notif-sub">
                        {`${totalNotificationCount} ${totalNotificationCount === 1 ? "notification" : "notifications"} · Tap to view`}
                      </small>
                    </span>
                  </OpenArea>
                </div>
              ) : (
                <div
                  className="device-lock-notif-stack"
                  data-lock-notif-stack={canExpandStack ? "expanded" : "single"}
                >
                  {canExpandStack ? (
                    <div className="device-lock-notif-stack-head">
                      <span className="device-lock-notif-stack-heading">Notifications</span>
                      <button
                        type="button"
                        className="device-lock-notif-collapse"
                        data-action="lock-collapse-notifications"
                        aria-expanded="true"
                        onClick={() => { setNotificationsExpanded(false) }}
                      >
                        <small>Show less</small>
                      </button>
                    </div>
                  ) : null}
                  {items.map(item => {
                    const stamp = formatSummaryTime(item.timeMs, nowMs)
                    return (
                      <OpenArea
                        key={item.id}
                        className="device-lock-notif-card"
                        data-action="lock-open-notification"
                        data-lock-card={item.cardId}
                        data-lock-kind={item.cardKind}
                        data-lock-origin-kind={item.originKind}
                        data-lock-message={item.isMessage ? "" : undefined}
                        data-lock-notification-kind={item.summaryKind}
                        data-lock-notification-count={item.summaryKind ? item.count : undefined}
                        onClick={() => { openPinStage({ talk: false, target: item.target }) }}
                      >
                        <span className="device-lock-notif-icon">
                          <LockCardGlyph kind={item.cardKind ?? item.summaryKind} />
                        </span>
                        <span className="device-lock-notif-body">
                          <span className="device-lock-notif-title">
                            <span className="device-lock-notif-origin-name">{item.originLabel}</span>
                            {stamp ? <small className="device-lock-notif-time">{stamp}</small> : null}
                          </span>
                          <small className="device-lock-notif-sub">{item.subline}</small>
                        </span>
                      </OpenArea>
                    )
                  })}
                </div>
              )}
            </div>
          ) : (
            <div className="device-lock-notifications-spacer" aria-hidden="true" />
          )}
          </>}

          <footer className="device-lock-cover-bottom">
            {!shellOnlyLock ? <LockSound navigator={navigator} kernelId={kernelId} value={state.sound} /> : null}
            <div className="device-lock-shortcuts">
              <ToolbarButton
                className="device-lock-shortcut device-lock-shortcut-left"
                data-action="lock-open-emergency"
                label="Emergency call"
                onClick={openEmergency}
              >
                <IconUrgent size={20} stroke={1.8} aria-hidden="true" />
              </ToolbarButton>

              {talk && (talkRuns || talkNeedsUnlock(talk.state)) ? <span /> : talk && !shellOnlyLock ? (
                <button
                  type="button"
                  className="device-lock-shortcut-pill"
                  data-action="lock-talk-again"
                  disabled={talkAsked !== null}
                  onClick={() => { void askTalk(true) }}
                >
                  <IconMicrophone size={16} stroke={1.9} aria-hidden="true" />
                  <span>Talk again</span>
                </button>
              ) : !shellOnlyLock ? (
                <button
                  type="button"
                  className="device-lock-shortcut-pill"
                  data-action="lock-screen-talk"
                  aria-pressed={talkMode}
                  disabled={lock.busy || rateLimited}
                  onClick={() => openPinStage({ talk: true })}
                >
                  <IconMicrophone size={16} stroke={1.9} aria-hidden="true" />
                  <span>Talk</span>
                </button>
              ) : <span />}

              {onOpenCamera && !talk ? (
                <ToolbarButton
                  className="device-lock-shortcut device-lock-shortcut-right"
                  data-action="lock-open-camera"
                  label="Camera"
                  onClick={onOpenCamera}
                >
                  <IconCamera size={20} stroke={1.8} aria-hidden="true" />
                </ToolbarButton>
              ) : (
                <span className="device-lock-shortcut-slot device-lock-shortcut-right" data-lock-camera-slot aria-hidden="true" />
              )}
            </div>

            {!pinConfigured && error ? (
              <p className="device-lock-notice" role="alert" data-lock-cover-error>{error}</p>
            ) : null}

            {!shellOnlyLock ? (
              <button
                type="button"
                className="device-lock-swipe-cue"
                data-action="lock-swipe-unlock"
                onClick={() => openPinStage()}
              >
                <span>Swipe up to unlock</span>
                <span className="device-lock-home-bar" aria-hidden="true" />
              </button>
            ) : null}
          </footer>
        </div>
      ) : stage === "pin" ? (
        <div className="device-lock-pin-panel" data-lock-pin-panel>
          <header className="device-lock-pin-head">
            <div className="device-lock-glyph" aria-hidden="true">
              <IconLock size={16} stroke={2} />
            </div>
            <h1 className="device-lock-pin-title">
              {talk?.state === "waits_for_unlock"
                ? "Enter PIN to continue"
                : talkMode
                  ? "Unlock to talk"
                  : "Enter Passcode"}
            </h1>
            <div
              className="device-lock-dots"
              role="status"
              aria-label={pin.length === 0 ? "PIN, empty" : `PIN, ${pin.length} ${pin.length === 1 ? "digit" : "digits"} entered`}
              data-lock-pin-length={pin.length}
            >
              {Array.from({ length: Math.max(targetPinLength, pin.length) }, (_, index) => (
                <span
                  key={index}
                  aria-hidden="true"
                  className={`device-lock-dot${index < pin.length ? " filled" : ""}`}
                />
              ))}
            </div>
          </header>

          <form className="device-lock-form" onSubmit={submitUnlock} autoComplete="off">
            <p
              className={`device-lock-notice${error || rateLimited ? " is-error" : ""}`}
              role={error || rateLimited ? "alert" : "status"}
              aria-live="polite"
              data-lock-notice
            >
              {noticeText}
            </p>

            <PinKeypad
              disabled={lock.busy || rateLimited}
              press={appendDigit}
              left={isFourDigit ? (
                <button
                  type="button"
                  className="device-lock-key device-lock-key-action"
                  data-action="lock-clear"
                  disabled={lock.busy || pin.length === 0}
                  onClick={clearPin}
                >
                  Clear
                </button>
              ) : (
                <button
                  type="submit"
                  className="device-lock-key device-lock-key-action"
                  data-action="lock-unlock"
                  disabled={lock.busy || rateLimited || pin.length < MIN_PIN_LEN}
                >
                  OK
                </button>
              )}
              right={(
                <button
                  type="button"
                  className="device-lock-key device-lock-key-action"
                  aria-label="Delete digit"
                  data-action="lock-backspace"
                  disabled={lock.busy || pin.length === 0}
                  onClick={backspace}
                >
                  ⌫
                </button>
              )}
            />
          </form>

          <div className="device-lock-pin-footer">
            <button
              type="button"
              className="device-lock-text-btn"
              data-action="lock-open-emergency"
              onClick={openEmergency}
            >
              Emergency
            </button>
            <button
              type="button"
              className="device-lock-text-btn"
              data-action="lock-cancel-pin"
              onClick={returnToCover}
            >
              Cancel
            </button>
          </div>
        </div>
      ) : (
        <div className="device-lock-emergency" data-lock-emergency-dialer>
          <header className="device-lock-emergency-head">
            <h1 className="device-lock-emergency-number" data-lock-emergency-number>
              {emergency.activeCall ? (emergency.activeCall.number ?? emergencyDigits) : (emergencyDigits || "Emergency")}
            </h1>
            <p
              className={`device-lock-notice${emergency.error ? " is-error" : ""}`}
              role={emergency.error ? "alert" : "status"}
              aria-live="polite"
              data-lock-emergency-notice
            >
              {emergency.error
                ?? (emergency.activeCall
                  ? "Emergency call in progress"
                  : "Dial an emergency number such as 112 or 911.")}
            </p>
            {!emergency.activeCall ? (
              <div className="device-lock-emergency-pills">
                <button
                  type="button"
                  className="device-lock-emergency-pill"
                  data-action="lock-emergency-quick-112"
                  disabled={emergency.busy}
                  onClick={() => { setEmergencyDigits("112"); void placeEmergencyCall("112") }}
                >
                  Call 112
                </button>
                <button
                  type="button"
                  className="device-lock-emergency-pill"
                  data-action="lock-emergency-quick-911"
                  disabled={emergency.busy}
                  onClick={() => { setEmergencyDigits("911"); void placeEmergencyCall("911") }}
                >
                  Call 911
                </button>
              </div>
            ) : null}
          </header>

          {emergency.activeCall ? (
            <div className="device-lock-emergency-controls" data-lock-emergency-active>
              <ToolbarButton
                className="device-lock-shortcut"
                data-action="lock-emergency-mute"
                aria-pressed={emergency.muted}
                label={emergency.muted ? "Unmute" : "Mute"}
                onClick={() => { void toggleEmergencyAudio(!emergency.muted, emergency.speaker) }}
              >
                <IconMicrophone size={20} stroke={1.8} aria-hidden="true" />
              </ToolbarButton>
              <ActionButton
                kind="danger" className="device-lock-call-btn"
                data-solid="true"
                data-action="lock-emergency-hangup"
                aria-label="End emergency call"
                aria-busy={emergency.hangingUp || undefined}
                disabled={Boolean(emergency.hangingUp)}
                onClick={() => { void hangupEmergencyCall() }}
              >
                <IconPhoneOff size={24} stroke={1.9} aria-hidden="true" />
              </ActionButton>
              <ToolbarButton
                className="device-lock-shortcut"
                data-action="lock-emergency-speaker"
                aria-pressed={emergency.speaker}
                label={emergency.speaker ? "Handset" : "Speaker"}
                onClick={() => { void toggleEmergencyAudio(emergency.muted, !emergency.speaker) }}
              >
                <IconVolume size={20} stroke={1.8} aria-hidden="true" />
              </ToolbarButton>
            </div>
          ) : (
            <>
              <div className="device-lock-keypad" role="group" aria-label="Emergency keypad">
                {EMERGENCY_KEYS.map(({ key, letters }) => (
                  <button
                    key={key}
                    type="button"
                    className="device-lock-key"
                    data-emergency-key={key}
                    disabled={emergency.busy}
                    onClick={() => {
                      emergency.clearError()
                      setEmergencyDigits(current => (current.length >= 20 ? current : `${current}${key}`))
                    }}
                  >
                    <span className="device-lock-key-digit">{key}</span>
                    <span className="device-lock-key-letters" aria-hidden="true">{letters}</span>
                  </button>
                ))}
              </div>

              <div className="device-lock-emergency-controls">
                <span />
                <ActionButton kind="success" className="device-lock-call-btn"
                  data-solid="true"
                  data-action="lock-emergency-call"
                  aria-label="Place emergency call"
                  disabled={emergency.busy || emergencyDigits.trim().length === 0}
                  onClick={() => { void placeEmergencyCall() }}
                >
                  <IconPhone size={24} stroke={1.9} aria-hidden="true" />
                </ActionButton>
                <button
                  type="button"
                  className="device-lock-key device-lock-key-action"
                  aria-label="Delete digit"
                  data-action="lock-emergency-backspace"
                  disabled={emergency.busy || emergencyDigits.length === 0}
                  onClick={() => {
                    emergency.clearError()
                    setEmergencyDigits(current => current.slice(0, -1))
                  }}
                >
                  ⌫
                </button>
              </div>
            </>
          )}

          <div className="device-lock-pin-footer">
            <span />
            {!emergency.activeCall ? (
              <button
                type="button"
                className="device-lock-text-btn"
                data-action="lock-cancel-emergency"
                onClick={returnToCover}
              >
                Cancel
              </button>
            ) : <span />}
          </div>
        </div>
      )}
    </div>
  )
})

export default DeviceLockScreen
