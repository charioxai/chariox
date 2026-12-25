// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forwardRef, type InputHTMLAttributes } from "react"

/** A switch: it is on or off, and takes effect at once. */
export const Switch = forwardRef<HTMLInputElement, Omit<InputHTMLAttributes<HTMLInputElement>, "type" | "role">>(function Switch(props, ref) {
  return <input ref={ref} type="checkbox" role="switch" {...props} />
})
