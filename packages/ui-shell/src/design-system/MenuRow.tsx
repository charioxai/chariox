// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forwardRef, type ButtonHTMLAttributes } from "react"

/** A line of a menu with a name and what it is set to. */
export const MenuRow = forwardRef<HTMLButtonElement, ButtonHTMLAttributes<HTMLButtonElement>>(function MenuRow({ className, ...rest }, ref) {
  return <button ref={ref} type="button" className={className ? `agent-option-row ${className.trim()}` : "agent-option-row"} {...rest} />
})
