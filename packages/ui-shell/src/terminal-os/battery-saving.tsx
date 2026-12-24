// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Battery saving on the device this page is shown on (row 1827): the mode every movement follows, and its sign in the bar.
import { memo, useLayoutEffect } from "react"
import { deviceAreasResource, devicePowerResource, type KernelId, type Navigator } from "@chariox/terminal-domain"

import { setBatteryMode } from "./battery-mode.js"
import { useDeviceFeed } from "./data/use-device-feed.js"

/** The leaf is the sign of battery saving. It has the text colour: the mode is a shape, never a colour alone. */
export const BatterySavingLeaf = memo(function BatterySavingLeaf() {
  return <svg className="battery-saving-leaf" aria-hidden="true" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.25" strokeLinecap="round" strokeLinejoin="round">
    <path d="M5 21c.5 -4.5 2.5 -8 7 -10" />
    <path d="M9 18c6.218 0 10.5 -3.288 11 -12v-2h-4.014c-9 0 -11.986 4 -12 9c0 1 0 3 2 5h3z" />
  </svg>
})

function useDeviceBattery(navigator: Navigator, kernel: KernelId | null) {
  const areas = useDeviceFeed(navigator, kernel, deviceAreasResource)
  const powered = areas?.some(row => row.area === "power" && row.availability.state === "available") ? kernel : null
  return useDeviceFeed(navigator, powered, devicePowerResource, "power")
}

/** Keeps the document in the battery mode of `kernel`: the machine this page is shown on, never the one it looks at. */
export const DeviceBatteryMode = memo(function DeviceBatteryMode({ navigator, kernel, host }: {
  readonly navigator: Navigator
  readonly kernel: KernelId | null
  readonly host: Element
}) {
  const saving = useDeviceBattery(navigator, kernel)?.battery_saving === true
  useLayoutEffect(() => { setBatteryMode(host.ownerDocument, saving ? "saving" : "normal") }, [host, saving])
  return null
})

/** The leaf in a computer's bar, only while saving is on: that bar shows no battery, so the leaf brings no charge with it. The phone's bar has its battery, which carries the leaf. */
export const BatterySavingSign = memo(function BatterySavingSign({ navigator, kernel }: {
  readonly navigator: Navigator
  readonly kernel: KernelId | null
}) {
  if (!useDeviceBattery(navigator, kernel)?.battery_saving) return null
  return <span className="battery-saving-sign" role="img" data-battery-saving-sign aria-label="Battery saving on" data-tooltip="Battery saving on"><BatterySavingLeaf /></span>
})
