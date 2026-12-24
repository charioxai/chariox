// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forwardRef, type SelectHTMLAttributes } from "react"

/** The shell's list to choose one from, the browser's own menu. `className` only places it. */
export const SelectField = forwardRef<HTMLSelectElement, SelectHTMLAttributes<HTMLSelectElement> & { readonly compact?: boolean }>(function SelectField({ compact, className, ...rest }, ref) {
  return <select ref={ref} className={`ui-select${compact ? " ui-select-compact" : ""}${className ? ` ${className}` : ""}`} {...rest} />
})
