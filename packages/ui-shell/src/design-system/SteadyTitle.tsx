// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useState } from "react"

export type SteadyTitleProps = {
  readonly className?: string
  readonly title: string
  /** What rearranges the row anyway (a window that opens or closes): only then may the title ask for a new width. */
  readonly row: string
}

/** A title with buttons beside it. A new title takes the width the old one had and is cut with dots, so the buttons keep their place. */
export function SteadyTitle({ className, title, row }: SteadyTitleProps) {
  const [kept, setKept] = useState({ row, title })
  if (kept.row !== row) setKept({ row, title })
  return <span className="steady-title" data-width-of={kept.row === row ? kept.title : title}><span className={className}>{title}</span></span>
}
