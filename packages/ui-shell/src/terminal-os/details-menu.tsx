// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useRef, useState, type ComponentProps } from "react"
import { useMenuKeys } from "./use-choice-menu.js"

/** Native disclosure markup with the same dismissal as the shell's other menus. */
export const DetailsMenu = memo(function DetailsMenu(props: ComponentProps<"details">) {
  const panel = useRef<HTMLDetailsElement>(null)
  const [open, setOpen] = useState(false)
  useMenuKeys(open ? panel.current : null, panel, () => { if (panel.current) panel.current.open = false; setOpen(false) })
  return <details {...props} ref={panel} onToggle={event => { setOpen(event.currentTarget.open); props.onToggle?.(event) }} />
})
