// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useRef, useState, type ReactNode } from "react"
import { ActionButton } from "../../design-system/ActionButton.js"
import { ToolbarButton } from "../../design-system/ToolbarButton.js"
import { PhoneSheet } from "../phone-sheet.js"
import { createPortal } from "react-dom"
import { ActionControl } from "../action-control.js"
import { Icon } from "../icon.js"
import { useChoiceMenu } from "../use-choice-menu.js"
import { useCompact } from "../use-compact.js"
import { useFastTouchTap } from "../use-fast-touch-tap.js"

// The Vault row menu: portalled so a scrolling table cannot clip its choices.
export const MachineRowMenu = memo(function MachineRowMenu({label, children, placement = false}: {readonly placement?: boolean; readonly label: string; readonly children: (close: () => void) => ReactNode}) {
  const compact = useCompact()
  const trigger = useRef<HTMLButtonElement>(null), panel = useRef<HTMLDivElement>(null)
  const [open, setOpen] = useState(false)
  useChoiceMenu(open ? trigger.current : null, panel, () => setOpen(false), null, "auto", true, !placement)
  const sharedProps = {
    ref: trigger,
    "aria-haspopup": "menu" as const,
    "aria-expanded": open,
    onClick: () => setOpen(value => !value),
  }
  useFastTouchTap(panel, compact && open, 'button[role="menuitem"]:not(:disabled), button[role="menuitemradio"]:not(:disabled)', ".machines-menu, .agent-option-choices")
  return <>
    {placement
      ? <ActionControl action="machine.process"><ActionButton kind="inverted" {...sharedProps} data-run-on="" aria-label={label}>Run on…</ActionButton></ActionControl>
      : <ActionControl action="machine.action"><ToolbarButton className="window-action" {...sharedProps} data-row-actions="" label={label}><Icon name="more-vertical"/></ToolbarButton></ActionControl>}
    {open && trigger.current ? createPortal(<div ref={panel} className={`provider-menu machines-menu${placement ? " machines-placement" : ""}`} role="menu" aria-label={label} data-machine-picker={placement ? "" : undefined} data-machine-actions={placement ? undefined : ""}><PhoneSheet back={() => setOpen(false)} opener={trigger.current} deferFocus={compact} /><div className="agent-option-choices">{children(() => setOpen(false))}</div></div>, trigger.current.closest(".shell") ?? trigger.current.ownerDocument.body) : null}
  </>
})
