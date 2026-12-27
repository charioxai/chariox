// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A settings row that opens a short menu of choices, as the Dictation settings use it.
import { Fragment, useRef, useState, memo, type ReactElement, type RefObject } from "react"

import { ActionControl } from "./action-control.js"
import type { ShellUiActionName } from "./ui-actions/shell-ui-catalogue.js"
import { DictationMenu } from "./dictation-menu.js"
import { Icon } from "./icon.js"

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

/** `action` is the catalogue action that sets this row, when one does; a row no action sets stays unlabelled (lint counts it). */
export const ChoiceRow = memo(function ChoiceRow({ label, marker = label, value, options, disabled, change, buttonRef, note, detail, action, placeholder = "Choose a machine" }: { readonly marker?: string; readonly action?: ShellUiActionName; readonly note?: string; /** A quiet second line under the label. */ readonly detail?: string; /** What the row reads while its value is none of the choices. */ readonly placeholder?: string; readonly label: string; readonly value: string; readonly options: readonly { readonly value: string; readonly label: string; readonly disabled?: boolean }[]; readonly disabled: boolean; readonly change: (value: string) => void; readonly buttonRef?: RefObject<HTMLButtonElement | null> }) {
  const own = useRef<HTMLButtonElement | null>(null), trigger = buttonRef ?? own
  const [open, setOpen] = useState(false)
  const labelled = (button: ReactElement<{ readonly "data-ui-action"?: string }>) => action ? <ActionControl action={action}>{button}</ActionControl> : button
  const row = <button ref={trigger} type="button" className="inner-list-row nav-row nav-row-compact" {...marks[marker]} data-value={value} aria-label={label} aria-haspopup="menu" aria-expanded={open} disabled={disabled} onClick={() => setOpen(value => !value)}>
      {detail ? <span className="settings-app-identity"><span className="settings-kernel-name">{label}</span><small className="settings-app-meta">{detail}</small></span> : <span className="settings-kernel-name">{label}</span>}<span className="nav-row-count">{options.find(option => option.value === value)?.label ?? placeholder}{note ? ` (${note})` : ""}</span><span data-menu-anchor><Icon name="chevron" className="choice-row-chevron" /></span>
    </button>
  return <>
    {labelled(row)}
    {open && trigger.current ? <DictationMenu trigger={trigger.current} label={`${label} choices`} row close={() => setOpen(false)}>
      {options.map(option => <Fragment key={option.value}>{labelled(<button type="button" className={`nav-row nav-row-primary${option.value === value ? " active" : ""}`} role="menuitemradio" aria-checked={option.value === value} data-choice={option.value} disabled={option.disabled} onClick={() => { setOpen(false); trigger.current?.focus(); change(option.value) }}><span>{option.label}</span></button>)}</Fragment>)}
    </DictationMenu> : null}
  </>
})
