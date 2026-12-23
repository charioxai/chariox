// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forwardRef, type ButtonHTMLAttributes } from "react"

/** A button of the frame round an App: its footer, its panels and what it asks. `className` says what kind. */
export const AppButton = forwardRef<HTMLButtonElement, ButtonHTMLAttributes<HTMLButtonElement>>(function AppButton({ className, ...rest }, ref) {
  return <button ref={ref} type="button" className={className ? `app-view-footer-btn ${className.trim()}` : "app-view-footer-btn"} {...rest} />
})
