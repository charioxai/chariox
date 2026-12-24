// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useLayoutEffect, useRef, type KeyboardEvent } from "react"
import { ActionControl } from "./action-control.js"
import { deferredChunk, useDeferredChunk } from "./deferred-chunk.js"
import { usePhoneScreenBack } from "./use-phone-screen-back.js"
import { useCompact } from "./use-compact.js"

const controls = deferredChunk("phone-sheet-controls", () => import("./phone-sheet-controls.js"))
export const loadPhoneSheetControls = controls.load

type SheetProps = { back?: (() => void) | undefined; opener?: HTMLElement | null; deferFocus?: boolean | undefined }

export const PhoneSheet = memo(function PhoneSheet(props: SheetProps) {
  const phone = useCompact()
  return phone ? <SheetControls {...props} /> : null
})

const SheetControls = memo(function SheetControls(props: SheetProps) {
  usePhoneScreenBack(props.back)
  const placeholder = useRef<HTMLSpanElement>(null)
  const pendingSheet = useRef<HTMLElement | null>(null)
  const chunk = useDeferredChunk(controls)
  // Mark parent as data-phone-sheet (and its .shell-overlay as data-has-phone-sheet) immediately even while the controls chunk is still loading so
  // useChoiceMenu never falls back to synchronous desktop anchor layout on first open and phoneFloatingStyles avoids :has() on .shell-overlay.
  useLayoutEffect(() => {
    if (chunk !== "loading") {
      // From here on the controls give the sheet its look and take it off.
      if (chunk !== "failed") pendingSheet.current = null
      return
    }
    const sheet = placeholder.current?.parentElement
    if (!sheet) return
    pendingSheet.current = sheet
    sheet.dataset.phoneSheet = ""
    const overlay = sheet.parentElement?.matches(".shell-overlay") ? sheet.parentElement : null
    if (overlay) overlay.dataset.hasPhoneSheet = "true"
  }, [chunk])
  useLayoutEffect(() => () => {
    const sheet = pendingSheet.current
    if (!sheet) return
    pendingSheet.current = null
    delete sheet.dataset.phoneSheet
    const overlay = sheet.parentElement?.matches(".shell-overlay") ? sheet.parentElement : null
    if (overlay) delete overlay.dataset.hasPhoneSheet
  }, [])
  if (chunk === "loading") return <span ref={placeholder} hidden />
  if (chunk === "failed") return props.back ? <ActionControl action="window.focus_previous"><button type="button" className="nav-row" data-sheet-back onClick={props.back}>Back</button></ActionControl> : null
  return <chunk.default {...props} />
})

/** Esc abandons this edit before the enclosing phone sheet's dismissal sees the key. */
export function cancelPhoneField(event: KeyboardEvent, cancel: () => void): boolean {
  const sheet = event.currentTarget.closest("[data-phone-sheet]")
  if (event.key !== "Escape" || !sheet) return false
  event.preventDefault()
  event.stopPropagation()
  cancel()
  ;(sheet.querySelector<HTMLElement>("[data-sheet-back]") ?? sheet as HTMLElement).focus()
  return true
}
