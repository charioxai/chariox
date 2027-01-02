// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { MenuChoice } from "../../design-system/MenuChoice.js"
import { ToolbarButton } from "../../design-system/ToolbarButton.js"
import { PhoneSheet } from "../phone-sheet.js"
// The one "..." (or Add) menu of the Skills window: the shell's choice menu, opened by a button, with the Vault row menu's look.
import { memo, useRef, useState, type ReactNode } from "react"
import { createPortal } from "react-dom"

import { ActionControl } from "../action-control.js"
import { Icon } from "../icon.js"
import { useChoiceMenu } from "../use-choice-menu.js"
import { useCompact } from "../use-compact.js"
import { useFastTouchTap } from "../use-fast-touch-tap.js"

export interface MenuItem {
  readonly label: string
  readonly choose: () => void
  readonly danger?: boolean
}

/** Items in groups: a rule separates one group from the next. */
export const ActionMenu = memo(function ActionMenu({ label, groups, disabled = false, className = "window-action", children = <Icon name="more-vertical" /> }: { readonly label: string; readonly groups: readonly (readonly MenuItem[])[]; readonly disabled?: boolean; readonly className?: string; readonly children?: ReactNode }) {
  const compact = useCompact()
  const trigger = useRef<HTMLButtonElement>(null), panel = useRef<HTMLDivElement>(null)
  const [open, setOpen] = useState(false)
  useChoiceMenu(open ? trigger.current : null, panel, () => setOpen(false), null, "auto", true, true)
  useFastTouchTap(panel, compact && open, 'button[role="menuitem"]:not(:disabled)', ".skills-menu, .agent-option-choices")
  const shown = groups.filter(group => group.length > 0)
  return <>
    <ActionControl action="skills.manage"><ToolbarButton ref={trigger} className={className} label={label} aria-haspopup="menu" aria-expanded={open} disabled={disabled} onClick={() => setOpen(value => !value)}>{children}</ToolbarButton></ActionControl>
    {open && trigger.current ? createPortal(<div ref={panel} className="provider-menu skills-menu" role="menu" aria-label={label}>
      <PhoneSheet back={() => setOpen(false)} opener={trigger.current} deferFocus={compact} />
      {shown.map((group, index) => <div key={index} className="agent-option-choices" role="group">
        {group.map(item => <ActionControl key={item.label} action="skills.manage"><MenuChoice role="menuitem" className={`${item.danger ? " skills-danger" : ""}`} onClick={() => { setOpen(false); item.choose() }}>{item.label}</MenuChoice></ActionControl>)}
      </div>)}
    </div>, trigger.current.closest(".shell") ?? trigger.current.ownerDocument.body) : null}
  </>
})
