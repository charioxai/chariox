// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1769: what agents may do in one App. The App names its groups and says what they do to the world; the person decides.
import { ActionButton } from "../design-system/ActionButton.js"
import { memo } from "react"
import type { AppActionLabel, AppAgentException, AppAgentGroup, AppAgentSwitch } from "@chariox/kernel-client/kernel-types"
import type { AppInstallationRecord, KernelId, Navigator } from "@chariox/terminal-domain"
import { ChoiceRow } from "./choice-row.js"
import { useAppAgentRules } from "./data/use-app-agent-rules.js"
import { Overlay } from "./overlay.js"
import { CAMERA_APP_ID } from "./programs/open-camera.js"
import { useCompact } from "./use-compact.js"
import "./press-styles.js"

export const agentSwitchOptions: readonly { readonly value: AppAgentSwitch; readonly label: string }[] = [{ value: "allow", label: "Allow" }, { value: "ask", label: "Ask" }, { value: "off", label: "Off" }]
export const cameraAgentSwitchOptions: readonly { readonly value: AppAgentSwitch; readonly label: string }[] = [{ value: "allow", label: "Allow" }, { value: "off", label: "Off" }]
const facts: Readonly<Record<AppActionLabel, string>> = { private: "Private content", reaches_people: "Goes out to other people", spends: "Costs money", permanent: "Cannot be undone", security: "Accounts and access" }

/** What the App's row in the list says about its switches. */
export function agentGroupsSummary(groups: readonly AppAgentGroup[], appId?: string): string {
  const effective = (group: AppAgentGroup): AppAgentSwitch => (appId === CAMERA_APP_ID && group.value === "ask" ? "off" : group.value)
  const count = (value: AppAgentSwitch) => groups.filter(group => effective(group) === value).length
  const asks = count("ask"), off = count("off")
  return [asks > 0 ? `Asks for ${asks}` : "", off > 0 ? `${off} off` : ""].filter(Boolean).join(" · ") || "All allowed"
}

const exceptionText = (exception: AppAgentException) => {
  const named = Object.values(exception.scope ?? {}).filter(value => value !== null)
  return `${exception.agent_name || "Removed agent"}: always${named.length > 0 ? ` for ${named.join(", ")}` : ""}`
}

export const AppAgentRulesPopup = memo(function AppAgentRulesPopup({ navigator, kernelId, app, name, onClose }: {
  readonly navigator: Navigator
  readonly kernelId: KernelId
  readonly app: AppInstallationRecord
  readonly name: string
  readonly onClose: () => void
}) {
  const compact = useCompact()
  const { exceptions, setSwitch, endException } = useAppAgentRules(navigator, kernelId, app.installationId)
  const title = `What agents may do in ${name}`
  return (
    <Overlay label={title} className="app-popup work-editor-popup short-sheet" layer="app-popup-layer" deferFocus={compact ? "after-transition" : false} onClose={onClose}>
      <div className="app-popup-body" data-app-agent-rules={app.installationId}>
        <h3 className="settings-window-section">{title}</h3>
        <p className="settings-accounts-note">Applies to every agent. You can always do everything yourself. This is for {name} only, not for a website where the agent is signed in.</p>
        <div className="settings-kernels">
          {app.agentGroups.map(group => {
            const options = app.appId === CAMERA_APP_ID ? cameraAgentSwitchOptions : agentSwitchOptions
            const value = app.appId === CAMERA_APP_ID && group.value === "ask" ? "off" : group.value
            return (
            <div key={group.id} data-agent-group={group.id}>
              <ChoiceRow label={group.name} detail={(group.labels ?? []).map(label => facts[label]).join(" · ")} value={value} options={options} disabled={false} change={next => { void setSwitch(group.id, next as AppAgentSwitch) }} />
              {exceptions.filter(exception => exception.group === group.id).map(exception => (
                <div key={exception.exception_id} className="status-row settings-kernel settings-kernel-management-row settings-app-row" data-agent-exception={exception.exception_id}>
                  <span className="settings-app-identity">
                    <span className="settings-kernel-name">{exceptionText(exception)}</span>
                    <small className="settings-app-meta">{exception.uses === 1 ? "Used once" : exception.uses > 1 ? `Used ${exception.uses} times` : "Not used yet"}</small>
                  </span>
                  <ActionButton kind="secondary" className="settings-app-action" data-action="end-agent-exception" aria-label={`Remove ${exceptionText(exception)}`} onClick={() => { void endException(exception.exception_id) }}>Remove</ActionButton>
                </div>
              ))}
            </div>
            )
          })}
        </div>
      </div>
    </Overlay>
  )
})
