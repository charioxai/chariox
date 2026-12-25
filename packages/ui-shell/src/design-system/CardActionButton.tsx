// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forwardRef, type ButtonHTMLAttributes } from "react"

/** One of the things to do with a person, on the person's card. */
export const CardActionButton = forwardRef<HTMLButtonElement, ButtonHTMLAttributes<HTMLButtonElement>>(function CardActionButton({ className, ...rest }, ref) {
  return <button ref={ref} type="button" className={className ? `contacts-card-action-btn ${className.trim()}` : "contacts-card-action-btn"} {...rest} />
})
