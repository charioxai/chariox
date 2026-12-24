// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forwardRef, type ButtonHTMLAttributes } from "react"

/** A tile, a card or a row that opens what it shows when it is pressed anywhere. `className` says which. */
export const OpenArea = forwardRef<HTMLButtonElement, Omit<ButtonHTMLAttributes<HTMLButtonElement>, "type">>(function OpenArea(props, ref) {
  return <button ref={ref} type="button" {...props} />
})
