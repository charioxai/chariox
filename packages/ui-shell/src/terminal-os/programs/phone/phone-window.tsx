// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Built-in Phone window (rows 1038, 1145): iOS-style floating bottom pill (Calls / Contacts / Keypad
// + Search), shared iOS Contacts view over the person's contacts, keypad
// dialing, call log with missed badge, and live in-call screen (mute, speaker, DTMF, hang up, take over).
import { ToolbarButton } from "../../../design-system/ToolbarButton.js"
import { ActionButton } from "../../../design-system/ActionButton.js"
import { memo, useContext, useEffect, useMemo, useRef, useState } from "react"
import { useHeadStyle, warmHeadStyle } from "../../head-style.js"
import {
  callHandOverUnavailable,
  describeCallEndCause,
  type CallSnapshot,
  type KernelContactsClient,
  type KernelId,
  type KernelPhoneClient,
  type Navigator,
  type OutlineKernel,
  type PhoneActionOutcome,
  type CallAgentUnavailable,
} from "@chariox/terminal-domain"
import {
  isCallMovedOn,
  isVoiceCapableKernel,
  matchContactForNumber,
  missedCallsCount,
} from "@chariox/terminal-domain/phone"
import { readKernelDefaultInputMuted, unmuteKernelDefaultInput } from "../../data/device-input-mute.js"
import { useAction, useKeyedAction, isBrowserFetchError } from "../../data/use-action.js"
import { useRecentCallDetail } from "../../data/use-call-transcript.js"
import { useContactsData } from "../../data/use-contacts-client.js"
import { ContactPhotosContext } from "../../data/use-contact-photo.js"
import { useFastTouchTap } from "../../use-fast-touch-tap.js"
import { onPageScreenBlanked, pageScreenIsBlanked } from "../../page-screen-blank.js"
import { useHandsetService } from "../../data/use-phone-status.js"
import { useOtherCallingMachines, usePhoneData } from "../../data/use-phone-client.js"
import { SelectedMachineContext } from "../../selected-machine.js"
import { Icon } from "../../icon.js"
import { OpenMessagesContext } from "../../pane-turn-info.js"
import { ContactsView } from "../contacts/contacts-view.js"
import { PlaceholderView } from "../program-window.js"
import { PhoneDialpad } from "./phone-dialpad.js"
import { PhoneInCall } from "./phone-in-call.js"
import { PhoneRecents, RecentNumberInfo, type RecentsFilter } from "./phone-recents.js"
import { useHandOver } from "./use-hand-over.js"
import { phoneProgramStyles } from "./phone-styles.js"

warmHeadStyle("phone-program", phoneProgramStyles)

export type PhoneTab = "keypad" | "recents" | "contacts"

export interface PhoneTabRequest {
  readonly tab: PhoneTab
  readonly nonce: number
  /** The call whose page Recents opens. */
  readonly callId?: string
}

export interface RemoteCallClaim {
  readonly kernelId: KernelId
  readonly callId: string
  readonly streamId?: string
}

export interface PhoneWindowProps {
  readonly navigator?: Pick<Navigator, "openViewLink"> & Partial<Pick<Navigator, "watchKernelResource" | "requestKernel">>
  readonly client?: KernelPhoneClient
  readonly contactsClient?: KernelContactsClient
  readonly initial: KernelId | null
  readonly initialDialNumber?: string | null
  readonly kernels: readonly OutlineKernel[]
  readonly liveCallId?: string
  readonly initialTab?: PhoneTab
  readonly tabRequest?: PhoneTabRequest | null
  readonly onClaimRemoteCall?: (claim: RemoteCallClaim) => void
  readonly onReleaseRemoteCall?: (kernelId: KernelId, callId: string) => void
  readonly onOpenVoiceSettings?: ((kernelId: KernelId) => void) | undefined
  /** Opens the phone's Vault window, where the person unlocks it. */
  readonly onOpenVault?: ((kernelId: KernelId) => void) | undefined
  /** Makes a full-screen or expanded call small, so the settings page behind it can be used. */
  readonly onLeaveCall?: (() => void) | undefined
  /** The phone's screen is locked: a call shows its buttons, nothing that was said or typed. */
  readonly locked?: boolean | undefined
  readonly now?: () => number
}

/** How long a failed in-call action line stays on the call screen before clearing (row 2241). */
export const callActionErrorDismissMs = 5_000

/** `calls_audio_not_restored` can mean the other side cannot hear the person, so it stays visible until acted on. */
export function isStickyCallAudioWarning(message: string): boolean {
  return /could not restore the previous audio settings/i.test(message)
}

/** No settings page opens over the lock screen, so only the sentence stays. */
function withoutPage(unavailable: CallAgentUnavailable | null | undefined): CallAgentUnavailable | null | undefined {
  return unavailable ? { reason: unavailable.reason } : unavailable
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

/** Replaces raw browser fetch/network text with a plain sentence while preserving real machine/modem answers. */
export function phoneActionFailureMessage(error: unknown, fallback: string): string {
  const raw = errorMessage(error).trim()
  if (!raw || isBrowserFetchError(error)) return `${fallback}. Try again.`
  return raw
}

export function audioRouteFailureMessage(
  error: unknown,
  control: "mute" | "speaker",
  actual: Pick<CallSnapshot, "muted" | "speaker"> | null,
): string {
  const raw = errorMessage(error)
  if (!/could not confirm the microphone or speaker change/i.test(raw)) return raw
  if (control === "speaker") {
    return actual ? (actual.speaker ? "Speaker didn’t switch. Still on." : "Speaker didn’t switch. Still off.") : "Speaker didn’t switch."
  }
  return actual ? (actual.muted ? "Microphone didn’t switch. Still muted." : "Microphone didn’t switch. Still live.") : "Microphone didn’t switch."
}

function connectionFailure(call: CallSnapshot | undefined): string | null {
  if (call?.state !== "ended" || call.direction !== "outbound" || call.answered_at_ms !== undefined) return null
  const described = describeCallEndCause(call)
  if (described) return described.banner
  if (call.end_reason === "remote_ended") {
    return "The call ended before it connected. Check the number and try again."
  }
  return null
}

export const PhoneWindow = memo(function PhoneWindow({
  navigator,
  client: injectedClient,
  contactsClient: injectedContactsClient,
  initial,
  initialDialNumber,
  kernels,
  liveCallId,
  initialTab = "keypad",
  tabRequest = null,
  onClaimRemoteCall,
  onReleaseRemoteCall,
  onOpenVoiceSettings,
  onOpenVault,
  onLeaveCall,
  locked = false,
  now = Date.now,
}: PhoneWindowProps) {
  useHeadStyle("phone-program", phoneProgramStyles)
  const bottomDockRef = useRef<HTMLElement>(null)
  const {
    client,
    status,
    statusLoaded,
    activeCall,
    transcript,
    history,
    historyLoaded,
    historyFailed,
    readError,
    applyOutcome,
    forgetCall,
    resync,
    refreshStatusOnly,
    clearReadError,
    syncCount,
  } = usePhoneData(navigator, initial, kernels, injectedClient, liveCallId)

  const sharedContacts = useContactsData(navigator, initial, kernels, injectedContactsClient)
  const machine = useContext(SelectedMachineContext)
  const handset = machine?.handset
  const here = handset && handset === client?.kernelId ? handset : null
  const serviceNotice = useHandsetService(here)
  const openMessages = useContext(OpenMessagesContext)

  const showBottomDock = Boolean(client && !activeCall && !liveCallId && !serviceNotice && !(statusLoaded && !isVoiceCapableKernel(status)))
  useFastTouchTap(bottomDockRef, showBottomDock, ".phone-pill-tab, .phone-bottom-search")

  const [tab, setTab] = useState<PhoneTab>(tabRequest?.tab ?? initialTab)
  // The call whose page is open; one that a link asked for has no entry of the list yet.
  const [recent, setRecent] = useState<{ readonly callId: string; readonly entry: CallSnapshot | null } | null>(null)
  const [viewingRecentContact, setViewingRecentContact] = useState(false)
  useEffect(() => {
    setTab(initialTab)
  }, [initialTab])
  useEffect(() => {
    if (!tabRequest) return
    if (tabRequest.tab === "recents" || tabRequest.callId) setAttempt(null)
    setRecent(tabRequest.callId ? { callId: tabRequest.callId, entry: null } : null)
    setViewingRecentContact(false)
    setTab(tabRequest.tab)
    if (tabRequest.tab === "recents" && client?.markMissedSeen) {
      void client.markMissedSeen().catch(() => {})
    }
  }, [tabRequest?.tab, tabRequest?.nonce, client])
  useEffect(() => {
    if (tab === "recents" && client?.markMissedSeen) {
      void client.markMissedSeen().catch(() => {})
    }
  }, [tab, client])
  const [recentsFilter, setRecentsFilter] = useState<RecentsFilter>("all")
  const [dial, setDial] = useState({ digits: initialDialNumber ?? "" })
  const [attempt, setAttempt] = useState<{ client: KernelPhoneClient; id: string; draft?: typeof dial } | null>(null)
  const [contactSearchOpen, setContactSearchOpen] = useState(false)
  const [seenMissedAfterMs, setSeenMissedAfterMs] = useState(0)
  const [actionError, setActionError] = useState<{ readonly message: string; readonly nonce: number } | null>(null)
  const showActionError = (message: string) => setActionError(current => ({ message, nonce: (current?.nonce ?? 0) + 1 }))
  const [sourceMicMuted, setSourceMicMuted] = useState(false)
  const [unmutingMic, setUnmutingMic] = useState(false)
  const [waitingAudio, setWaitingAudio] = useState<{ readonly callId: string; readonly control: "mute" | "speaker" } | null>(null)
  const [pendingCallIds, setPendingCallIds] = useState<readonly string[]>([])
  const [hangingUpCallIds, setHangingUpCallIds] = useState<readonly string[]>([])
  const [clockMs, setClockMs] = useState(now)

  useEffect(() => {
    if (!initialDialNumber) return
    setDial({ digits: initialDialNumber })
    setAttempt(null)
    setTab("keypad")
  }, [initialDialNumber])

  useEffect(() => {
    if (!activeCall || activeCall.state !== "active") return
    let timer: ReturnType<typeof setInterval> | undefined
    const hidden = () => (typeof document !== "undefined" && document.hidden) || pageScreenIsBlanked()
    const start = () => {
      if (timer || hidden()) return
      timer = setInterval(() => setClockMs(now()), 1000)
    }
    const stop = () => {
      if (!timer) return
      clearInterval(timer)
      timer = undefined
    }
    const onVisibility = () => {
      if (hidden()) stop()
      else { setClockMs(now()); start() }
    }
    setClockMs(now())
    if (typeof document !== "undefined") document.addEventListener("visibilitychange", onVisibility)
    const stopBlanked = onPageScreenBlanked(onVisibility)
    start()
    return () => {
      if (typeof document !== "undefined") document.removeEventListener("visibilitychange", onVisibility)
      stopBlanked()
      stop()
    }
  }, [activeCall?.call_id, activeCall?.state, now])

  // A failure belongs to the call it was about and to the status it was read against: it goes when the call ends or
  // another call shows, and when a fresh status replaces what the person acted on.
  const activeCallId = activeCall?.call_id ?? null
  const shownCallRef = useRef<string | null>(activeCallId)
  shownCallRef.current = activeCallId
  useEffect(() => {
    setActionError(null)
  }, [activeCallId, syncCount])

  useEffect(() => {
    if (!actionError || !activeCallId || isStickyCallAudioWarning(actionError.message)) return
    const timer = setTimeout(() => setActionError(null), callActionErrorDismissMs)
    return () => clearTimeout(timer)
  }, [actionError, activeCallId])

  const personCallOpen = Boolean(
    activeCall
    && (activeCall.state === "active" || activeCall.state === "dialing" || activeCall.state === "ringing_out")
    && activeCall.handler.kind === "person"
    && !activeCall.muted,
  )
  const activeKernelId = client?.kernelId ?? initial
  useEffect(() => {
    if (!personCallOpen || !activeKernelId || !navigator?.requestKernel) {
      setSourceMicMuted(false)
      return
    }
    let cancelled = false
    void readKernelDefaultInputMuted(navigator, activeKernelId)
      .then(muted => { if (!cancelled) setSourceMicMuted(muted) })
    return () => { cancelled = true }
  }, [personCallOpen, activeKernelId, activeCallId, activeCall?.state, activeCall?.muted, syncCount, navigator])

  const unmuteSystemMic = async () => {
    if (unmutingMic || !activeKernelId || !navigator?.requestKernel) return
    setUnmutingMic(true)
    setActionError(null)
    try {
      const ok = await unmuteKernelDefaultInput(navigator, activeKernelId)
      if (ok) setSourceMicMuted(false)
      else showActionError("Could not unmute microphone. Check Sound settings and try again.")
    } catch {
      showActionError("Could not unmute microphone. Check Sound settings and try again.")
    } finally {
      setUnmutingMic(false)
    }
  }

  const perform = async (
    action: () => Promise<PhoneActionOutcome>,
    stillShown = () => true,
    fallback = "Couldn’t update the call",
  ) => {
    setActionError(null)
    try {
      const outcome = await action()
      if (!stillShown()) {
        if (shownCallRef.current !== null) await resync()
        return
      }
      const notice = applyOutcome(outcome)
      if (notice) showActionError(notice)
    } catch (err) {
      if (!stillShown()) return
      // The call was answered elsewhere, ended, or is no longer active: the window was behind, so it reads the call again.
      if (isCallMovedOn(err)) {
        await resync()
        return
      }
      if (/code=calls_mic_muted\b/.test(errorMessage(err))) {
        setSourceMicMuted(true)
        return
      }
      showActionError(phoneActionFailureMessage(err, fallback))
      throw err
    }
  }
  const placeAction = useAction("phone.place", (action: () => Promise<PhoneActionOutcome>) => perform(action, () => true, "Couldn’t start the call"))
  const callAction = useKeyedAction(
    "phone.action",
    (callId: string, _action: () => Promise<PhoneActionOutcome>, _fallback?: string) => callId,
    async (callId: string, action: () => Promise<PhoneActionOutcome>, fallback?: string) => {
      setPendingCallIds(current => current.includes(callId) ? current : [...current, callId])
      try {
        await perform(action, () => shownCallRef.current === callId, fallback)
      } finally {
        setPendingCallIds(current => current.filter(id => id !== callId))
      }
    },
  )
  const hangupAction = useKeyedAction(
    "phone.hangup",
    (callId: string, _action: () => Promise<PhoneActionOutcome>) => callId,
    async (callId: string, action: () => Promise<PhoneActionOutcome>) => {
      setHangingUpCallIds(current => current.includes(callId) ? current : [...current, callId])
      try {
        await perform(action, () => shownCallRef.current === callId, "Couldn’t end the call")
      } finally {
        setHangingUpCallIds(current => current.filter(id => id !== callId))
      }
    },
  )
  const handOverAction = useHandOver(activeCall?.call_id ?? null, perform)
  const callBusy = activeCallId !== null && pendingCallIds.includes(activeCallId)
  const hangingUp = activeCallId !== null && hangingUpCallIds.includes(activeCallId)
  const dialBusy = placeAction.busy
  const runCallAction = (callId: string, action: () => Promise<PhoneActionOutcome>, fallback?: string) => callAction.run(callId, action, fallback)
  // A modem can accept the request and fail later. Only explain the attempt where the person dialled,
  // and let it go when they open Calls or the call itself where the list and detail already show it.
  const ended = attempt && client === attempt.client && !activeCall
    ? history.find(item => item.call_id === attempt.id)
    : undefined
  const failure = tab === "recents" || recent !== null ? null : connectionFailure(ended)
  const error = actionError?.message ?? failure ?? readError

  const unseenMissed = useMemo(() => {
    const computed = missedCallsCount(history, seenMissedAfterMs)
    if (history.length > 0) return computed
    return seenMissedAfterMs > 0 ? 0 : (status?.missed_count ?? 0)
  }, [history, seenMissedAfterMs, status?.missed_count])

  const selectTab = (next: PhoneTab) => {
    if (next !== tab) setAttempt(null)
    setRecent(null)
    setViewingRecentContact(false)
    setTab(next)
    if (next !== "contacts") setContactSearchOpen(false)
    if (next === "recents") {
      const newest = history.reduce((max, call) => Math.max(max, call.ended_at_ms ?? call.started_at_ms), now())
      setSeenMissedAfterMs(newest)
      if (client?.markMissedSeen) {
        void client.markMissedSeen().catch(() => {})
      }
    }
  }

  const handleSearchButton = () => {
    setRecent(null)
    setViewingRecentContact(false)
    if (tab !== "contacts") {
      setTab("contacts")
      setContactSearchOpen(true)
    } else {
      setContactSearchOpen(open => !open)
    }
  }

  // Track any open outgoing call (including outgoing agent calls, row 2542) so a pre-answer operator termination shows its banner.
  useEffect(() => {
    if (!client || !activeCall || activeCall.direction !== "outbound") return
    if (activeCall.state !== "dialing" && activeCall.state !== "ringing_out") return
    setAttempt(current => current && current.client === client && current.id === activeCall.call_id
      ? current
      : { client, id: activeCall.call_id })
  }, [client, activeCall?.call_id, activeCall?.direction, activeCall?.state])

  // Consume only the draft that connected. A short conversation may appear only in Recents.
  useEffect(() => {
    if (!attempt) return
    if (client !== attempt.client || (activeCallId && activeCallId !== attempt.id)) {
      setAttempt(null)
      return
    }
    if (activeCall?.state === "active" || ended?.answered_at_ms !== undefined) {
      setDial(current => current === attempt.draft ? { digits: "" } : current)
      setAttempt(null)
    }
  }, [attempt, client, activeCallId, activeCall?.state, ended])

  const handleCall = (number: string) => {
    if (!client || dialBusy) return
    const kernelId = client.kernelId
    void placeAction.run(async () => {
      setAttempt(null)
      const outcome = await client.place(number, { kind: "person" })
      const call = outcome.detail.call
      setAttempt({ client, id: call.call_id, ...(tab === "keypad" ? { draft: dial } : {}) })
      if (call.audio_owner?.kind === "remote") {
        onClaimRemoteCall?.({ kernelId, callId: call.call_id, streamId: call.audio_owner.stream_id })
      } else if (call.state !== "ended" && call.audio_owner?.kind !== "phone" && call.audio_owner?.kind !== "agent") {
        onClaimRemoteCall?.({ kernelId, callId: call.call_id })
      }
      return outcome
    })
  }

  const runClaimedAction = (callId: string, action: () => Promise<PhoneActionOutcome>, fallback?: string) => {
    if (!client || pendingCallIds.includes(callId)) return
    const kernelId = client.kernelId
    onClaimRemoteCall?.({ kernelId, callId })
    void runCallAction(callId, async () => {
      try {
        const outcome = await action()
        if (shownCallRef.current !== callId) {
          onReleaseRemoteCall?.(kernelId, callId)
          return outcome
        }
        const call = outcome.detail.call
        if (call.audio_owner?.kind === "remote") {
          onClaimRemoteCall?.({ kernelId, callId: call.call_id, streamId: call.audio_owner.stream_id })
        } else if (call.audio_owner?.kind === "phone" || call.audio_owner?.kind === "agent" || call.state === "ended") {
          onReleaseRemoteCall?.(kernelId, callId)
        }
        return outcome
      } catch (err) {
        onReleaseRemoteCall?.(kernelId, callId)
        throw err
      }
    }, fallback)
  }

  useEffect(() => {
    if (ended && attempt) onReleaseRemoteCall?.(attempt.client.kernelId, attempt.id)
  }, [ended, attempt, onReleaseRemoteCall])

  const activeContact = activeCall ? matchContactForNumber(activeCall.number, sharedContacts.contacts) : null
  const openRecent = tab === "recents" ? recent : null
  const recentDetail = useRecentCallDetail(client, openRecent?.callId ?? null, openRecent?.entry ?? null, status?.deleted_calls, status?.texts_locked)
  const recentEntry = openRecent ? openRecent.entry ?? recentDetail.call : null
  useEffect(() => {
    if (!recentDetail.gone) return
    if (openRecent && !recentEntry) showActionError("This call was deleted.")
    setRecent(null)
    setViewingRecentContact(false)
  }, [recentDetail.gone])
  const recentContact = recentEntry ? matchContactForNumber(recentEntry.number, sharedContacts.contacts) : null
  const showRecentContact = recentEntry !== null && recentContact !== null && viewingRecentContact

  const noModem = !activeCall && !serviceNotice && statusLoaded && !isVoiceCapableKernel(status)
  const canReturn = !here && !!handset && kernels.some(kernel => kernel.id === handset && kernel.availability.listed)
  const calling = useOtherCallingMachines(navigator?.openViewLink, kernels, client?.kernelId ?? null, noModem && !canReturn)

  if (liveCallId && (!activeCall || !client)) return null
  if (!client) {
    return (
      <div className="phone-window" data-phone-window>
        <PlaceholderView icon="phone" title="Phone" line="Connect a machine with a cellular modem to make calls." data-phone-disconnected />
      </div>
    )
  }

  if (!activeCall && (serviceNotice || (statusLoaded && !isVoiceCapableKernel(status)))) {
    const noModemLine = calling.settled && calling.machines.length === 0
      ? "This machine has no voice-capable modem. Connect a machine with a cellular modem to make calls."
      : "This machine has no voice-capable modem."
    const line = serviceNotice ?? error ?? (canReturn ? "Calls go through your phone" : noModemLine)
    return (
      <div className="phone-window" data-phone-window>
        <PlaceholderView icon="phone" title="Phone" line={line} data-phone-unavailable>
          {canReturn && handset && <ActionButton kind="inverted" onClick={() => machine.select(handset)}>Use Mobile</ActionButton>}
          {!canReturn && machine && calling.machines.map(kernel => (
            <ActionButton key={kernel.id} kind="inverted" data-phone-use-machine={kernel.id} onClick={() => machine.select(kernel.id)}>
              Use {kernel.name}
            </ActionButton>
          ))}
        </PlaceholderView>
      </div>
    )
  }

  const isContactsTab = !activeCall && (tab === "contacts" || showRecentContact)
  const recentsFailureShown = !activeCall && tab === "recents" && !showRecentContact && !recentEntry && historyFailed
  const bannerError = actionError?.message ?? failure ?? (recentsFailureShown ? null : readError)

  return (
    <div className="phone-window" data-phone-window>

      {sourceMicMuted && personCallOpen ? (
        <div className="phone-error" role="alert" data-phone-mic-muted>
          <span className="phone-error-text">Microphone is muted</span>
          <button
            type="button"
            className="phone-error-action"
            data-action="unmute-microphone"
            disabled={unmutingMic}
            aria-busy={unmutingMic || undefined}
            onClick={() => { void unmuteSystemMic() }}
          >
            {unmutingMic ? "Unmuting…" : "Unmute"}
          </button>
        </div>
      ) : null}

      {!activeCall && bannerError ? (
        <div className="phone-error" role="alert" data-phone-error>
          <span className="phone-error-text">{bannerError}</span>
          <ToolbarButton
            className="phone-error-dismiss"
            data-action="dismiss-phone-error"
            label="Dismiss"
            onClick={() => { setActionError(null); if (ended) setAttempt(null); clearReadError() }}
          >
            <Icon name="close" />
          </ToolbarButton>
        </div>
      ) : null}

      <div
        className={`phone-body${isContactsTab ? " phone-body-contacts" : ""}`}
        data-phone-view={activeCall ? "incall" : tab !== "keypad" && recentEntry && !showRecentContact ? "recent-detail" : undefined}
      >
        {activeCall ? (
          <ContactPhotosContext.Provider value={sharedContacts.photos}><PhoneInCall
            key={activeCall.call_id}
            call={activeCall}
            contactName={activeContact?.name ?? null}
            photo={activeContact?.photo}
            lines={transcript}
            nowMs={clockMs}
            busy={callBusy}
            hangingUp={hangingUp}
            waitingAudio={waitingAudio?.callId === activeCall.call_id ? waitingAudio.control : null}
            actionError={actionError?.message ?? null}
            onClearError={() => setActionError(null)}
            onToggleMute={() => {
              const callId = activeCall.call_id
              void runCallAction(callId, async () => {
                setWaitingAudio({ callId, control: "mute" })
                try {
                  return await client.setAudioRoute(callId, !activeCall.muted, activeCall.speaker)
                } catch (err) {
                  if (isCallMovedOn(err) || /code=calls_mic_muted\b/.test(errorMessage(err))) throw err
                  const fresh = await refreshStatusOnly()
                  const actual = fresh?.open_calls.find(call => call.call_id === callId) ?? activeCall
                  throw new Error(audioRouteFailureMessage(err, "mute", actual))
                } finally {
                  setWaitingAudio(current => current?.callId === callId && current.control === "mute" ? null : current)
                }
              })
            }}
            onToggleSpeaker={() => {
              const callId = activeCall.call_id
              void runCallAction(callId, async () => {
                setWaitingAudio({ callId, control: "speaker" })
                try {
                  return await client.setAudioRoute(callId, activeCall.muted, !activeCall.speaker)
                } catch (err) {
                  if (isCallMovedOn(err) || /code=calls_mic_muted\b/.test(errorMessage(err))) throw err
                  const fresh = await refreshStatusOnly()
                  const actual = fresh?.open_calls.find(call => call.call_id === callId) ?? activeCall
                  throw new Error(audioRouteFailureMessage(err, "speaker", actual))
                } finally {
                  setWaitingAudio(current => current?.callId === callId && current.control === "speaker" ? null : current)
                }
              })
            }}
            onSendDtmf={tone => {
              const callId = activeCall.call_id
              void runCallAction(callId, () => client.sendDtmf(callId, tone))
            }}
            onAnswer={() => runClaimedAction(activeCall.call_id, () => client.answer(activeCall.call_id, { kind: "person" }), "Couldn’t answer the call")}
            onDecline={() => {
              const callId = activeCall.call_id
              const kernelId = client.kernelId
              void runCallAction(callId, async () => {
                try {
                  const outcome = await client.decline(callId)
                  if (outcome.detail.call.state === "ended") onReleaseRemoteCall?.(kernelId, callId)
                  return outcome
                } catch (err) {
                  if (isCallMovedOn(err)) onReleaseRemoteCall?.(kernelId, callId)
                  throw err
                }
              }, "Couldn’t decline the call")
            }}
            onHangup={() => {
              const callId = activeCall.call_id
              const kernelId = client.kernelId
              void hangupAction.run(callId, async () => {
                try {
                  const outcome = await client.hangup(callId)
                  if (outcome.detail.call.state === "ended") onReleaseRemoteCall?.(kernelId, callId)
                  return outcome
                } catch (err) {
                  if (isCallMovedOn(err)) onReleaseRemoteCall?.(kernelId, callId)
                  throw err
                }
              })
            }}
            onTakeOver={() => runClaimedAction(activeCall.call_id, () => client.takeOver(activeCall.call_id))}
            kernelId={client.kernelId}
            handOverUnavailable={locked ? withoutPage(callHandOverUnavailable(status)) : callHandOverUnavailable(status)}
            handingOver={handOverAction.busy}
            locked={locked}
            onLeaveCall={onLeaveCall}
            onHandToAgent={instruction => {
              const callId = activeCall.call_id
              const kernelId = client.kernelId
              return handOverAction.run(async () => {
                const outcome = await client.handToAgent(callId, instruction || undefined)
                if (outcome.detail.call.handler.kind === "agent") onReleaseRemoteCall?.(kernelId, callId)
                return outcome
              })
            }}
          /></ContactPhotosContext.Provider>
        ) : tab === "keypad" ? (
          <PhoneDialpad
            value={dial.digits}
            contacts={sharedContacts.contacts}
            busy={dialBusy}
            onChange={digits => { setDial({ digits }); setAttempt(null) }}
            onCall={handleCall}
          />
        ) : recentEntry && !showRecentContact ? (
          <RecentNumberInfo
            key={recentEntry.call_id}
            entry={recentDetail.call ?? recentEntry}
            contactName={recentContact?.name ?? null}
            lines={recentDetail.lines}
            loaded={recentDetail.loaded}
            nowMs={now()}
            onOpenVault={onOpenVault ? () => onOpenVault(client.kernelId) : undefined}
            onBack={() => { setRecent(null); setViewingRecentContact(false) }}
            onViewContact={recentContact ? () => setViewingRecentContact(true) : undefined}
            onDelete={async () => {
              const callId = recentEntry.call_id
              await client.deleteCall(callId)
              forgetCall(callId)
              setRecent(null)
              setViewingRecentContact(false)
            }}
            onOpenVoiceSettings={onOpenVoiceSettings ? () => onOpenVoiceSettings(client.kernelId) : undefined}
          />
        ) : tab === "recents" && !showRecentContact ? (
          <PhoneRecents
            history={history}
            contacts={sharedContacts.contacts}
            filter={recentsFilter}
            busy={dialBusy}
            loaded={historyLoaded}
            failed={historyFailed}
            onRetry={() => { void resync() }}
            onInfo={entry => { setAttempt(null); setRecent({ callId: entry.call_id, entry }); setViewingRecentContact(false) }}
            nowMs={now()}
            onFilterChange={setRecentsFilter}
            onCall={handleCall}
          />
        ) : (
          <ContactsView
            key={showRecentContact ? recentContact.id : "contacts"}
            {...showRecentContact && { initialDetailId: recentContact.id, onBack: () => setViewingRecentContact(false) }}
            data={sharedContacts}
            mode="phone-tab"
            searchOpen={contactSearchOpen}
            onSearchOpenChange={setContactSearchOpen}
            onCall={handleCall}
            onMessage={openMessages && client ? number => openMessages(client.kernelId, undefined, number) : undefined}
            externalBusy={dialBusy}
          />
        )}
      </div>

      {!activeCall ? (
        <nav ref={bottomDockRef} className="phone-bottom-dock" aria-label="Phone views" data-phone-bottom-dock>
          <div className="phone-bottom-pill" role="tablist" aria-label="Phone views">
            <button
              type="button"
              role="tab"
              className="phone-pill-tab"
              aria-selected={tab === "recents"}
              data-phone-tab="recents"
              onClick={() => selectTab("recents")}
            >
              <span className="phone-pill-tab-icon">
                <Icon name="history" />
                {unseenMissed > 0 ? <span className="phone-tab-badge" data-missed-badge>{unseenMissed}</span> : null}
              </span>
              <span className="phone-pill-tab-label">Calls</span>
            </button>
            <button
              type="button"
              role="tab"
              className="phone-pill-tab"
              aria-selected={tab === "contacts"}
              data-phone-tab="contacts"
              onClick={() => selectTab("contacts")}
            >
              <span className="phone-pill-tab-icon">
                <Icon name="agent" />
              </span>
              <span className="phone-pill-tab-label">Contacts</span>
            </button>
            <button
              type="button"
              role="tab"
              className="phone-pill-tab"
              aria-selected={tab === "keypad"}
              data-phone-tab="keypad"
              onClick={() => selectTab("keypad")}
            >
              <span className="phone-pill-tab-icon">
                <Icon name="keypad" />
              </span>
              <span className="phone-pill-tab-label">Keypad</span>
            </button>
          </div>

          <ToolbarButton
            className="phone-bottom-search"
            data-action="phone-search-contacts"
            label="Search contacts"
            aria-pressed={tab === "contacts" && contactSearchOpen}
            onClick={handleSearchButton}
          >
            <Icon name="search" />
          </ToolbarButton>
        </nav>
      ) : null}
    </div>
  )
})
