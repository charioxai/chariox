// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useEffect, useLayoutEffect, useRef, useState } from "react"
import { defaultThemeId, themeById, themeDeclarations } from "@chariox/terminal-os-model"
import type { KernelBrowserDialog } from "@chariox/kernel-client/kernel-browser"
import { Button, Input } from "../design-system/index.js"
import { Overlay } from "../terminal-os/overlay.js"
import { reportUiError } from "../terminal-os/ui-error.js"
import { plainFailureText } from "@chariox/terminal-domain"
import { shellStylesNow } from "../terminal-os/shell-sheets.js"
import { loadShellFonts } from "../terminal-os/fonts.js"
import type { KernelBrowserController } from "./controller.js"

const labels = { alert: "Alert", confirm: "Confirm", prompt: "Prompt", beforeunload: "Before leaving this page", permission: "Permission", save_password: "Save to Vault" }
// The kernel names the permission; the person reads Chrome's own request.
const permissionRequests: Readonly<Record<string, string>> = { notifications: "show notifications", geolocation: "know your location", "clipboard-read": "see text and images copied to the clipboard" }
// Chrome's security display: a secure origin shows its host, any other origin keeps its scheme.
const requester = (origin: string) => {
  try {
    const url = new URL(origin)
    return url.protocol === "https:" ? url.host : url.origin
  } catch {
    return !origin || origin === "null" ? "This page" : origin
  }
}

/** The popup presents the kernel's shared dialog over its Browser viewport; an answer never closes it locally.
 * The offer to save a password waits beside the page, as Chrome's does: the page did not stop for it, so the person goes on there. */
export const BrowserDialog = memo(function BrowserDialog({ dialog, controller, viewport = null }: { readonly dialog: KernelBrowserDialog; readonly controller: KernelBrowserController; readonly viewport?: HTMLElement | null }) {
  const [reply, setReply] = useState(() => dialog.default_prompt ?? "")
  const [edited, setEdited] = useState(false)
  const [host, setHost] = useState<HTMLElement | null>(null)
  const answered = useRef(false)
  const promptRef = useRef<HTMLInputElement | null>(null)
  const selectedDefault = useRef<HTMLInputElement | null>(null)
  const [pending, setPending] = useState(false)
  const [problem, setProblem] = useState<string | null>(null)
  const permission = dialog.kind === "permission"
  const passkey = permission && dialog.message === "passkey"
  const savePassword = dialog.kind === "save_password"
  const label = `Browser · ${passkey ? "Passkey" : labels[dialog.kind]}`
  useLayoutEffect(() => {
    const shell = viewport?.closest<HTMLElement>(".terminal-os .shell") ?? document.querySelector<HTMLElement>(".terminal-os .shell")
    if (shell) { setHost(viewport && shell.contains(viewport) ? viewport : shell); return }
    // The Browser uses the same prototype popup, with its palette scoped
    // to this temporary host rather than changing the underlying terminal.
    const theme = document.createElement("div"), style = document.createElement("style")
    theme.className = "terminal-os"
    theme.setAttribute("data-browser-dialog-theme", "")
    for (const [name, value] of themeDeclarations(themeById(defaultThemeId))) theme.style.setProperty(`--${name}`, value)
    theme.style.zIndex = "var(--z-modal)"
    theme.style.color = "var(--ink)"
    theme.style.fontSize = "var(--ui-text)"
    // A copy is enough: this popup writes none of the names whose rules come late (press-rules.ts).
    style.textContent = shellStylesNow()
      .replace(/html:has\(\.terminal-os\)\s*\{[^}]*\}/g, "")
      .replace(".shell :where(", "[data-browser-dialog-theme] :where(")
    document.head.append(style); (viewport ?? document.body).append(theme)
    loadShellFonts(document.fonts)
    setHost(theme)
    return () => { theme.remove(); style.remove() }
  }, [viewport])
  // Around an offer the temporary host lets the page take the clicks.
  useLayoutEffect(() => {
    if (host?.hasAttribute("data-browser-dialog-theme")) host.setAttribute("data-browser-dialog-theme", savePassword ? "beside" : "")
  }, [host, savePassword])
  useEffect(() => {
    if (!host || dialog.kind !== "prompt") return
    const input = promptRef.current
    if (!input || selectedDefault.current === input) return
    selectedDefault.current = input
    if (input.value.length > 0) input.select()
  }, [host, dialog.kind])
  const answer = async (action: "accept" | "dismiss") => {
    if (answered.current) return
    answered.current = true
    setPending(true); setProblem(null)
    try {
      await controller.answerDialog(dialog, action, action === "accept" && (dialog.kind === "prompt" || savePassword) && edited ? reply : undefined)
      if (!permission && !passkey) { answered.current = false; setPending(false) }
    }
    catch (error) { answered.current = false; setPending(false); reportUiError("room-browser.dialog", error); setProblem(passkey ? "Could not cancel this passkey request. Try again." : permission ? "Could not answer this permission request. Try again." : plainFailureText(error, savePassword ? "Could not save this password to Vault. Try again." : "Could not answer this dialog. Try again.")) }
  }
  const close = () => { void answer(dialog.kind === "alert" ? "accept" : "dismiss") }
  const actions = passkey
    ? <Button type="button" variant="primary" className="work-editor-save" data-dialog-action="dismiss" autoFocus data-autofocus aria-disabled={pending} onClick={() => { void answer("dismiss") }}>OK</Button>
    : <>
      {dialog.kind !== "alert" ? <Button type="button" variant="secondary" data-dialog-action="dismiss" aria-disabled={pending} onClick={() => { void answer("dismiss") }}>{permission ? "Deny" : savePassword ? "Not now" : "Cancel"}</Button> : null}
      <Button type="button" variant="primary" className="work-editor-save" data-dialog-action="accept" autoFocus={dialog.kind !== "prompt" && !savePassword} data-autofocus={dialog.kind !== "prompt" && !savePassword ? "" : undefined} aria-disabled={pending} onClick={() => { void answer("accept") }}>{permission ? "Allow" : savePassword ? "Save to Vault" : dialog.kind === "beforeunload" ? "Leave page" : "OK"}</Button>
    </>
  const body = <>
    <p data-browser-dialog-message>{passkey ? "This page asks for a passkey. Passkeys aren't available here. Choose another way to sign in on the page." : permission ? `${requester(dialog.origin)} wants to ${permissionRequests[dialog.message] ?? dialog.message}` : dialog.message}</p>
    {dialog.kind === "prompt" || savePassword ? <label className="work-editor-field"><span>{savePassword ? "Vault label" : "Reply"}</span><Input ref={promptRef} aria-label={savePassword ? "Vault label" : "Reply"} type="text" autoComplete="off" autoFocus={dialog.kind === "prompt"} data-autofocus={dialog.kind === "prompt" ? "" : undefined} value={reply} readOnly={pending} aria-disabled={pending} onInput={event => { setEdited(true); setReply(event.currentTarget.value) }} onKeyDown={event => { if (event.key === "Enter" && !event.nativeEvent.isComposing) { event.preventDefault(); void answer("accept") } }} /></label> : null}
    {problem ? <p role="alert">{problem}</p> : null}
  </>
  if (!host) return null
  // Portal events follow the React tree; keep popup editing out of the terminal
  // after the scoped overlay handles its own Escape and Tab keys.
  const stop = (event: { stopPropagation(): void; nativeEvent: { stopPropagation(): void } }) => { event.stopPropagation(); event.nativeEvent.stopPropagation() }
  return <div onKeyDown={stop} onKeyUp={stop} onKeyPress={stop}><Overlay host={host} scoped beside={savePassword} label={label} className="app-popup work-editor-popup kernel-browser-dialog" layer={`app-popup-layer kernel-browser-dialog-layer${savePassword ? " kernel-browser-offer-layer" : ""}`} onClose={close}>
    <div data-browser-dialog={dialog.dialog_id} aria-busy={pending}>
      <div className="app-popup-body">{body}<div className="work-editor-actions">{actions}</div></div>
    </div>
  </Overlay></div>
})
