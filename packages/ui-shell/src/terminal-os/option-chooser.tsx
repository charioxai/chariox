// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { MenuChoice } from "../design-system/MenuChoice.js"
import { PhoneSheet } from "./phone-sheet.js"
// The prototype's anchored choice list; it stays outside the pane's layout.
import { memo, useRef, type ReactNode } from "react"
import { createPortal } from "react-dom"
import type { ProfileChoice } from "@chariox/terminal-domain"

import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import { submenuParents, useChoiceMenu } from "./use-choice-menu.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import "./press-styles.js"

export const OptionChooser = memo(function OptionChooser({ anchor, label, choices, selected, busy = false, renderLabel, onClose, onChoose, onPointerEnter, onPointerLeave, takeFocus = true }: { readonly anchor: HTMLElement; readonly label: string; readonly choices: readonly (ProfileChoice & { readonly unavailable?: string })[] | null; readonly selected: string; readonly busy?: boolean; readonly renderLabel?: (choice: ProfileChoice) => ReactNode; readonly onClose: () => void; readonly onChoose: (value: string) => void; readonly onPointerEnter?: () => void; readonly onPointerLeave?: (to: EventTarget | null) => void; readonly takeFocus?: boolean }) {
  const compact = useCompact()
  const current = choices?.find(choice => choice.value === selected) ?? choices?.find(choice => choice.label === selected)
  const panel = useRef<HTMLDivElement>(null)
  useChoiceMenu(anchor, panel, onClose, choices, anchor.closest(".room-window-settings-menu") ? "beside-bottom" : anchor.closest(submenuParents) ? "beside" : "auto", takeFocus)
  useFastTouchTap(panel, compact, ".agent-option-choice", ".provider-menu, .agent-option-choices")
  const host = (compact ? null : anchor.closest<HTMLElement>(".provider-menu:not([data-phone-sheet]), .session-flyout-panel:not([data-phone-sheet])")) ?? anchor.closest<HTMLElement>(".shell") ?? anchor.ownerDocument.body
  const carried = Boolean(anchor.closest(".carry-panel, [data-carried-options]"))
  return createPortal(<div ref={panel} data-carried-options={carried ? true : undefined} className="provider-menu agent-option-submenu" role="menu" tabIndex={-1} aria-label={label} onPointerEnter={onPointerEnter} onPointerLeave={onPointerLeave && (event => onPointerLeave(event.relatedTarget))}>
    <PhoneSheet back={onClose} opener={anchor} deferFocus={compact} />
    <div className="agent-option-choices">
      {choices?.length === 0 ? <span>No options available</span> : choices === null ? <span role="status" data-deferred-loading="true">Loading…</span> : choices.map(choice => <ActionControl key={choice.value} action="agent.setting"><MenuChoice data-value={choice.value} role="menuitemradio" aria-checked={choice === current} data-tooltip={choice.unavailable ?? choice.label} data-tooltip-overflow="span" className={`${choice === current ? " selected" : ""}`} disabled={busy || choice.unavailable !== undefined} onClick={() => { onChoose(choice.value); anchor.focus() }}>{choice.value === "yolo" && choice.label === "Full access" ? <Icon name="unlock" /> : null}<span className={renderLabel ? "agent-option-choice-label" : undefined}>{renderLabel ? renderLabel(choice) : choice.label}</span></MenuChoice></ActionControl>)}
    </div>
  </div>, host)
})
