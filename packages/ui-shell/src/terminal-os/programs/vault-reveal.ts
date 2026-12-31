// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react"
import type { VaultEntriesModel } from "@chariox/terminal-domain"
import { reportBackgroundReadError } from "../ui-error.js"

/**
 * Only this owner's live field holds the response; shared inventory and React state never do.
 * The eye toggles: a click shows the value, the next click hides it. It also hides when the entry closes, the Vault is left
 * or the page is hidden. Copy puts the value on the clipboard without showing it and keeps no copy of it.
 * A read that gave no value leaves an action: the Vault's own Unlock when it locked, Try again when the kernel could not
 * be asked (not connected, reconnecting, no answer). Try again repeats what failed: a failed Copy tries Copy, never a reveal. The failure itself goes to the log, not to the person.
 */
export function useVaultReveal(model: VaultEntriesModel, id: string, enabled: boolean, viewed: () => void, locked: () => void) {
  const fieldNode = useRef<HTMLInputElement | null>(null)
  const usernameNode = useRef<HTMLInputElement | null>(null)
  const pendingUsername = useRef<string | null>(null)
  const active = useRef(false), sequence = useRef(0), mounted = useRef(true), confirmation = useRef<ReturnType<typeof setTimeout> | undefined>(undefined), usernameConfirmation = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)
  const [visible, setVisible] = useState(false)
  const [hasUsername, setHasUsername] = useState(false)
  const [notice, setNotice] = useState<string | null>(null)
  const [retry, setRetry] = useState<"reveal" | "copy" | "copy-username" | null>(null)
  const [copied, setCopied] = useState(false)
  const [copiedUsername, setCopiedUsername] = useState(false)
  const field = useCallback((node: HTMLInputElement | null) => {
    if (fieldNode.current && fieldNode.current !== node) {
      fieldNode.current.value = ""
      fieldNode.current.type = "password"
    }
    fieldNode.current = node
  }, [])
  const usernameField = useCallback((node: HTMLInputElement | null) => {
    if (usernameNode.current && usernameNode.current !== node) {
      usernameNode.current.value = ""
    }
    usernameNode.current = node
    if (node && pendingUsername.current !== null) {
      node.value = pendingUsername.current
      pendingUsername.current = null
    }
  }, [])
  const hide = () => {
    active.current = false; sequence.current++; pendingUsername.current = null; setVisible(false); setHasUsername(false); setRetry(null)
    if (fieldNode.current) { fieldNode.current.value = ""; fieldNode.current.type = "password" }
    if (usernameNode.current) usernameNode.current.value = ""
  }
  useLayoutEffect(() => {
    const node = usernameNode.current
    if (visible && hasUsername && node && pendingUsername.current !== null) {
      node.value = pendingUsername.current
      pendingUsername.current = null
    }
    return () => {
      if (node) node.value = ""
    }
  }, [visible, hasUsername])
  /** The revealed values for the next use, or null after leaving the reason as the notice, Unlock or Try again. */
  const read = async (request: number, action: "reveal" | "copy" | "copy-username"): Promise<{ readonly value: string; readonly username?: string } | null> => {
    setNotice(null); setRetry(null)
    const response = await model.reveal(id)
    if (response.ok) viewed()
    if (!mounted.current || request !== sequence.current) return null
    if (response.ok) return response.username !== undefined ? { value: response.value, username: response.username } : { value: response.value }
    reportBackgroundReadError("vault.reveal", response.error)
    if (response.reason === "locked") locked()
    else if (response.reason === "refused") setNotice(response.message)
    else setRetry(action)
    return null
  }
  const toggle = async () => {
    if (active.current) { hide(); return }
    if (!enabled) return
    active.current = true
    const request = ++sequence.current
    const revealed = await read(request, "reveal")
    if (revealed === null) { if (request === sequence.current) active.current = false; return }
    if (fieldNode.current) {
      fieldNode.current.value = revealed.value
      pendingUsername.current = revealed.username ?? null
      if (usernameNode.current) {
        usernameNode.current.value = revealed.username ?? ""
        pendingUsername.current = null
      }
      setHasUsername(revealed.username !== undefined)
      setVisible(true)
    }
  }
  const copy = async () => {
    if (!enabled) return
    const request = ++sequence.current
    const keepShown = active.current && visible
    if (!keepShown) active.current = false
    const revealed = await read(request, "copy")
    if (revealed === null) return
    try {
      await fieldNode.current?.ownerDocument.defaultView?.navigator.clipboard.writeText(revealed.value)
      setCopied(true)
      clearTimeout(confirmation.current)
      confirmation.current = setTimeout(() => { if (mounted.current) setCopied(false) }, 2000)
    } catch (error) {
      reportBackgroundReadError("vault.copy", error)
      setNotice("Could not copy to the clipboard. Allow clipboard access and try again.")
    }
  }
  const copyUsername = async () => {
    if (!enabled) return
    const request = ++sequence.current
    const keepShown = active.current && visible
    if (!keepShown) active.current = false
    const revealed = await read(request, "copy-username")
    if (revealed === null || revealed.username === undefined) return
    try {
      await (usernameNode.current ?? fieldNode.current)?.ownerDocument.defaultView?.navigator.clipboard.writeText(revealed.username)
      setCopiedUsername(true)
      clearTimeout(usernameConfirmation.current)
      usernameConfirmation.current = setTimeout(() => { if (mounted.current) setCopiedUsername(false) }, 2000)
    } catch (error) {
      reportBackgroundReadError("vault.copy", error)
      setNotice("Could not copy to the clipboard. Allow clipboard access and try again.")
    }
  }
  useEffect(() => {
    mounted.current = true
    const input = fieldNode.current
    const document = input?.ownerDocument
    const visibility = () => { if (document?.visibilityState !== "visible") hide() }
    document?.addEventListener("visibilitychange", visibility)
    return () => {
      mounted.current = false
      clearTimeout(confirmation.current)
      clearTimeout(usernameConfirmation.current)
      hide()
      if (input) { input.value = ""; input.type = "password" }
      if (usernameNode.current) usernameNode.current.value = ""
      document?.removeEventListener("visibilitychange", visibility)
    }
  }, [model, id, enabled])
  return {
    field,
    usernameField,
    toggle: () => void toggle(),
    copy: () => void copy(),
    copyUsername: () => void copyUsername(),
    release: hide,
    notice,
    retry: retry === null ? null : { again: retry === "copy" ? () => void copy() : retry === "copy-username" ? () => void copyUsername() : () => void toggle() },
    visible,
    hasUsername,
    copied,
    copiedUsername,
  }
}
