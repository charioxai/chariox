// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forwardRef, type ButtonHTMLAttributes } from "react"

/** A line of a sheet that comes up from the edge of a phone. */
export const SheetRow = forwardRef<HTMLButtonElement, ButtonHTMLAttributes<HTMLButtonElement>>(function SheetRow({ className, ...rest }, ref) {
  return <button ref={ref} type="button" className={className ? `phone-model-sheet-row ${className.trim()}` : "phone-model-sheet-row"} {...rest} />
})
