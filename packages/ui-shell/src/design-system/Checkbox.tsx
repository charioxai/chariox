// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forwardRef, type InputHTMLAttributes } from "react"

/** A box to tick. */
export const Checkbox = forwardRef<HTMLInputElement, Omit<InputHTMLAttributes<HTMLInputElement>, "type">>(function Checkbox(props, ref) {
  return <input ref={ref} type="checkbox" {...props} />
})
