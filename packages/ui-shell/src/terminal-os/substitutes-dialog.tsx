// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy-loaded fallback substitutes dialog opened from the prompt footer (Row 722).
// Reuses Overlay, room-setup-row pickers, and standard dialog action buttons; no dialog header/X (UI Rule 2).
import { SelectField } from "../design-system/SelectField.js"
import { ActionButton } from "../design-system/ActionButton.js"
import { memo, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react"
import {
  formatBackendProviderLabel,
  hasLoadedProfileCatalog,
  launchOf,
  modelDisplayName,
  plainKernelFailure,
  profileChoices,
  providerAccountFamily,
  recognizedBackendProviderId,
  type AgentRef,
  type PromptAgentSubstituteAction,
  type PromptAgentSubstitute,
  type Navigator,
  type PromptAgentConfiguration,
} from "@chariox/terminal-domain"
import { Icon } from "./icon.js"
import { Overlay } from "./overlay.js"
import { ProviderIcon } from "./provider-icon.js"
import { ensureSettingsAccountsStyles } from "./settings-accounts-styles.js"
import { reportUiError } from "./ui-error.js"
import { useCompact } from "./use-compact.js"

ensureSettingsAccountsStyles()

function accountDisplayName(
  launch: ReturnType<typeof launchOf>,
  provider: string,
  accountProfile: string | null | undefined,
): string | null {
  if (!accountProfile || accountProfile === "default") return null
  const match = (launch.catalog?.accounts ?? []).find(
    account => account.profile_id === accountProfile
      && providerAccountFamily(account.provider) === providerAccountFamily(provider),
  )
  return match?.label ?? accountProfile
}

export function predictSubstituteList(
  current: readonly PromptAgentSubstitute[],
  action: PromptAgentSubstituteAction,
): readonly PromptAgentSubstitute[] {
  if ("Clear" in action) return []
  if ("Add" in action) return [...current, action.Add]
  if ("Remove" in action) {
    const { index } = action.Remove
    if (index < 0 || index >= current.length) return current
    return current.filter((_, i) => i !== index)
  }
  const { from_index, to_index } = action.Move
  if (from_index < 0 || from_index >= current.length || to_index < 0 || to_index >= current.length || from_index === to_index) {
    return current
  }
  const next = [...current]
  const [moved] = next.splice(from_index, 1)
  if (moved) next.splice(to_index, 0, moved)
  return next
}

export const SubstitutesDialogContent = memo(function SubstitutesDialogContent({
  navigator,
  agent,
  config,
  onClose,
}: {
  readonly navigator: Navigator
  readonly agent: AgentRef
  readonly config: PromptAgentConfiguration
  readonly onClose: () => void
}) {
  // The rows and pickers reuse the Accounts popup rules, which load with Settings → Accounts; this dialog loads them too.
  ensureSettingsAccountsStyles()
  const launch = useSyncExternalStore(
    navigator.launch.subscribe,
    () => launchOf(navigator.launch.get(), agent.kernelId),
  )
  const [list, setList] = useState<readonly PromptAgentSubstitute[]>(config.substitutes ?? [])
  const inFlightRef = useRef(false)
  const latestConfigSubstitutesRef = useRef<readonly PromptAgentSubstitute[]>(config.substitutes ?? [])
  latestConfigSubstitutesRef.current = config.substitutes ?? []
  useEffect(() => {
    if (!inFlightRef.current) setList(config.substitutes ?? [])
  }, [config.substitutes])

  // The pickers and the kernel name a provider as the catalog does (a stored `claude` is `claude-p`).
  const [provider, setProvider] = useState<string>(recognizedBackendProviderId(config.provider) ?? "codex")
  const [accountProfile, setAccountProfile] = useState("default")
  const [model, setModel] = useState("")
  const compact = useCompact()
  const [variant, setVariant] = useState("")
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const aliveRef = useRef(true)
  useEffect(() => {
    aliveRef.current = true
    return () => { aliveRef.current = false }
  }, [])

  const draftConfig = useMemo<PromptAgentConfiguration>(() => {
    const { workerKernelId: _ignoredWorkerKernelId, ...homeConfig } = config
    return {
      ...homeConfig,
      provider,
      accountProfile,
      model,
      effort: variant,
    }
  }, [config, provider, accountProfile, model, variant])

  const providerChoices = useMemo(() => profileChoices(launch, draftConfig, "provider"), [launch, draftConfig])
  // Without accounts, models, or variants in the catalog, profileChoices falls back to the draft's own value:
  // query with empty draft values so availability reflects actual catalog entries, and show Default account once.
  const accountChoices = useMemo(
    () => profileChoices(launch, { ...draftConfig, accountProfile: "default" }, "account").filter(choice => choice.value !== "default"),
    [launch, draftConfig],
  )
  const modelChoices = useMemo(
    () => profileChoices(launch, { ...draftConfig, model: "" }, "model").filter(choice => choice.value !== ""),
    [launch, draftConfig],
  )
  const modelCatalogLoaded = useMemo(
    () => hasLoadedProfileCatalog(launch, draftConfig),
    [launch, draftConfig],
  )
  const variantChoices = useMemo(
    () => profileChoices(launch, { ...draftConfig, effort: "" }, "effort").filter(choice => choice.value !== ""),
    [launch, draftConfig],
  )

  // Warm the selected provider/account catalog on the home kernel when the person switches provider or account.
  useEffect(() => {
    navigator.warmLaunch(agent.kernelId, {
      provider,
      account: accountProfile,
    }, config.workspaceId)
  }, [navigator, agent.kernelId, provider, accountProfile, config.workspaceId])

  // Start on a provider the kernel can run: what the picker shows is what Add sends.
  useEffect(() => {
    const first = providerChoices[0]?.value
    if (first && !providerChoices.some(choice => choice.value === provider)) choose(first)
  }, [providerChoices, provider])

  // Keep selected model valid when provider/account catalog changes, clearing it when the catalog offers no models.
  useEffect(() => {
    if (modelChoices.length === 0) {
      if (model !== "") setModel("")
      return
    }
    if (!modelChoices.some(choice => choice.value === model)) {
      setModel(modelChoices[0]!.value)
    }
  }, [modelChoices, model])

  // Clear variant if no longer valid for the chosen model.
  useEffect(() => {
    if (variant && !variantChoices.some(choice => choice.value === variant)) {
      setVariant("")
    }
  }, [variantChoices, variant])

  function choose(next: string) { setProvider(next); setAccountProfile("default"); setModel(""); setVariant("") }
  function chooseAccount(next: string) { setAccountProfile(next); setModel(""); setVariant("") }

  const canAdd = Boolean(provider.trim() && model.trim() && modelChoices.some(choice => choice.value === model))

  const apply = async (action: PromptAgentSubstituteAction) => {
    const previous = list
    const configBefore = latestConfigSubstitutesRef.current
    inFlightRef.current = true
    setBusy(true)
    setError(null)
    setList(predictSubstituteList(previous, action))
    try {
      const updated = await navigator.prompts.updateSubstitutes(agent, action)
      if (aliveRef.current) setList(updated)
    } catch (err) {
      reportUiError("agent-substitutes.update", err)
      if (aliveRef.current) {
        setList(latestConfigSubstitutesRef.current !== configBefore ? latestConfigSubstitutesRef.current : previous)
        setError(plainKernelFailure(err instanceof Error ? err.message : String(err)) || "Could not update substitutes. Try again.")
      }
    } finally {
      inFlightRef.current = false
      if (aliveRef.current) setBusy(false)
    }
  }

  const add = () => {
    const chosenModel = model.trim()
    if (!canAdd || !chosenModel) return
    void apply({
      Add: {
        provider,
        model: chosenModel,
        ...(variant ? { variant } : {}),
        ...(accountProfile && accountProfile !== "default" ? { account_profile: accountProfile } : {}),
      },
    })
  }

  return (
    <Overlay label="Fallback substitutes" className="app-popup settings-account-popup" layer="app-popup-layer" deferFocus={compact ? "after-transition" : false} onClose={onClose} dismissible={!busy}>
      <div className="app-popup-body" data-substitutes-dialog>
        {list.length === 0 ? (
          <p className="settings-accounts-note" data-substitutes-empty>
            No fallback substitutes configured. Add one below to continue automatically if the primary model hits a limit.
          </p>
        ) : (
          <div className="room-setup-list" role="list" aria-label="Ordered fallback substitutes">
            {list.map((entry, index) => {
              const acct = accountDisplayName(launch, entry.provider, entry.account_profile)
              const detail = [formatBackendProviderLabel(entry.provider), entry.variant, acct].filter(Boolean).join(" · ")
              return (
                <div
                  key={`${index}:${entry.provider}:${entry.model}:${entry.account_profile ?? ""}`}
                  className="settings-account"
                  role="listitem"
                  data-substitute-index={index}
                  style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "var(--density-gap)", padding: "var(--density-pad-block) 0", borderBottom: "var(--rule)" }}
                >
                  <div style={{ display: "flex", alignItems: "center", gap: "var(--density-gap)", minWidth: 0, flex: "1 1 auto" }}>
                    <span style={{ fontVariantNumeric: "tabular-nums" }}>{index + 1}.</span>
                    <ProviderIcon provider={entry.provider} />
                    <span className="settings-account-text">
                      <strong>{modelDisplayName(entry.model)}</strong>
                      {detail ? <small>{detail}</small> : null}
                    </span>
                  </div>
                  <div style={{ display: "flex", alignItems: "center", gap: "var(--density-pad-block)", flexShrink: 0 }}>
                    <ActionButton
                      kind="secondary" compact
                      data-action="move-substitute-up"
                      aria-label={`Move substitute ${index + 1} up`}
                      disabled={busy || index === 0}
                      onClick={() => { void apply({ Move: { from_index: index, to_index: index - 1 } }) }}
                    >Up</ActionButton>
                    <ActionButton
                      kind="secondary" compact
                      data-action="move-substitute-down"
                      aria-label={`Move substitute ${index + 1} down`}
                      disabled={busy || index === list.length - 1}
                      onClick={() => { void apply({ Move: { from_index: index, to_index: index + 1 } }) }}
                    >Down</ActionButton>
                    <ActionButton
                      kind="secondary" compact
                      data-action="remove-substitute"
                      aria-label={`Remove substitute ${index + 1}`}
                      disabled={busy}
                      onClick={() => { void apply({ Remove: { index } }) }}
                    ><Icon name="trash" /></ActionButton>
                  </div>
                </div>
              )
            })}
          </div>
        )}

        <div className="room-setup-list">
          <label className="room-setup-row">
            <span className="room-setup-label">Provider</span>
            <SelectField
              aria-label="Substitute provider"
              data-substitute-field="provider"
              disabled={busy || providerChoices.length === 0}
              value={provider}
              onChange={event => choose(event.target.value)}
            >
              {providerChoices.length === 0 ? <option value={provider}>{formatBackendProviderLabel(provider)}</option> : null}
              {providerChoices.map(choice => <option key={choice.value} value={choice.value}>{choice.label}</option>)}
            </SelectField>
          </label>

          {accountChoices.length > 0 ? (
            <label className="room-setup-row">
              <span className="room-setup-label">Account</span>
              <SelectField
                aria-label="Substitute account"
                data-substitute-field="account"
                disabled={busy}
                value={accountProfile}
                onChange={event => chooseAccount(event.target.value)}
              >
                <option value="default">Default account</option>
                {accountChoices.map(choice => <option key={choice.value} value={choice.value}>{choice.label}</option>)}
              </SelectField>
            </label>
          ) : null}

          <label className="room-setup-row">
            <span className="room-setup-label">Model</span>
            <SelectField
              aria-label="Substitute model"
              data-substitute-field="model"
              disabled={busy || modelChoices.length === 0}
              value={model}
              onChange={event => setModel(event.target.value)}
            >
              {modelChoices.length === 0 ? <option value="">{modelCatalogLoaded ? "No models available" : "Loading models…"}</option> : null}
              {modelChoices.map(choice => <option key={choice.value} value={choice.value}>{choice.label}</option>)}
            </SelectField>
          </label>

          {variantChoices.length > 0 ? (
            <label className="room-setup-row">
              <span className="room-setup-label">Variant</span>
              <SelectField
                aria-label="Substitute variant"
                data-substitute-field="variant"
                disabled={busy}
                value={variant}
                onChange={event => setVariant(event.target.value)}
              >
                <option value="">Default</option>
                {variantChoices.map(choice => <option key={choice.value} value={choice.value}>{choice.label}</option>)}
              </SelectField>
            </label>
          ) : null}
        </div>

        {error ? <p className="settings-account-error" role="alert" data-substitutes-error>{error}</p> : null}

        <div className="work-editor-actions">
          {list.length > 0 ? (
            <ActionButton kind="secondary" data-action="clear-substitutes" disabled={busy} onClick={() => { void apply({ Clear: {} }) }}>Clear all</ActionButton>
          ) : null}
          <button type="button" className="work-editor-save" data-action="add-substitute" disabled={busy || !canAdd} onClick={add}>Add substitute</button>
        </div>
      </div>
    </Overlay>
  )
})
