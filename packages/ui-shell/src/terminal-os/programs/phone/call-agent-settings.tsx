// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useEffect, useRef, useState, type ReactNode } from "react"
import { useHeadStyle, warmHeadStyle } from "../../head-style.js"
import {
  validateCallAgentPromptAdditions,
  type CallAgentConfig,
  type KernelId,
  type Navigator,
} from "@chariox/terminal-domain"
import { runtimeCardCopy } from "@chariox/kernel-client/runtime-card-copy"
import { ChoiceRow } from "../../choice-row.js"
import { formatEnUsInteger } from "../../locale-format.js"
import { scrollIntoContainer } from "../../scroll-in-container.js"
import {
  useCallAgentSettings,
  type CallAgentOption,
  type CallAgentSettingsModel,
} from "../../data/use-call-agent-settings.js"
import { CallVoiceRow } from "./call-voice-row.js"

const callAgentSettingsStyles = `
.terminal-os .call-agent-settings-header { display: grid; gap: calc(var(--density-pad-block) * 0.75); }
.terminal-os .call-agent-settings-heading { margin: 0; font-weight: 600; color: var(--muted); }
.terminal-os .call-agent-settings-note { margin: 0; color: var(--muted); }
.terminal-os .call-agent-settings-status { margin: 0; color: var(--danger); }
.terminal-os .call-agent-prompt-section { display: grid; gap: var(--density-gap); padding-top: var(--density-gap); border-top: var(--rule); }
.terminal-os .call-agent-default-prompt { border: var(--rule); border-color: color-mix(in srgb, var(--ink) 16%, transparent); border-radius: var(--density-radius); background: color-mix(in srgb, var(--panel) 72%, transparent); padding: var(--density-pad-block) var(--density-pad-inline); }
.terminal-os .call-agent-default-prompt-summary { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: var(--density-pad-block); cursor: var(--cursor-pointer); list-style: none; font-weight: 500; color: var(--ink); min-height: calc(var(--px) * 32); }
.terminal-os .call-agent-default-prompt-summary::-webkit-details-marker { display: none; }
.terminal-os .call-agent-default-prompt-badges { display: inline-flex; align-items: center; gap: calc(var(--px) * 6); }
.terminal-os .call-agent-prompt-badge { display: inline-flex; align-items: center; padding: calc(var(--px) * 2) calc(var(--px) * 8); border: var(--rule); border-color: color-mix(in srgb, var(--ink) 16%, transparent); border-radius: calc(var(--px) * 999); background: color-mix(in srgb, var(--ink) 8%, transparent); color: var(--muted); font-variant-numeric: tabular-nums; }
.terminal-os .call-agent-default-prompt-body { display: grid; gap: var(--density-pad-block); margin-top: var(--density-pad-block); padding-top: var(--density-pad-block); border-top: var(--rule); border-color: color-mix(in srgb, var(--ink) 12%, transparent); }
.terminal-os .call-agent-default-prompt-text { margin: 0; color: var(--ink); line-height: 1.45; white-space: pre-wrap; overflow-wrap: anywhere; }
.terminal-os .call-agent-prompt-editor { display: grid; gap: calc(var(--density-pad-block) * 0.75); }
.terminal-os .call-agent-prompt-editor-head { display: flex; align-items: center; justify-content: space-between; gap: var(--density-pad-block); }
.terminal-os .call-agent-prompt-label { font-weight: 500; color: var(--ink); }
.terminal-os .call-agent-prompt-count { color: var(--muted); font-variant-numeric: tabular-nums; }
.terminal-os .call-agent-prompt-count[data-over-limit="true"] { color: var(--danger); font-weight: 600; }
.terminal-os .call-agent-prompt-textarea { width: 100%; box-sizing: border-box; min-height: calc(var(--px) * 96); padding: var(--density-pad-block) var(--density-pad-inline); border: var(--rule); border-color: color-mix(in srgb, var(--ink) 16%, transparent); border-radius: var(--density-radius); background: color-mix(in srgb, var(--paper) 84%, transparent); color: var(--ink); font: inherit; line-height: 1.45; resize: vertical; }
.terminal-os .call-agent-prompt-textarea::placeholder { color: var(--muted); }
.terminal-os .call-agent-prompt-textarea:focus-visible { outline: calc(var(--px) * 2) solid var(--pane-focus-border); outline-offset: var(--px); }
.terminal-os .call-agent-prompt-textarea:disabled { opacity: 0.6; }
.terminal-os .call-agent-prompt-actions { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: var(--density-pad-block); }
@media (max-width: 700px) { .terminal-os .call-agent-default-prompt-summary { min-height: var(--touch-target); } }
`
warmHeadStyle("phone-call-agent-settings", callAgentSettingsStyles)

function withCurrentOption(
  options: readonly { readonly id: string; readonly label: string }[],
  currentId: string | null | undefined,
  missingLabel?: string,
): readonly { readonly id: string; readonly label: string }[] {
  if (!currentId || options.some(option => option.id === currentId)) return options
  return [{ id: currentId, label: missingLabel ?? currentId }, ...options]
}

export const CallAgentSettingsView = memo(function CallAgentSettingsView({
  model,
  machineName,
  openVault,
  focus = false,
  voiceRow,
}: {
  readonly model: CallAgentSettingsModel
  readonly machineName?: string | null | undefined
  /** Opens this machine's Vault ready to unlock; none when the machine cannot be found. */
  readonly openVault?: (() => void) | undefined
  /** Opened from a call whose agent needs a setting here: the page starts at the call agent. */
  readonly focus?: boolean | undefined
  readonly voiceRow?: ReactNode
}) {
  // Undefined follows the phone's saved choice. Null is an unsaved choice of Off.
  useHeadStyle("phone-call-agent-settings", callAgentSettingsStyles)
  const [draft, setDraft] = useState<CallAgentConfig | null>()
  const [promptTarget, setPromptTarget] = useState<string>("")
  const [defaultPromptDraft, setDefaultPromptDraft] = useState<string | undefined>()
  const [agentPromptDrafts, setAgentPromptDrafts] = useState<Readonly<Record<string, string>>>({})
  const section = useRef<HTMLElement>(null)
  useEffect(() => {
    if (!focus || !model.voiceCapable) return
    const host = section.current
    if (!host || host.ownerDocument.visibilityState === "hidden" || host.closest("[hidden], [aria-hidden='true'], [data-phone-off-desk='true'], [data-phone-retained-hidden='true']")) return
    scrollIntoContainer(host, { block: "start" })
    host.querySelector<HTMLElement>("button")?.focus({ preventScroll: true })
  }, [focus, model.voiceCapable])
  if (!model.voiceCapable) return null

  const selection = draft === undefined ? model.callAgent : draft
  const currentProvider = selection?.provider ?? ""
  const currentModel = selection?.model ?? ""
  const currentAccount = selection?.account_id ?? ""

  const providerOptions = withCurrentOption(model.providers, currentProvider)
  const missingModels = providerOptions.filter(option => !model.modelsFor(option.id).some(item => item.id.trim()))
  const modelOptions = withCurrentOption(model.modelsFor(currentProvider), currentModel)
  const accountOptions = withCurrentOption(model.accountsFor(currentProvider), currentAccount, "Saved account")

  const savedAgentAdditions = model.agentPromptAdditions ?? {}
  const agentPromptTargets = model.agentPromptTargets ?? []
  const savedDefaultAdditions = model.callAgent?.system_prompt_additions ?? ""
  const activeSavedAdditions = promptTarget === "" ? savedDefaultAdditions : (savedAgentAdditions[promptTarget] ?? "")
  const activeAdditionsText = promptTarget === ""
    ? (defaultPromptDraft ?? savedDefaultAdditions)
    : (agentPromptDrafts[promptTarget] ?? savedAgentAdditions[promptTarget] ?? "")

  const activeValidation = validateCallAgentPromptAdditions(activeAdditionsText)
  const defaultValidation = validateCallAgentPromptAdditions(defaultPromptDraft ?? savedDefaultAdditions)
  const agentDraftEntries = Object.entries(agentPromptDrafts)
  const anyAgentValidationError = agentDraftEntries
    .map(([, text]) => validateCallAgentPromptAdditions(text))
    .find(result => !result.ok)

  const defaultAdditionsChanged = defaultPromptDraft !== undefined
    && (defaultValidation.ok ? (defaultValidation.value ?? "") : defaultPromptDraft) !== savedDefaultAdditions
  const agentAdditionsChanged = agentDraftEntries.some(([agentId, text]) => {
    const res = validateCallAgentPromptAdditions(text)
    const normalized = res.ok ? (res.value ?? "") : text
    return normalized !== (savedAgentAdditions[agentId] ?? "")
  })
  const hasUnsavedPromptChanges = defaultAdditionsChanged || agentAdditionsChanged
  const hasUnsavedChanges = draft !== undefined || hasUnsavedPromptChanges
  const promptValidationError = !activeValidation.ok
    ? activeValidation.error
    : (!defaultValidation.ok ? defaultValidation.error : (anyAgentValidationError && !anyAgentValidationError.ok ? anyAgentValidationError.error : null))

  const edit = (next: CallAgentConfig | null | undefined) => {
    model.clearError()
    setDraft(next)
  }

  const cancelAll = () => {
    model.clearError()
    setDraft(undefined)
    setDefaultPromptDraft(undefined)
    setAgentPromptDrafts({})
  }

  const handleProviderChange = (provider: string) => {
    if (provider === currentProvider) return
    if (!provider) return edit(null)
    const first = model.modelsFor(provider).find(item => item.id.trim())
    if (first) {
      const preservedAdditions = selection?.system_prompt_additions
      edit({
        provider,
        model: first.id,
        account_id: null,
        ...(preservedAdditions ? { system_prompt_additions: preservedAdditions } : {}),
      })
    }
  }

  const editAdditions = (value: string) => {
    model.clearError()
    if (promptTarget === "") {
      setDefaultPromptDraft(value)
    } else {
      setAgentPromptDrafts(previous => ({ ...previous, [promptTarget]: value }))
    }
  }

  const save = async () => {
    if (!hasUnsavedChanges || promptValidationError) return
    if (selection && !selection.model.trim()) return

    let nextCallAgent: CallAgentConfig | null = selection
    if (nextCallAgent && defaultPromptDraft !== undefined && defaultValidation.ok) {
      const { system_prompt_additions: _old, ...rest } = nextCallAgent
      nextCallAgent = defaultValidation.value
        ? { ...rest, system_prompt_additions: defaultValidation.value }
        : rest
    }

    let nextAgentMap: Readonly<Record<string, string>> | undefined
    if (agentAdditionsChanged) {
      const merged: Record<string, string> = { ...savedAgentAdditions }
      for (const [agentId, text] of agentDraftEntries) {
        const res = validateCallAgentPromptAdditions(text)
        if (!res.ok) return
        if (res.value) merged[agentId] = res.value
        else delete merged[agentId]
      }
      nextAgentMap = merged
    }

    const saved = nextAgentMap !== undefined
      ? await model.save(nextCallAgent, nextAgentMap)
      : await model.save(nextCallAgent)
    if (saved) {
      setDraft(undefined)
      setDefaultPromptDraft(undefined)
      setAgentPromptDrafts({})
    }
  }

  const availability = draft === undefined ? model.availability : null
  // The phone reports setup as a temporary unavailable state on the same feed as failures.
  const reason = availability?.state === "unavailable" ? availability.reason : null
  const preparing = reason === runtimeCardCopy.incoming_call.agent_start_progress
  const failed = reason !== null && !preparing
  // The phone names the step that stopped the agent in registered words; match them exactly.
  const needsVault = reason === runtimeCardCopy.vault_unlock.phone_start_locked
  const removed = /^(Your|The call) agent was removed\./.test(reason ?? "")
  const description = preparing ? "Getting ready…" : removed ? "Your agent was removed."
    : failed ? reason.replace(/\bkernel\b/gi, "phone")
    : availability?.state === "busy" ? "Busy" : "Ready"

  const showPromptSection = Boolean(
    model.defaultSystemPrompt
    || selection
    || Object.keys(savedAgentAdditions).length > 0
    || agentPromptTargets.length > 0,
  )
  const activeTargetLabel = promptTarget === ""
    ? null
    : (agentPromptTargets.find(option => option.id === promptTarget)?.label ?? promptTarget)
  const canEditActiveAdditions = !model.busy && (promptTarget !== "" || selection !== null)
  const canResetActiveAdditions = canEditActiveAdditions && (activeAdditionsText.length > 0 || activeSavedAdditions.length > 0)

  return (
    <section ref={section} className="settings-window" data-call-agent-settings aria-label="Call agent">
      {machineName ? (
        <h3 className="settings-window-section" data-call-agent-machine-heading>{machineName}</h3>
      ) : null}
      <div className="call-agent-settings-header">
        <h4 className="call-agent-settings-heading" data-call-agent-heading>Call agent</h4>
        <p className="call-agent-settings-note" data-call-agent-hint>Only this agent answers and places calls on this phone.</p>
      </div>
      <ChoiceRow
        label="Provider"
        value={currentProvider}
        disabled={model.busy}
        options={[{ value: "", label: "Off" }, ...providerOptions.map(option => ({
          value: option.id, label: option.label, disabled: missingModels.includes(option),
        }))]}
        change={handleProviderChange}
      />
      <ChoiceRow
        label="Model"
        value={currentModel}
        disabled={model.busy || !currentProvider || modelOptions.length === 0}
        options={modelOptions.length ? modelOptions.map(({ id, label }) => ({ value: id, label })) : [{ value: "", label: "Default" }]}
        change={value => selection && value !== currentModel && edit({ ...selection, model: value })}
      />
      <ChoiceRow
        label="Account"
        value={currentAccount}
        disabled={model.busy || !currentProvider}
        options={[{ value: "", label: "Default" }, ...accountOptions.map(({ id, label }) => ({ value: id, label }))]}
        change={value => selection && value !== currentAccount && edit({ ...selection, account_id: value || null })}
      />

      {missingModels.length > 0 ? (
        <p className="call-agent-settings-note">No models available for {missingModels.map(option => option.label).join(", ")}.</p>
      ) : null}

      {voiceRow}

      {showPromptSection ? (
        <div className="call-agent-prompt-section" data-call-agent-prompt-section>
          <div className="call-agent-settings-header">
            <h4 className="call-agent-settings-heading">System prompt</h4>
            <p className="call-agent-settings-note">Chariox applies its default safety rules first, then adds your instructions at call start.</p>
          </div>
          {model.defaultSystemPrompt ? (
            <details className="call-agent-default-prompt" data-call-agent-default-prompt open>
              <summary className="call-agent-default-prompt-summary">
                <span>Chariox default prompt</span>
                <span className="call-agent-default-prompt-badges">
                  <span className="call-agent-prompt-badge" data-call-agent-prompt-version>{model.defaultSystemPrompt.version}</span>
                  <span className="call-agent-prompt-badge">Read-only</span>
                </span>
              </summary>
              <div className="call-agent-default-prompt-body">
                <p className="call-agent-default-prompt-text" data-call-agent-default-prompt-text>{model.defaultSystemPrompt.prompt}</p>
                <p className="call-agent-settings-note">Versioned with Chariox. Always included before your additions.</p>
              </div>
            </details>
          ) : null}

          {agentPromptTargets.length > 0 ? (
            <ChoiceRow
              label="Prompt for"
              value={promptTarget}
              disabled={model.busy}
              options={[
                { value: "", label: "Default call agent" },
                ...agentPromptTargets.map(option => ({ value: option.id, label: option.label })),
              ]}
              change={value => {
                model.clearError()
                setPromptTarget(value)
              }}
            />
          ) : null}

          <div className="call-agent-prompt-editor">
            <div className="call-agent-prompt-editor-head">
              <label className="call-agent-prompt-label" htmlFor="call-agent-prompt-additions">
                {activeTargetLabel ? `Additions for ${activeTargetLabel}` : "Your additions"}
              </label>
              <span
                className="call-agent-prompt-count"
                data-call-agent-prompt-count
                data-over-limit={activeValidation.chars > activeValidation.maxChars ? "true" : undefined}
              >
                {formatEnUsInteger(activeValidation.chars)} / {formatEnUsInteger(activeValidation.maxChars)}
              </span>
            </div>
            <textarea
              id="call-agent-prompt-additions"
              className="call-agent-prompt-textarea"
              data-call-agent-prompt-additions
              rows={4}
              disabled={!canEditActiveAdditions}
              placeholder={activeTargetLabel
                ? `Optional instructions only for ${activeTargetLabel} (leave empty to use the default call agent additions)…`
                : "Optional preferences like language, tone, or how to greet callers…"}
              value={activeAdditionsText}
              onChange={event => editAdditions(event.currentTarget.value)}
            />
            {promptTarget === "" && selection === null ? (
              <p className="call-agent-settings-note">Choose a call agent provider above to save default call prompt additions.</p>
            ) : null}
            {promptValidationError ? (
              <p className="call-agent-settings-status" role="alert" data-call-agent-prompt-validation>{promptValidationError}</p>
            ) : null}
            {canResetActiveAdditions ? (
              <div className="call-agent-prompt-actions">
                <button
                  type="button"
                  className="button-secondary"
                  disabled={model.busy}
                  data-action="reset-call-agent-prompt"
                  onClick={() => editAdditions("")}
                >
                  Reset to default
                </button>
              </div>
            ) : null}
          </div>
        </div>
      ) : null}

      {hasUnsavedChanges ? (
        <div className="status-row">
          <button type="button" className="button-secondary" disabled={model.busy} data-action="cancel-call-agent" onClick={cancelAll}>Cancel</button>
          <button
            type="button"
            className="button-inverted"
            disabled={model.busy || Boolean(promptValidationError) || (selection !== null && !selection.model.trim())}
            data-action="save-call-agent"
            onClick={() => void save()}
          >
            Save
          </button>
        </div>
      ) : null}
      {availability ? (
        <div className="status-row" role="status" data-call-agent-availability>
          {preparing && <span className="agent-dot working" aria-hidden="true" />}
          <span className={failed ? "call-agent-settings-status" : "call-agent-settings-note"}>{description}</span>
        </div>
      ) : null}
      {needsVault && openVault ? (
        <button type="button" className="button-secondary" data-action="unlock-call-agent-vault" onClick={openVault}>{runtimeCardCopy.vault_unlock.phone_unlock}</button>
      ) : null}
      {failed && !needsVault && model.callAgent ? (
        <button type="button" className="button-secondary" disabled={model.busy} data-action="setup-call-agent" onClick={() => void model.save(model.callAgent)}>Set up again</button>
      ) : null}
      {model.error ? (
        <p className="call-agent-settings-status" role="alert" data-call-agent-error>{model.error}</p>
      ) : null}
    </section>
  )
})

export const CallAgentSettings = memo(function CallAgentSettings({
  navigator,
  kernelId,
  machineName,
  openVault,
  agents = [],
  focus = false,
}: {
  readonly navigator: Pick<Navigator, "launch" | "watchKernelResource" | "requestKernel">
  readonly kernelId: KernelId | null
  readonly machineName?: string | null | undefined
  readonly openVault?: (() => void) | undefined
  readonly agents?: readonly CallAgentOption[] | undefined
  readonly focus?: boolean | undefined
}) {
  const model = useCallAgentSettings(navigator, kernelId, agents)
  return <CallAgentSettingsView key={kernelId} model={model} machineName={machineName} openVault={openVault} focus={focus} voiceRow={kernelId
    ? <CallVoiceRow navigator={navigator} kernelId={kernelId} machineName={machineName} openVault={openVault} openCalls={model.openCalls ?? 0} />
    : null} />
})
