// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KeyboardEvent } from "react"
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
  const chunk = useDeferredChunk(controls)
  if (chunk === "loading") return null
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
