// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { type HTMLAttributes, type ReactElement, type ReactNode } from "react"

export type ScrollAreaProps = HTMLAttributes<HTMLDivElement> & {
  readonly children: ReactNode
}

export function ScrollArea({ children, className, ...rest }: ScrollAreaProps): ReactElement {
  return (
    <div
      className={className ? `ds-scroll ${className}` : "ds-scroll"}
      {...rest}
    >
      {children}
    </div>
  )
}
