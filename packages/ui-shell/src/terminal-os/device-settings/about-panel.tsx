// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Machine Settings > About (row 1041).
// Shows only user-facing machine identity (Name, plus Model when known) using the shared SettingsRow.
// Developer fields (Kernel ID, Protocol) and internal service status are intentionally omitted.
import { memo } from "react"
import type { DeviceKernelInfo } from "../data/use-device-settings.js"
import { SettingsRow } from "../settings-row.js"
import "../press-styles.js"

export const AboutPanel = memo(function AboutPanel({ kernel }: { readonly kernel: DeviceKernelInfo }) {
  return (
    <div className="settings-window" data-device-panel="about">
      <h2 className="settings-window-title" data-owner-view-row>About</h2>
      <div className="settings-kernels" aria-label="Machine information">
        <SettingsRow label="Name" value={kernel.name} />
        {kernel.hardwareModel ? <SettingsRow label="Model" value={kernel.hardwareModel} /> : null}
      </div>
    </div>
  )
})
