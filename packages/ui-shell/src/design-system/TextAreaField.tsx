// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forwardRef, type TextareaHTMLAttributes } from "react"

/** The shell's field for several lines. `className` only places it. */
export const TextAreaField = forwardRef<HTMLTextAreaElement, TextareaHTMLAttributes<HTMLTextAreaElement> & { readonly compact?: boolean }>(function TextAreaField({ compact, className, ...rest }, ref) {
  return <textarea ref={ref} className={`ui-textarea${compact ? " ui-textarea-compact" : ""}${className ? ` ${className}` : ""}`} {...rest} />
})
