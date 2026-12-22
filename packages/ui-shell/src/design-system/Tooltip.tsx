// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, type HTMLAttributes, type ReactElement, type ReactNode } from "react"

export type TooltipSide = "top" | "bottom" | "left" | "right"

export type TooltipProps = HTMLAttributes<HTMLSpanElement> & {
  readonly label: ReactNode
  readonly side?: TooltipSide
  readonly trigger?: "hover" | "hover-focus"
  readonly children: ReactNode
}

export const Tooltip = memo(function Tooltip({
  label,
  side = "top",
  trigger = "hover-focus",
  children,
  className,
  ...rest
}: TooltipProps): ReactElement {
  return (
    <span
      className={className ? `ds-tooltip-host ${className}` : "ds-tooltip-host"}
      data-side={side !== "top" ? side : undefined}
      data-tooltip-trigger={trigger === "hover" ? "hover" : undefined}
      {...rest}
    >
      {children}
      <span className="ds-tooltip" role="tooltip">{label}</span>
    </span>
  )
})
