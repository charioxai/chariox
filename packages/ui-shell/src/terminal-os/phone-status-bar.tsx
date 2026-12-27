// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../design-system/ActionButton.js"
import { memo, useEffect, useLayoutEffect, useRef, useState } from "react"
import { IconMoon, IconPlane } from "@tabler/icons-react"
import { runtimeCardCopy } from "@chariox/kernel-client/runtime-card-copy"
import type { SimState } from "@chariox/kernel-client/device"
import { Clock } from "./calendar-clock.js"
import type { MachineAppEntry } from "./machine-apps.js"
import { InteractionCards } from "./interaction-cards.js"
import { answerInboxCard } from "./data/use-inbox-answer.js"
import type { InboxEntry } from "./data/use-person-inbox.js"
import { QuickSettings } from "./phone-quick-settings.js"
import type { QuickSettingsSection } from "./settings-window.js"
import { BatterySavingLeaf } from "./battery-saving.js"
import { PhoneBattery } from "./phone-battery.js"
import { useEdgeSwipe } from "./use-edge-swipe.js"
import { unfoldPromptEvent } from "./use-phone-prompt.js"
import { isPhoneKeyboardActive, isPhoneKeyboardVisible, subscribePhoneKeyboardActive, subscribePhoneKeyboardVisible } from "../kernel-browser/phone-keyboard-sink.js"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { registeredMobile, usePhoneStatus } from "./data/use-phone-status.js"
import { carrierDisplayName } from "./data/use-device-settings.js"
import { LocationIndicator } from "./location-indicator.js"
import { cameraIndicatorLabel } from "./camera-indicator.js"
import { PhoneSimUnlockPrompt } from "./lazy-surfaces.js"

const Signal = memo(function Signal({ percent }: { percent: number }) {
  const bars = Math.ceil(percent / 25)
  return <svg role="img" aria-label={`Mobile signal ${percent} percent, ${bars} of 4 bars`} width="15" height="14" fill="currentColor">
    {[4, 7, 10, 13].map((h, i) => <rect key={h} x={4 * i} y={14 - h} width="3" height={h} rx=".7" opacity={i < bars ? 1 : .25} />)}
  </svg>
})

const SimMissingIcon = memo(function SimMissingIcon() {
  return <svg role="img" aria-label="No SIM card" width="15" height="14" viewBox="0 0 15 14">
    <path d="M4 2H9L12 5V12H4Z M2 2L13 12" />
  </svg>
})

const SimLockedIcon = memo(function SimLockedIcon({ label }: { label: string }) {
  return <svg role="img" aria-label={label} width="15" height="14" viewBox="0 0 15 14">
    <path d="M4.5 6.5V4.5a3 3 0 0 1 6 0v2 M3.5 6.5H11.5V12.5H3.5Z" />
  </svg>
})

/** Percent from which 2, 3 and 4 of the bars are drawn. NetworkManager has two scales: a scan gives -40 dBm = 100 and -100 dBm = 0,
 * a joined network can also be measured by its driver, with -20 dBm = 100 and -90 dBm = 30. On both, these limits mean about
 * -80, -74 and -67 dBm; even quarters would draw a very good link of -67 dBm as three bars and never a weak one. */
const WIFI_BARS_FROM = [38, 45, 53]

const Wifi = memo(function Wifi({ strength }: { strength: number }) {
  // A joined network with 0 has no measured strength: NetworkManager names no access point for a while after a move.
  const known = strength > 0
  const bars = 1 + WIFI_BARS_FROM.filter(from => strength >= from).length
  return <svg role="img" aria-label={known ? `Wi-Fi ${strength} percent, ${bars} of 4 bars` : "Wi-Fi connected"} width="16" height="14" viewBox="0 0 16 14">
    <circle cx="8" cy="12" r="1.5" fill="currentColor" />
    {["M5.5 9Q8 7 10.5 9", "M3 6.5Q8 2.8 13 6.5", "M.7 4Q8 -1.6 15.3 4"].map((d, i) =>
      <path key={d} d={d} opacity={!known ? .6 : i + 1 < bars ? 1 : .25} />)}
  </svg>
})

export default memo(function PhoneStatusBar({ navigator, kernel, height, locked = false, onDesk, onSettings, onSimNotice, cards, calendar, openApp }: {
  calendar?: MachineAppEntry; openApp: (app: MachineAppEntry) => void
  navigator: Navigator; kernel: KernelId | null; height: number; locked?: boolean
  onDesk: () => void; onSettings: (section: QuickSettingsSection, kernel: KernelId) => void
  onSimNotice?: (message: string) => void
  cards: readonly InboxEntry[]
}) {
  const vault = cards.find(entry =>
    entry.kernel.id === kernel && entry.answerable && entry.card.kind === "needs_you"
    && entry.card.interaction.cardType === "vault_unlock",
  )
  const status = usePhoneStatus(navigator, kernel)
  const { power, mobile, bluetooth, airplane, notifications, camera } = status
  const cameraLabel = cameraIndicatorLabel(camera)
  const wifi = !status.linkDown && status.wifi?.enabled && status.wifi.radio_available && status.wifi.networks.find(network => network.connected)
  const [opened, setOpened] = useState<KernelId | null>(null)
  const [screenBlanked, setScreenBlanked] = useState(false)
  const [dismissedSimState, setDismissedSimState] = useState<"pin_required" | "puk_required" | null>(null)
  const prevSimStateRef = useRef<SimState["state"] | null>(null)
  const bar = useRef<HTMLDivElement>(null)
  const bottom = useRef<HTMLDivElement>(null)
  const wokeOnPointerRef = useRef(false)
  const onDeskRef = useRef(onDesk)
  onDeskRef.current = onDesk
  const lockedRef = useRef(locked)
  lockedRef.current = locked
  useEdgeSwipe(bar, "top", () => { if (!locked) setOpened(kernel) })
  useEdgeSwipe(bottom, "bottom", () => { if (!locked) onDesk() }, () => {
    if (locked) return null
    const host = bar.current?.parentElement
    if (host?.dataset.phoneOverlay === "true") return null
    const shell = host?.querySelector<HTMLElement>(":scope > .shell[data-phone-window='true']") ?? null
    if (!shell) return null
    const activeDesktop = shell.querySelector<HTMLElement>(":scope > .desktop[data-desk-active='true']")
    return {
      home: activeDesktop?.querySelector<HTMLElement>(":scope > .desktop-home") ?? null,
      frame: activeDesktop?.querySelector<HTMLElement>(":scope > .window-layer > .window-frame:not([hidden])") ?? null,
      controls: shell.querySelector<HTMLElement>(".phone-controls"),
      dock: shell.querySelector<HTMLElement>(":scope > .dock"),
      prompt: shell.querySelector<HTMLElement>(":scope > .prompt-bar:not([data-phone-typing='true'])"),
    }
  }, () => {
    if (locked) return
    const host = bar.current?.parentElement
    if (host?.dataset.phoneOverlay === "true") return
    const promptBar = host?.querySelector<HTMLElement>(':scope > .shell > .prompt-bar[data-phone-folded="true"]:not([data-phone-folded-voice="true"])')
    if (!promptBar) return
    promptBar.dispatchEvent(new (promptBar.ownerDocument.defaultView ?? window).Event(unfoldPromptEvent))
  })
  useEffect(() => {
    if (locked && opened !== null) setOpened(null)
  }, [locked, opened])
  // Mirror lock-screen blanking onto the sibling status bar so the top strip goes pure black and unmounts Clock.
  useLayoutEffect(() => {
    if (!locked) {
      setScreenBlanked(false)
      return
    }
    const host = bar.current?.parentElement
    if (!host) return
    const sync = () => setScreenBlanked(host.hasAttribute("data-lock-blanked"))
    sync()
    host.addEventListener("chariox:lock-blanked", sync)
    return () => host.removeEventListener("chariox:lock-blanked", sync)
  }, [locked])
  useLayoutEffect(() => {
    const host = bar.current!.parentElement!
    const viewport = host.ownerDocument.defaultView?.visualViewport
    let lastContentHeight = ""
    const resize = () => {
      if (!viewport || host.ownerDocument.hidden) return
      const view = host.ownerDocument.defaultView
      const next = view && Math.abs(viewport.height - view.innerHeight) < 1 ? "" : Math.max(0, viewport.height - height) + "px"
      if (next === lastContentHeight) return
      lastContentHeight = next
      if (next) host.style.setProperty("--phone-content-height", next)
      else host.style.removeProperty("--phone-content-height")
    }
    host.dataset.phoneStatusBar = "true"
    host.style.setProperty("--phone-status-height", height + "px")
    resize()
    viewport?.addEventListener("resize", resize)
    return () => {
      delete host.dataset.phoneStatusBar
      viewport?.removeEventListener("resize", resize)
      host.style.removeProperty("--phone-status-height")
      if (lastContentHeight) host.style.removeProperty("--phone-content-height")
    }
  }, [height])

  const simState = mobile?.sim.state ?? null
  useEffect(() => {
    prevSimStateRef.current = null
    setDismissedSimState(null)
  }, [kernel])
  useEffect(() => {
    // A modem restart interrupts the feed. Only an observed SIM state can signal a change or re-arm the prompt.
    if (!simState) return
    if (simState !== dismissedSimState) setDismissedSimState(null)
    const prev = prevSimStateRef.current
    prevSimStateRef.current = simState
    if (!onSimNotice || !prev || prev === simState) return
    if (simState === "missing") {
      onSimNotice("No SIM card · Emergency calls only")
    } else if (prev === "missing" && simState === "ready") {
      const carrier = carrierDisplayName(mobile?.operator)
      onSimNotice(carrier ? `SIM ready · ${carrier}` : "SIM card ready")
    } else if (prev === "missing" && simState === "carrier_locked") {
      onSimNotice("SIM is locked to another carrier")
    }
  }, [kernel, simState, dismissedSimState, mobile?.operator, onSimNotice])

  const charging = power?.state === "charging"
  const lockedSim = mobile && (mobile.sim.state === "pin_required" || mobile.sim.state === "puk_required") ? mobile.sim : null
  const showSimPrompt = Boolean(kernel && !locked && lockedSim && dismissedSimState !== lockedSim.state)

  const statusBlanked = locked && screenBlanked
  useEffect(() => {
    const edge = bottom.current
    const doc = edge?.ownerDocument
    if (!edge || !doc) return
    let tracked: Element | null = null
    let observer: MutationObserver | null = null
    const stopTracking = () => {
      observer?.disconnect()
      observer = null
      tracked = null
    }
    const view = doc.defaultView
    const sync = () => {
      const active = doc.activeElement
      const focused = active && active.isConnected && "matches" in active && active.matches("input, textarea, [contenteditable='true']") ? active : null
      // Hide the home bar only while an on-screen keyboard is actually open, never on field focus alone:
      // when the in-app keyboard owns input follow its visibility; otherwise follow visualViewport shrink
      // so any focused field (Terminal, Contacts search, inputs) keeps the home bar when the keyboard is closed (row 2249).
      const fieldWithoutOsKeyboard = Boolean(
        focused
        && !isPhoneKeyboardActive()
        && view?.visualViewport
        && view.innerHeight - view.visualViewport.height <= 80,
      )
      const hideEdge = Boolean(focused) && (!isPhoneKeyboardActive() || isPhoneKeyboardVisible()) && !fieldWithoutOsKeyboard
      if (hideEdge && focused) {
        if (edge.dataset.fieldFocused !== "true") edge.dataset.fieldFocused = "true"
        if (focused !== tracked) {
          stopTracking()
          tracked = focused
          const ViewObserver = doc.defaultView?.MutationObserver
          if (ViewObserver && doc.body) {
            observer = new ViewObserver(() => {
              if (!tracked?.isConnected) sync()
            })
            // Observe direct childList only along the focused element's ancestor chain instead of subtree: true on doc.body.
            for (let parent = focused.parentElement; parent; parent = parent.parentElement) {
              observer.observe(parent, { childList: true })
            }
          }
        }
      } else {
        stopTracking()
        if (edge.dataset.fieldFocused !== undefined) delete edge.dataset.fieldFocused
      }
    }
    const onPhoneHome = () => { if (!lockedRef.current) onDeskRef.current() }
    sync()
    const stopActive = subscribePhoneKeyboardActive(sync)
    const stopVisible = subscribePhoneKeyboardVisible(sync)
    view?.visualViewport?.addEventListener("resize", sync)
    doc.addEventListener("chariox:phone-home", onPhoneHome)
    doc.addEventListener("focusin", sync, true)
    doc.addEventListener("focusout", sync, true)
    return () => {
      stopTracking()
      stopActive()
      stopVisible()
      view?.visualViewport?.removeEventListener("resize", sync)
      doc.removeEventListener("chariox:phone-home", onPhoneHome)
      doc.removeEventListener("focusin", sync, true)
      doc.removeEventListener("focusout", sync, true)
      delete edge.dataset.fieldFocused
    }
  }, [])
  const wakeBlankedLock = () => {
    const host = bar.current?.parentElement
    const EventCtor = host?.ownerDocument.defaultView?.Event
    if (host && EventCtor) host.dispatchEvent(new EventCtor("chariox:lock-wake"))
  }

  return <>
    {!locked && kernel && opened === kernel && (
      <QuickSettings
        navigator={navigator}
        kernel={kernel}
        status={status}
        close={() => setOpened(null)}
        onSettings={onSettings}
        onUnlockSim={lockedSim ? () => { setOpened(null); setDismissedSimState(null) } : undefined}
      />
    )}
    {showSimPrompt && kernel && lockedSim ? (
      <PhoneSimUnlockPrompt
        navigator={navigator}
        kernelId={kernel}
        sim={lockedSim}
        onClose={() => setDismissedSimState(lockedSim.state)}
      />
    ) : null}
    <div className="phone-home-edge" aria-hidden ref={bottom} />
    <div
      ref={bar}
      className="phone-status-bar"
      role="group"
      aria-label={statusBlanked ? "Screen off. Touch to wake." : "Phone status"}
      data-locked={locked ? "true" : undefined}
      data-screen-blanked={statusBlanked ? "true" : undefined}
      inert={(locked && !statusBlanked) || undefined}
      aria-hidden={(locked && !statusBlanked) || undefined}
      style={{ height }}
      onPointerDownCapture={event => {
        if (!statusBlanked) { wokeOnPointerRef.current = false; return }
        wokeOnPointerRef.current = true
        event.preventDefault()
        event.stopPropagation()
        wakeBlankedLock()
      }}
      onClickCapture={event => {
        if (wokeOnPointerRef.current) {
          wokeOnPointerRef.current = false
          event.preventDefault()
          event.stopPropagation()
          return
        }
        if (!statusBlanked) return
        event.preventDefault()
        event.stopPropagation()
        wakeBlankedLock()
      }}
    >
      {statusBlanked ? null : (<>
      <span
        className="phone-status-left"
        data-has-sim-badge={
          mobile?.sim.state === "missing" || mobile?.sim.state === "pin_required" || mobile?.sim.state === "puk_required" || mobile?.sim.state === "carrier_locked"
            ? "true"
            : undefined
        }
      >
        {locked ? (
          mobile?.sim.state === "ready" && carrierDisplayName(mobile.operator) ? (
            <span className="phone-carrier-name" data-lock-carrier>{carrierDisplayName(mobile.operator)}</span>
          ) : mobile?.sim.state === "missing" ? (
            <span className="phone-sim-badge" data-sim-indicator="missing">No SIM</span>
          ) : mobile?.sim.state === "pin_required" ? (
            <span className="phone-sim-badge" data-sim-indicator="pin_required">SIM PIN</span>
          ) : mobile?.sim.state === "puk_required" ? (
            <span className="phone-sim-badge" data-sim-indicator="puk_required">SIM PUK</span>
          ) : mobile?.sim.state === "carrier_locked" ? (
            <span className="phone-sim-badge" data-sim-indicator="carrier_locked">SIM locked</span>
          ) : (
            <Clock />
          )
        ) : (
          <>
            <Clock calendar={calendar && { navigator, app: calendar, openCalendar: () => openApp(calendar) }} />
            {mobile?.sim.state === "missing" ? (
              <span className="phone-sim-badge" data-sim-indicator="missing">No SIM</span>
            ) : mobile?.sim.state === "pin_required" ? (
              <button
                type="button"
                className="phone-sim-badge phone-sim-action"
                data-sim-indicator="pin_required"
                data-action="phone-open-sim-unlock"
                aria-label="SIM PIN required, open SIM unlock"
                onClick={() => setDismissedSimState(null)}
              >
                SIM PIN
              </button>
            ) : mobile?.sim.state === "puk_required" ? (
              <button
                type="button"
                className="phone-sim-badge phone-sim-action"
                data-sim-indicator="puk_required"
                data-action="phone-open-sim-unlock"
                aria-label="SIM PUK required, open SIM unlock"
                onClick={() => setDismissedSimState(null)}
              >
                SIM PUK
              </button>
            ) : mobile?.sim.state === "carrier_locked" ? (
              <span className="phone-sim-badge" data-sim-indicator="carrier_locked">SIM locked</span>
            ) : null}
          </>
        )}
      </span>
      <div>
        <LocationIndicator state={status.location} compact />
        {cameraLabel ? (
          <span
            className="phone-camera-indicator"
            data-camera-indicator="active"
            role="status"
            aria-label={cameraLabel}
            title={cameraLabel}
          >
            <span className="camera-in-use-dot" aria-hidden="true" />
          </span>
        ) : null}
        {power && <span role="img" aria-label={`Battery ${power.battery_percent} percent${charging ? ", charging" : ""}${power.battery_saving ? ", battery saving on" : ""}`}>
          {power.battery_saving ? <BatterySavingLeaf /> : null}
          <PhoneBattery power={power} />
          {power.battery_percent}%
        </span>}
        {airplane?.enabled && <IconPlane role="img" aria-label="Airplane mode on" size={15} />}
        {notifications?.do_not_disturb && <IconMoon role="img" aria-label="Do not disturb on" size={15} />}
        {wifi && <Wifi strength={wifi.strength} />}
        {mobile && (
          mobile.sim.state === "ready"
            ? registeredMobile(mobile) && <Signal percent={mobile.signal_percent} />
            : mobile.sim.state === "missing"
              ? <SimMissingIcon />
              : <SimLockedIcon label={mobile.sim.state === "pin_required" ? "SIM PIN required" : mobile.sim.state === "puk_required" ? "SIM PUK required" : "SIM carrier locked"} />
        )}
        {bluetooth?.enabled && <svg role="img" aria-label="Bluetooth on" width="10" height="16"><path d="M1 4L9 12L5 15V1L9 4L1 12" /></svg>}
        {status.output?.muted && <svg role="img" aria-label="Sound muted" width="14" height="14"><path d="M1 5H3L7 2V12L3 9H1Z M9 5L13 9M9 9L13 5" /></svg>}
        {mobile && registeredMobile(mobile) && mobile.data_enabled && <svg role="img" aria-label="Mobile data on" width="12" height="14"><path d="M3 12V2M1 4L3 2L5 4M9 2V12M7 10L9 12L11 10" /></svg>}
      </div>
      </>)}
    </div>
    {status.modemStopped && !statusBlanked && <div className="phone-sim-notice" role="alert" data-modem-stopped>{status.modemStopped}</div>}
    {kernel && !locked && lockedSim && !showSimPrompt && (
      <button type="button" className="phone-sim-notice" data-action="sim-unlock-notice" onClick={() => setDismissedSimState(null)}>
        SIM locked · <strong>Unlock</strong>
      </button>
    )}
    {!locked && !showSimPrompt && vault?.card.kind === "needs_you" ? (
      <InteractionCards key={vault.key} roomId={vault.card.roomId} interactions={[vault.card.interaction]}
        agentName={vault.kernel.name}
        actions={{
          answer: (_, choice, reply) => answerInboxCard(navigator, vault, choice, reply),
          sudo: async () => {}, passkey: () => false,
        }}
        renderCard={({ onRead, pending }) => (
          <div key={vault.key} className="phone-vault-request" role="status">
            <span>{runtimeCardCopy.vault_unlock.phone_locked}</span>
            <ActionButton kind="inverted" data-action="phone-unlock-vault" disabled={pending} onClick={onRead}>{runtimeCardCopy.vault_unlock.phone_unlock}</ActionButton>
          </div>
        )} />
    ) : null}
  </>
})
