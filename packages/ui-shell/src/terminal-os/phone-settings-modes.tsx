// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { Switch } from "../design-system/Switch.js"
import { memo } from "react"
import { IconMoon, IconPlane } from "@tabler/icons-react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { useAction } from "./data/use-action.js"
import { usePhoneControls } from "./data/use-phone-status.js"
import "./press-styles.js"

export const phoneModes = [
  { id: "airplane", label: "Airplane mode", Icon: IconPlane, description: "Turns off mobile service, Wi-Fi and Bluetooth." },
  { id: "notifications", label: "Do not disturb", Icon: IconMoon, description: "Silences banners and sounds. Notifications still arrive in the Inbox." },
] as const
export type PhoneMode = typeof phoneModes[number]["id"]

export const PhoneModePage = memo(function PhoneModePage({ mode, enabled, navigator, kernel }: {
  mode: typeof phoneModes[number]; enabled: boolean; navigator: Navigator; kernel: KernelId
}) {
  const controls = usePhoneControls(navigator, kernel)
  const change = useAction("settings." + mode.id, controls[mode.id])
  return <div data-device-settings-root data-device-kernel={kernel}>
    <div className="settings-window" data-device-panel={mode.id}>
      <h2 className="settings-window-section" data-owner-view-row>{mode.label}</h2>
      <div className="notification-exit-switch device-switch-row">
        <label><span className="settings-kernel-name">{mode.label}</span>
          <Switch className="device-switch" checked={enabled} disabled={change.busy}
            onChange={event => { void change.run(event.currentTarget.checked) }} />
        </label>
      </div>
      <p className="settings-accounts-note">{mode.description}</p>
    </div>
  </div>
})
