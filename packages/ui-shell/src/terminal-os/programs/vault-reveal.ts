// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useRef, useState } from "react"
import type { VaultEntriesModel } from "@chariox/terminal-domain"
import { reportBackgroundReadError } from "../ui-error.js"
import { onPageScreenBlanked, pageScreenIsBlanked } from "../page-screen-blank.js"

/**
 * Only this owner's live field holds the response; shared inventory and React state never do.
 * The eye toggles: a click shows the value, the next click hides it. It also hides when the entry closes, the Vault is left
 * or the page is hidden. Copy puts the value on the clipboard without showing it and keeps no copy of it.
 * A read that gave no value leaves an action: the Vault's own Unlock when it locked, Try again when the kernel could not
 * be asked (not connected, reconnecting, no answer). Try again repeats what failed: a failed Copy tries Copy, never a reveal. The failure itself goes to the log, not to the person.
 */
export function useVaultReveal(model: VaultEntriesModel, id: string, enabled: boolean, viewed: () => void, locked: () => void) {
  const field = useRef<HTMLInputElement>(null), active = useRef(false), sequence = useRef(0), mounted = useRef(true), confirmation = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)
  const [visible, setVisible] = useState(false)
  const [notice, setNotice] = useState<string | null>(null)
  const [retry, setRetry] = useState<"reveal" | "copy" | null>(null)
  const [copied, setCopied] = useState(false)
  const hide = () => {
    active.current = false; sequence.current++; setVisible(false); setRetry(null)
    if (field.current) { field.current.value = ""; field.current.type = "password" }
  }
  /** The value for the next use, or null after leaving the reason as the notice, Unlock or Try again. */
  const read = async (request: number, action: "reveal" | "copy"): Promise<string | null> => {
    setNotice(null); setRetry(null)
    const response = await model.reveal(id)
    if (response.ok) viewed()
    if (!mounted.current || request !== sequence.current) return null
    if (response.ok) return response.value
    reportBackgroundReadError("vault.reveal", response.error)
    if (response.reason === "locked") locked()
    else if (response.reason === "refused") setNotice(response.message)
    else setRetry(action)
    return null
  }
  const toggle = async () => {
    if (active.current) { hide(); return }
    const doc = field.current?.ownerDocument
    if (!enabled || doc?.visibilityState === "hidden" || pageScreenIsBlanked()) return
    active.current = true
    const request = ++sequence.current
    const value = await read(request, "reveal")
    if (value === null || doc?.visibilityState === "hidden" || pageScreenIsBlanked()) {
      if (request === sequence.current) active.current = false
      return
    }
    if (field.current) { field.current.value = value; setVisible(true) }
  }
  const copy = async () => {
    if (!enabled) return
    const request = ++sequence.current
    const keepShown = active.current && visible
    if (!keepShown) active.current = false
    const value = await read(request, "copy")
    if (value === null) return
    try {
      await field.current?.ownerDocument.defaultView?.navigator.clipboard.writeText(value)
      setCopied(true)
      clearTimeout(confirmation.current)
      confirmation.current = setTimeout(() => { if (mounted.current) setCopied(false) }, 2000)
    } catch (error) {
      reportBackgroundReadError("vault.copy", error)
      setNotice("Could not copy to the clipboard. Allow clipboard access and try again.")
    }
  }
  useEffect(() => {
    mounted.current = true
    const input = field.current
    const document = input?.ownerDocument
    const visibility = () => { if (document?.visibilityState !== "visible" || pageScreenIsBlanked()) hide() }
    document?.addEventListener("visibilitychange", visibility)
    const stopBlanked = onPageScreenBlanked(() => { if (pageScreenIsBlanked()) hide() })
    return () => {
      mounted.current = false
      clearTimeout(confirmation.current)
      hide()
      if (input) { input.value = ""; input.type = "password" }
      document?.removeEventListener("visibilitychange", visibility)
      stopBlanked()
    }
  }, [model, id, enabled])
  return { field, toggle: () => void toggle(), copy: () => void copy(), release: hide, notice, retry: retry === null ? null : { again: retry === "copy" ? () => void copy() : () => void toggle() }, visible, copied }
}
