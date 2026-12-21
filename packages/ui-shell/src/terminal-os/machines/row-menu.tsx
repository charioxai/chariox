// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useRef, useState, type ReactNode } from "react"
import { PhoneSheet } from "../phone-sheet.js"
import { createPortal } from "react-dom"
import { Icon } from "../icon.js"
import { useChoiceMenu } from "../use-choice-menu.js"

// The Vault row menu: portalled so a scrolling table cannot clip its choices.
export function MachineRowMenu({label, children, placement = false}: {readonly placement?: boolean; readonly label: string; readonly children: (close: () => void) => ReactNode}) {
  const trigger = useRef<HTMLButtonElement>(null), panel = useRef<HTMLDivElement>(null)
  const [open, setOpen] = useState(false)
  useChoiceMenu(open ? trigger.current : null, panel, () => setOpen(false), null, "auto", true, !placement)
  return <>
    <button ref={trigger} type="button" className={placement ? "button-inverted" : "window-action"} data-run-on={placement ? "" : undefined} aria-label={label} data-row-actions={placement ? undefined : ""} aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen(value => !value)}>{placement ? "Run on…" : <Icon name="more-vertical"/>}</button>
    {open && trigger.current ? createPortal(<div ref={panel} className={`provider-menu machines-menu${placement ? " machines-placement" : ""}`} role="menu" aria-label={label} data-machine-picker={placement ? "" : undefined} data-machine-actions={placement ? undefined : ""}><PhoneSheet back={() => setOpen(false)} opener={trigger.current} /><div className="agent-option-choices">{children(() => setOpen(false))}</div></div>, trigger.current.closest(".shell") ?? trigger.current.ownerDocument.body) : null}
  </>
}
