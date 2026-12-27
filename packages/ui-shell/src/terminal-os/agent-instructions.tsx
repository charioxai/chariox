// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1710: the lasting instructions of one agent, a row in its options and the editor that row opens.
import { memo, useId, useState } from "react"
import { SteadyLabel } from "../design-system/SteadyLabel.js"
import { agentInstructionsBytes, agentInstructionsMaxBytes, plainFailureText, type AgentInstructions, type AgentRef, type Navigator } from "@chariox/terminal-domain"
import { ActionControl } from "./action-control.js"
import { agentInstructionsStyles } from "./agent-instructions-styles.js"
import { useAgentInstructions } from "./data/use-agent-instructions.js"
import { useHeadStyle } from "./head-style.js"
import { Icon } from "./icon.js"
import { localTime } from "./local-time.js"
import { Overlay } from "./overlay.js"

const firstLine = (text: string) => text.split("\n", 1)[0]!

export const AgentInstructionsOption = memo(function AgentInstructionsOption({ navigator, target, onEdit, onEnter }: { readonly navigator: Navigator; readonly target: AgentRef; readonly onEdit: () => void; readonly onEnter: () => void }) {
  useHeadStyle("agent-instructions", agentInstructionsStyles)
  const instructions = useAgentInstructions(navigator, target)
  if (!instructions.available) return null
  const value = instructions.value ? firstLine(instructions.value.text) || "None" : instructions.failure ? "Not loaded" : null
  return <ActionControl action="agent.setting"><button type="button" role="menuitem" className="agent-option-row" data-agent-instructions aria-haspopup="dialog" aria-label={`Instructions: ${value ?? "Loading…"}`} onPointerEnter={onEnter} onFocus={onEnter} onClick={onEdit}>
    <span>Instructions</span><strong>{value === null ? <span className="agent-inline-pending" aria-hidden="true" /> : <span className="agent-instructions-value">{value}</span>}</strong><Icon name="chevron" />
  </button></ActionControl>
})

function lastChange({ text, changed }: AgentInstructions): string {
  if (!changed) return "Not set yet."
  const who = changed.by.kind === "person" ? "you" : changed.by.kind === "agent" ? changed.by.name : "an outside agent"
  return `${text ? "Changed" : "Removed"} by ${who} · ${localTime(changed.atMs)}`
}

const saveInstructionsLabels = ["Save", "Saving…"] as const

export const AgentInstructionsEditor = memo(function AgentInstructionsEditor({ navigator, target, name, host, onClose }: { readonly navigator: Navigator; readonly target: AgentRef; readonly name: string; readonly host?: HTMLElement; readonly onClose: () => void }) {
  const { available, value, save, failure: loadFailure, retry } = useAgentInstructions(navigator, target)
  useHeadStyle("agent-instructions", agentInstructionsStyles)
  const id = useId()
  // What the person typed; until then the stored text shows, also when the machine's answer arrives late.
  const [draft, setDraft] = useState<string | null>(null)
  const [saving, setSaving] = useState(false)
  const [failure, setFailure] = useState<string | null>(null)
  const text = draft ?? value?.text ?? ""
  const bytes = agentInstructionsBytes(text)
  const over = bytes - agentInstructionsMaxBytes
  const missing = value !== null ? null : !available ? "This machine is not connected; the text shows when it is." : loadFailure && `Not loaded: ${loadFailure}`
  const submit = async () => {
    if (saving || over > 0 || draft === null) return
    setSaving(true)
    setFailure(null)
    try {
      await save(draft)
      onClose()
    } catch (error) {
      setFailure(plainFailureText(error, "Not saved; try again."))
      setSaving(false)
    }
  }
  return (
    <Overlay label={`Instructions for ${name}`} className="app-popup agent-instructions-popup" layer="app-popup-layer agent-instructions-layer" {...(host ? { host } : {})} onClose={onClose}>
      <form className="app-popup-body" data-agent-instructions-editor onSubmit={event => { event.preventDefault(); void submit() }}>
        <label htmlFor={`${id}-text`}>Instructions for {name}</label>
        <textarea id={`${id}-text`} className="ui-textarea agent-instructions-text" data-autofocus rows={10} value={text} readOnly={value === null || saving} aria-describedby={`${id}-note ${id}-state`} aria-invalid={over > 0}
          placeholder={missing ? "" : value === null ? "Loading…" : "What this agent should always keep to"}
          onChange={event => { setDraft(event.target.value); setFailure(null) }} />
        <small id={`${id}-note`} className="agent-instructions-note">Applies from the next message and stays after a restart, a compaction or a change of provider. Wins over AGENTS.md and CLAUDE.md.</small>
        <small id={`${id}-state`} className="agent-instructions-state" role="status" data-failed={failure !== null || missing !== null || over > 0 || undefined}>
          <span>{failure ?? missing ?? (over > 0 ? `Too long: shorten it by ${over.toLocaleString("en-US")} bytes to save.` : value ? lastChange(value) : "")}</span>
          <span>{bytes.toLocaleString("en-US")} of {agentInstructionsMaxBytes.toLocaleString("en-US")} bytes</span>
        </small>
        <div className="dialog-actions">
          <button type="button" className="button-secondary" onClick={onClose}>Cancel</button>
          {available && missing ? <button type="button" className="button-inverted" data-agent-instructions-retry onClick={retry}>Try again</button> : <button type="submit" className="button-inverted agent-instructions-save" disabled={saving || over > 0 || draft === null || draft.trim() === value?.text}><SteadyLabel label={saving ? "Saving…" : "Save"} states={saveInstructionsLabels} /></button>}
        </div>
      </form>
    </Overlay>
  )
})
