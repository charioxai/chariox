// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo } from "react"
import { iconShapes } from "./icons.js"

/** React 19 writes `innerHTML` again whenever the `dangerouslySetInnerHTML` object is new, which replaces the shape under the pointer
 * between a press and its release and loses the click. One object per icon keeps the drawn nodes in place. */
const shapes = new Map<string, { readonly __html: string }>()
const shapeOf = (name: string) => {
  let shape = shapes.get(name)
  if (!shape) { shape = { __html: iconShapes[name] ?? "" }; shapes.set(name, shape) }
  return shape
}

/** The prototype's line icons, drawn by name; a name the shell has no icon for draws nothing, as an unresolved sprite reference did. */
export const Icon = memo(function Icon({ name, className = "" }: { readonly name: string; readonly className?: string }) {
  return <svg className={`icon icon-${name} ${className}`.trim()} viewBox="0 0 24 24" aria-hidden="true" dangerouslySetInnerHTML={shapeOf(name)} />
})
