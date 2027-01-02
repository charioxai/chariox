// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Searchable unified Provider + Model menu, shared by Room and New Room prompt footers.
import { memo, useEffect, useMemo, useRef, useState } from "react"
import { createPortal } from "react-dom"
import { launchCatalogScopeKey, normalizeBackendProviderId, providerExecutionModeOptions, providerModelChoices, type BackendProviderId, type KernelLaunch, type ProviderExecutionModeOption, type ProviderModelChoice } from "@chariox/terminal-domain"

import { Icon } from "./icon.js"
import { ProviderIcon } from "./provider-icon.js"
import { submenuParents, useChoiceMenu } from "./use-choice-menu.js"
import { useProviderRegistry } from "./use-provider-registry.js"
import { useStillLoading } from "./loading-patience.js"
import "./press-styles.js"

function matchesQuery(choice: ProviderModelChoice, tokens: readonly string[]): boolean {
  return tokens.every(token => choice.searchText.includes(token))
}

export const ModelChooser = memo(function ModelChooser({
  anchor,
  label = "Choose model",
  launch,
  selectedProvider,
  selectedAccount,
  selectedModel,
  workerKernelId,
  busy = false,
  takeFocus = true,
  onClose,
  onChoose,
  onChooseExecutionMode,
  onRetry,
  onPointerEnter,
  onPointerLeave,
}: {
  readonly anchor: HTMLElement
  readonly label?: string
  readonly launch: KernelLaunch
  readonly selectedProvider: string
  readonly selectedAccount?: string
  readonly selectedModel: string
  readonly workerKernelId?: string
  readonly busy?: boolean
  readonly takeFocus?: boolean
  readonly onClose: () => void
  readonly onChoose: (choice: { readonly provider: BackendProviderId; readonly model: string; readonly catalogId: string }) => void
  readonly onChooseExecutionMode?: (provider: BackendProviderId) => void
  readonly onRetry?: () => void
  readonly onPointerEnter?: () => void
  readonly onPointerLeave?: (to: EventTarget | null) => void
}) {
  const [query, setQuery] = useState("")
  const [retrySeq, setRetrySeq] = useState(0)
  const providerRegistry = useProviderRegistry()
  const catalogFailed = Boolean(launch.catalog === null && launch.catalogProblem)
  const catalogLoading = useStillLoading(launch.catalog === null && !catalogFailed, `${selectedProvider}:${workerKernelId ?? ""}:${retrySeq}`)
  const handleRetry = () => {
    setRetrySeq(n => n + 1)
    onRetry?.()
  }
  const panel = useRef<HTMLDivElement>(null)
  const searchInput = useRef<HTMLInputElement>(null)
  const choices = useMemo(
    () => {
      void providerRegistry
      return providerModelChoices(launch, { provider: selectedProvider, accountProfile: selectedAccount, model: selectedModel, workerKernelId })
    },
    [launch, selectedProvider, selectedAccount, selectedModel, workerKernelId, providerRegistry],
  )
  const executionModes = useMemo(() => {
    void providerRegistry
    const catalog = workerKernelId
      ? launch.accountCatalogs?.[launchCatalogScopeKey({ provider: "", account: "", workerKernelId })]?.catalog ?? null
      : launch.catalog?.catalog ?? null
    return providerExecutionModeOptions(catalog, selectedProvider)
  }, [launch, selectedProvider, workerKernelId, providerRegistry])
  const tokens = useMemo(() => query.trim().toLowerCase().split(/\s+/).filter(Boolean), [query])
  const filtered = useMemo(() => tokens.length ? choices.filter(choice => matchesQuery(choice, tokens)) : choices, [choices, tokens])
  const groups = useMemo(() => {
    const byGroup = new Map<string, { readonly key: string; readonly provider: BackendProviderId; readonly label: string; readonly serviceLabel?: string; readonly items: ProviderModelChoice[] }>()
    for (const item of filtered) {
      const existing = byGroup.get(item.groupKey)
      if (existing) existing.items.push(item)
      else byGroup.set(item.groupKey, { key: item.groupKey, provider: item.provider, label: item.groupLabel, ...(item.serviceLabel ? { serviceLabel: item.serviceLabel } : {}), items: [item] })
    }
    return [...byGroup.values()]
  }, [filtered])
  const { placement, host, carried } = useMemo(() => ({
    placement: anchor.closest(submenuParents) ? "beside" as const : "auto" as const,
    host: anchor.closest<HTMLElement>(".provider-menu, .session-flyout-panel") ?? anchor.closest<HTMLElement>(".shell") ?? anchor.ownerDocument.body,
    carried: Boolean(anchor.closest(".carry-panel, [data-carried-options]")),
  }), [anchor])

  // Position and dismiss like OptionChooser; keep focus in the search box instead of jumping to a choice button.
  useChoiceMenu(anchor, panel, onClose, filtered.length, placement, false)
  useEffect(() => {
    if (takeFocus) searchInput.current?.focus()
  }, [takeFocus])

  const selectedBackend = normalizeBackendProviderId(selectedProvider)
  const select = (choice: ProviderModelChoice) => {
    onChoose({ provider: choice.provider, model: choice.model, catalogId: choice.catalogId })
    anchor.focus()
  }
  const selectMode = (mode: ProviderExecutionModeOption) => {
    if (!onChooseExecutionMode || mode.id === selectedBackend) return
    onChooseExecutionMode(mode.id)
    anchor.focus()
  }
  const showGroups = groups.length > 0
  const catalogStatus = launch.catalog === null
    ? (catalogFailed || !catalogLoading
      ? <span className="model-chooser-empty model-chooser-failed" role="status" data-launch-catalog-failed={catalogFailed ? "true" : undefined} data-launch-catalog-stalled={!catalogFailed ? "true" : undefined}>
          <span>{catalogFailed ? "Could not load models." : "Models not ready yet."}</span>
          {onRetry ? <button type="button" className="model-chooser-retry" data-new-room-retry onClick={handleRetry}>Try again</button> : null}
        </span>
      : <span className="model-chooser-empty" data-pending="true" aria-busy="true">Loading models…</span>)
    : null

  return createPortal(
    <div
      ref={panel}
      data-carried-options={carried ? true : undefined}
      className="provider-menu agent-option-submenu model-chooser-menu"
      role="menu"
      tabIndex={-1}
      aria-label={label}
      onPointerEnter={onPointerEnter}
      onPointerLeave={onPointerLeave && (event => onPointerLeave(event.relatedTarget))}
    >
      <div className="model-chooser-search">
        <Icon name="search" />
        <input
          ref={searchInput}
          type="search"
          className="model-chooser-input"
          data-model-search
          value={query}
          placeholder="Search models…"
          aria-label="Search models"
          onChange={event => setQuery(event.currentTarget.value)}
          onKeyDown={event => {
            if (event.key === "Escape" && query) {
              event.preventDefault()
              event.stopPropagation()
              setQuery("")
              return
            }
            if (event.key === "ArrowDown") {
              event.preventDefault()
              event.stopPropagation()
              panel.current?.querySelector<HTMLElement>("button.agent-option-choice:not(:disabled)")?.focus()
              return
            }
            if (event.key === "Enter") {
              const first = filtered[0]
              if (first && !busy) {
                event.preventDefault()
                event.stopPropagation()
                select(first)
              }
            }
          }}
        />
      </div>
      {/* Region capture needs the shell's default scroll padding after the menu closes. */}
      <div className="agent-option-choices model-chooser-list" data-has-sections={showGroups && groups.length > 0 ? "true" : undefined} style={showGroups ? { scrollPaddingTop: "calc(var(--density-row-compact) + var(--density-pad-block))" } : undefined}>
        {groups.length === 0
          ? choices.length === 0 && catalogStatus
            ? catalogStatus
            : <span className="model-chooser-empty">{choices.length === 0 ? "No models available" : "No matching models"}</span>
          : <>
            {groups.map(group => (
              <div key={group.key} className="model-chooser-section" role="group" aria-label={group.label}>
                {showGroups ? <div className="choice-section-label">{group.label}</div> : null}
                {group.items.map(choice => {
                  const isSelected = choice.provider === selectedBackend && (choice.model === selectedModel || choice.catalogId === selectedModel)
                  return (
                    <button
                      key={choice.key}
                      type="button"
                      role="menuitemradio"
                      aria-checked={isSelected}
                      data-provider={choice.provider}
                      data-service={choice.serviceId}
                      data-value={choice.model}
                      data-catalog-id={choice.catalogId}
                      data-tooltip={choice.serviceLabel ? `${choice.groupLabel} · ${choice.label}` : choice.label}
                      data-tooltip-overflow="span"
                      className={`agent-option-choice${isSelected ? " selected" : ""}`}
                      disabled={busy}
                      onClick={() => select(choice)}
                    >
                      <ProviderIcon provider={choice.provider} />
                      <span>{choice.label}</span>
                      {choice.serviceLabel ? <small className="model-chooser-service">{choice.serviceLabel}</small> : null}
                    </button>
                  )
                })}
              </div>
            ))}
            {catalogStatus}
          </>}
      </div>
      {executionModes.length > 1 && onChooseExecutionMode ? (
        <div className="model-chooser-mode-bar" data-model-execution-mode role="group" aria-label="Execution mode">
          <small className="model-chooser-mode-label">Execution mode</small>
          <div className="model-chooser-mode-choices">
            {executionModes.map(mode => (
              <button
                key={mode.id}
                type="button"
                className={`model-chooser-mode-btn${mode.id === selectedBackend ? " selected" : ""}`}
                aria-pressed={mode.id === selectedBackend}
                data-execution-mode-choice={mode.id}
                data-tooltip={mode.caption}
                disabled={busy}
                onClick={() => selectMode(mode)}
              >
                {mode.label}
              </button>
            ))}
          </div>
        </div>
      ) : null}
    </div>,
    host,
  )
})
