// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useRef, useState, type ReactNode } from "react"
import { PhoneSheet } from "../phone-sheet.js"
import { createPortal } from "react-dom"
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
  useFastTouchTap(panel, compact && open, 'button[role="menuitem"]:not(:disabled), button[role="menuitemradio"]:not(:disabled)', ".machines-menu, .agent-option-choices")
  return <>
    <button ref={trigger} type="button" className={placement ? "button-inverted" : "window-action"} data-run-on={placement ? "" : undefined} aria-label={label} data-row-actions={placement ? undefined : ""} aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen(value => !value)}>{placement ? "Run on…" : <Icon name="more-vertical"/>}</button>
    {open && trigger.current ? createPortal(<div ref={panel} className={`provider-menu machines-menu${placement ? " machines-placement" : ""}`} role="menu" aria-label={label} data-machine-picker={placement ? "" : undefined} data-machine-actions={placement ? undefined : ""}><PhoneSheet back={() => setOpen(false)} opener={trigger.current} deferFocus={compact} /><div className="agent-option-choices">{children(() => setOpen(false))}</div></div>, trigger.current.closest(".shell") ?? trigger.current.ownerDocument.body) : null}
  </>
})
