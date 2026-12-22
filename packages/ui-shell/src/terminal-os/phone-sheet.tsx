// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useLayoutEffect, useRef, type KeyboardEvent } from "react"
import { ActionControl } from "./action-control.js"
import { deferredChunk, useDeferredChunk } from "./deferred-chunk.js"
import { usePhoneScreenBack } from "./use-phone-screen-back.js"
import { useCompact } from "./use-compact.js"

const controls = deferredChunk("phone-sheet-controls", () => import("./phone-sheet-controls.js"))
export const loadPhoneSheetControls = controls.load

type SheetProps = { back?: (() => void) | undefined; opener?: HTMLElement | null }

export function PhoneSheet(props: SheetProps) {
  const phone = useCompact()
  return phone ? <SheetControls {...props} /> : null
}

function SheetControls(props: SheetProps) {
  usePhoneScreenBack(props.back)
  const placeholder = useRef<HTMLSpanElement>(null)
  const chunk = useDeferredChunk(controls)
  // Mark parent as data-phone-sheet immediately even while the controls chunk is still loading so
  // useChoiceMenu never falls back to synchronous desktop anchor layout on first open.
  useLayoutEffect(() => {
    if (chunk !== "loading") return
    const sheet = placeholder.current?.parentElement
    if (!sheet) return
    sheet.dataset.phoneSheet = ""
  }, [chunk])
  if (chunk === "loading") return <span ref={placeholder} hidden />
  if (chunk === "failed") return props.back ? <ActionControl action="window.focus_previous"><button type="button" className="nav-row" data-sheet-back onClick={props.back}>Back</button></ActionControl> : null
  return <chunk.default {...props} />
}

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
