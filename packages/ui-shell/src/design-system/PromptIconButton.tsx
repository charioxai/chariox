// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forwardRef, type ButtonHTMLAttributes } from "react"

/** A round button with an icon: beside a prompt and on a call. */
export const PromptIconButton = forwardRef<HTMLButtonElement, ButtonHTMLAttributes<HTMLButtonElement>>(function PromptIconButton({ className, ...rest }, ref) {
  return <button ref={ref} type="button" className={className ? `prompt-icon-button ${className.trim()}` : "prompt-icon-button"} {...rest} />
})
