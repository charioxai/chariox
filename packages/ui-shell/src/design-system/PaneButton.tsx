// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forwardRef, type ButtonHTMLAttributes } from "react"

/** A button inside an agent's pane, on what the agent wrote or asks. */
export const PaneButton = forwardRef<HTMLButtonElement, ButtonHTMLAttributes<HTMLButtonElement>>(function PaneButton({ className, ...rest }, ref) {
  return <button ref={ref} type="button" className={className ? `ap-btn ${className.trim()}` : "ap-btn"} {...rest} />
})
