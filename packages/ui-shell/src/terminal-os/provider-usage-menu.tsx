// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Dropdown menu for a top-bar provider usage button; loads on first open (lazy-surfaces.tsx).
import { Fragment, memo, type RefObject } from "react"
import { usageAge, type ProviderUsageReading } from "@chariox/terminal-domain"
import { useHalfMinuteNow } from "./minute-tick.js"
import { useMenuKeys } from "./use-choice-menu.js"
import "./press-styles.js"

export type ProviderUsageGroup = ProviderUsageReading["providers"][number]

export const ProviderUsageMenu = memo(function ProviderUsageMenu({ group, anchor, root, onClose }: {
  readonly group: ProviderUsageGroup
  readonly anchor: HTMLElement | null
  readonly root: RefObject<HTMLDivElement | null>
  readonly onClose: () => void
}) {
  const now = useHalfMinuteNow(true)
  useMenuKeys(anchor, root, onClose, false)
  return <div className="provider-menu provider-usage-menu" role="menu" aria-label={`${group.label} accounts`}>
    <div className="provider-account-list">{group.accounts.map(account => {
      const meters = account.meters
      return <div className="provider-account" key={account.key} title={[account.kernelName, account.statusTitle].filter(Boolean).join(" · ")}>
        <span className="provider-account-copy"><span className="provider-account-name">{account.name}</span></span>
        {meters.length === 0 ? <span className="provider-account-usage">{account.status}</span> : null}
        {meters.map(meter => <Fragment key={meter.id}>
          <span className="provider-account-usage" title={meter.title}>{meter.text} · updated {usageAge(meter.observedAtMs, now)}</span>
          {meter.percent !== null ? <span className="provider-usage-track" aria-hidden="true"><span style={{ width: `${meter.percent}%` }} /></span> : null}
        </Fragment>)}
      </div>
    })}</div>
  </div>
})
