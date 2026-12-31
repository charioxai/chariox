// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../design-system/ActionButton.js"
import { memo, useCallback, useContext, useLayoutEffect, useRef } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { ActionControl } from "./action-control.js"
import { useOwnerView } from "./data/use-owner-view.js"
import { LinkCarriersContext } from "./link-carriers-context.js"
import { followPromptBar } from "./phone-prompt-space.js"

export const OwnerViewIndicator = memo(function OwnerViewIndicator({ navigator, kernelIds, principal, host, tabIdentity }: {
  readonly navigator: Navigator
  readonly kernelIds: string
  readonly principal: string | null
  readonly host: HTMLElement
  readonly tabIdentity: () => string
}) {
  const links = useContext(LinkCarriersContext)
  const indicatorRef = useRef<HTMLElement>(null)
  // The path the Link tool shows for that kernel: the owner view reports it, it measures nothing.
  const pathOf = useCallback((kernelId: KernelId) => links?.snapshot().find(link => link.kernelId === kernelId)?.carrier ?? "none", [links])
  const { watching, end } = useOwnerView(navigator, kernelIds, principal, host, tabIdentity, pathOf)
  const active = watching.length > 0
  useLayoutEffect(() => (active ? followPromptBar(indicatorRef.current) : undefined), [active])
  if (!active) return null
  return (
    <aside ref={indicatorRef} className="owner-view-indicator" aria-label="Owner view">
      {watching.map(watcher => (
        <div key={`${watcher.kernelId}:${watcher.agentId}`}>
          <span role="status">{watcher.name} is watching</span>
          <ActionControl action="owner_view.end"><ActionButton kind="secondary" compact aria-label={`End view for ${watcher.name}`} onClick={() => { void end(watcher) }}>End view</ActionButton></ActionControl>
        </div>
      ))}
    </aside>
  )
})
