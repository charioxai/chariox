// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forwardRef, type InputHTMLAttributes } from "react"

/** The shell's field for one line. The look: terminal-os/button-styles.ts. `className` only places it. */
export const TextField = forwardRef<HTMLInputElement, InputHTMLAttributes<HTMLInputElement> & { readonly compact?: boolean }>(function TextField({ compact, className, ...rest }, ref) {
  return <input ref={ref} className={`ui-input${compact ? " ui-input-compact" : ""}${className ? ` ${className}` : ""}`} {...rest} />
})
