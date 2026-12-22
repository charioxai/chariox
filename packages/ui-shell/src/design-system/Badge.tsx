// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, type HTMLAttributes, type ReactElement, type ReactNode } from "react"

export type BadgeTone = "working" | "ready" | "idle" | "done" | "error" | "warning" | "warn" | "collaborator" | "unknown" | "neutral"

export type BadgeProps = HTMLAttributes<HTMLSpanElement> & {
  readonly tone?: BadgeTone
  readonly animated?: boolean
  readonly children: ReactNode
}

export const Badge = memo(function Badge({
  tone = "neutral",
  animated = false,
  children,
  className,
  ...rest
}: BadgeProps): ReactElement {
  return (
    <span
      className={className ? `ds-badge ${className}` : "ds-badge"}
      data-tone={tone !== "neutral" ? tone : undefined}
      data-animated={animated ? "true" : undefined}
      {...rest}
    >
      {children}
    </span>
  )
})
