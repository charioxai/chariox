// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, type HTMLAttributes } from "react"

/** The body of a window whose data has never loaded: the Chariox icon centred, with a moving shine (still under reduced motion). No words. */
export const LoadingMark = memo(function LoadingMark(attributes: HTMLAttributes<HTMLDivElement>) {
  return <div className="loading-mark" data-loading-mark aria-hidden="true" {...attributes}><span className="loading-mark-icon" /></div>
})
