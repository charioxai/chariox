// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1628: Settings > Apps on a machine that sends texts: whether agents may send them, with the same three choices as an App's actions.
import { memo } from "react"
import type { AppAgentSwitch } from "@chariox/kernel-client/kernel-types"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { agentSwitchOptions } from "./app-agent-rules-popup.js"
import { ChoiceRow } from "./choice-row.js"
import { useAgentTexts } from "./data/use-agent-texts.js"
import "./press-styles.js"

const says: Readonly<Record<AppAgentSwitch, string>> = {
  allow: "Agents send texts without asking. A number that may cost extra still asks you, and so does a locked phone.",
  ask: "You see each text and tap Send before it goes out. Contacts you set to auto-reply do not ask.",
  off: "Agents cannot send texts, and auto-reply is off too. You can always send them yourself.",
}

export const AgentTextsSetting = memo(function AgentTextsSetting({ navigator, kernelId }: { readonly navigator: Navigator; readonly kernelId: KernelId }) {
  const { value, setValue } = useAgentTexts(navigator, kernelId)
  if (value === null) return null
  return (
    <div data-agent-texts={kernelId}>
      <h3 className="settings-window-section">What agents may do with texts</h3>
      <div className="settings-kernels">
        <ChoiceRow label="Send texts" detail="Goes out to other people" value={value} options={agentSwitchOptions} disabled={false} change={next => { void setValue(next as AppAgentSwitch) }} />
      </div>
      <p className="settings-accounts-note">{says[value]}</p>
    </div>
  )
})
