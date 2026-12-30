// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useEffect, useState } from "react"
import { ActionButton } from "../../design-system/ActionButton.js"
import { loaderDelayMs } from "../programs/files/delayed-loading-mark.js"

/** Keeps cold device-settings panels quiet during normal fast loads (< 300 ms) before showing a waiting row. */
export const DelayedDeviceWait = memo(function DelayedDeviceWait({
  label,
  action,
  busy = false,
  onRetry,
}: {
  readonly label: string
  readonly action?: string | undefined
  readonly busy?: boolean | undefined
  readonly onRetry?: (() => void) | undefined
}) {
  const [late, setLate] = useState(false)
  useEffect(() => {
    const timer = setTimeout(() => setLate(true), loaderDelayMs)
    return () => clearTimeout(timer)
  }, [])
  if (!late) return null
  return (
    <div className="status-row settings-kernel" role="status">
      <span className="settings-kernel-name">{label}</span>
      {onRetry ? <ActionButton kind="secondary" data-action={action} disabled={busy} onClick={onRetry}>Try again</ActionButton> : null}
    </div>
  )
})
