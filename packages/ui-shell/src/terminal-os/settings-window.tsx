// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ensureHeadStyle, warmHeadStyle } from "./head-style.js"
import { settingsDeviceStyles } from "./settings-device-styles.js"

warmHeadStyle("settings-device", settingsDeviceStyles)
// The Settings window: a program on the Desk like any other, with the Room window's own panel of
// rows to pick a section and open machine setup.
import type { KernelAccessGrantsService } from "@chariox/terminal-domain"
import { reportUiError } from "./ui-error.js"
import { deferredChunk } from "./deferred-chunk.js"
import { memo, Suspense, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ComponentProps, type ReactNode } from "react"
import { KioskWifiContext } from "./shell-link.js"
import { LocalWifiButton } from "./local-wifi.js"
import { ActionControl } from "./action-control.js"
import { PhoneLocalButton } from "./phone-local-button.js"
import { useSelectedMachine } from "./selected-machine.js"
import { SETTINGS_COMMAND_EVENT, useSettingsCommands, type SettingsCommandEnvelope } from "./ui-actions/settings-commands.js"

import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import { usePhoneScreenBack } from "./use-phone-screen-back.js"
import { deviceLockResource, kernelRefusesDeviceLock, kernelSupportsDeviceLock, listedKernels, type ClientStorage, KernelToolLoading, type DictationRecorder, KernelDictation, KernelId, type Navigator, OutlineKernel, type PendingKernelRemoval, type ProviderAccountsRegistry } from "@chariox/terminal-domain"
import { kernelVoiceFor, type KernelVoice } from "@chariox/terminal-domain/voice"
import { isDeviceSettingsSection, isSettingsSection, loadSettingsSection, lookKit, saveSettingsSection, settingsSections, type DeviceSettingsSection, type SettingsSection, type WorkspaceSettingsSection } from "@chariox/terminal-os-model"
import { areaStatusOf, useDeviceSettingsHost } from "./data/use-device-settings.js"
import { sortedSettingsSections, type SettingsExtensions, type SettingsSlotContext } from "./extensions.js"

import { Icon } from "./icon.js"
import { ChunkLoadFailed } from "./chunk-load-failed.js"
import { openedSurface } from "./lazy-surfaces.js"
import { LoadingMark } from "./loading-mark.js"
import { TileBadge } from "./dock.js"
import type { AccountsServices } from "./settings-accounts.js"
import type { KernelSetup } from "./data/kernel-setup.js"
import { useHolders } from "./data/use-resource.js"
import type { UninstallAppRequest } from "./settings-apps.js"
import type { SettingsPrograms } from "./settings-kernel-programs.js"
import { useArchivedRooms } from "./data/use-archived-rooms.js"
import { installSettingsWindowStyles } from "./shell-sheets.js"
import { settingsWindowStyles } from "./settings-window-styles.js"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import type { PersonDocDevice } from "@chariox/terminal-domain"
import type { LookHost } from "@chariox/ui-web-platform/look-host"
import { usePhoneModes } from "./data/use-phone-status.js"
import { PhoneModePage, phoneModes, type PhoneMode } from "./phone-settings-modes.js"
import { OptionChooser } from "./option-chooser.js"
import type { ComponentUpdates } from "./data/use-component-updates.js"
import { cachedViewMarks } from "../platform/os-view-cache-window.js"
import { ProviderAccountsModel } from "@chariox/terminal-domain/dist/provider-accounts/model.js"
import "./press-styles.js"
import { withPressStyles } from "./press-ready.js"

installSettingsWindowStyles(settingsWindowStyles)

export type { SettingsSection } from "@chariox/terminal-os-model"

export type QuickSettingsSection = "wifi" | "bluetooth" | "mobile" | "location" | PhoneMode
export type SettingsRequest = {
  readonly section: SettingsPage | QuickSettingsSection
  readonly kernelId: KernelId | null
  readonly sequence: number
  /** Voice settings open at the machine's call agent instead of at dictation. */
  readonly callAgent?: boolean
}

type SettingsPage = SettingsSection | PhoneMode | string
export type SettingsServices = {
  readonly phoneKernel?: KernelId | null
  readonly localKernelId?: KernelId | null
  readonly storage: ClientStorage
  /** Whose remembered kernel Settings starts on; null before sign-in. */
  readonly principal: string | null
  /** The person's look: Appearance's theme cards, Reset look and the appearance editor's writes; the shell repaints when the document changes. */
  readonly look: LookHost
  /** This client's device kind: whose layout section Appearance shows. */
  readonly device: PersonDocDevice
  /** The kernels this client reaches, as the Navigator lists them. */
  readonly kernels: readonly OutlineKernel[]
  /** Local/self-hosted pairing setup flow; control-plane enrollment flows contribute via `extensions.subsections`. */
  readonly machineEnrollment?: { readonly kind: "pairing"; readonly setup: KernelSetup }
  /** Optional generic sections and subsections contributed by the composition root. */
  readonly extensions?: SettingsExtensions
  readonly forgetKernel?: (id: KernelId) => Promise<void>
  /** Row 551: restart a kernel (a hot reload of it). */
  readonly restartKernel?: (id: KernelId) => Promise<void>
  readonly agentAccess?: KernelAccessGrantsService
  readonly watchKernelRemovals?: () => () => void
  readonly undoKernelRemoval?: (removal: PendingKernelRemoval) => Promise<void>
  readonly onShortcuts: () => void
  readonly accounts: AccountsServices
  readonly dictation: KernelDictation
  readonly voice?: KernelVoice
  readonly voiceNavigator?: Pick<Navigator, "openViewLink">
  /** The device's microphone, where it has one: recording one's own voice for calls. */
  readonly microphone?: DictationRecorder | undefined
  /** Present where the phone kernel's designated Call agent can be configured in Settings. */
  readonly callNavigator?: Pick<Navigator, "launch" | "watchKernelResource" | "requestKernel">
  /** Per-machine tool loading settings for Assistants and Room agents. */
  readonly toolLoading?: KernelToolLoading
  readonly dictationKernel: KernelId | null
  /** Present where the page can open a kernel link for the browser; Settings > Apps restarts a machine's browser over it. */
  readonly roomBrowser?: RoomBrowserHost
  /** Optional Wi-Fi page renderer (owned by row 1040 / c#1051) mounted into the Settings > Wi-Fi slot. */
  readonly renderWifi?: ((context: import("./device-settings/device-settings-page.js").WifiPageSlotContext) => ReactNode) | undefined
  /** Optional outdated-machine upgrade action/dialog renderer mounted into Settings > Software Update (row 1470). */
  readonly renderOutdatedUpgrade?: ((kernel: OutlineKernel) => ReactNode) | undefined
  /** Opens the shared uninstall confirmation dialog for a non-system installed App. */
  readonly onUninstallApp?: (app: UninstallAppRequest) => void
  readonly request: SettingsRequest | null
  readonly acknowledgeRequest: (request: SettingsRequest) => void
  /** Software Update: its lines, and the count that puts it at the top of the sections while updates wait. */
  readonly updates: ComponentUpdates
}

const deviceSectionLooks: Readonly<Record<DeviceSettingsSection, { readonly label: string; readonly icon: string }>> = {
  wifi: { label: "Wi-Fi", icon: "cloud" },
  mobile: { label: "Mobile", icon: "transfers" },
  bluetooth: { label: "Bluetooth", icon: "branch" },
  sound: { label: "Sound", icon: "mic" },
  display: { label: "Display", icon: "eye" },
  location: { label: "Location", icon: "location" },
  power: { label: "Battery", icon: "battery" },
  about: { label: "About", icon: "info" },
}

const sectionLooks: Readonly<Record<WorkspaceSettingsSection | "archived" | "addresses", { readonly label: string; readonly icon: string }>> = {
  appearance: { label: "Appearance", icon: "grid" },
  "notification-settings": { label: "Notifications", icon: "bell" },
  machines: { label: "Machines", icon: "desktop" },
  updates: { label: "Software Update", icon: "download" },
  lock: { label: "Lock screen", icon: "lock" },
  apps: { label: "Apps", icon: "browser" },
  accounts: { label: "Accounts", icon: "people" },
  dictation: { label: "Voice", icon: "mic" },
  archived: { label: "Archived Rooms", icon: "archive" },
  addresses: { label: "Addresses", icon: "link" },
  extensions: { label: "Extensions", icon: "extensions" },
  skills: { label: "Skills", icon: "bolt" },
  slices: { label: "Slices", icon: "slices" },
}
// Archived Rooms and Addresses follow Voice (dictation); neither is a saved choice (view-preferences.ts).
const dictationIndex = settingsSections.indexOf("dictation")
const sections = [...settingsSections.slice(0, dictationIndex + 1), "archived" as const, "addresses" as const, ...settingsSections.slice(dictationIndex + 1)].map(id => ({ id, ...sectionLooks[id] }))
// Section pages load in one deferred chunk so opening Settings on phone (section list only) paints the list first; background preloads start once idle.
// Not lazy(): React then held a page that came a moment after Settings itself back for 300 ms.
type SettingsPageProps = ComponentProps<typeof import("./settings-pages.js")["default"]>
const settingsSectionPage = openedSurface("settings-pages.load", withPressStyles(() => import("./settings-pages.js")), (module, props: SettingsPageProps) => <module.default {...props} />, () => <ChunkLoadFailed message="Settings did not load." />, () => <LoadingMark />)
const SettingsSectionPage = settingsSectionPage.Surface
export const loadSettingsPages = settingsSectionPage.load

type CustomizeModule = typeof import("./appearance/customize.js")
export const customizeChunk = deferredChunk<CustomizeModule>("appearance.customize", withPressStyles(() => import("./appearance/customize.js")))
export const deviceSettingsChunk = deferredChunk<DeviceSettingsModule>("device-settings.load", withPressStyles(() => import("./device-settings/device-settings-page.js")))
type WifiSettingsProps = ComponentProps<typeof import("./wifi-settings.js")["WifiSettingsPage"]>
const { Surface: WifiSettings } = openedSurface("wifi-settings.load", withPressStyles(() => import("./wifi-settings.js")), (module, props: WifiSettingsProps) => <module.WifiSettingsPage {...props} />, () => <ChunkLoadFailed message="Wi-Fi settings did not load." />,
  () => <div className="settings-window" data-wifi-settings role="status"><LoadingMark /></div>)
type DeviceSettingsModule = typeof import("./device-settings/device-settings-page.js")

const PhoneBackTrap = memo(function PhoneBackTrap({ onBack }: { readonly onBack: () => void }) {
  usePhoneScreenBack(onBack)
  return null
})

const OVERLAY_FOCUS_SELECTOR = '[role="menu"], [role="dialog"], [role="alertdialog"], [role="listbox"], [aria-modal="true"], .account-menu-layer, .provider-menu, .session-flyout-panel, .app-popup-layer'

const noopSubscribe = () => () => {}

function scheduleIdle(task: () => void): () => void {
  const host = typeof window === "undefined" ? undefined : (window as unknown as {
    requestIdleCallback?: (cb: () => void, options?: { readonly timeout: number }) => number
    cancelIdleCallback?: (id: number) => void
  })
  if (typeof host?.requestIdleCallback === "function") {
    const id = host.requestIdleCallback(task, { timeout: 1500 })
    return () => { host.cancelIdleCallback?.(id) }
  }
  const timer = setTimeout(task, 150)
  return () => { clearTimeout(timer) }
}

export function useSettingsAccountsReady(registry: ProviderAccountsRegistry, kernel: OutlineKernel | null): boolean {
  const model = useMemo(() => kernel ? registry.forKernel(kernel.id, ProviderAccountsModel) : null, [registry, kernel?.id])
  return useSyncExternalStore(
    model ? model.state.subscribe : noopSubscribe,
    () => {
      if (!kernel || !model) return true
      const state = model.state.get()
      return state.providers.length > 0 || state.phase === "ready" || state.phase === "failed"
    },
  )
}

export const SettingsWindow = memo(function SettingsWindow({ services, programs, request, section: initial, targetKernelId = null, directoryReady = true }: { readonly services: SettingsServices; readonly programs: SettingsPrograms; readonly request: SettingsRequest | null; readonly section: SettingsSection; readonly targetKernelId?: KernelId | null; readonly directoryReady?: boolean }) {
  const phone = useCompact()
  const phoneKernel = services.phoneKernel ?? null
  const modes = usePhoneModes(phoneKernel)
  const availableModes = phoneModes.flatMap(mode => {
    const enabled = modes[mode.id]
    return enabled === null ? [] : [{ ...mode, enabled }]
  })
  const isValidSection = (value: string): value is SettingsSection => value === "archived" || value === "addresses" || isSettingsSection(value)
  // A device shortcut without a registered page still opens the Settings list; a machine's outdated App update request opens Machines.
  const destination = request
    ? (request.section === "updates" && request.kernelId !== null ? "machines" : isValidSection(request.section) ? request.section : availableModes.find(mode => mode.id === request.section)?.id ?? null)
    : null
  const [showDetail, setDetail] = useState(request ? destination !== null : initial !== "appearance")
  const list = useRef<HTMLDivElement>(null)
  const workspace = useRef<HTMLDivElement>(null)
  const back = useRef<HTMLButtonElement>(null)
  const treeBack = useRef<HTMLButtonElement>(null)
  const entered = useRef(request ? destination !== null : initial !== "appearance")
  const returned = useRef<null | "sections" | "appearance" | "tree">(null)
  const { acknowledgeRequest } = services
  const root = useRef<HTMLElement>(null)
  const [selection, setSelection] = useState<{ section: SettingsPage; request: SettingsRequest | null }>(() => ({
    section: destination ?? (initial === "appearance" ? loadSettingsSection(services.storage) ?? initial : initial),
    request,
  }))
  const { section: rawSection } = selection
  const { kernel: selectedKernel, select } = useSelectedMachine()
  const selectedTargets = useMemo(() => selectedKernel ? [selectedKernel] : [], [selectedKernel])
  const lockHolders = useHolders(deviceLockResource)
  const knownLockCapableRef = useRef<Set<string>>(new Set())
  const supportsLock = useMemo(() => {
    const known = knownLockCapableRef.current
    const heldIds = new Set(lockHolders.map(entry => entry.kernel).filter((id): id is KernelId => Boolean(id)))
    for (const kernel of services.kernels) {
      if (kernelSupportsDeviceLock(kernel) || heldIds.has(kernel.id)) known.add(kernel.id)
      else if (kernelRefusesDeviceLock(kernel)) known.delete(kernel.id)
    }
    return selectedTargets.some(kernel => (
      !kernelRefusesDeviceLock(kernel)
      && (kernelSupportsDeviceLock(kernel) || known.has(kernel.id) || heldIds.has(kernel.id))
    ))
  }, [services.kernels, selectedTargets, lockHolders])
  const visibleSections = supportsLock ? sections : sections.filter(entry => entry.id !== "lock")
  const extraSections = useMemo(() => sortedSettingsSections(services.extensions), [services.extensions])
  const activeExtensionSection = extraSections.find(entry => entry.id === rawSection) ?? null
  const mode = availableModes.find(entry => entry.id === rawSection)
  const detail = showDetail && (isValidSection(rawSection) || !!mode || !!activeExtensionSection)
  const section = isValidSection(rawSection) && (rawSection !== "lock" || supportsLock) ? rawSection : "appearance"
  // Customize replaces this window's section list with its tree and the section with its page; its code loads while Appearance is shown, so the first press answers at once.
  const customize = useSyncExternalStore(customizeChunk.subscribe, customizeChunk.state, customizeChunk.state)
  const [customizing, setCustomizing] = useState(false)
  const [nodeDetail, setNodeDetail] = useState(false)
  const [node, setNode] = useState("everything")
  const openCustomize = () => {
    setNodeDetail(false)
    setCustomizing(true)
    if (typeof customize === "string") customizeChunk.load().catch(() => {})
  }
  const kernels = services.kernels
  // Every section here shows the machine the top-bar chip selected; Settings has no machine picker or machine heading of its own.
  const shown = selectedKernel?.id ?? null
  const deviceHost = useDeviceSettingsHost(programs.navigator, selectedKernel, kernels)
  // A phone can retry a reported but unavailable radio. Desktop sections follow the selected machine's capabilities.
  const localWifi = useContext(KioskWifiContext) === shown && shown !== null
  const hasWifi = localWifi || deviceHost.sections.includes("wifi") || (phone && areaStatusOf(deviceHost.areas, "network")?.state === "absent")
  const visibleDeviceSections = useMemo(() => {
    const ids = deviceHost.sections.filter(id => id !== "wifi")
    return (hasWifi ? ["wifi" as const, ...ids] : ids).map(id => ({ id, ...deviceSectionLooks[id] }))
  }, [deviceHost.sections, hasWifi])
  const effectiveSection: SettingsSection = section === "wifi"
    ? hasWifi && !localWifi ? "wifi" : "appearance"
    : isDeviceSettingsSection(section)
      ? !selectedKernel ? "appearance" : deviceHost.sections.includes(section) ? section : "about"
      : section
  const deviceChunkState = useSyncExternalStore(deviceSettingsChunk.subscribe, deviceSettingsChunk.state, deviceSettingsChunk.state)
  const deviceModule = typeof deviceChunkState === "object" ? deviceChunkState : null
  const deviceFailed = deviceChunkState === "failed"
  const editor = customizing && effectiveSection === "appearance" && typeof customize === "object" ? customize : null
  // Chrome keeps a failed load for the life of the page: the press that needs it offers the reload.
  const customizeFailed = customizing && effectiveSection === "appearance" && customize === "failed"
  const appearanceShown = effectiveSection === "appearance" && (!phone || detail)
  useEffect(() => { if (appearanceShown) customizeChunk.load().catch(() => {}) }, [appearanceShown])
  const exitCustomize = () => { returned.current = "appearance"; setNodeDetail(false); setCustomizing(false) }
  const selectNode = (next: string) => { setNode(next); setNodeDetail(true) }
  const backToTree = () => { returned.current = "tree"; setNodeDetail(false) }
  const dictationRequest = selection.request?.section === "dictation" ? selection.request : null
  const voiceKernel = kernels.find(kernel => kernel.id === (dictationRequest?.kernelId ?? services.dictationKernel ?? shown)) ?? null
  const updateRequest = selection.request?.section === "updates" ? selection.request : null
  const voice = useMemo(() => services.voice ?? (services.voiceNavigator ? kernelVoiceFor(services.voiceNavigator) : undefined), [services.voice, services.voiceNavigator])
  const chooseSection = (next: SettingsPage) => {
    if (customizeFailed) setCustomizing(false)
    entered.current = true
    returned.current = null
    setDetail(true)
    if (next !== rawSection) setSelection({ section: next, request: null })
    if (!isSettingsSection(next) || next === "archived" || next === "addresses") return // Phone controls, Archived Rooms and Addresses are local to this visit.
    const saved = saveSettingsSection(services.storage, next)
    if (!saved.saved) reportUiError("settings.section-save", saved.reason)
  }
  // Move focus after paint via useEffect so opening a subpage or tapping < Settings avoids a synchronous pre-paint layout flush (Row 1394).
  useEffect(() => {
    if (!phone) {
      entered.current = false
      returned.current = null
      return
    }
    const origin = returned.current
    const didEnter = entered.current
    returned.current = null
    entered.current = false
    const doc = list.current?.ownerDocument ?? workspace.current?.ownerDocument ?? back.current?.ownerDocument
    const active = (doc?.activeElement as HTMLElement | null) ?? null
    const inOverlay = active !== null && active.closest(OVERLAY_FOCUS_SELECTOR) !== null
    if (editor) {
      if (inOverlay) return
      if (nodeDetail) back.current?.focus({ preventScroll: true })
      else if (origin === "tree") list.current?.querySelector<HTMLElement>(`[data-customize-node="${node}"]`)?.focus({ preventScroll: true })
      else treeBack.current?.focus({ preventScroll: true })
      return
    }
    if (detail) {
      if (origin === "appearance") {
        workspace.current?.querySelector<HTMLElement>("[data-action='customize']")?.focus({ preventScroll: true })
      } else {
        const hiddenFocus = active !== null && list.current?.contains(active) === true
        if ((didEnter && !inOverlay) || hiddenFocus) back.current?.focus({ preventScroll: true })
      }
    } else {
      const hiddenFocus = active !== null && workspace.current?.contains(active) === true
      if (origin === "sections" || hiddenFocus) {
        list.current?.querySelector<HTMLElement>(`[data-settings-section="${mode?.id ?? effectiveSection}"]`)?.focus({ preventScroll: true })
      }
    }
  }, [phone, detail, mode?.id, effectiveSection, editor, nodeDetail, node])
  const accountsReady = useSettingsAccountsReady(services.accounts.registry, effectiveSection === "accounts" ? selectedKernel : null)
  const ownCachedMarks = effectiveSection === "skills" || effectiveSection === "extensions" ? {} : cachedViewMarks("settings", effectiveSection === "accounts" ? accountsReady : true)
  // Archived Rooms reads its feed as Settings opens, so its rows are there when the section is chosen.
  const archived = useArchivedRooms(programs.navigator, services.kernels)
  // A shortcut belongs to this visit. Keep its destination here so a new window starts at the saved section.
  useEffect(() => {
    if (!request) return
    entered.current = destination !== null
    returned.current = null
    setDetail(destination !== null)
    setCustomizing(false)
    setNodeDetail(false)
    if (destination) setSelection({ section: destination, request })
    if (request.kernelId) select(request.kernelId)
    acknowledgeRequest(request)
  }, [request, destination, acknowledgeRequest, select])
  useSettingsCommands(root, envelope => {
    if (envelope.command.kind === "setTheme") {
      const wanted = envelope.command.theme
      envelope.handled = true
      const id = lookKit.themes.find(theme => theme.id === wanted || theme.base === wanted)?.id ?? wanted
      void services.look.document().then(doc => doc.set([{ path: "appearance.active", value: id }])).catch(error => reportUiError("appearance.theme", error))
      envelope.detail = { theme: wanted }
    }
  })
  const showList = !phone || (editor ? !nodeDetail : !detail)
  const showWorkspace = !phone || (editor ? nodeDetail : detail)
  const preloadDeviceSettings = useCallback((target: HTMLElement) => {
    if (!target.hasAttribute("data-device-settings-section") || deviceModule) return
    void deviceSettingsChunk.load().catch(() => { /* preload retried on section open */ })
  }, [deviceModule])
  useFastTouchTap(list, Boolean(phone && showList), "[data-settings-section], [data-phone-page-back]", ".room-panel", preloadDeviceSettings)
  useFastTouchTap(workspace, Boolean(phone && showWorkspace), "[data-phone-page-back]")
  const deviceSectionOpen = showWorkspace && isDeviceSettingsSection(effectiveSection)
  useEffect(() => scheduleIdle(() => {
    void loadSettingsPages().then(mod => mod.preloadSettingsSubPages()).catch(() => { /* background preload retried on section open */ })
  }), [])
  useEffect(() => {
    if (!shown) return
    return scheduleIdle(() => {
      // Warm provider accounts model once idle after Settings opens so tapping Accounts renders filled rows in one step.
      services.accounts.registry.forKernel(shown, ProviderAccountsModel)
    })
  }, [services.accounts.registry, shown])
  useEffect(() => {
    if (!shown || deviceModule) return
    if (deviceSectionOpen) {
      void deviceSettingsChunk.load().catch(() => { /* deferredChunk already reports fetch failures */ })
      return
    }
    return scheduleIdle(() => {
      if (deviceSettingsChunk.state() === "loading") {
        void deviceSettingsChunk.load().catch(() => { /* background preload retried on section open */ })
      }
    })
  }, [deviceSectionOpen, shown, deviceModule])
  const phoneBack = phone ? PhoneBackTrap : undefined
  // While updates wait on the selected machine, Software Update sits at the very top of Settings (above the device sections, with no Chariox break above it).
  const selectedUpdateCount = services.updates.countForKernel(shown as KernelId | null)
  const leadingUpdateSection = selectedUpdateCount > 0 ? sections.find(entry => entry.id === "updates") ?? null : null
  const charioxSections = leadingUpdateSection ? visibleSections.filter(entry => entry.id !== "updates") : visibleSections
  useLayoutEffect(() => {
    ensureHeadStyle(list.current?.ownerDocument, "settings-device", settingsDeviceStyles)
  }, [])
  const linkedKernels = useMemo(() => kernels.filter(kernel => !kernel.shared), [kernels])
  const orderedLinkedKernels = useMemo(() => listedKernels(linkedKernels), [linkedKernels])
  const settingsSlotContext = useMemo<SettingsSlotContext>(() => ({
    kernels: linkedKernels,
    orderedKernels: orderedLinkedKernels,
    selectedKernel,
    compact: phone,
    now: Date.now(),
    accountRegistry: services.accounts.registry,
    reportError: reportUiError,
  }), [linkedKernels, orderedLinkedKernels, selectedKernel, phone, services.accounts.registry])
  return (
    <section ref={root} className="room-shell settings-shell" data-settings-window data-owner-view-surface="settings" {...ownCachedMarks}>
      <div ref={list} className="inner-panel room-panel" hidden={!showList}>
        <div className="inner-panel-head"><strong>Settings</strong></div>
        {phone && editor && !nodeDetail ? <>
          <span hidden data-phone-service-subtitle>Customize</span>
          <PhoneLocalButton data-phone-local="settings-appearance-back" className="nav-row" ref={treeBack} data-phone-page-back data-action="appearance-back" onClick={exitCustomize}><Icon name="chevron" />Appearance</PhoneLocalButton>
        </> : null}
        {editor ? <editor.CustomizeTree look={services.look} node={node} phone={phone} onNode={selectNode} onBack={exitCustomize} /> : <nav className="inner-panel-tabs" aria-label="Settings sections">
          {leadingUpdateSection ? (
            <div key={leadingUpdateSection.id} className="nav-row-action">
              <ActionControl action="settings.open"><button type="button" className={`nav-row nav-row-primary${effectiveSection === leadingUpdateSection.id ? " active" : ""}`} data-settings-section={leadingUpdateSection.id} aria-label={`${leadingUpdateSection.label}, ${selectedUpdateCount} ${selectedUpdateCount === 1 ? "update" : "updates"}`} aria-current={effectiveSection === leadingUpdateSection.id ? "true" : undefined} onClick={() => chooseSection(leadingUpdateSection.id)}>
                <Icon name={leadingUpdateSection.icon} />
                <span data-owner-view-row>{leadingUpdateSection.label}</span>
                <TileBadge count={selectedUpdateCount} inline />
              </button></ActionControl>
            </div>
          ) : null}
          {selectedKernel ? (
            <>
              {visibleDeviceSections.map(entry => (
                <div key={entry.id} className="nav-row-action">
                  {localWifi && entry.id === "wifi" ? <LocalWifiButton>
                    <Icon name={entry.icon} /><span data-owner-view-row>{entry.label}</span>
                  </LocalWifiButton> : <ActionControl action="settings.open"><button type="button" className={`nav-row nav-row-primary${(mode?.id ?? effectiveSection) === entry.id ? " active" : ""}`} data-settings-section={entry.id} data-device-settings-section={entry.id} data-phone-settings-section={entry.id} aria-current={(mode?.id ?? effectiveSection) === entry.id ? "true" : undefined} onClick={() => chooseSection(entry.id)}>
                    <Icon name={entry.icon} />
                    <span data-owner-view-row>{entry.label}</span>
                  </button></ActionControl>}
                </div>
              ))}
              <hr className="settings-window-rule" />
              <div className="choice-section-label settings-sidebar-group" data-settings-group="chariox">Chariox</div>
            </>
          ) : null}
          {[...availableModes, ...charioxSections, ...extraSections].map(entry => {
            const active = activeExtensionSection ? activeExtensionSection.id === entry.id : (mode?.id ?? effectiveSection) === entry.id
            return (
              <div key={entry.id} className="nav-row-action">
                <ActionControl action="settings.open"><button type="button" className={`nav-row nav-row-primary${active ? " active" : ""}`} data-settings-section={entry.id} aria-current={active ? "true" : undefined} onClick={() => chooseSection(entry.id)}>{"Icon" in entry ? <entry.Icon className="icon" aria-hidden /> : <Icon name={entry.icon} />}<span data-owner-view-row>{entry.label}</span></button></ActionControl>
              </div>
            )
          })}
        </nav>}
      </div>
      <div ref={workspace} className="room-workspace" hidden={!showWorkspace}>
        {phone && showWorkspace && (editor
          ? <PhoneLocalButton data-phone-local="customize-back" type="button" className="nav-row" ref={back} data-phone-page-back data-action="customize-back" onClick={backToTree}><Icon name="chevron" />Customize</PhoneLocalButton>
          : <>
            {!mode && effectiveSection === "appearance" ? <span hidden data-phone-service-subtitle>Appearance</span> : null}
            <PhoneLocalButton data-phone-local="settings-back" type="button" className="nav-row" ref={back} data-phone-page-back onClick={() => { entered.current = false; returned.current = "sections"; setDetail(false) }}><Icon name="chevron" />Settings</PhoneLocalButton>
          </>)}
        {showWorkspace ? <section className="workspace-surface settings-view"><Suspense fallback={<LoadingMark />}>{editor ? <editor.CustomizePage look={services.look} node={node} onNode={selectNode} Chooser={OptionChooser} phone={phone} PhoneBack={phoneBack} /> : customizeFailed ? <ChunkLoadFailed message="Customize did not load." /> : activeExtensionSection ? activeExtensionSection.render(settingsSlotContext) : mode && phoneKernel ? <PhoneModePage key={mode.id} mode={mode} enabled={mode.enabled} navigator={programs.navigator} kernel={phoneKernel} /> : targetKernelId && !selectedKernel && !directoryReady && (isDeviceSettingsSection(effectiveSection) || effectiveSection === "accounts" || effectiveSection === "updates" || effectiveSection === "apps" || effectiveSection === "extensions" || effectiveSection === "skills" || effectiveSection === "dictation" || effectiveSection === "lock" || effectiveSection === "slices") ? <LoadingMark /> : isDeviceSettingsSection(effectiveSection) && selectedKernel ? (deviceModule ? <deviceModule.DeviceSettingsPage section={effectiveSection} navigator={programs.navigator} host={deviceHost} renderWifi={services.renderWifi ?? (context => (
          <WifiSettings key={context.kernelId} {...context} active={programs.current && (!phone || detail)} openVault={() => services.accounts.openVault(selectedKernel)} />
        ))} /> : deviceFailed ? <ChunkLoadFailed message="Device settings did not load." /> : <LoadingMark />) : <SettingsSectionPage section={effectiveSection} services={services} programs={programs} kernels={kernels} selectedKernel={selectedKernel} selectedTargets={selectedTargets} shown={shown} phone={phone} PhoneBack={phoneBack} onCustomize={openCustomize} onOpenMachines={() => chooseSection("machines")} onOpenLock={() => chooseSection("lock")} updateRequest={updateRequest} dictationRequest={dictationRequest} voice={voice} voiceKernel={voiceKernel} archived={archived} />}</Suspense></section> : null}
      </div>
    </section>
  )
})
