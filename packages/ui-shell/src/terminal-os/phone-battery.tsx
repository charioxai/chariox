// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo } from "react"
import type { PowerState } from "@chariox/kernel-client/device"

export const PhoneBattery = memo(function PhoneBattery({ power }: { power: PowerState }) {
  return <svg className="phone-battery" aria-hidden="true" width="22" height="14" viewBox="0 0 22 14" fill="currentColor">
    <rect x=".75" y=".75" width="18.5" height="12.5" rx="3" fill="none" stroke="currentColor" strokeWidth="1.5" />
    <rect x="20.5" y="4.5" width="1.5" height="5" rx=".75" />
    <rect className="battery-level" x="2" y="2" width={16 * power.battery_percent / 100} height="10" rx="1" />
    {power.state === "charging" && <polygon points="11.5,1 5.5,8 9.5,8 8.5,13 14.5,6 10.5,6" fill="var(--chrome)" stroke="currentColor" strokeLinejoin="round" />}
  </svg>
})
