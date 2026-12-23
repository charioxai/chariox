// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forwardRef, type ButtonHTMLAttributes } from "react"

/** A tab of a window: one of the things it holds. */
export const WindowTabButton = forwardRef<HTMLButtonElement, ButtonHTMLAttributes<HTMLButtonElement>>(function WindowTabButton({ className, ...rest }, ref) {
  return <button ref={ref} type="button" className={className ? `window-tab-main ${className.trim()}` : "window-tab-main"} {...rest} />
})
