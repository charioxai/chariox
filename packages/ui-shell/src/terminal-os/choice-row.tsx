// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A settings row that opens a short menu of choices, as the Dictation settings use it.
import { NavRowButton } from "../design-system/NavRowButton.js"
import { Fragment, useEffect, useRef, useState, memo, type ReactElement, type ReactNode, type RefObject } from "react"

import { ActionControl } from "./action-control.js"
import type { ShellUiActionName } from "./ui-actions/shell-ui-catalogue.js"
import { DictationMenu } from "./dictation-menu.js"
import { Icon } from "./icon.js"
import { loaderDelayMs } from "./programs/files/delayed-loading-mark.js"

/** Keeps fast Settings reads quiet at t=0 and reveals calm loading words only when a read stays slow. */
export function useSlowSetting(pending: boolean): boolean {
  const [slow, setSlow] = useState(false)
  useEffect(() => {
    if (!pending) { setSlow(false); return }
    const timer = setTimeout(() => setSlow(true), loaderDelayMs)
    return () => clearTimeout(timer)
  }, [pending])
  return pending && slow
}

/** The attributes a row's tests and drills find it by. */
const marks: Readonly<Record<string, Readonly<Record<string, string>>>> = {
  "Apply to": { "data-offload-scope": "" },
  "Wi-Fi": { "data-wifi-enabled": "" },
  Provider: { "data-call-agent-provider": "" },
  Model: { "data-call-agent-model": "" },
  Account: { "data-call-agent-account": "" },
  "Agent voice in calls": { "data-call-agent-voice": "" },
  "Voice in Talk": { "data-talk-voice": "" },
  "Prompt for": { "data-call-agent-prompt-target": "" },
  Dictation: { "data-dictation-service": "" },
  "Dictation languages": { "data-dictation-languages": "" },
  "Speech output": { "data-voice-service": "" },
  "Default remote jobs": { "data-offload-default-policy-choice": "" },
  "Machine acquisition": { "data-machine-acquisition-choice": "" },
  "Spending cap": { "data-offload-cap-choice": "" },
  "When an agent hits a usage limit": { "data-usage-limit-choice": "" },
  "Assistant tools": { "data-assistant-tool-loading-choice": "" },
  "Room agent tools": { "data-room-agent-tool-loading-choice": "" },
  "For every Room in this project": { "data-remote-job-policy": "project" },
  "Auto-lock": { "data-lock-auto-lock": "" },
  "Talk while locked": { "data-lock-talk-while-locked": "" },
}

export interface ChoiceRowNoteAction {
  readonly label: string
  readonly ariaLabel: string
  readonly dataAction?: string | undefined
  readonly onClick: () => void
}

/** `action` is the catalogue action that sets this row, when one does; a row no action sets stays unlabelled (lint counts it). */
export const ChoiceRow = memo(function ChoiceRow({ label, marker = label, value, options, disabled, pending = false, change, buttonRef, note, noteAction, detail, action, menuFooter, placeholder = "Choose a machine" }: { readonly marker?: string; readonly action?: ShellUiActionName; readonly note?: string; /** Optional right-side button sharing the row height without nesting inside the choice trigger. */ readonly noteAction?: ChoiceRowNoteAction | undefined; /** A quiet second line under the label. */ readonly detail?: string; /** What the row reads while its value is none of the choices. */ readonly placeholder?: string; /** True while the first read is still in flight: button waits without washing out the row background. */ readonly pending?: boolean; /** Extra note/action rendered inside the opened choice menu so nothing shifts below the closed row. */ readonly menuFooter?: (close: () => void) => ReactNode; readonly label: string; readonly value: string; readonly options: readonly { readonly value: string; readonly label: string; readonly disabled?: boolean }[]; readonly disabled: boolean; readonly change: (value: string) => void; readonly buttonRef?: RefObject<HTMLButtonElement | null> }) {
  const own = useRef<HTMLButtonElement | null>(null), trigger = buttonRef ?? own
  const [open, setOpen] = useState(false)
  const close = () => setOpen(false)
  const labelled = (button: ReactElement<{ readonly "data-ui-action"?: string }>) => action ? <ActionControl action={action}>{button}</ActionControl> : button
  const row = <NavRowButton ref={trigger} className={`inner-list-row nav-row-compact${noteAction ? " choice-row-main" : ""}`} {...marks[marker]} data-value={value} data-setting-loading={pending ? "true" : undefined} aria-label={label} aria-haspopup="menu" aria-expanded={open} disabled={disabled || pending} onClick={() => setOpen(value => !value)}>
      {detail ? <span className="settings-app-identity"><span className="settings-kernel-name">{label}</span><small className="settings-app-meta">{detail}</small></span> : <span className="settings-kernel-name">{label}</span>}<span className="nav-row-count">{options.find(option => option.value === value)?.label ?? placeholder}{note ? ` (${note})` : ""}</span><span data-menu-anchor><Icon name="chevron" className="choice-row-chevron" /></span>
    </NavRowButton>
  return <>
    {noteAction ? (
      <div className="choice-row-split" data-choice-row-split="">
        {labelled(row)}
        <NavRowButton
          className="inner-list-row nav-row-compact choice-row-note-action"
          data-action={noteAction.dataAction}
          aria-label={noteAction.ariaLabel}
          onClick={() => { setOpen(false); noteAction.onClick() }}
        >
          <span className="choice-row-note-action-label">{noteAction.label}</span>
        </NavRowButton>
      </div>
    ) : labelled(row)}
    {open && trigger.current ? <DictationMenu trigger={trigger.current} label={`${label} choices`} row close={close}>
      {options.map(option => <Fragment key={option.value}>{labelled(<NavRowButton className={`nav-row-primary${option.value === value ? " active" : ""}`} role="menuitemradio" aria-checked={option.value === value} data-choice={option.value} disabled={option.disabled} onClick={() => { setOpen(false); trigger.current?.focus(); change(option.value) }}><span>{option.label}</span></NavRowButton>)}</Fragment>)}
      {menuFooter?.(close)}
    </DictationMenu> : null}
  </>
})
