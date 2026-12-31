// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared list-row primitive across Settings pages (row 1041 + row 989).
// Uses the canonical `.status-row.settings-kernel` geometry with no per-row divider lines so
// Mobile, Power, About, Sound, Bluetooth, and Software Update share one list-row style.
import { memo, type ReactNode } from "react"
import "./press-styles.js"

export const SettingsRow = memo(function SettingsRow({
  label,
  detail,
  value,
  action,
  className,
  ...rest
}: {
  readonly label: string
  readonly detail?: ReactNode
  readonly value?: ReactNode
  readonly action?: ReactNode
  readonly className?: string | undefined
  readonly [attr: `data-${string}`]: string | boolean | undefined
}) {
  return (
    <div
      className={className ? `status-row settings-kernel ${className}` : "status-row settings-kernel"}
      data-settings-row={label}
      {...rest}
    >
      {detail ? (
        <span className="kernel-choice-name">
          <span>{label}</span>
          <small>{detail}</small>
        </span>
      ) : (
        <span className="settings-kernel-name">{label}</span>
      )}
      {value !== undefined ? <small className="nav-row-count" data-settings-row-value>{value}</small> : null}
      {action}
    </div>
  )
})
