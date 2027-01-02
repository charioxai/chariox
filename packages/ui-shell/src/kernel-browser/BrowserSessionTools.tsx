// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../design-system/ActionButton.js"
import { OpenArea } from "../design-system/OpenArea.js"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from "react"
import { useCompact } from "../terminal-os/use-compact.js"
import { Icon } from "../terminal-os/icon.js"
import { Overlay } from "../terminal-os/overlay.js"
import { IconDotsVertical, IconLayoutSidebarRightCollapse } from "@tabler/icons-react"
import type { KernelBrowserController } from "./controller.js"
import { reportUiError } from "../terminal-os/ui-error.js"
import { plainFailureText } from "@chariox/terminal-domain"

/** Browser session actions belong in the toolbar, away from the tab strip. `vaultOnly` is the Room view's single
 * standard "Fill from Vault" button next to the address bar; the full menu stays with the classic page. */
export function BrowserSessionTools({ controller, capture, onClose, onVaultFilled, vaultOnly = false }: {
  controller: KernelBrowserController
  vaultOnly?: boolean
  capture?: (event: Event) => void
  onClose?(): void
  onVaultFilled?(): void
}) {
  const phone = useCompact() && vaultOnly
  const [open, setOpen] = useState(false), root = useRef<HTMLDivElement>(null), menuRef = useRef<HTMLDivElement>(null)
  const [logins, setLogins] = useState<readonly {id:string;label:string}[] | null>(null)
  const [pending, setPending] = useState(false), [failure, setFailure] = useState<string | null>(null)
  const requestIdRef = useRef(0)
  useEffect(() => () => { requestIdRef.current += 1 }, [])
  const closeMenu = () => {
    requestIdRef.current += 1
    setOpen(false)
    setPending(false)
  }
  const chooseVault = async () => {
    const req = ++requestIdRef.current
    setPending(true); setFailure(null)
    try {
      const next = await controller.vaultLogins()
      if (requestIdRef.current === req) setLogins(next)
    } catch (error) {
      if (requestIdRef.current === req) {
        reportUiError("room-browser.vault", error)
        setFailure(plainFailureText(error, "The Vault could not be opened."))
      }
    } finally {
      if (requestIdRef.current === req) setPending(false)
    }
  }
  const fill = async (id: string) => {
    const req = ++requestIdRef.current
    setPending(true); setFailure(null)
    try {
      await controller.pasteVaultLogin(id)
      if (requestIdRef.current !== req) return
      setOpen(false); setLogins(null); onVaultFilled?.()
    } catch {
      if (requestIdRef.current === req) {
        setFailure("The field could not be filled. Focus an editable field on this login's site and try again.")
      }
    } finally {
      if (requestIdRef.current === req) setPending(false)
    }
  }
  useEffect(() => {
    if (!open || phone) return
    const dismiss = () => closeMenu()
    const outside = (event: Event) => { if (!root.current?.contains(event.target as Node)) closeMenu() }
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return
      event.preventDefault()
      event.stopPropagation()
      closeMenu()
      root.current?.querySelector<HTMLButtonElement>("button")?.focus()
    }
    document.addEventListener("pointerdown", outside, { capture: true, passive: true })
    document.addEventListener("keydown", escape, true)
    window.addEventListener("blur", dismiss)
    const extraDocs = new Set<Document>()
    const seenShadows = new Set<ShadowRoot>()
    const collect = (scope: ParentNode | null | undefined, depth = 0) => {
      if (!scope || depth > 64) return
      for (const el of Array.from(scope.querySelectorAll("*"))) {
        const shadow = el.shadowRoot
        if (shadow && !seenShadows.has(shadow)) {
          seenShadows.add(shadow)
          collect(shadow, depth + 1)
        }
        if (el.localName === "iframe") {
          try {
            const doc = (el as HTMLIFrameElement).contentDocument
            if (!doc || doc === document || extraDocs.has(doc)) continue
            extraDocs.add(doc)
            collect(doc, depth + 1)
          } catch { /* cross-origin iframe */ }
        }
      }
    }
    collect(root.current?.closest(".kernel-browser-window, [data-room-browser]") ?? document)
    for (const doc of extraDocs) {
      doc.addEventListener("pointerdown", dismiss, { capture: true, passive: true })
      doc.addEventListener("mousedown", dismiss, { capture: true, passive: true })
      doc.addEventListener("keydown", escape, true)
    }
    return () => {
      document.removeEventListener("pointerdown", outside, true)
      document.removeEventListener("keydown", escape, true)
      window.removeEventListener("blur", dismiss)
      for (const doc of extraDocs) {
        doc.removeEventListener("pointerdown", dismiss, true)
        doc.removeEventListener("mousedown", dismiss, true)
        doc.removeEventListener("keydown", escape, true)
      }
    }
  }, [open, phone])
  useEffect(() => {
    if (!open || phone || pending) return
    const menu = menuRef.current
    if (!menu || menu.contains(document.activeElement)) return
    menu.querySelector<HTMLButtonElement>("button:not(:disabled)")?.focus({ preventScroll: true })
  }, [open, phone, pending, logins])
  const focusMenuEdge = (last: boolean) => {
    const items = Array.from(menuRef.current?.querySelectorAll<HTMLButtonElement>("button:not(:disabled)") ?? [])
    if (!items.length) return false
    ;(last ? items[items.length - 1] : items[0])?.focus({ preventScroll: true })
    return true
  }
  const handleTriggerKeyDown = (event: ReactKeyboardEvent<HTMLButtonElement>) => {
    if (!open || (event.key !== "ArrowDown" && event.key !== "ArrowUp")) return
    if (focusMenuEdge(event.key === "ArrowUp")) event.preventDefault()
  }
  const handleMenuKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.key === "Tab") { closeMenu(); return }
    const items = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>("button:not(:disabled)"))
    if (!items.length) return
    const idx = items.indexOf(document.activeElement as HTMLButtonElement)
    if (event.key === "ArrowDown") { event.preventDefault(); items[(idx + 1) % items.length]?.focus() }
    else if (event.key === "ArrowUp") { event.preventDefault(); items[idx <= 0 ? items.length - 1 : idx - 1]?.focus() }
    else if (event.key === "Home") { event.preventDefault(); items[0]?.focus() }
    else if (event.key === "End") { event.preventDefault(); items[items.length - 1]?.focus() }
  }
  const choices = <>
      {failure ? <p role="status">{failure}</p> : null}
      {logins ? (logins.length ? logins.map(login => <OpenArea role="menuitem" key={login.id} disabled={pending} onClick={() => { void fill(login.id) }}>{login.label}</OpenArea>) : <p role="status">No browser logins in the Vault.</p>) : null}
  </>
  const current = controller.current
  if (vaultOnly) return <div className="kernel-browser-session" ref={root}>
    <ActionButton kind="secondary" className="kernel-browser-vault-button" aria-label="Fill from Vault" data-tooltip="Fill from Vault" data-tooltip-overflow=".kernel-browser-vault-label" data-tooltip-icon-only="" aria-haspopup="menu" aria-expanded={open} disabled={pending || !current}
      onKeyDown={handleTriggerKeyDown}
      onClick={() => { if (open) { closeMenu(); return } setOpen(true); setLogins(null); void chooseVault() }}><Icon name="vault" /><span className="kernel-browser-vault-label">Fill from Vault</span></ActionButton>
    {open && (logins || failure) ? phone ? <Overlay label="Fill from Vault" className="phone-browser-logins" onClose={closeMenu}><div className="phone-browser-logins-list" role="menu">{choices}</div></Overlay> : <div ref={menuRef} className="kernel-browser-menu" role="menu" onKeyDown={handleMenuKeyDown}>{choices}</div> : null}
  </div>
  return <div className="kernel-browser-session" ref={root}>
    <ToolbarButton className="kernel-browser-tool" label="Browser menu" title={controller.lockdownUnavailable ? "Browser menu · Browser policies off" : "Browser menu"} aria-expanded={open}
      onKeyDown={handleTriggerKeyDown}
      onClick={() => { if (open) { closeMenu(); setLogins(null); setFailure(null); return } setOpen(true); setLogins(null); setFailure(null) }}><IconDotsVertical size={18} aria-hidden="true" /></ToolbarButton>
    {open ? <div ref={menuRef} className="kernel-browser-menu" aria-label="Browser options" onKeyDown={handleMenuKeyDown}>
      {failure ? <p role="status">{failure}</p> : null}
      {logins ? <>{logins.length ? logins.map(login => <OpenArea key={login.id} disabled={pending} onClick={() => { void fill(login.id) }}>{login.label}</OpenArea>) : <p role="status">No browser logins in the Vault.</p>}</> : <>
      <OpenArea disabled={pending || !current} onClick={() => { void chooseVault() }}>Fill from Vault</OpenArea>
      {controller.lockdownUnavailable ? <p className="kernel-browser-warning" role="status"
        title="Run the Chariox Setup system step to enable browser policies on this machine.">Browser policies off</p> : null}
      {capture ? <OpenArea title="Capture region (Ctrl+Shift+S)" onClick={event => { event.preventDefault(); root.current?.querySelector<HTMLButtonElement>("button")?.focus({ preventScroll: true }); setOpen(false); capture(event.nativeEvent) }}>Capture region</OpenArea> : null}
      </>}
    </div> : null}
    {onClose ? <ToolbarButton className="kernel-browser-tool kernel-browser-window-close" label="Close browser" title="Return to Room" onClick={onClose}>
      <IconLayoutSidebarRightCollapse size={19} aria-hidden="true" />
    </ToolbarButton> : null}
  </div>
}
