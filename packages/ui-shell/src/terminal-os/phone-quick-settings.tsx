// SPDX-License-Identifier: AGPL-3.0-only
import { useContext, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react"
import { IconAntennaBars5, IconBluetooth, IconMoon, IconMapPin, IconUsers, IconPlane, IconSun, IconVolume, IconWifi } from "@tabler/icons-react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { Button } from "../design-system/Button.js"
import { useAction } from "./data/use-action.js"
import { locationSaveFailed, usePhoneControls, type usePhoneStatus } from "./data/use-phone-status.js"
import type { QuickSettingsSection } from "./settings-window.js"
import { usePhoneScreenBack } from "./use-phone-screen-back.js"
import { PhoneBattery } from "./phone-battery.js"
import { KioskWifiContext } from "./shell-link.js"
import { LocalWifiButton } from "./local-wifi.js"
import { useEdgeSwipe } from "./use-edge-swipe.js"

function Tile({ name, subtitle, icon, enabled, change, open, failureMessage }: {
  name: string; subtitle?: string; icon: ReactNode; enabled: boolean; change: (on: boolean) => Promise<void>; open: () => void
  failureMessage?: string | ((on: boolean) => string)
}) {
  const action = useAction("phone.quick-settings.toggle", change, failureMessage ? { failureMessage } : undefined)
  const press = useRef<{ x: number; y: number; time: number } | null>(null)
  const cancel = () => { press.current = null }
  return <Button type="button" className="quick-tile" role="switch" aria-label={name} aria-checked={enabled} disabled={action.busy}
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
}

// Keep the thumb under the finger. Only commit the final position, so a slow
// device cannot apply an intermediate value after the person lets go.
function Level({ name, icon, value, min, change }: {
  name: string; icon: ReactNode; value: number; min: number; change: (percent: number) => Promise<void>
}) {
  const [draft, setDraft] = useState<number | null>(null)
  const action = useAction("phone.quick-settings.level", change)
  const dragging = useRef(false)
  const commit = async (percent: number) => {
    dragging.current = false
    if (percent !== value) await action.run(percent)
    setDraft(null)
  }
  return <label className="quick-level">{icon}
    <span>{name}</span><span>{draft ?? value}%</span>
    <input type="range" min={min} max="100" aria-label={name} value={draft ?? value} disabled={action.busy}
      onPointerDown={event => { dragging.current = true; event.currentTarget.setPointerCapture(event.pointerId) }}
      onPointerUp={event => void commit(event.currentTarget.valueAsNumber)}
      onPointerCancel={() => { dragging.current = false; setDraft(null) }}
      onChange={event => {
        const percent = event.currentTarget.valueAsNumber
        setDraft(percent)
        if (!dragging.current) void commit(percent)
      }} />
  </label>
}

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

export function QuickSettings({ navigator, kernel, status, close, onSettings, onUnlockSim }: {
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
    element.focus({ preventScroll: true })
    return () => element.close()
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
            : wifi && <Tile name="Wi-Fi" icon={<IconWifi />} enabled={wifi.enabled} change={controls.wifi} open={() => open("wifi")} />)}
          {tileSlot("bluetooth", bluetooth && <Tile name="Bluetooth" icon={<IconBluetooth />} enabled={bluetooth.enabled} change={controls.bluetooth} open={() => open("bluetooth")} />)}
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
          {tileSlot("airplane", airplane && <Tile name="Airplane mode" icon={<IconPlane />} enabled={airplane.enabled} change={controls.airplane} open={() => open("airplane")} />)}
          {locationState && <Tile name="Location" icon={<IconMapPin />} enabled={locationState.enabled} change={controls.location} open={() => open("location")} failureMessage={locationFailureMessage} />}
          {locationState && <Tile name="Agent location" icon={<IconUsers />} enabled={locationState.allow_agents} change={controls.locationAgents} open={() => open("location")} failureMessage={locationAgentsFailureMessage} />}
          {tileSlot("notifications", notifications && <Tile name="Do not disturb" icon={<IconMoon />} enabled={notifications.do_not_disturb} change={controls.notifications} open={() => open("notifications")} />)}
        </div>
        {locationState?.issue && (
          <div className="quick-location-issue">
            <p role="alert">{locationState.issue}</p>
            {/* Either Off command saves both switches. Never replay a grant from a stale view. */}
            {locationSaveFailed(locationState.issue) && (!locationState.enabled || !locationState.allow_agents) && (
              <button
                type="button"
                className="button-secondary"
                data-retry-off
                disabled={locationRetryDevice.busy || locationRetryAgents.busy}
                onClick={() => void (locationState.enabled ? locationRetryAgents : locationRetryDevice).run(false)}
              >
                {locationState.enabled ? "Keep agent access off" : "Keep Location off"}
              </button>
            )}
          </div>
        )}
        {output && <Level name="Volume" icon={<IconVolume aria-hidden />} value={output.volume_percent} min={0} change={controls.volume} />}
        {display && <Level name="Brightness" icon={<IconSun aria-hidden />} value={display.brightness_percent} min={1} change={controls.brightness} />}
      </div>
      <div className="quick-grip" aria-hidden />
    </div>
  </dialog>
}
