// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { Switch } from "../design-system/Switch.js"
import { memo } from "react"
import { IconMoon, IconPlane } from "@tabler/icons-react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { useAction } from "./data/use-action.js"
import { usePhoneControls } from "./data/use-phone-status.js"
import { SettingsRow } from "./settings-row.js"

export const phoneModes = [
  { id: "airplane", label: "Airplane mode", Icon: IconPlane, description: "Turns off mobile service, Wi-Fi and Bluetooth." },
  { id: "notifications", label: "Do not disturb", Icon: IconMoon, description: "Silences banners and sounds. Notifications still arrive in the Inbox." },
] as const
export type PhoneMode = typeof phoneModes[number]["id"]

export const PhoneModePage = memo(function PhoneModePage({ mode, enabled, navigator, kernel }: {
  mode: typeof phoneModes[number]; enabled: boolean; navigator: Navigator; kernel: KernelId
}) {
  const controls = usePhoneControls(navigator, kernel)
  const change = useAction("settings." + mode.id, controls[mode.id], {
    failureMessage: on => on ? `Couldn’t turn on ${mode.label}` : `Couldn’t turn off ${mode.label}`,
    concurrent: true,
  })
  return <div data-device-settings-root data-device-kernel={kernel}>
    <div className="settings-window" data-device-panel={mode.id}>
      <h2 className="settings-window-section" data-owner-view-row>{mode.label}</h2>
      <SettingsRow
        label={mode.label}
        className="settings-row-wraps"
        detail={mode.description}
        action={
          <Switch
            className="device-switch"
            aria-label={mode.label}
            checked={enabled}
            onChange={event => { void change.run(event.currentTarget.checked) }}
          />
        }
      />
    </div>
  </div>
})
