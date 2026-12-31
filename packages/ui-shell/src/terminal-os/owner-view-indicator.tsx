// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../design-system/ActionButton.js"
import { memo, useCallback, useContext } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { ActionControl } from "./action-control.js"
import { useOwnerView } from "./data/use-owner-view.js"
import { LinkCarriersContext } from "./link-carriers-context.js"

export const OwnerViewIndicator = memo(function OwnerViewIndicator({ navigator, kernelIds, principal, host, tabIdentity }: {
  readonly navigator: Navigator
  readonly kernelIds: string
  readonly principal: string | null
  readonly host: HTMLElement
  readonly tabIdentity: () => string
}) {
  const links = useContext(LinkCarriersContext)
  // The path the Link tool shows for that kernel: the owner view reports it, it measures nothing.
  const pathOf = useCallback((kernelId: KernelId) => links?.snapshot().find(link => link.kernelId === kernelId)?.carrier ?? "none", [links])
  const { watching, end } = useOwnerView(navigator, kernelIds, principal, host, tabIdentity, pathOf)
  if (watching.length === 0) return null
  return (
    <aside className="owner-view-indicator" aria-label="Owner view">
      {watching.map(watcher => (
        <div key={`${watcher.kernelId}:${watcher.agentId}`}>
          <span role="status">{watcher.name} is watching</span>
          <ActionControl action="owner_view.end"><ActionButton kind="secondary" compact aria-label={`End view for ${watcher.name}`} onClick={() => { void end(watcher) }}>End view</ActionButton></ActionControl>
        </div>
      ))}
    </aside>
  )
})
