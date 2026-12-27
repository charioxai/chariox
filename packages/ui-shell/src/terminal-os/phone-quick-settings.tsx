// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { Slider } from "../design-system/Slider.js"
import { ActionButton } from "../design-system/ActionButton.js"
import { memo, useContext, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react"
import { IconAntennaBars5, IconBluetooth, IconMoon, IconMapPin, IconUsers, IconPlane, IconSun, IconVolume, IconWifi } from "@tabler/icons-react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { Button } from "../design-system/Button.js"
import { useAction } from "./data/use-action.js"
import { locationSaveFailed, usePhoneControls, type usePhoneStatus } from "./data/use-phone-status.js"
import type { QuickSettingsSection } from "./settings-window.js"
import { leaveMoving } from "./phone-leave.js"
import { usePhoneScreenBack } from "./use-phone-screen-back.js"
import { PhoneBattery } from "./phone-battery.js"
import { KioskWifiContext } from "./shell-link.js"
import { LocalWifiButton } from "./local-wifi.js"
import { useEdgeSwipe } from "./use-edge-swipe.js"

const Tile = memo(function Tile({ name, subtitle, icon, enabled, change, open, failureMessage }: {
  name: string; subtitle?: string; icon: ReactNode; enabled: boolean; change: (on: boolean) => Promise<void>; open: () => void
  failureMessage?: string | ((on: boolean) => string)
}) {
  const action = useAction("phone.quick-settings.toggle", change, { ...(failureMessage ? { failureMessage } : {}), concurrent: true })
  const press = useRef<{ x: number; y: number; time: number } | null>(null)
  const cancel = () => { press.current = null }
  return <Button type="button" className="quick-tile" role="switch" aria-label={name} aria-checked={enabled}
    onPointerDown={event => {
      cancel()
      if (!event.isPrimary || event.button !== 0) return
      event.currentTarget.setPointerCapture(event.pointerId)
      press.current = { x: event.clientX, y: event.clientY, time: event.timeStamp }
    }}
    onPointerMove={event => {
      const start = press.current
      if (start && Math.hypot(event.clientX - start.x, event.clientY - start.y) > 10) cancel()
    }}
    onPointerUp={event => {
      const start = press.current
      cancel()
      if (!start) return
      // Release on the tile, never on a Settings row under the finger. Chrome
      // may omit a compatibility click immediately after a swipe.
      if (event.timeStamp - start.time >= 550) requestAnimationFrame(open)
      else void action.run(!enabled)
    }} onPointerCancel={cancel} onPointerLeave={cancel}
    onContextMenu={event => event.preventDefault()}
    onKeyDown={event => {
      if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) { event.preventDefault(); open() }
    }}
    onClick={event => { if (event.detail === 0) void action.run(!enabled) }}>
    {icon}<span>{name}<small>{subtitle ?? (enabled ? "On" : "Off")}</small></span>
  </Button>
})

const SLIDER_LOCK_PX = 10
// Native range controls center the thumb between half-thumb insets (16px default thumb, bounded by input height).
const NATIVE_RANGE_THUMB_PX = 16

type SliderGesture = {
  readonly pointerId: number
  readonly pointerType: string
  readonly startX: number
  readonly startY: number
  lock: "pending" | "horizontal" | "vertical"
  candidate: number | null
  nativeDuringHorizontal: boolean
}

function percentFromClientX(input: HTMLInputElement, clientX: number, min: number, max: number): number | null {
  const rect = input.getBoundingClientRect()
  if (rect.width <= 0) return null
  const thumbInset = Math.min(rect.height > 0 ? rect.height : NATIVE_RANGE_THUMB_PX, NATIVE_RANGE_THUMB_PX) / 2
  const travel = rect.width - thumbInset * 2
  const ratio = travel > 0
    ? Math.min(1, Math.max(0, (clientX - (rect.left + thumbInset)) / travel))
    : Math.min(1, Math.max(0, (clientX - rect.left) / rect.width))
  return Math.round(min + ratio * (max - min))
}

// Keep the thumb under the finger and require horizontal intent on touch so a
// vertical swipe-up to close Quick Settings never jumps brightness or volume.
const Level = memo(function Level({ name, icon, value, min, change, failureMessage }: {
  name: string; icon: ReactNode; value: number; min: number; change: (percent: number) => Promise<void>; failureMessage?: string
}) {
  const [draft, setDraft] = useState<number | null>(null)
  const action = useAction("phone.quick-settings.level", change, { ...(failureMessage ? { failureMessage } : {}), concurrent: true })
  const gesture = useRef<SliderGesture | null>(null)
  const suppressTrailingChange = useRef(false)
  const clearSuppressTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const clearSuppress = () => {
    if (clearSuppressTimer.current !== null) {
      clearTimeout(clearSuppressTimer.current)
      clearSuppressTimer.current = null
    }
    suppressTrailingChange.current = false
  }
  const suppressChangeAfterPointerEnd = () => {
    clearSuppress()
    suppressTrailingChange.current = true
    clearSuppressTimer.current = setTimeout(() => {
      suppressTrailingChange.current = false
      clearSuppressTimer.current = null
    }, 0)
  }
  useEffect(() => () => {
    if (clearSuppressTimer.current !== null) clearTimeout(clearSuppressTimer.current)
  }, [])
  const commit = (percent: number) => {
    gesture.current = null
    if (percent !== value) void action.run(percent)
    setDraft(null)
  }
  return <label className="quick-level">{icon}
    <span>{name}</span><span>{draft ?? value}%</span>
    <Slider min={min} max="100" aria-label={name} value={draft ?? value}
      onKeyDown={clearSuppress}
      onPointerDown={event => {
        if (!event.isPrimary || (event.pointerType === "mouse" && event.button !== 0)) return
        clearSuppress()
        const isMouse = event.pointerType === "mouse"
        if (isMouse) event.currentTarget.setPointerCapture(event.pointerId)
        gesture.current = {
          pointerId: event.pointerId,
          pointerType: event.pointerType,
          startX: event.clientX,
          startY: event.clientY,
          lock: isMouse ? "horizontal" : "pending",
          candidate: null,
          nativeDuringHorizontal: false,
        }
      }}
      onPointerMove={event => {
        const active = gesture.current
        if (!active || active.pointerId !== event.pointerId) return
        if (active.lock === "pending") {
          const dx = Math.abs(event.clientX - active.startX)
          const dy = Math.abs(event.clientY - active.startY)
          if (dy >= SLIDER_LOCK_PX && dy > dx) {
            active.lock = "vertical"
            active.candidate = null
            active.nativeDuringHorizontal = false
            suppressTrailingChange.current = true
            setDraft(null)
            return
          }
          if (dx >= SLIDER_LOCK_PX && dx >= dy) {
            active.lock = "horizontal"
            try { event.currentTarget.setPointerCapture(event.pointerId) } catch { /* synthetic or detached pointer */ }
            const next = active.candidate ?? percentFromClientX(event.currentTarget, event.clientX, min, 100) ?? event.currentTarget.valueAsNumber
            active.candidate = next
            setDraft(next)
          }
          return
        }
        if (active.lock === "horizontal" && active.pointerType !== "mouse" && !active.nativeDuringHorizontal) {
          const next = percentFromClientX(event.currentTarget, event.clientX, min, 100)
          if (next !== null) {
            active.candidate = next
            setDraft(next)
          }
        }
      }}
      onPointerUp={event => {
        const active = gesture.current
        if (!active || active.pointerId !== event.pointerId) return
        gesture.current = null
        suppressChangeAfterPointerEnd()
        const dx = Math.abs(event.clientX - active.startX)
        const dy = Math.abs(event.clientY - active.startY)
        if (active.lock === "vertical" || (active.lock === "pending" && dy >= SLIDER_LOCK_PX && dy > dx)) {
          setDraft(null)
          return
        }
        if (active.lock === "horizontal") {
          const finalPercent = active.pointerType === "mouse" || active.nativeDuringHorizontal
            ? (active.candidate ?? event.currentTarget.valueAsNumber)
            : (percentFromClientX(event.currentTarget, event.clientX, min, 100) ?? active.candidate ?? event.currentTarget.valueAsNumber)
          void commit(finalPercent)
          return
        }
        // Stationary touch: preserve the existing value unless the browser produced a native change (track tap away from thumb).
        if (active.candidate !== null) void commit(active.candidate)
        else setDraft(null)
      }}
      onPointerCancel={event => {
        const active = gesture.current
        if (!active || active.pointerId !== event.pointerId) return
        gesture.current = null
        suppressChangeAfterPointerEnd()
        setDraft(null)
      }}
      onChange={event => {
        const percent = event.currentTarget.valueAsNumber
        const active = gesture.current
        if (active) {
          if (active.lock === "vertical") {
            setDraft(null)
            return
          }
          active.candidate = percent
          if (active.lock === "horizontal") {
            active.nativeDuringHorizontal = true
            setDraft(percent)
          }
          return
        }
        if (suppressTrailingChange.current) return
        setDraft(percent)
        void commit(percent)
      }} />
  </label>
})

const QUICK_SLOTS = ["network", "bluetooth", "modem", "airplane", "notifications"] as const
type QuickSlot = (typeof QUICK_SLOTS)[number]

function areaAvailable(areas: ReturnType<typeof usePhoneStatus>["areas"], slot: QuickSlot) {
  return Boolean(areas?.some(row => row.area === slot && row.availability.state === "available"))
}

function collectQuickSlots(
  areas: ReturnType<typeof usePhoneStatus>["areas"],
  values: Record<QuickSlot, unknown>,
  into = new Set<QuickSlot>(),
) {
  for (const slot of QUICK_SLOTS) {
    if (values[slot] || areaAvailable(areas, slot)) into.add(slot)
  }
  return into
}

export const QuickSettings = memo(function QuickSettings({ navigator, kernel, status, close, onSettings, onUnlockSim }: {
  navigator: Navigator; kernel: KernelId; status: ReturnType<typeof usePhoneStatus>
  close: () => void; onSettings: (section: QuickSettingsSection, kernel: KernelId) => void
  onUnlockSim?: () => void
}) {
  const localWifi = useContext(KioskWifiContext) === kernel
  const dialog = useRef<HTMLDialogElement>(null)
  usePhoneScreenBack(close)
  useEdgeSwipe(dialog, "panel", close)
  const backdrop = useRef<{ x: number; y: number } | null>(null)
  const { areas, wifi, bluetooth, mobile, airplane, notifications, location: locationState, output, display, power } = status
  const hasAnyTile = Boolean(localWifi || wifi || bluetooth || mobile || airplane || notifications)
  const [seen, setSeen] = useState<ReadonlySet<QuickSlot>>(() =>
    hasAnyTile ? collectQuickSlots(areas, { network: localWifi || wifi, bluetooth, modem: mobile, airplane, notifications }) : new Set())
  useEffect(() => {
    if (!hasAnyTile) return
    setSeen(prev => {
      const next = collectQuickSlots(areas, { network: localWifi || wifi, bluetooth, modem: mobile, airplane, notifications }, new Set(prev))
      return next.size === prev.size ? prev : next
    })
  }, [hasAnyTile, areas, localWifi, wifi, bluetooth, mobile, airplane, notifications])
  const tileSlot = (slot: QuickSlot, node: ReactNode) => !hasAnyTile ? null : node
    ? node
    : (seen.has(slot) || areaAvailable(areas, slot) ? <div className="quick-tile quick-tile-slot" data-quick-slot={slot} aria-hidden="true" /> : null)
  const controls = usePhoneControls(navigator, kernel)
  const locationFailureMessage = (on: boolean) => (on ? "Couldn’t turn on Location" : "Couldn’t turn off Location")
  const locationAgentsFailureMessage = (allowed: boolean) => (allowed ? "Couldn’t allow agents to use location" : "Couldn’t turn off agent location access")
  const locationRetryDevice = useAction("location.enabled", controls.location, { failureMessage: locationFailureMessage })
  const locationRetryAgents = useAction("location.allow-agents", controls.locationAgents, { failureMessage: locationAgentsFailureMessage })
  const open = (section: QuickSettingsSection) => { close(); onSettings(section, kernel) }
  useLayoutEffect(() => {
    const element = dialog.current!
    element.showModal()
    const view = element.ownerDocument.defaultView
    let frame = 0
    const focusDialog = () => {
      frame = 0
      if (element.isConnected && element.open) element.focus({ preventScroll: true })
    }
    if (typeof view?.requestAnimationFrame === "function") frame = view.requestAnimationFrame(focusDialog)
    else focusDialog()
    return () => {
      if (frame && typeof view?.cancelAnimationFrame === "function") view.cancelAnimationFrame(frame)
      element.close()
      leaveMoving(element, { topLayer: true })
    }
  }, [])
  return <dialog ref={dialog} className="phone-quick" aria-label="Quick settings" onCancel={close}
    onPointerDown={event => {
      backdrop.current = event.isPrimary && event.target === event.currentTarget ? { x: event.clientX, y: event.clientY } : null
    }}
    onPointerUp={event => {
      const start = backdrop.current
      backdrop.current = null
      if (start && event.target === event.currentTarget && Math.hypot(event.clientX - start.x, event.clientY - start.y) < 10) {
        // Keep the backdrop over the app through the end of the tap.
        requestAnimationFrame(close)
      }
    }}>
    <div className="quick-panel">
      <div className="quick-body">
        {power && <div className="quick-battery"><PhoneBattery power={power} /> Battery {power.battery_percent}%{power.state === "charging" && " · Charging"}</div>}
        <div className="quick-tiles">
          {tileSlot("network", localWifi ? <LocalWifiButton quick><IconWifi /><span>Wi-Fi</span></LocalWifiButton>
            : wifi && <Tile name="Wi-Fi" icon={<IconWifi />} enabled={wifi.enabled} change={controls.wifi} open={() => open("wifi")} failureMessage={on => on ? "Couldn’t turn on Wi-Fi" : "Couldn’t turn off Wi-Fi"} />)}
          {tileSlot("bluetooth", bluetooth && <Tile name="Bluetooth" icon={<IconBluetooth />} enabled={bluetooth.enabled} change={controls.bluetooth} open={() => open("bluetooth")} failureMessage={on => on ? "Couldn’t turn on Bluetooth" : "Couldn’t turn off Bluetooth"} />)}
          {tileSlot("modem", mobile && (
            <Tile
              name="Mobile data"
              subtitle={
                mobile.sim.state === "missing" ? "No SIM"
                  : mobile.sim.state === "pin_required" ? "SIM PIN"
                    : mobile.sim.state === "puk_required" ? "SIM PUK"
                      : mobile.sim.state === "carrier_locked" ? "SIM locked"
                        : undefined
              }
              icon={<IconAntennaBars5 />}
              enabled={mobile.sim.state === "ready" && mobile.data_enabled}
              failureMessage={on => on ? "Couldn’t turn on mobile data" : "Couldn’t turn off mobile data"}
              change={async on => {
                if (mobile.sim.state === "pin_required" || mobile.sim.state === "puk_required") {
                  if (onUnlockSim) onUnlockSim()
                  else open("mobile")
                  return
                }
                if (mobile.sim.state !== "ready") {
                  open("mobile")
                  return
                }
                await controls.mobile(on)
              }}
              open={() => open("mobile")}
            />
          ))}
          {tileSlot("airplane", airplane && <Tile name="Airplane mode" icon={<IconPlane />} enabled={airplane.enabled} change={controls.airplane} open={() => open("airplane")} failureMessage={on => on ? "Couldn’t turn on Airplane mode" : "Couldn’t turn off Airplane mode"} />)}
          {locationState && <Tile name="Location" icon={<IconMapPin />} enabled={locationState.enabled} change={controls.location} open={() => open("location")} failureMessage={locationFailureMessage} />}
          {locationState && <Tile name="Agent location" icon={<IconUsers />} enabled={locationState.allow_agents} change={controls.locationAgents} open={() => open("location")} failureMessage={locationAgentsFailureMessage} />}
          {tileSlot("notifications", notifications && <Tile name="Do not disturb" icon={<IconMoon />} enabled={notifications.do_not_disturb} change={controls.notifications} open={() => open("notifications")} failureMessage={on => on ? "Couldn’t turn on Do not disturb" : "Couldn’t turn off Do not disturb"} />)}
        </div>
        {locationState?.issue && (
          <div className="quick-location-issue">
            <p role="alert">{locationState.issue}</p>
            {/* Either Off command saves both switches. Never replay a grant from a stale view. */}
            {locationSaveFailed(locationState.issue) && (!locationState.enabled || !locationState.allow_agents) && (
              <ActionButton
                kind="secondary"
                data-retry-off
                disabled={locationRetryDevice.busy || locationRetryAgents.busy}
                onClick={() => void (locationState.enabled ? locationRetryAgents : locationRetryDevice).run(false)}
              >
                {locationState.enabled ? "Keep agent access off" : "Keep Location off"}
              </ActionButton>
            )}
          </div>
        )}
        {output && <Level name="Volume" icon={<IconVolume aria-hidden />} value={output.volume_percent} min={0} change={controls.volume} failureMessage="Couldn’t change the volume of the speaker" />}
        {display && <Level name="Brightness" icon={<IconSun aria-hidden />} value={display.brightness_percent} min={1} change={controls.brightness} failureMessage="Couldn’t change the screen brightness" />}
      </div>
      <div className="quick-grip" aria-hidden />
    </div>
  </dialog>
})
