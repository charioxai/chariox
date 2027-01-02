// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// An agent's settings as menu rows: the pane's options, a Room agent's menu, the Room contents flyout and the Prompt bar's collapsed menu
// draw them after a click, so they load with those menus and not with the first paint (agent-settings.tsx).
import { memo } from "react"
import { accessModeOf, backendExecutionModeLabel } from "@chariox/terminal-domain"
import { ActionControl } from "./action-control.js"
import { accessModeIcon, hasNamedProvider, settingLabels, settingValue, applicablePromptFields, type AgentMenuField, type AgentSettings, type ReportedSettings, type SettingField } from "./agent-settings.js"
import { Icon } from "./icon.js"
import { ProviderIcon } from "./provider-icon.js"
import { useCompact } from "./use-compact.js"
import "./press-styles.js"

const profileFields = ["provider", "account", "model", "effort", "mode", "permissions"] as const
const readOnlySettingFields = ["provider", "model", "effort", "mode", "permissions"] as const

/** `prompt` rows open on a click only; the pane's own options also open their choices when the pointer enters a row. */
export const AgentSettingRows = memo(function AgentSettingRows({ settings, prompt = false, menu = false, assistantMode = false }: { readonly settings: AgentSettings; readonly prompt?: boolean; readonly menu?: boolean; readonly assistantMode?: boolean }) {
  const compact = useCompact()
  if (!settings.config) return null
  const fields: readonly AgentMenuField[] = prompt
    ? applicablePromptFields(settings.config, settings.launch, settings.supportsServiceTier).filter(field => !assistantMode || field === "model" || field === "account")
    : profileFields
  const modeLabel = prompt && hasNamedProvider(settings.config.provider) ? backendExecutionModeLabel(settings.config.provider) : null
  return <>{fields.map(field => {
    const labelText = settings.label(field)
    const fieldMode = field === "model" ? modeLabel : null
    const ariaValue = labelText ? (fieldMode ? `${labelText} (${fieldMode})` : labelText) : "Loading…"
    return <ActionControl key={field} action="agent.setting"><button key={field} type="button" role={menu ? "menuitem" : undefined} className="agent-option-row" data-agent-config-field={field} {...(prompt ? { "data-prompt-config-field": field } : {})} aria-label={`${settingLabels[field]}: ${ariaValue}`} aria-haspopup="menu" aria-expanded={settings.open?.field === field}
      onPointerEnter={prompt || compact ? undefined : event => { if (event.pointerType !== "touch" && !event.currentTarget.closest("[data-phone-sheet]")) settings.show(field, event.currentTarget, false) }} onClick={event => settings.show(field, event.currentTarget, true, prompt && field === "model")}><span>{settingLabels[field]}</span><strong>{prompt && field === "model" && hasNamedProvider(settings.config!.provider) ? <ProviderIcon provider={settings.config!.provider} /> : null}{prompt && field === "account" ? <Icon name="agent" /> : null}{prompt && field === "effort" ? <Icon name={settings.config?.serviceTier && settings.config.serviceTier !== "standard" ? "bolt" : "sliders"} /> : null}{!prompt && field === "effort" && settings.config?.serviceTier && settings.config.serviceTier !== "standard" ? <Icon name="bolt" /> : null}{field === "permissions" && settings.config?.permission === "yolo" ? <Icon name="unlock" /> : null}{field === "access" ? <Icon name={accessModeIcon(accessModeOf(settings.config!.mode, settings.config!.permission))} /> : null}{labelText != null ? <span className="agent-option-value">{labelText}</span> : <span className="agent-inline-pending" aria-hidden="true" />}{fieldMode ? <small className="prompt-model-mode" data-execution-mode-badge>{fieldMode}</small> : null}</strong>{settings.afterTurn(field) ? <small className="agent-option-after-turn" data-after-turn={field}>applies after this turn</small> : null}<Icon name="chevron" /></button></ActionControl>
  })}</>
})

/** A sub-agent's settings in the same rows as a Room agent's, for reading only: the parent's limits bound them, so no row opens choices. A setting the kernel did not report has no row. */
export const ReadOnlySettingRows = memo(function ReadOnlySettingRows({ settings }: { readonly settings: ReportedSettings }) {
  const shown: SettingField[] = []
  for (let i = 0; i < readOnlySettingFields.length; i++) {
    const field = readOnlySettingFields[i]!
    if (field === "permissions" ? settings.permission !== undefined : field === "mode" || field === "effort" ? settings[field] !== undefined : true) {
      shown.push(field)
    }
  }
  return <>{shown.map(field => {
    const value = settingValue({ provider: settings.provider, model: settings.model, effort: settings.effort ?? "", mode: settings.mode ?? "build", permission: settings.permission ?? "yolo" }, field)
    return <div key={field} role="menuitem" aria-disabled="true" className="agent-option-row" data-agent-config-field={field} aria-label={`${settingLabels[field]}: ${value}`}>
      <span>{settingLabels[field]}</span><strong>{field === "permissions" && settings.permission === "yolo" ? <Icon name="unlock" /> : null}<span className="agent-option-value">{value}</span></strong></div>
  })}</>
})
