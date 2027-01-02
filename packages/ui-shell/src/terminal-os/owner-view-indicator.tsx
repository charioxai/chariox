// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../design-system/ActionButton.js"
import { memo, useCallback, useContext, useLayoutEffect, useRef, useState } from "react"
import { createPortal } from "react-dom"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { ActionControl } from "./action-control.js"
import { useOwnerView } from "./data/use-owner-view.js"
import { LinkCarriersContext } from "./link-carriers-context.js"
import { followPromptBar } from "./phone-prompt-space.js"
import { useCompact } from "./use-compact.js"

function findDesktopNoticeSlot(shell: HTMLElement | null, compact: boolean): HTMLElement | null {
  if (!shell || compact) return null
  return shell.querySelector<HTMLElement>(".system-bar > .system-bar-notice-slot")
}

function watcherSummary(names: readonly string[]): string {
  if (names.length === 1) return `${names[0]} is watching`
  if (names.length === 2) return `${names[0]} and ${names[1]} are watching`
  return `${names[0]} and ${names.length - 1} more are watching`
}

function fullWatcherNames(names: readonly string[]): string {
  if (names.length <= 1) return names[0] ?? ""
  if (names.length === 2) return `${names[0]} and ${names[1]}`
  return `${names.slice(0, -1).join(", ")}, and ${names[names.length - 1]}`
}

export const OwnerViewIndicator = memo(function OwnerViewIndicator({ navigator, kernelIds, principal, host, tabIdentity }: {
  readonly navigator: Navigator
  readonly kernelIds: string
  readonly principal: string | null
  readonly host: HTMLElement
  readonly tabIdentity: () => string
}) {
  const links = useContext(LinkCarriersContext)
  const compact = useCompact()
  const anchorRef = useRef<HTMLSpanElement>(null)
  const indicatorRef = useRef<HTMLElement>(null)
  const [portalTarget, setPortalTarget] = useState<HTMLElement | null>(null)
  // The path the Link tool shows for that kernel: the owner view reports it, it measures nothing.
  const pathOf = useCallback((kernelId: KernelId) => links?.snapshot().find(link => link.kernelId === kernelId)?.carrier ?? "none", [links])
  const { watching, end } = useOwnerView(navigator, kernelIds, principal, host, tabIdentity, pathOf)
  const active = watching.length > 0
  useLayoutEffect(() => {
    if (!active) {
      setPortalTarget(null)
      return undefined
    }
    const shell = anchorRef.current?.closest<HTMLElement>(".shell") ?? host.closest<HTMLElement>(".shell") ?? host.querySelector<HTMLElement>(".shell")
    const syncTarget = () => {
      const next = findDesktopNoticeSlot(shell, compact)
      setPortalTarget(current => (current === next ? current : next))
    }
    syncTarget()
    if (!shell || compact) return undefined
    const Observer = shell.ownerDocument.defaultView?.MutationObserver
    if (typeof Observer !== "function") return undefined
    const observer = new Observer(syncTarget)
    observer.observe(shell, { childList: true, subtree: true })
    return () => observer.disconnect()
  }, [active, compact, host])
  useLayoutEffect(() => {
    if (!active) return undefined
    if (portalTarget) {
      const header = portalTarget.closest<HTMLElement>(".system-bar")
      if (header) header.dataset.ownerView = "true"
      return () => {
        if (header) delete header.dataset.ownerView
      }
    }
    const indicator = indicatorRef.current
    const shell = indicator?.closest<HTMLElement>(".shell") ?? null
    const stopPrompt = followPromptBar(indicator)
    if (!indicator || !shell) return stopPrompt
    shell.dataset.ownerView = "true"
    const syncHeight = () => {
      const height = Math.ceil(indicator.getBoundingClientRect().height)
      if (height > 0) shell.style.setProperty("--owner-view-height", `${height}px`)
    }
    syncHeight()
    const view = indicator.ownerDocument.defaultView
    const observer = typeof view?.ResizeObserver === "function" ? new view.ResizeObserver(syncHeight) : null
    observer?.observe(indicator)
    return () => {
      observer?.disconnect()
      delete shell.dataset.ownerView
      shell.style.removeProperty("--owner-view-height")
      stopPrompt?.()
    }
  }, [active, portalTarget])
  if (!active) return null
  const names = watching.map(watcher => watcher.name)
  const summary = watcherSummary(names)
  const allNames = fullWatcherNames(names)
  const statusLabel = names.length === 1 ? `${allNames} is watching` : `${allNames} are watching`
  const indicatorNode = (
    <aside ref={indicatorRef} className="owner-view-indicator" aria-label="Owner view">
      <div>
        <span role="status" aria-label={statusLabel} title={names.length > 2 ? statusLabel : undefined}>{summary}</span>
        <ActionControl action="owner_view.end"><ActionButton kind="secondary" compact aria-label={`End view for ${allNames}`} onClick={() => { for (const watcher of watching) void end(watcher) }}>End view</ActionButton></ActionControl>
      </div>
    </aside>
  )
  return (
    <>
      <span ref={anchorRef} hidden />
      {portalTarget ? createPortal(indicatorNode, portalTarget) : indicatorNode}
    </>
  )
})
