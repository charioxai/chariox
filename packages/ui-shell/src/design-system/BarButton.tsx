// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forwardRef, type ButtonHTMLAttributes } from "react"

/** A button in the bar at the edge of the screen. */
export const BarButton = forwardRef<HTMLButtonElement, ButtonHTMLAttributes<HTMLButtonElement>>(function BarButton({ className, ...rest }, ref) {
  return <button ref={ref} type="button" className={className ? `bar-button ${className.trim()}` : "bar-button"} {...rest} />
})
