// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { ActionButton } from "../design-system/ActionButton.js"
import { memo, useEffect, useRef, useSyncExternalStore } from "react"
import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import { carrierLabel, carrierModes, type CarrierMode, type LinkCarriers } from "./link-developer-tool.js"
import "./press-styles.js"

/** The prototype's right-side inspector, over the focused Room window. */
export const LinkDeveloperTool = memo(function LinkDeveloperTool({ carriers, kernelName, onClose }: { readonly carriers: LinkCarriers; readonly kernelName: (kernelId: string) => string; readonly onClose: () => void }) {
  const links = useSyncExternalStore(carriers.subscribe, carriers.snapshot)
  const closeButton = useRef<HTMLButtonElement>(null)
  useEffect(() => closeButton.current?.focus(), [])
  useEffect(() => {
    const el = closeButton.current?.closest("aside")
    if (!el) return
    const on = (event: Event) => {
      const env = (event as CustomEvent<{ readonly command?: { readonly kind?: string; readonly target?: string; readonly kernelId?: string; readonly mode?: CarrierMode }; handled?: boolean; detail?: Record<string, unknown>; pending?: Promise<void> }>).detail
      if (env?.command?.kind === "developerInspector" && env.command.target === "link") { env.handled = true; env.detail = { target: "link", closed: true }; onClose() }
      else if (env?.command?.kind === "developerLinkCarrier" && env.command.kernelId && env.command.mode) {
        env.handled = true
        env.detail = { kernelId: env.command.kernelId, mode: env.command.mode }
        env.pending = carriers.setMode(env.command.kernelId, env.command.mode)
      }
    }
    el.addEventListener("chariox-settings-command", on)
    return () => el.removeEventListener("chariox-settings-command", on)
  })
  return <aside className="workflow-inspector workflow-settings-inspector link-developer-tool" aria-label="Link developer tool" data-link-developer-tool style={{ "--workflow-settings-width": "calc(var(--px) * 380)" } as React.CSSProperties}>
    <header className="workflow-inspector-head"><span><small>Developer</small><strong>Machine links</strong></span>
      <ActionControl action="developer.inspector"><ToolbarButton className="window-action" ref={closeButton} label="Close inspector" onClick={onClose}><Icon name="close" /></ToolbarButton></ActionControl></header>
    <div className="workflow-inspector-body"><div className="workflow-settings">
      {links.length === 0 ? <p className="workflow-settings-muted" role="status">No machine link is open.</p> : null}
      {links.map(link => <section key={link.kernelId} className="workflow-settings-section" aria-label={kernelName(link.kernelId)} data-link-carrier={link.carrier}>
        <header><span>{kernelName(link.kernelId)}</span><small>{carrierLabel[link.carrier]}</small></header>
        {link.detail ? <p className="workflow-settings-muted" role="status">{link.detail}</p> : null}
        {link.mode ? <div role="group" aria-label="Carrier" className="dialog-actions">
          {carrierModes.map(({ mode, label }) => <ActionControl key={mode} action="developer.link_carrier"><ActionButton kind="secondary" data-carrier-mode={mode} aria-pressed={link.mode === mode} onClick={() => { void carriers.setMode(link.kernelId, mode) }}>{label}</ActionButton></ActionControl>)}
        </div> : <p className="workflow-settings-muted">This link has no same-machine carrier to choose.</p>}
      </section>)}
    </div></div>
  </aside>
})
