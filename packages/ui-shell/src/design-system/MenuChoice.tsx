// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forwardRef, type ButtonHTMLAttributes } from "react"

/** A line of a menu. `className` only adds what is particular to one menu. */
export const MenuChoice = forwardRef<HTMLButtonElement, Omit<ButtonHTMLAttributes<HTMLButtonElement>, "type">>(function MenuChoice({ className, ...rest }, ref) {
  return <button ref={ref} type="button" className={className ? `agent-option-choice ${className.trim()}` : "agent-option-choice"} {...rest} />
})
