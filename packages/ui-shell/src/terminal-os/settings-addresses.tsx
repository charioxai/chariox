// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Settings > Addresses (Row 1998): one list of every HTTP address on the selected machine:
// the agent, the Room, on or off, and who can open each (this computer only, people with a key, everybody).
import { memo } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { addressAudienceLabel, type KernelAddress } from "@chariox/terminal-domain/dist/room/kernel-addresses.js"
import { ActionControl } from "./action-control.js"
import { DelayedLoadingMark } from "./programs/files/delayed-loading-mark.js"
import { useKernelAddresses } from "./data/use-kernel-addresses.js"
import "./press-styles.js"

const detailOf = (row: KernelAddress) => {
  const endpoint = row.methods.length > 0 ? `${row.methods.join(" and ")} ${row.route}` : row.route
  return `${endpoint} · ${addressAudienceLabel(row.audience)}`
}

export const SettingsAddresses = memo(function SettingsAddresses({
  navigator,
  kernelId,
}: {
  readonly navigator: Navigator
  readonly kernelId: KernelId | null
}) {
  const { rows, error, retry, toggle } = useKernelAddresses(navigator, kernelId)
  return (
    <div className="settings-window" data-kernel-addresses>
      <h3 className="settings-window-section" data-owner-view-row>Addresses</h3>
      {kernelId === null ? (
        <p className="settings-accounts-note" data-addresses-empty>No machine selected.</p>
      ) : rows === null && error ? (
        <div className="status-row settings-kernel settings-kernel-management-row" role="alert" data-addresses-load-error>
          <span className="settings-kernel-name">Could not load addresses.</span>
          <button type="button" className="button-secondary settings-app-action" data-action="retry-addresses" onClick={retry}>Try again</button>
        </div>
      ) : rows === null ? (
        <DelayedLoadingMark />
      ) : rows.length === 0 ? (
        <p className="settings-accounts-note" data-addresses-empty>No addresses on this machine yet.</p>
      ) : (
        <div className="settings-kernel-inventory">
          {rows.map(row => (
            <div key={`${row.sessionId}/${row.id}`} className="settings-kernel settings-kernel-management-row" data-kernel-address={row.id} data-address-audience={row.audience}>
              <span className="kernel-choice-name">
                <span>{row.agentName} · {row.roomName}</span>
                <small>{detailOf(row)}</small>
              </span>
              <ActionControl action="agent.trigger">
                <button
                  type="button"
                  role="switch"
                  aria-checked={row.enabled}
                  aria-label={`${row.agentName} in ${row.roomName}`}
                  className="workflow-settings-button"
                  data-address-toggle={row.id}
                  onClick={() => { void toggle.run(row) }}
                >
                  {row.enabled ? "On" : "Off"}
                </button>
              </ActionControl>
            </div>
          ))}
        </div>
      )}
    </div>
  )
})
