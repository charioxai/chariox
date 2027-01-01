// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The prototype's full setting line, folding into its provider menu when it no longer fits.
import { KernelStatus, KernelStatusOf, useKernelRoster } from "./kernel-status.js"
import { MachineName, splitMachineName } from "./machine-name.js"
import { memo, useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from "react"
import { accessModeLabel, accessModeOf, agentMoveChoices, backendExecutionModeLabel, cancelMoveChoice, formatBackendProviderLabel, formatServiceTierLabel, retryMoveChoice, executionRouteView, launchOf, type KernelId, type AgentUsageSnapshot, type AgentRef, type Navigator, type PromptAgentConfiguration } from "@chariox/terminal-domain"
import { accessModeIcon, AgentChoices, applicablePromptFields, fastModeOn, namedTier, hasNamedProvider, modelVariant, substitutesApplicable, useAgentSettings } from "./agent-settings.js"
import { ActionControl } from "./action-control.js"
import { FitName } from "./fit-name.js"
import { Icon } from "./icon.js"
import { OptionChooser, PromptOptionsMenu, SubstitutesDialog } from "./lazy-surfaces.js"
import { PhoneModelDetails } from "./phone-model-details.js"
import { PhoneModelSheet } from "./phone-model-sheet-lazy.js"
import { useProviderRegistry } from "./use-provider-registry.js"
import { ProviderIcon } from "./provider-icon.js"
import { reportUiError } from "./ui-error.js"
import { PromptWorkspace } from "./prompt-workspace.js"

type PromptSettingsProps = {
  /** Machine status, beside its name. */
  readonly machineNote?: string | null
  readonly reported?: PromptAgentConfiguration
  readonly navigator: Navigator
  readonly agent: AgentRef
  readonly route?: AgentUsageSnapshot["route"]
  readonly kernelName: string
  readonly workspaceLocation?: { readonly kind: "branch" | "directory"; readonly label: string }
  readonly working: boolean
  readonly phone?: boolean
  readonly assistantMode?: boolean
  readonly onPhoneSheetChange?: (open: boolean) => void
}

/** `reported`: the configuration of an agent the person only reads (a sub-agent's, from the kernel's tree): the same line, with nothing to change. */
export const PromptSettings = memo(function PromptSettings(props: PromptSettingsProps) {
  if (props.phone && props.reported === undefined) return <PhonePromptSettings {...props} />
  return <DesktopPromptSettings {...props} />
})

const PhonePromptSettings = memo(function PhonePromptSettings({ navigator, agent, kernelName, route, workspaceLocation, working, assistantMode = false, onPhoneSheetChange }: PromptSettingsProps) {
  const settings = useAgentSettings(navigator, agent, true, undefined)
  const [phoneSheetOpen, setPhoneSheetOpen] = useState(false)
  const phoneTrigger = useRef<HTMLButtonElement>(null)
  const onPhoneSheetChangeRef = useRef(onPhoneSheetChange)
  onPhoneSheetChangeRef.current = onPhoneSheetChange
  const setSheetOpen = (next: boolean) => { setPhoneSheetOpen(next); onPhoneSheetChangeRef.current?.(next) }
  useEffect(() => () => onPhoneSheetChangeRef.current?.(false), [])
  useEffect(() => {
    if (!settings.config && phoneSheetOpen) setSheetOpen(false)
  }, [settings.config, phoneSheetOpen])

  const config = settings.config
  if (!config && settings.readFailed) return <span className="prompt-settings prompt-settings-phone" aria-label="Prompt configuration" />
  const modelLabel = settings.label("model") ?? "Loading…"
  const accessLabel = config ? accessModeLabel(accessModeOf(config.mode, config.permission)) : null
  const effortSummary = config && hasNamedProvider(config.provider)
    ? (modelVariant(settings.launch, config) ?? (config.serviceTier && config.serviceTier !== "standard" ? formatServiceTierLabel([], config.serviceTier) : null))
    : null
  const fast = config ? fastModeOn(settings.launch, config, settings.supportsServiceTier) : false
  const summary = [assistantMode ? null : accessLabel, effortSummary].filter(Boolean).join(" / ")
  const modeLabel = config && hasNamedProvider(config.provider) ? backendExecutionModeLabel(config.provider) : null
  const ariaDetails = [modeLabel, summary, fast ? "fast mode" : null].filter(Boolean).join(" · ")

  return <span className="prompt-settings prompt-settings-phone" aria-label="Prompt configuration">
    <button
      type="button"
      ref={phoneTrigger}
      className="prompt-setting prompt-setting-model phone-model-trigger"
      data-phone-model-trigger="true"
      aria-haspopup="dialog"
      aria-expanded={phoneSheetOpen && Boolean(config)}
      aria-label={`Select model: ${modelLabel}${ariaDetails ? ` (${ariaDetails})` : ""}`}
      disabled={!config}
      onClick={() => { if (config) setSheetOpen(true) }}
    >
      {config && hasNamedProvider(config.provider) ? <ProviderIcon provider={config.provider} /> : null}
      <span className="phone-model-trigger-name">{modelLabel}</span>
      <PhoneModelDetails modeLabel={modeLabel} access={assistantMode ? null : accessLabel} variant={effortSummary} fast={fast} />
    </button>
    {phoneSheetOpen && config ? (
      <PhoneModelSheet
        mode="room"
        host={phoneTrigger.current?.closest<HTMLElement>(".shell") ?? null}
        navigator={navigator}
        agent={agent}
        settings={settings}
        kernelName={kernelName}
        route={route}
        workspaceLocation={workspaceLocation}
        working={working}
        assistantMode={assistantMode}
        onClose={() => setSheetOpen(false)}
      />
    ) : null}
  </span>
})

const DesktopPromptSettings = memo(function DesktopPromptSettings({ navigator, agent, kernelName, route, workspaceLocation, working, reported, machineNote, assistantMode = false }: PromptSettingsProps) {
  useProviderRegistry()
  const kernels = useKernelRoster(navigator.kernels)
  const readOnly = reported !== undefined
  const settings = useAgentSettings(navigator, agent, !readOnly, reported)
  const executesOn = settings.config?.workerKernelId ?? null
  const executionRoute = route ?? (executesOn ? { target: kernels.byId[executesOn]?.name ?? executesOn, target_kernel_id: executesOn, via: kernelName, via_kernel_id: agent.kernelId } : undefined)
  const routeView = executionRouteView(kernels, executionRoute, kernelName, agent.kernelId)
  const move = settings.config?.move ?? null
  const kernelChoices = agentMoveChoices({ kernels, homeKernelId: agent.kernelId, homeName: kernelName, executesOn, provider: settings.config?.provider ?? null, move })
  const chooseKernel = (value: string) => {
    setKernelMenu(null)
    if (value === cancelMoveChoice) { void navigator.prompts.cancelMove(agent).catch(error => reportUiError("agent-move.cancel", error)); return }
    if (value === kernelChoices.selected) return
    const destination = value === retryMoveChoice ? move?.destination ?? null : value === agent.kernelId ? null : value as KernelId
    void navigator.prompts.moveAgent(agent, destination).catch(error => reportUiError("agent-move", error))
  }

  const [kernelMenu, setKernelMenu] = useState<HTMLElement | null>(null)
  const [menu, setMenu] = useState(false)
  const [substitutesOpen, setSubstitutesOpen] = useState(false)
  // Substitutes only rerun on home-executed agents (kernel skips remote execution).
  const canConfigureSubstitutes = !readOnly && !assistantMode && Boolean(settings.config) && settings.config!.provider !== "default" && !executesOn
  useEffect(() => {
    if (!canConfigureSubstitutes && substitutesOpen) setSubstitutesOpen(false)
  }, [canConfigureSubstitutes, substitutesOpen])
  const compactTrigger = useRef<HTMLButtonElement>(null)
  const closeMenu = () => setMenu(false)
  const settingsCloseRef = useRef(settings.close)
  settingsCloseRef.current = settings.close
  const [collapsed, setCollapsed] = useState(false)
  const compact = !readOnly && (collapsed || menu)
  const root = useRef<HTMLSpanElement>(null)
  const full = useRef<HTMLSpanElement>(null)
  // Close PromptOptionsMenu, any second-level AgentChoices opened from it (anchored outside .prompt-box), and kernelMenu when the prompt enters hidden-and-closed.
  useLayoutEffect(() => {
    const bar = root.current?.closest<HTMLElement>(".prompt-bar")
    if (!bar) return
    const onPromptClosed = () => {
      settingsCloseRef.current()
      setMenu(false)
      setKernelMenu(null)
    }
    bar.addEventListener("chariox:floating-prompt-closed", onPromptClosed)
    return () => bar.removeEventListener("chariox:floating-prompt-closed", onPromptClosed)
  }, [])
  useLayoutEffect(() => {
    const row = root.current, content = full.current, view = row?.ownerDocument.defaultView
    if (!row || !content || !view) return
    const isHidden = () => row.ownerDocument.hidden || row.closest("[hidden], [aria-hidden='true'], [data-phone-off-desk='true'], [data-phone-retained-hidden='true']") !== null
    let rowWidth = 0
    let contentWidth = 0
    const apply = (nextRowWidth: number, nextContentWidth: number) => {
      if (nextRowWidth <= 0 || nextContentWidth <= 0) return
      const narrow = Math.ceil(nextContentWidth) > Math.floor(nextRowWidth)
      setCollapsed(narrow)
    }
    const sync = () => {
      if (isHidden()) return
      rowWidth = row.clientWidth
      contentWidth = content.offsetWidth
      apply(rowWidth, contentWidth)
    }
    if (typeof view.ResizeObserver !== "function") { sync(); return }
    const resize = new view.ResizeObserver(entries => {
      if (isHidden()) return
      for (const entry of entries) {
        if (entry.target === row) rowWidth = entry.contentRect.width
        else if (entry.target === content) contentWidth = entry.contentRect.width
      }
      const nextRowWidth = rowWidth > 0 ? rowWidth : row.clientWidth
      const nextContentWidth = contentWidth > 0 ? contentWidth : content.offsetWidth
      rowWidth = nextRowWidth
      contentWidth = nextContentWidth
      apply(nextRowWidth, nextContentWidth)
    })
    resize.observe(row); resize.observe(content)
    return () => resize.disconnect()
  }, [])
  useLayoutEffect(() => {
    const row = root.current, content = full.current, view = row?.ownerDocument.defaultView
    if (!row || !content || !view || typeof view.ResizeObserver === "function") return
    if (row.ownerDocument.hidden || row.closest("[hidden], [aria-hidden='true'], [data-phone-off-desk='true'], [data-phone-retained-hidden='true']")) return
    const rowWidth = row.clientWidth
    const contentWidth = content.offsetWidth
    if (rowWidth <= 0 || contentWidth <= 0) return
    setCollapsed(Math.ceil(contentWidth) > Math.floor(rowWidth))
  }, [settings.config, readOnly])
  const kernel = <ActionControl action="agent.setting"><button type="button" className="prompt-setting prompt-setting-kernel" data-prompt-config-field="kernel" data-tooltip={`Machine: ${kernelName}`} aria-label={routeView.label} aria-haspopup={assistantMode ? undefined : "menu"} aria-expanded={assistantMode ? undefined : kernelMenu !== null} disabled={readOnly || assistantMode} onClick={event => { if (assistantMode) return; settings.close(); setKernelMenu(kernelMenu ? null : event.currentTarget) }}><>{routeView.targetReachable !== null ? <KernelStatusOf kernels={kernels} id={executionRoute?.target_kernel_id ?? agent.kernelId} /> : null}{routeView.via || splitMachineName(routeView.target).suffix ? <MachineName name={routeView.target} /> : <FitName><MachineName name={routeView.target} /></FitName>}{machineNote ? <><Icon name="history" /><span className="prompt-machine-note">{machineNote}</span></> : null}{routeView.via ? <><span className="prompt-route-via">via</span>{executionRoute?.via_kernel_id ? <KernelStatusOf kernels={kernels} id={executionRoute.via_kernel_id} /> : <KernelStatus connectivity={null} />}<MachineName name={routeView.via} /></> : null}</></button></ActionControl>
  // The workspace, and in a git repository the worktree too; the kernel moves an agent only between its turns.
  const launch = useSyncExternalStore(
    navigator.launch.subscribe,
    () => launchOf(navigator.launch.get(), agent.kernelId),
  )
  const workspace = settings.config?.workspaceId ?? (workspaceLocation?.kind === "directory" ? workspaceLocation.label : null)
  const trees = workspace ? launch.workspaceWorktrees?.[workspace] : undefined
  const current = trees?.list.find(tree => tree.path === settings.config?.worktree)
  const repository = trees ? trees.list.length > 0 : workspaceLocation?.kind === "branch"
  const branch = !repository ? null : workspaceLocation?.kind === "branch" ? workspaceLocation.label : current?.branch || current?.label || null
  const place = <>
    {workspace ? <PromptWorkspace navigator={navigator} agent={agent} workspace={workspace} disabled={working || !settings.config || readOnly} opened={() => { setKernelMenu(null); settings.close() }} /> : null}
    {branch ? <ActionControl action="agent.setting"><button type="button" className="prompt-setting prompt-setting-worktree" data-prompt-config-field="worktree" data-tooltip={`Worktree: ${branch}`} aria-label={`Worktree: ${branch}`} aria-haspopup="menu" aria-expanded={settings.open?.field === "worktree"} disabled={working || readOnly || !settings.config?.worktree} onClick={event => { setKernelMenu(null); settings.toggle("worktree", event.currentTarget) }}><Icon name="branch" /><FitName>{branch}</FitName></button></ActionControl> : null}
  </>

  // What every line says about variant and speed, each worked out on its own.
  const variant = settings.config ? modelVariant(settings.launch, settings.config) : null
  const fast = settings.config ? fastModeOn(settings.launch, settings.config, settings.supportsServiceTier) : false
  const tier = settings.config ? namedTier(settings.config.serviceTier, fast) : null
  const tierWord = tier ? formatServiceTierLabel([], tier) : null
  const speed = <>{fast ? <Icon name="bolt" className="prompt-speed-bolt" /> : null}{tierWord ? <span>{tierWord}</span> : null}</>

  return <span ref={root} className={`prompt-settings${compact ? " collapsed" : ""}`} aria-label="Prompt configuration">
    <span ref={full} className="prompt-settings-full">
      {kernel}{assistantMode ? null : place}
      {settings.config ? applicablePromptFields(settings.config, settings.launch, settings.supportsServiceTier).filter(field => !assistantMode || field === "model" || field === "account" || field === "effort").map(field => {
        const config = settings.config!
        const access = accessModeOf(config.mode, config.permission)
        const text = field === "access" ? accessModeLabel(access) : settings.label(field)
        const modeLabel = field === "model" && hasNamedProvider(config.provider) ? backendExecutionModeLabel(config.provider) : null
        const tipName = field === "effort" ? "Variant" : field === "account" ? "Account" : field === "access" ? "Mode" : "Model"
        const tipValue = modeLabel && text ? `${text} (${modeLabel})` : (text ?? "Loading…")
        const speedShown = field === "effort" && (fast || tierWord !== null)
        return (
          <ActionControl key={field} action="agent.setting"><button
            type="button"
            className={`prompt-setting prompt-setting-${field}`}
            data-prompt-config-field={field}
            aria-label={`${tipName}: ${tipValue}`}
            aria-haspopup="menu"
            aria-expanded={settings.open?.field === field}
            disabled={readOnly}
            data-tooltip={`${tipName}: ${tipValue}`}
            onClick={event => { setKernelMenu(null); settings.toggle(field, event.currentTarget, field === "model") }}
          >
            {field === "model" ? (hasNamedProvider(config.provider) ? <ProviderIcon provider={config.provider} /> : null) : <Icon name={field === "account" ? "agent" : field === "effort" ? "sliders" : accessModeIcon(access)} />}
            {speedShown ? (
              <>
                {variant ? <span>{variant}</span> : null}
                {speed}
              </>
            ) : (
              <>
                <span>{text ?? <span className="agent-inline-pending" aria-hidden="true" />}</span>
                {modeLabel ? <small className="prompt-model-mode" data-execution-mode-badge>{modeLabel}</small> : null}
              </>
            )}
          </button></ActionControl>
        )
      }) : null}
      {canConfigureSubstitutes && substitutesApplicable(settings.config!, settings.launch) ? <button type="button" className="prompt-setting prompt-setting-substitutes" data-action="open-substitutes" aria-haspopup="dialog" aria-expanded={substitutesOpen} data-tooltip="Fallback substitutes" onClick={() => { setKernelMenu(null); settings.close(); setSubstitutesOpen(true) }}><Icon name="return" /><span>{settings.config!.substitutes?.length ? `Substitutes (${settings.config!.substitutes.length})` : "Substitutes"}</span></button> : null}
    </span>
    {compact ? <span className="prompt-settings-collapsed">{kernel}{assistantMode ? null : place}{settings.config ? <span className="prompt-setting-slot prompt-compact-slot">
      {(() => {
        const config = settings.config!
        const named = hasNamedProvider(config.provider)
        const compactMode = named ? backendExecutionModeLabel(config.provider) : null
        const model = settings.label("model")
        const spoken = named ? [`${formatBackendProviderLabel(config.provider)}${compactMode ? ` (${compactMode})` : ""}`, model, variant, fast ? "Fast" : null].filter(Boolean).join(" · ") : ""
        const compactTip = spoken ? `${spoken} prompt configuration` : "Prompt configuration"
        return (
          <button type="button" ref={compactTrigger} className="prompt-setting prompt-settings-compact" data-prompt-configuration-menu data-tooltip={compactTip} aria-label={compactTip} aria-haspopup="menu" aria-expanded={menu} onClick={() => { settings.close(); setMenu(value => !value) }}>
            <ProviderIcon provider={config.provider} />
            <FitName className="prompt-compact-model">{model}</FitName>
            {compactMode ? <small className="prompt-model-mode" data-execution-mode-badge>{compactMode}</small> : null}
            {variant ? <span className="prompt-compact-variant">{variant}</span> : null}
            {fast ? <Icon name="bolt" className="prompt-speed-bolt" /> : null}
          </button>
        )
      })()}
      {menu ? <PromptOptionsMenu settings={settings} assistantMode={assistantMode} trigger={compactTrigger.current!} substitutes={canConfigureSubstitutes && substitutesApplicable(settings.config!, settings.launch) ? settings.config!.substitutes?.length ?? 0 : null} close={closeMenu} openSubstitutes={() => { setMenu(false); setSubstitutesOpen(true) }} /> : null}
    </span> : null}{settings.config && applicablePromptFields(settings.config, settings.launch, settings.supportsServiceTier).includes("account") && settings.label("account") ? (
      <ActionControl action="agent.setting"><button type="button" className="prompt-setting prompt-setting-account" data-prompt-config-field="account" data-tooltip={`Account: ${settings.label("account")}`} aria-label={`Account: ${settings.label("account")}`} aria-haspopup="menu" aria-expanded={settings.open?.field === "account"} disabled={readOnly} onClick={event => { setKernelMenu(null); setMenu(false); settings.toggle("account", event.currentTarget) }}><Icon name="agent" /><FitName>{settings.label("account")}</FitName></button></ActionControl>
    ) : null}</span> : null}
    {kernelMenu ? <OptionChooser anchor={kernelMenu} label="Choose machine" selected={kernelChoices.selected} choices={kernelChoices.choices} renderLabel={choice => <>{kernels.byId[choice.value] ? <KernelStatusOf kernels={kernels} id={choice.value} /> : null}<MachineName name={choice.label} /></>} onClose={() => setKernelMenu(null)} onChoose={chooseKernel} /> : null}
    {substitutesOpen && canConfigureSubstitutes && settings.config ? <SubstitutesDialog navigator={navigator} agent={agent} config={settings.config} onClose={() => setSubstitutesOpen(false)} /> : null}
    <AgentChoices settings={settings} />
  </span>
})
