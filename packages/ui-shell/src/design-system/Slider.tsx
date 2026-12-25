// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forwardRef, type InputHTMLAttributes } from "react"

/** A level between two ends. */
export const Slider = forwardRef<HTMLInputElement, Omit<InputHTMLAttributes<HTMLInputElement>, "type">>(function Slider(props, ref) {
  return <input ref={ref} type="range" {...props} />
})
