// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react"
import { accessModeChoices, accessModeConfig, accessModeLabel, accessModeOf, backendExecutionModeLabel, catalogModelDisplayName, defaultKernel, formatServiceTierLabel, launchCatalogScopeKey, launchOf, listedKernelIds, modelIdForBackend, normalizeBackendProviderId, selectConfiguredModel, kernelEntrySupportsServiceTier, type AccessMode, type BackendProviderId, type KernelId, type LaunchState, type Navigator, type NewRoomPicks, type NewRoomRowKey } from "@chariox/terminal-domain"
import { accessModeIcon, renderAccessChoice } from "./agent-settings.js"
import { FitName } from "./fit-name.js"
import { Icon } from "./icon.js"
import { ModelChooser, OptionChooser, VariantChooser } from "./lazy-surfaces.js"
import { PhoneModelDetails } from "./phone-model-details.js"
import { PhoneModelSheet } from "./phone-model-sheet-lazy.js"
import { pickNewRoomOption, resolveFooterNewRoom } from "./new-room-selection.js"
import { ProviderIcon } from "./provider-icon.js"
import { useProviderRegistry } from "./use-provider-registry.js"
import { useStillLoading } from "./loading-patience.js"

const baseName = (path: string) => path.replace(/\/+$/, "").split("/").filter(Boolean).at(-1) ?? path

export interface NewRoomPromptSelection { readonly kernel: KernelId | null; readonly picks: NewRoomPicks }
type NewRoomPromptField = "workspace" | "worktree" | "model" | "account" | "variant" | "access"
const fields: readonly NewRoomPromptField[] = ["workspace", "worktree", "model", "account", "variant", "access"]
const assistantFields: readonly NewRoomPromptField[] = ["model", "account"]

/** The prototype's Prompt settings line, using exactly the choices New Room will submit. The machine itself is chosen in the top-bar chip. */
export const NewRoomPromptSettings = memo(function NewRoomPromptSettings({ navigator, preferred, selection, change, picked, openNewRoom, phone = false, assistantMode = false, onPhoneSheetChange }: { /** The directory is chosen in New Room, which edits the path in place. */ readonly openNewRoom: () => void; /** The person picked a setting of the line, on this kernel: the next page starts with it. */ readonly picked: (kernel: KernelId, picks: NewRoomPicks, field?: NewRoomPromptField | "serviceTier") => void; readonly navigator: Navigator; readonly preferred: KernelId | null; readonly selection: NewRoomPromptSelection; readonly change: (selection: NewRoomPromptSelection) => void; readonly phone?: boolean; readonly assistantMode?: boolean; readonly onPhoneSheetChange?: (open: boolean) => void }) {
  const directoryReady = useSyncExternalStore(navigator.directoryPhase.subscribe, () => navigator.directoryPhase.get().state === "ready")
  const kernelSig = useSyncExternalStore(navigator.kernels.subscribe, () => {
    const k = navigator.kernels.get()
    const listed = (id: KernelId | null) => id !== null && (!directoryReady || listedKernelIds(k).includes(id)) ? id : null
    const sel = listed(selection.kernel) ?? listed(preferred) ?? defaultKernel(k)
    const known = (id: KernelId | null) => id !== null && Boolean(k.byId[id]) ? id : null
    const display = sel ?? known(selection.kernel) ?? known(preferred) ?? (k.order[0] ?? null)
    const present = display ? k.byId[display] : undefined
    const selExists = selection.kernel !== null && Boolean(k.byId[selection.kernel])
    return `${sel ?? ""}\0${display ?? ""}\0${present?.name ?? ""}\0${kernelEntrySupportsServiceTier(present) ? "1" : "0"}\0${selExists ? "1" : "0"}\0${k.order.length > 0 ? "1" : "0"}`
  })
  const kernels = useMemo(() => { void kernelSig; return navigator.kernels.get() }, [navigator, kernelSig])
  const [selectedKernelRaw, displayKernelRaw, , , selExistsFlag, hasMachinesFlag] = kernelSig.split("\0")
  const selectedKernel = (selectedKernelRaw || null) as KernelId | null
  const displayKernel = (displayKernelRaw || null) as KernelId | null
  const selectionKernelExists = selExistsFlag === "1"
  const hasAnyMachine = hasMachinesFlag === "1"
  const selectedLaunch = useSyncExternalStore(navigator.launch.subscribe, () => launchOf(navigator.launch.get(), (displayKernel ?? "") as KernelId))
  const launches = useMemo<LaunchState>(() => (displayKernel ? { byKernel: { [displayKernel]: selectedLaunch } } : { byKernel: {} }), [displayKernel, selectedLaunch])
  const providerRegistry = useProviderRegistry()
  // A kernel that is not connected is never kept as the selection once the directory is read: the last used one is preferred while it answers, else the first that does.
  const footer = useMemo(
    () => { void providerRegistry; return resolveFooterNewRoom({ kernels, launches, directoryReady, selection, preferred, now: Date.now() }) },
    [kernels, launches, directoryReady, selection, preferred, providerRegistry],
  )
  const { kernel, launch, form, supportsServiceTier } = footer
  const [open, setOpen] = useState<{ readonly key: NewRoomPromptField; readonly anchor: HTMLElement } | null>(null)
  const [phoneSheetOpen, setPhoneSheetOpen] = useState(false)
  const [retrySeq, setRetrySeq] = useState(0)
  const phoneTrigger = useRef<HTMLButtonElement>(null)
  const onPhoneSheetChangeRef = useRef(onPhoneSheetChange)
  onPhoneSheetChangeRef.current = onPhoneSheetChange
  const setSheetOpen = (next: boolean) => { setPhoneSheetOpen(next); onPhoneSheetChangeRef.current?.(next) }
  useEffect(() => () => onPhoneSheetChangeRef.current?.(false), [])
  const catalogFailed = Boolean(kernel && launch.catalog === null && launch.catalogProblem)
  useEffect(() => {
    if ((!phone || catalogFailed) && phoneSheetOpen) setSheetOpen(false)
  }, [phone, catalogFailed, phoneSheetOpen])
  const workspace = footer.workspaceChanged && footer.workspaceId ? footer.workspaceId : undefined
  useEffect(() => { if (kernel) navigator.warmLaunch(kernel, undefined, workspace) }, [navigator, kernel, workspace])
  useEffect(() => { if (directoryReady && selection.kernel !== kernel) change({ kernel, picks: selection.kernel !== null && !selectionKernelExists ? {} : selection.picks }) }, [selection, directoryReady, kernel, selectionKernelExists, change])
  const retryCatalog = () => {
    if (!kernel) return
    navigator.reconnectKernel(kernel)
    navigator.warmLaunch(kernel, undefined, workspace, { force: true })
    setRetrySeq(count => count + 1)
  }
  // A control that waits longer than the patience settles into its own name, and fills in when the kernel answers.
  // Only a real connected/listed kernel waits for launch data; no-machine, loading-directory, and offline kernels never say Loading…
  const visibleValueKeys: readonly NewRoomRowKey[] = phone
    ? ["model", "variant"]
    : assistantMode
      ? ["model", "account"]
      : ["workspace", "worktree", "model", "account", "variant"]
  const anyVisiblePending = visibleValueKeys.some(key => form.rows.find(row => row.key === key)?.display === null)
  const anyVisibleKnown = visibleValueKeys.some(key => form.rows.find(row => row.key === key)?.display !== null)
  const loading = useStillLoading(!catalogFailed && directoryReady && kernel !== null && anyVisiblePending, `${kernel ?? ""}:${retrySeq}`)
  const settledKernelRef = useRef<KernelId | null>(null)
  if (kernel === null) settledKernelRef.current = null
  else if (!anyVisiblePending) settledKernelRef.current = kernel
  const holdingInitialLoad = kernel !== null && anyVisiblePending && loading && settledKernelRef.current !== kernel
  const noMachine = directoryReady && !hasAnyMachine
  const listComing = !directoryReady && !anyVisibleKnown
  const offlineWithoutValues = hasAnyMachine && kernel === null && !anyVisibleKnown
  const offlineWithValues = hasAnyMachine && kernel === null && anyVisibleKnown
  const provider = form.rows.find(row => row.key === "provider")?.value ?? ""
  const account = form.rows.find(row => row.key === "account")?.value ?? ""
  const modelRow = form.rows.find(row => row.key === "model")!
  const variantRow = form.rows.find(row => row.key === "variant")!
  const modeRow = form.rows.find(row => row.key === "mode")!
  const permissionRow = form.rows.find(row => row.key === "permission")!
  const access = accessModeOf((modeRow.value || "build") as "build" | "plan", (permissionRow.value || "yolo") as "required" | "yolo")
  useEffect(() => { if (kernel && provider && account && selection.picks.account) navigator.warmLaunch(kernel, { provider, account }) }, [navigator, kernel, provider, account, selection.picks.account])

  const activeServiceTier = form.create.ready ? form.create.options.serviceTier ?? "" : selection.picks.serviceTier ?? ""
  const variantOptions = useMemo(() => variantRow.options.filter(option => option.value !== ""), [variantRow.options])
  const openRow = open && open.key !== "access" ? form.rows.find(row => row.key === open.key) : null

  const applyPicks = (picks: NewRoomPicks, field?: NewRoomPromptField | "serviceTier") => {
    change({ kernel, picks })
    if (kernel) picked(kernel, picks, field)
    setOpen(null)
  }
  const choose = (value: string) => {
    if (!open) return
    if (open.key === "access") {
      const next = accessModeConfig(value as AccessMode)
      applyPicks({ ...selection.picks, mode: next.mode, permission: next.permission })
      return
    }
    const row = form.rows.find(item => item.key === (open.key as NewRoomRowKey))
    applyPicks(pickNewRoomOption(selection.picks, open.key as NewRoomRowKey, value, row?.value))
  }
  const chooseModel = (choice: { readonly provider: BackendProviderId; readonly model: string; readonly catalogId: string }) => {
    const sameProvider = choice.provider === provider
    if (sameProvider && (choice.catalogId === modelRow.value || choice.model === modelRow.value)) {
      setOpen(null)
      return
    }
    applyPicks({
      ...selection.picks,
      provider: choice.provider,
      account: sameProvider ? selection.picks.account : undefined,
      model: choice.catalogId,
      variant: undefined,
      serviceTier: undefined,
    })
  }
  const chooseExecutionMode = (nextProvider: BackendProviderId) => {
    if (normalizeBackendProviderId(nextProvider) === normalizeBackendProviderId(provider)) {
      setOpen(null)
      return
    }
    const scopedCatalog = account ? launch.accountCatalogs?.[launchCatalogScopeKey({ provider: nextProvider, account })]?.catalog ?? null : null
    const targetCatalog = scopedCatalog ?? launch.catalog?.catalog ?? null
    const matched = modelRow.value ? selectConfiguredModel(targetCatalog, modelIdForBackend(modelRow.value, provider), nextProvider) : null
    applyPicks({
      ...selection.picks,
      provider: nextProvider,
      model: matched?.id,
      variant: undefined,
      serviceTier: undefined,
    })
  }
  const chooseServiceTier = (tierId: string) => {
    const nextTier = !supportsServiceTier && tierId === "standard" ? undefined : tierId || undefined
    applyPicks({ ...selection.picks, serviceTier: nextTier }, "serviceTier")
  }
  const modeLabel = provider ? backendExecutionModeLabel(provider) : null
  const stripLabel = assistantMode ? "Assistant prompt configuration" : "New Room prompt configuration"

  if (noMachine || listComing || offlineWithoutValues) {
    const state = noMachine ? "no-machine" : listComing ? "pending" : "offline"
    return <span className={`prompt-settings prompt-settings-new-room${phone ? " prompt-settings-phone" : ""}`} aria-label={phone ? "New Room prompt configuration" : stripLabel} data-prompt-settings-state={state} />
  }

  if (holdingInitialLoad) {
    if (phone) {
      return <span className="prompt-settings prompt-settings-new-room prompt-settings-phone" aria-label="New Room prompt configuration">
        <button type="button" className="prompt-setting prompt-setting-model phone-model-trigger" data-phone-model-trigger="true" data-pending="true" disabled aria-busy="true">
          <span className="phone-model-trigger-name">Loading…</span>
        </button>
      </span>
    }
    return <span className="prompt-settings prompt-settings-new-room" aria-label={stripLabel}>
      <span className="prompt-settings-full">
        <span className="prompt-setting prompt-setting-pending" data-pending="true" role="status" aria-busy="true">Loading…</span>
      </span>
    </span>
  }

  if (catalogFailed) {
    return <span
      className={`prompt-settings prompt-settings-new-room${phone ? " prompt-settings-phone" : ""} prompt-settings-failed`}
      role="status"
      data-launch-catalog-failed="true"
      aria-label={phone ? "New Room prompt configuration" : assistantMode ? "Assistant prompt configuration" : "New Room prompt configuration"}
    >
      {phone ? (
        <button type="button" className="prompt-setting-retry prompt-setting-retry-phone" data-new-room-retry aria-label="Could not load models. Try again" onClick={retryCatalog}>
          <span className="prompt-settings-failed-text">Could not load</span>
          <span className="prompt-setting-retry-label">Try again</span>
        </button>
      ) : (
        <>
          <span className="prompt-settings-failed-text">Could not load models.</span>
          <button type="button" className="prompt-setting-retry" data-new-room-retry onClick={retryCatalog}>Try again</button>
        </>
      )}
    </span>
  }

  if (phone) {
    if (offlineWithValues && modelRow.display === null) {
      return <span className="prompt-settings prompt-settings-new-room prompt-settings-phone" aria-label="New Room prompt configuration" data-prompt-settings-state="offline" />
    }
    const modelPending = modelRow.display === null && loading
    const modelLabel = modelRow.display === null ? (loading ? "Loading…" : modelRow.label) : (modelRow.value ? catalogModelDisplayName(launch.catalog?.catalog, modelRow.value, provider) : modelRow.display)
    const effortSummary = variantRow.value || (variantOptions.length ? variantRow.display : null) || (activeServiceTier && activeServiceTier !== "standard" ? formatServiceTierLabel([], activeServiceTier) : null)
    const summary = assistantMode ? "" : [accessModeLabel(access), effortSummary].filter(Boolean).join(" / ")
    const fast = !assistantMode && supportsServiceTier && ["fast", "priority", "ultrafast"].includes(activeServiceTier)
    const ariaDetails = [modeLabel, summary, fast ? "fast mode" : null].filter(Boolean).join(" · ")

    return <span className="prompt-settings prompt-settings-new-room prompt-settings-phone" aria-label="New Room prompt configuration">
      <button
        type="button"
        ref={phoneTrigger}
        className="prompt-setting prompt-setting-model phone-model-trigger"
        data-phone-model-trigger="true"
        data-pending={modelPending ? "true" : undefined}
        aria-busy={modelPending || undefined}
        aria-haspopup="dialog"
        aria-expanded={phoneSheetOpen}
        aria-label={`Select model: ${modelLabel}${ariaDetails ? ` (${ariaDetails})` : ""}`}
        onClick={() => setSheetOpen(true)}
      >
        {provider ? <ProviderIcon provider={provider} /> : null}
        <span className="phone-model-trigger-name">{modelLabel}</span>
        <PhoneModelDetails modeLabel={modeLabel} access={assistantMode ? null : accessModeLabel(access)} variant={assistantMode ? null : effortSummary} fast={fast} />
      </button>
      {phoneSheetOpen ? (
        <PhoneModelSheet
          mode="newRoom"
          host={phoneTrigger.current?.closest<HTMLElement>(".shell") ?? null}
          navigator={navigator}
          kernel={kernel}
          selection={selection}
          change={change}
          picked={picked}
          openNewRoom={openNewRoom}
          assistantMode={assistantMode}
          onClose={() => setSheetOpen(false)}
        />
      ) : null}
    </span>
  }

  return <span className="prompt-settings prompt-settings-new-room" aria-label={assistantMode ? "Assistant prompt configuration" : "New Room prompt configuration"}><span className="prompt-settings-full">
    {(assistantMode ? assistantFields : fields).map(key => {
      if (key === "access") {
        const display = accessModeLabel(access)
        return <button key={key} type="button" className="prompt-setting prompt-setting-access" data-new-room-config-field="access" aria-label={`Mode: ${display}`} aria-haspopup="menu" aria-expanded={open?.key === "access"} data-tooltip={`Mode: ${display}`} onClick={event => setOpen(open?.key === "access" ? null : { key: "access", anchor: event.currentTarget })}>
          <Icon name={accessModeIcon(access)} />
          <FitName>{display}</FitName>
        </button>
      }
      const row = form.rows.find(item => item.key === key)!
      // Without Git there is no worktree to choose: the chip is not there and the rest moves left.
      if (key === "worktree" && row.display !== null && row.options.length === 0) return null
      // An offline machine keeps only its known values; unknown fields stay quiet rather than showing bare field names.
      if (offlineWithValues && row.display === null) return null
      const speedLabel = key === "variant" && activeServiceTier && activeServiceTier !== "standard" ? formatServiceTierLabel([], activeServiceTier) : null
      const baseVariant = row.display === null ? (loading ? "Loading…" : row.label) : row.value || row.display
      const display = row.display === null ? (loading ? "Loading…" : row.label)
        : key === "model" ? (row.value ? catalogModelDisplayName(launch.catalog?.catalog, row.value, provider) : row.display)
        : key === "workspace" ? baseName(row.display)
        : key === "variant" ? (speedLabel ? (row.value ? `${row.value} · ${speedLabel}` : speedLabel) : baseVariant)
        : row.display
      const disabled = key === "workspace" ? false
        : key === "model" ? (launch.catalog === null ? kernel === null : !provider && !launch.catalog.catalog.connected.length)
        : key === "variant" ? variantOptions.length === 0 && !activeServiceTier && !modelRow.value
        : !row.options.length
      const pending = row.display === null && loading
      const tipDisplay = key === "model" && modeLabel ? `${display} (${modeLabel})` : (key === "workspace" ? row.display : display)
      return <button key={key} type="button" className={`prompt-setting prompt-setting-${key}`} data-new-room-config-field={key} data-pending={pending ? "true" : undefined} aria-label={`${row.label}: ${key === "model" && modeLabel ? `${display} (${modeLabel})` : display}`} aria-busy={pending || undefined} aria-haspopup="menu" aria-expanded={open?.key === key} disabled={disabled} data-tooltip={`${row.label}: ${tipDisplay}`} onClick={event => { if (key === "workspace") openNewRoom(); else setOpen(open?.key === key ? null : { key, anchor: event.currentTarget }) }}>
        {key === "workspace" ? <Icon name="folder" /> : key === "worktree" ? <Icon name="branch" /> : key === "model" && provider ? <ProviderIcon provider={provider} /> : key === "account" ? <Icon name="agent" /> : key === "variant" ? <Icon name="sliders" /> : null}
        {key === "variant" && speedLabel ? (
          <>
            {row.value ? <span>{row.value}</span> : null}
            <Icon name="bolt" className="prompt-speed-bolt" />
            <FitName className="prompt-speed-word">{speedLabel}</FitName>
          </>
        ) : (
          <>
            <FitName>{display}</FitName>
            {key === "model" && modeLabel ? <small className="prompt-model-mode" data-execution-mode-badge>{modeLabel}</small> : null}
          </>
        )}
      </button>
    })}
  </span>
    {open?.key === "model" ? <ModelChooser anchor={open.anchor} label="Choose model" launch={launch} selectedProvider={provider} selectedAccount={account} selectedModel={modelRow.value} onClose={() => setOpen(null)} onChoose={chooseModel} onChooseExecutionMode={chooseExecutionMode} onRetry={retryCatalog} />
      : open?.key === "variant" ? <VariantChooser anchor={open.anchor} label="Choose variant" launch={launch} provider={provider} accountProfile={account} model={modelRow.value} variants={variantOptions} selectedVariant={variantRow.value} selectedServiceTier={activeServiceTier} supportsServiceTier={supportsServiceTier} includeProviderDefault={supportsServiceTier} onClose={() => setOpen(null)} onChooseVariant={choose} onChooseServiceTier={chooseServiceTier} />
      : open?.key === "access" ? <OptionChooser anchor={open.anchor} label="Choose mode" selected={access} choices={accessModeChoices} renderLabel={renderAccessChoice} onClose={() => setOpen(null)} onChoose={choose} />
      : open && openRow ? <OptionChooser anchor={open.anchor} label={`Choose ${openRow.label.toLowerCase()}`} selected={openRow.value} choices={openRow.options} onClose={() => setOpen(null)} onChoose={choose} /> : null}
  </span>
})
