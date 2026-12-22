// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, type HTMLAttributes, type ReactElement } from "react"

export type SkeletonProps = HTMLAttributes<HTMLSpanElement> & {
  readonly width?: string
  readonly height?: string
  readonly radius?: "sm" | "md" | "full"
}

export type SkeletonTextProps = HTMLAttributes<HTMLDivElement> & {
  readonly lines?: number
}

const SkeletonBase = memo(function Skeleton({
  width,
  height,
  radius = "sm",
  className,
  style,
  ...rest
}: SkeletonProps): ReactElement {
  return (
    <span
      className={className ? `ds-skeleton ${className}` : "ds-skeleton"}
      data-radius={radius !== "sm" ? radius : undefined}
      style={{ width, height, ...style }}
      aria-hidden="true"
      {...rest}
    />
  )
})

const SkeletonText = memo(function SkeletonText({
  lines = 1,
  className,
  ...rest
}: SkeletonTextProps): ReactElement {
  return (
    <div
      className={className ? `ds-skeleton-text ${className}` : "ds-skeleton-text"}
      aria-hidden="true"
      {...rest}
    >
      {Array.from({ length: lines }, (_, i) => (
        <span
          key={i}
          className="ds-skeleton"
          style={i === lines - 1 && lines > 1 ? { width: "62%" } : undefined}
        />
      ))}
    </div>
  )
})

export const Skeleton = Object.assign(SkeletonBase, { Text: SkeletonText })
