// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forwardRef, type InputHTMLAttributes } from "react"

/** One choice in a group where only one may be active at a time. */
export const Radio = forwardRef<HTMLInputElement, Omit<InputHTMLAttributes<HTMLInputElement>, "type">>(function Radio({ className, ...rest }, ref) {
  return <input ref={ref} type="radio" className={className ? `ds-radio ${className.trim()}` : "ds-radio"} {...rest} />
})
