// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forwardRef, type ButtonHTMLAttributes } from "react"

/** A row of a list that opens something: a page, a window, an agent. `className` says which list. */
export const NavRowButton = forwardRef<HTMLButtonElement, Omit<ButtonHTMLAttributes<HTMLButtonElement>, "type">>(function NavRowButton({ className, ...rest }, ref) {
  return <button ref={ref} type="button" className={className ? `nav-row ${className.trim()}` : "nav-row"} {...rest} />
})
