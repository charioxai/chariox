// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forwardRef, type ButtonHTMLAttributes } from "react"

export type ToolbarButtonProps = Omit<ButtonHTMLAttributes<HTMLButtonElement>, "type" | "aria-label"> & {
  /** What it does, for people who hear the page: an icon alone says nothing to them. */
  readonly label: string
}

/** A button in a bar, a header or at the end of a row: an icon or a short word. The bar gives it its look (`className`), so a bar that is still opening shows the very same button. */
export const ToolbarButton = forwardRef<HTMLButtonElement, ToolbarButtonProps>(function ToolbarButton({ label, ...rest }, ref) {
  return <button ref={ref} type="button" aria-label={label} {...rest} />
})
