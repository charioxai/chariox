// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Incoming-SMS rules editor (row 1039): default rule (off | ask_me | auto_reply + instruction),
// optional per-contact E.164 rules, and optional default agent selection.
import { memo, useState } from "react"
import { ChoiceRow } from "../../choice-row.js"
import { formatDialNumber } from "@chariox/terminal-domain/phone"
import type {
  MessagesRules,
  SmsAutoReplyMode,
  SmsContactRule,
} from "@chariox/terminal-domain"

export interface AgentChoice {
  readonly sessionId: string
  readonly agentId: string
  readonly label: string
}

export interface MessagesRulesPanelProps {
  readonly rules: MessagesRules
  readonly agents: readonly AgentChoice[]
  readonly busy: boolean
  readonly onSave: (rules: MessagesRules) => Promise<boolean>
  readonly onBack: () => void
}

const MODE_LABELS: Readonly<Record<SmsAutoReplyMode, string>> = {
  off: "Off",
  ask_me: "Ask before sending",
  auto_reply: "Auto-reply",
}

const modes = (["off", "ask_me", "auto_reply"] as const).map(value => ({ value, label: MODE_LABELS[value] }))

export const MessagesRulesPanel = memo(function MessagesRulesPanel({
  rules,
  agents,
  busy,
  onSave,
  onBack,
}: MessagesRulesPanelProps) {
  const [defaultMode, setDefaultMode] = useState<SmsAutoReplyMode>(rules.default_rule.mode)
  const [defaultInstruction, setDefaultInstruction] = useState(rules.default_rule.instruction)
  const [contactRules, setContactRules] = useState<readonly SmsContactRule[]>(rules.contact_rules)
  const [agentValue, setAgentValue] = useState<string>(
    rules.default_agent ? `${rules.default_agent.session_id}:${rules.default_agent.agent_id}` : "",
  )
  const [newPeer, setNewPeer] = useState("")
  const [newMode, setNewMode] = useState<SmsAutoReplyMode>("auto_reply")
  const [newInstruction, setNewInstruction] = useState("")
  const [savedNotice, setSavedNotice] = useState(false)

  const addContactRule = () => {
    const peer = newPeer.trim()
    if (!peer) return
    setContactRules(prev => [
      ...prev.filter(r => r.peer !== peer),
      { peer, mode: newMode, instruction: newInstruction.trim() },
    ])
    setNewPeer("")
    setNewInstruction("")
    setSavedNotice(false)
  }

  const removeContactRule = (peer: string) => {
    setContactRules(prev => prev.filter(r => r.peer !== peer))
    setSavedNotice(false)
  }

  const selected = agents.find(a => `${a.sessionId}:${a.agentId}` === agentValue)
  const missingAgent = !selected && (defaultMode !== "off" || contactRules.some(rule => rule.mode !== "off"))
  const handleSave = async () => {
    setSavedNotice(false)
    const saved = await onSave({
      default_rule: { mode: defaultMode, instruction: defaultInstruction.trim() },
      contact_rules: contactRules,
      default_agent: selected ? { session_id: selected.sessionId, agent_id: selected.agentId } : null,
    })
    setSavedNotice(saved)
  }

  return (
    <div className="messages-main" data-messages-rules>
      <div className="messages-thread-header">
        <button type="button" className="messages-btn" data-action="messages-rules-back" onClick={onBack}>
          Back
        </button>
        <div className="messages-thread-title-group">
          <h3 className="messages-thread-title">Incoming text rules</h3>
        </div>
        <button
          type="button"
          className="messages-btn messages-btn-primary"
          data-action="messages-rules-save"
          disabled={busy || missingAgent}
          onClick={() => { void handleSave() }}
        >
          Save
        </button>
      </div>

      <div className="messages-panel">
        <div className="messages-thread-sub">Choose how your agent handles new incoming texts</div>
        <div className="messages-rule-card">
          <ChoiceRow label="Default reply" options={modes} value={defaultMode} disabled={busy}
            change={mode => { setDefaultMode(mode as SmsAutoReplyMode); setSavedNotice(false) }} />

          <div className="messages-field">
            <label className="messages-label" htmlFor="messages-default-instruction">Instruction for your agent</label>
            <textarea
              id="messages-default-instruction"
              data-messages-default-instruction
              className="messages-input"
              rows={3}
              placeholder="e.g., Say I'm driving and will call back soon"
              value={defaultInstruction}
              onChange={e => { setDefaultInstruction(e.target.value); setSavedNotice(false) }}
            />
          </div>

          <div className="messages-field">
            <ChoiceRow label="Reply agent" placeholder="Choose an agent" value={agentValue} disabled={busy}
              options={[{ value: "", label: "Choose an agent" }, ...agents.map(a => ({ value: `${a.sessionId}:${a.agentId}`, label: a.label }))]}
              change={value => { setAgentValue(value); setSavedNotice(false) }} />
            {missingAgent && <div role="status">Choose an agent to enable replies.</div>}
          </div>
        </div>

        <div className="messages-rule-card">
          <div className="messages-label">Per-contact rules</div>
          {contactRules.length === 0 ? (
            <div className="messages-thread-sub">No per-contact overrides yet.</div>
          ) : (
            contactRules.map(rule => (
              <div key={rule.peer} className="messages-rule-row" data-contact-rule={rule.peer}>
                <div>
                  <strong>{formatDialNumber(rule.peer)}</strong> · {MODE_LABELS[rule.mode]}
                  {rule.instruction ? <div className="messages-thread-sub">{rule.instruction}</div> : null}
                </div>
                <button
                  type="button"
                  className="messages-btn messages-btn-danger"
                  data-action="messages-rule-remove"
                  onClick={() => removeContactRule(rule.peer)}
                >
                  Remove
                </button>
              </div>
            ))
          )}

          <div className="messages-field">
            <input
              type="tel"
              className="messages-input"
              data-messages-contact-rule-peer
              placeholder="Phone number"
              value={newPeer}
              onChange={e => setNewPeer(e.target.value)}
            />
            <ChoiceRow label="For this contact" options={modes} value={newMode} disabled={busy}
              change={mode => setNewMode(mode as SmsAutoReplyMode)} />
            <input
              type="text"
              className="messages-input"
              data-messages-contact-rule-instruction
              placeholder="Instruction for this contact"
              value={newInstruction}
              onChange={e => setNewInstruction(e.target.value)}
            />
            <button
              type="button"
              className="messages-btn"
              data-action="messages-rule-add"
              disabled={!newPeer.trim()}
              onClick={addContactRule}
            >
              Add contact rule
            </button>
          </div>
        </div>

        {savedNotice ? <div className="messages-thread-sub" role="status" data-messages-rules-saved>Rules saved.</div> : null}
      </div>
    </div>
  )
})
