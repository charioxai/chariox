// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { ReactNode } from "react"

/** A setting line's name in a box one line high. Where fewer than about four of its letters fit, the style sheet moves it out of the
 * box and the button's icon stands alone, so no name is ever a stump and nothing is measured by script (prompt-bar-styles.ts). */
export const FitName = ({ children, className }: { readonly children: ReactNode; readonly className?: string }) =>
  <span className={className ? `prompt-fit ${className}` : "prompt-fit"}><span>{children}</span></span>
