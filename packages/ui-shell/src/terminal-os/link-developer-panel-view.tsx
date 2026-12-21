// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useRef, useSyncExternalStore } from "react"
import { Icon } from "./icon.js"
import { carrierLabel, carrierModes, type LinkCarriers } from "./link-developer-tool.js"

/** The prototype's right-side inspector, over the focused Room window. */
export function LinkDeveloperTool({ carriers, kernelName, onClose }: { readonly carriers: LinkCarriers; readonly kernelName: (kernelId: string) => string; readonly onClose: () => void }) {
  const links = useSyncExternalStore(carriers.subscribe, carriers.snapshot)
  const closeButton = useRef<HTMLButtonElement>(null)
  useEffect(() => closeButton.current?.focus(), [])
  return <aside className="workflow-inspector workflow-settings-inspector link-developer-tool" aria-label="Link developer tool" data-link-developer-tool style={{ "--workflow-settings-width": "calc(var(--px) * 380)" } as React.CSSProperties}>
    <header className="workflow-inspector-head"><span><small>Developer</small><strong>Machine links</strong></span>
      <button type="button" className="window-action" ref={closeButton} aria-label="Close inspector" onClick={onClose}><Icon name="close" /></button></header>
    <div className="workflow-inspector-body"><div className="workflow-settings">
      {links.length === 0 ? <p className="workflow-settings-muted" role="status">No machine link is open.</p> : null}
      {links.map(link => <section key={link.kernelId} className="workflow-settings-section" aria-label={kernelName(link.kernelId)} data-link-carrier={link.carrier}>
        <header><span>{kernelName(link.kernelId)}</span><small>{carrierLabel[link.carrier]}</small></header>
        {link.detail ? <p className="workflow-settings-muted" role="status">{link.detail}</p> : null}
        {link.mode ? <div role="group" aria-label="Carrier" className="dialog-actions">
          {carrierModes.map(({ mode, label }) => <button key={mode} type="button" className="button-secondary" data-carrier-mode={mode} aria-pressed={link.mode === mode} onClick={() => { void carriers.setMode(link.kernelId, mode) }}>{label}</button>)}
        </div> : <p className="workflow-settings-muted">This link has no same-machine carrier to choose.</p>}
      </section>)}
    </div></div>
  </aside>
}
