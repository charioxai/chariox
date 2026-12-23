// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forwardRef, type ButtonHTMLAttributes } from "react"

/** A choice on a card or a notice. `className` says what kind: `primary` for the one thing to do, `work-delete` for what cannot be undone. */
export const CardButton = forwardRef<HTMLButtonElement, ButtonHTMLAttributes<HTMLButtonElement>>(function CardButton({ className, ...rest }, ref) {
  return <button ref={ref} type="button" className={className ? `work-icon-action work-choice ${className.trim()}` : "work-icon-action work-choice"} {...rest} />
})
