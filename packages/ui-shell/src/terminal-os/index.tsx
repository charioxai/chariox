// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forgetBrowserRoomPictures, setBrowserPicturesSuspended } from "../kernel-browser/last-picture.js"
import { clearKeptTerminalScreensForRoom, keepTerminalScreensOf, setKeptTerminalScreensSuspended } from "./kept-terminal-screens.js"
import { focusKey } from "./prompt-focus.js"
import { KioskLinkContext, KioskWifiContext } from "./shell-link.js"
import { mountLandscape } from "../landscape.js"
import { DownloadAnnouncementContext, useDownloadQueue } from "./download-announcement.js"
import { RemoteJobsContext, type RemoteJobsHost } from "./data/remote-jobs-context.js"
import type { MachinesFocus } from "./machines/machines-window.js"
import { type OpenAppItem, OpenAccountsContext, OpenAppContext, OpenAssistantContext, OpenCallAgentRemedyContext, OpenContactsContext, OpenMachinesRowContext, OpenMessagesContext, OpenPhoneContext, OpenSoftwareUpdateContext } from "./open-surface-contexts.js"
import { PlaceholderView } from "./programs/program-window.js"
import { MachineContributionsContext, type MachineContributions } from "./machine-contributions.js"
import { bindPressFeedback } from "./press-feedback.js"
import { hasPoppedOutWindows, popoutSourceId, windowPopoutTarget } from "./window-popout-target.js"
import type { InitialPopoutHandle } from "./use-window-popouts.js"
import type { WindowPopoutsState } from "./window-popouts-bridge.js"
import { applyWindowPopoutAction, type WindowPopoutAction } from "./window-popout-actions.js"
import { WindowAppIcons, windowAppIcons } from "./window-icon.js"
import { roomContextLabel } from "./window-title.js"
import { lookKit, filesLocationOf, filesSplitOf, setFilesLocation, setFilesSplit, swapWindows, toggleWindowMaximized } from "@chariox/terminal-os-model"
import { multidomainEnabled } from "../platform/multidomain-feature.js"
// The OS-shaped Web terminal.
// It takes the signed-in person and client storage from the composition root,
// so it runs the same over Chariox Cloud or without it.
import { Fragment, lazy, memo, Suspense, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ComponentProps } from "react"
import { flushSync } from "react-dom"
import { createRoot } from "react-dom/client"

import { cloudSignedOut, createStore, deviceLockResource, isAssistantsLoading, localSessionRestarted, type FilesRegistryApi, kernelRetryPolicy, navigatorOutline, personAgentKey, promptTargetKernel, resolvePromptTarget, type ClipboardPort, type DictationRecorder, type ClientStorage, type Identity, type KernelId, type LockScreenCardKind, type PersonInbox, type Navigator, type OutlineKernel, type ProviderAccountsRegistry, assistantKey, assistantStatusDot, createKernelAssistantsController, defaultAssistantOf, kernelEntryMaySupportAssistants, type AssistantsController, type CallAgentRemedy, type PersonAssistantRow } from "@chariox/terminal-domain"
import {
  deskName, activeDesk, activeTabForFrame, bringTabForward, closeWindow, forgetRoomPlaces, savePanePlace, tabsForFrame, addDesk, favoriteRoomKey, arrangeRoomViewTiles, arrangeWindowTabs, closeRoomViewTile, closeRoomWindows, moveRoomView, removeRoomView, resizeRoomViews, selectRoomView, selectRoomSubAgent, setRoomSubAgents, toggleRoomViewsFullScreen, closeWindowTab, detachWindowTab, focusWindow, minimizeWindow, moveWindowTab, mostRecentlyFocused, openOrRevealRoomWindow, openRoomView, openWindow, removeDesk, retitleWindowTab, resizeSplit, setFloatRect, revealWindow, selectRoomWorkflow, setWorkflowSurface, takeRoomBrowserPage, takeRoomRevealHit, showWorkflowRun, selectWindowPromptTarget, selectWindowTab, shellPromptContext, shownRoomTab, switchDesk, switchShellMachine, isFrameVisibleOnDesk, isTabPutAway,
  loadHeadersHidden, saveHeadersHidden, loadTopBarAutoHide, saveTopBarAutoHide, type Desk, type ShellState, type WindowFrame, type WindowTab,
} from "@chariox/terminal-os-model"

import { PasskeyContext } from "./passkey-context.js"
import { CreatingMachineContext, type CancelCreatingMachine } from "./creating-machine-context.js"
import { createDeferredPasskeyHub } from "./passkey-hub-chunk.js"
import { ShellPasskeyPopup } from "./passkey-popup-chunk.js"
import { CarryProvider, useCarryAgent, type CarryControls } from "./carry-state.js"
import { CarryLayer } from "./carry-layer.js"
import { PanePlaceContext } from "./pane-place-context.js"
import { PaneClipboardContext } from "./pane-clipboard.js"
import { PromptBar, type EnsureDefaultAssistantInput, type PhonePromptTarget } from "./prompt-bar.js"
import type { FloatingMode } from "./phone-floating-window.js"
import type { PhoneFloatingRoomAgent } from "./phone-assistant-host.js"
import type { LockScreenTalkTarget } from "./lock-screen.js"
import { desktopPromptVisibilityKey, FLOATING_PROMPT_HIDE_WAIT_MS, getFloatingPromptChunkSnapshot, loadFloatingPromptRuntime, useDesktopPromptHidden, useFloatingPromptChunk, waitForFloatingPromptReady } from "./floating-prompt-pref.js"
import { openProjectWindow } from "./project-window-state.js"
import type { EnvironmentPopoutsState } from "./environment-popouts-bridge.js"
import { openEnvironmentWindow } from "./environment-window-state.js"

const LazyEnvironmentPopoutsBridge = lazy(() => import("./environment-popouts-bridge.js").then(m => ({ default: m.EnvironmentPopoutsBridge })))
const LazyWindowPopoutsBridge = lazy(() => import("./window-popouts-bridge.js").then(m => ({ default: m.WindowPopoutsBridge })))
const emptyEnvironmentModels: ReturnType<EnvironmentPopoutsState["models"]> = new Map()
const emptyEnvironmentTextDrafts: ReturnType<EnvironmentPopoutsState["drafts"]> = [new Map(), () => {}] as const
const emptyEnvironmentDrafts: EnvironmentPopoutsState["drafts"] = Object.assign(() => emptyEnvironmentTextDrafts, {
  snapshot: () => [] as const,
  restore() {},
  version: new Map(),
})
const idleEnvironment: EnvironmentPopoutsState = {
  drafts: emptyEnvironmentDrafts,
  models: () => emptyEnvironmentModels,
  content: { version: 0, read: () => [], receive() {}, receiveReport() {} },
  awaitReady: () => null,
}
import type { RoomLaunch } from "./prepared-rooms.js"
import type { PromptCaptureHost } from "../platform/prompt-capture.js"
import { cancelScreenshotCapture } from "../screenshot/cancel-state.js"
import type { VoicePlayer } from "@chariox/ui-web-platform/browser-voice-player"
import type { LiveAudioDriver } from "./data/browser-live-audio.js"
import type { DataStore, PromptNotesHost } from "@chariox/terminal-domain"
import { restartKernelThrough } from "./data/restart-kernel-through.js"
import { agentAccessThrough } from "./data/use-agent-access.js"
import { ActionNoticeProvider, DataProvider } from "./data/data-context.js"
import { formatRollbackReason } from "./data/use-action.js"
import { withWindowDecoders } from "./data/window-decoders.js"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { hasContributedEnrollment, sortedByOrder, sortedTopBarRightItems, type ShellOverlayContext, type TerminalOsExtensions, type TopBarSlotContext } from "./extensions.js"
import type { RoomFavorite } from "./room-settings.js"
import { ActionControl } from "./action-control.js"
import { Desktop, type DesktopActions, type DesktopBuiltins } from "./desktop.js"
import { agentPaneCommandIn, paneControl, roomControl, roomPaneCommand, roomPaneCommandIn, roomTerminalCommandIn, windowControl } from "./header-shortcuts.js"
import { RoomViewRegistryContext } from "./room-view-registry-context.js"
import { RoomViewRegistry, roomReadyForFirstPaint, waitForRoomReady } from "./room-view-registry.js"
import { useRoomDeskViews } from "./use-room-desk-views.js"
import { appNavigationOf } from "./app-view-window-state.js"
import { keepTerminalLinksOf } from "./kept-terminal-links.js"
import { syncRoomBrowsers } from "./room-browser-chunk.js"
import type { SettingsRequest, SettingsSection, SettingsServices } from "./settings-window.js"
import { ChunkedWindow, loadSettingsWindow, loadWindows, prepareDesktopTerminal, SettingsChunkedWindow, useCloseShellRegistries, useIdleWindowsLoad, useShellFilesRegistry } from "./programs/program-windows-chunk.js"
import { usePreparedWindowData } from "./programs/prepare-window-data.js"
import { deferredChunk, useDeferredChunk } from "./deferred-chunk.js"
import { phoneBarChunk } from "./phone-bar-chunk.js"
import { phonePromptLayoutChunk } from "./phone-prompt-layout-chunk.js"
import { ensureHeadStyle } from "./head-style.js"
import { roomTerminalChunk } from "./room-terminal-chunk.js"
import { loadPhoneModelSheet } from "./phone-model-sheet-lazy.js"
import { loadPhoneSheetControls } from "./phone-sheet.js"
import { dismissPhoneOverlays, usePhoneOverlay } from "./phone-overlay.js"
import { loadNotificationCenter } from "./notification-center/notification-center-chunk.js"
import { openDockApp, openDockApps, type DockAppId } from "./dock-apps.js"
import { emptyFavoriteEntries, favoriteEntries, sameFavoriteEntries, type FavoriteEntries } from "./favorite-entries.js"
import type { ShellOpeners } from "./shell-openers.js"
import { DockLayer } from "./dock-layer.js"
import { AgentsPanelHost, loadAgentsPanelChunk } from "./agents-panel/agents-panel-host.js"
import { usePersonAgentTotals } from "./data/use-person-agents.js"
import { useDock } from "./use-dock.js"
import { AgentsPanelSlot, useAgentsPanel, type AgentsPanelControls } from "./agents-panel-slot.js"
import type { BannerTargets } from "./notification-banner.js"
import { bannerEntries } from "./app-requests.js"
import { useFavoriteRooms } from "./use-favorite-rooms.js"
import { useNewRoomWarmth } from "./use-new-room-warmth.js"
import { loadShellFonts } from "./fonts.js"
import { mountShellSheets } from "./shell-sheets.js"
import { pressStylesReady } from "./press-ready.js"
import { paintLook } from "./theme-paint.js"
import type { LookHost } from "@chariox/ui-web-platform/look-host"
import { Clock } from "./calendar-clock.js"
import { SystemBar } from "./system-bar.js"
import { locateAudibleSources, muteAudibleSources, useAudibleBrowserTabs, type LocatedAudibleSource } from "./browser-audio.js"
import { NotSavingContext, sameOutlineKernelChoices } from "./kernel-status.js"
import { MachineChip, machineChipFocusedRoom, machineChipInSettings, type MachineChipFocusedRoom } from "./machine-chip.js"
import { AgentPresenceLayer, AgentPresencePill } from "./ui-actions/agent-presence-chunk.js"
import { CameraInUsePill } from "./camera-indicator.js"
import { BatterySavingSign, DeviceBatteryMode } from "./battery-saving.js"
import { noPresence } from "./ui-actions/ui-presence.js"
import type { PanelChoice } from "./ui-actions/shell-ui-actions.js"
import type { PanelShows } from "./ui-actions/shell-ui-state.js"
import { UiSurface } from "./data/ui-surface-chunk.js"
import { Tooltip } from "./tooltip.js"
import { ShellToasts } from "./shell-toasts.js"
import { reportGlassIn } from "./glass-mark.js"
import { isUnlockedTalkRunning, UnlockedTalkGlassMark, useUnlockedTalk } from "./unlocked-talk-state.js"
import { keepLinksInKiosk, useKioskPhone, kioskWindow, openKioskLink } from "./kiosk-links.js"
import type { ShellNotice, ShellNoticeSource } from "./shell-notice.js"
import { reportUiError } from "./ui-error.js"
import { isLinkDeveloperToolKey, type LinkCarriers } from "./link-developer-tool.js"
import { LinkDeveloperTool } from "./link-developer-panel.js"
import { LinkCarriersContext } from "./link-carriers-context.js"
import { useWindowClose } from "./use-window-close.js"
import { ProviderUsage } from "./provider-usage.js"
import { compactScreen, useCompact, useOverlayPanel } from "./use-compact.js"
import { usePhoneKeyboard } from "./use-phone-keyboard.js"
import { LocalDeviceKernelContext } from "./use-dictation.js"
import { startTalkEvent, unfoldPromptEvent } from "./use-phone-prompt.js"
import { dockApp } from "./dock-apps.js"
import { sendDeviceLockAction, useDeviceAutoLock, useEnforcedDeviceLock, useEnforcedDeviceTalkNotice, useEnforcedScreenBlanked } from "./data/use-lock-enforcement.js"
import { deviceKind, deviceKindKey, usePersonLayout } from "./person-layout.js"
import { useFullscreen } from "./use-fullscreen.js"
import { useShellState, type ShellSession } from "./use-shell-state.js"
import { useShortcuts, type Rebind } from "./use-shortcuts.js"
import { KeyPlatformContext, browserKeyPlatform, useKeyPlatform } from "./key-platform.js"
import { emptyProviderUsageAccounts, useOptionalProviderUsage, useProviderUsageAccounts, useProviderUsageSummaries, type ProviderUsageAccountsSlice, type ProviderUsageStateStore } from "./use-usage-reference.js"
import { useStore } from "./use-store.js"
import { browserShow, clearBrowserShow, contactsImportPath, vaultUnlockRequest, featureId, messagesPeer, messagesThread, openProgram, phoneDialNumber, phoneTab, phoneTabRequest, selectedAssistantKey } from "./programs/open-program.js"
import { useNotificationAppOpener } from "./notification-app-opener.js"
import { renderProgramTab } from "./programs/program-window.js"
import { windowKeyOf } from "./window-registry.js"
import { PaneAppLinkContext } from "./pane-references.js"
import { useAppViews } from "./programs/app-views.js"
import { installedAppDockId, useMachineApps, type MachineAppEntry } from "./machine-apps.js"
import { SelectedMachineContext, useSelectedMachine, useSelectedMachineState } from "./selected-machine.js"
import type { UninstallAppTarget, WatchReinstall } from "./uninstall-app-confirm.js"
import { askedOnThisDevice, isSavingStopped, useInboxCardState, usePersonInboxWithLoaded, waitingCount, type InboxEntry } from "./data/use-person-inbox.js"
import { useNotificationBanners } from "./use-notification-banners.js"
import { useComponentUpdates } from "./data/use-component-updates.js"
import { StoreAvailable, useReachableStores } from "./data/use-store-availability.js"
import { NonSmsKernels, SmsKernels, useMessagesUnread } from "./data/use-messages-unread.js"
import { MachineServicesContext, useMachineServices } from "./data/use-machine-services.js"
import { useAppSound } from "./data/use-app-sound.js"
import { agentCallErrorDismissMs, useActiveAgentCalls } from "./data/use-active-agent-calls.js"
import { useInboxAnswer, useRequestedIncomingAgentCalls } from "./data/use-inbox-answer.js"
import { useStartingCalls } from "./data/use-starting-calls.js"
import { useTurnOnBatterySaving } from "./data/use-turn-on-battery-saving.js"
import { PersonNoticesContext, usePersonNotices } from "./data/person-notices.js"
import { ScreenBlankedContext, ScreenLockedContext } from "./screen-lock-context.js"
import { setPageScreenBlanked } from "./page-screen-blank.js"
import { answeringKernelIds, loadingRoomListKernels } from "./data/kernel-outline.js"
import type { PageUpdateBusyState, PageUpdateSource, PageUpdateWatcher } from "./page-update.js"
import { kernelPinsRooms } from "./data/room-pins.js"
import { awaitsWorkflowRoom, openWorkflowWindow, placeNewWorkflow, selectedWorkflowRoom } from "./workflows/workflow-window-state.js"
import { newWorkflow, workflowRoomReady, type WorkflowRoom } from "./workflows/new-workflow.js"
import { useStartupTarget } from "./use-startup-target.js"
import { DeferredOverlay as InviteOverlay } from "./deferred-overlay.js"
import type { InviteHost } from "./startup-target.js"
import type { CallScreenDrawn } from "./programs/phone/use-call-screen-drawn.js"
import { AppsLauncher, DeskOverview, DeviceLockScreen, DeviceTalkNotice, IncomingCallSurface, LazyOwnerViewIndicator, loadDeviceLockScreen, loadDeviceTalkNotice, loadIncomingCallSurface, loadPromptSound, loadPromptVoiceConversation, LocalUiContinuity, prefetchLazySurfaces, RoomWindow, roomWindowChunk, RoomWindows, ShortcutHelp, UninstallAppConfirm, WorkflowWindows } from "./lazy-surfaces.js"


export type TerminalOsOptions = {
  readonly identity: Pick<Identity, "principal" | "lastPrincipal" | "userId">
  readonly storage: ClientStorage
  readonly clipboard?: ClipboardPort
  /** The kernels, Rooms and agents this client reaches; the composition root starts it over its control plane. */
  readonly navigator: Navigator
  readonly ownerViewTab?: () => string
  /** The Room browser the Browser view shows; absent when this build has none. */
  readonly machines?: MachineContributions
  readonly remoteJobs?: RemoteJobsHost
  /** The control plane’s mechanism behind Settings’ Add this machine entry. */
  readonly machineEnrollment?: SettingsServices["machineEnrollment"]
  /** The Project's Environment the Cloud machine launch shows; absent when this build has none. */
  readonly roomBrowser?: RoomBrowserHost
  /** The region capture the Prompt bar's + menu offers; absent when this build has none. */
  readonly promptCapture?: PromptCaptureHost
  /** The notes overlay the Prompt bar mounts; absent when this build has none. */
  readonly promptNotes?: PromptNotesHost
  /** Accepts the invite an invite link carries; absent when this build has none. */
  readonly invites?: InviteHost
  readonly dictation?: DictationRecorder
  readonly voicePlayer?: VoicePlayer
  readonly voiceAudioDriver?: LiveAudioDriver
  /** The open kernel links and their carriers, for the developer tool; absent when this build has no direct link. */
  readonly linkCarriers?: LinkCarriers
  /** Optional shell UI extensions contributed by the composition root (top-bar controls, Settings sections/subsections, Machines window, shell overlays). */
  readonly extensions?: TerminalOsExtensions
  readonly shellNotices?: ShellNoticeSource
  /** The machine this client itself runs on (Chariox Desktop), when it has one: it is the selected machine until the person picks another. */
  /** The client data layer the Navigator remembers into; windows read it through `useResource`. */
  readonly data: DataStore
  /** The person's look: painted before the first render and again whenever the person document changes. */
  readonly look: LookHost
  /** The kernel running on this client's own device when known. */
  readonly localKernelId?: KernelId | null
  /** Tells the kernel that serves this page that the ringing screen of a call is drawn; absent on every other page. */
  readonly callScreenDrawn?: CallScreenDrawn
  /** The calls that rang when the page asked its machine for the first time, as Inbox cards; absent on every page another machine serves. */
  readonly ringingCalls?: unknown
  /** The lock of this device's screen in the page's first answer: the page draws the lock screen from its first frame. */
  readonly screenLock?: unknown
  /** Optional assistants controller override (used until Row 1134's kernel resource lands). */
  readonly assistants?: AssistantsController
  /** Optional server-announced web build source for silent auto-updates when idle. */
  readonly pageUpdate?: PageUpdateSource
}

export function startTerminalOs(document: Document, options: TerminalOsOptions): () => void {
  const app = document.getElementById("app")
  if (!app) throw new Error("The Chariox document has no #app element to mount the Web terminal in")
  const unmountSheets = mountShellSheets(document)
  // Row 3052: on narrow/phone viewports, start the phone shell and prompt layout chunks before React renders so
  // the very first revealed frame already wears the phone layout (never flashing wide desktop chrome first).
  if (document.defaultView?.matchMedia?.(compactScreen)?.matches) {
    void phoneBarChunk.load().catch(() => {})
    void phonePromptLayoutChunk.load().catch(() => {})
  } else {
    // Row 2924: preload the desktop floating-prompt chunk with the page only when the saved preference is "hidden" on wide screens.
    const rememberedPrincipal = options.identity.lastPrincipal()
    if (rememberedPrincipal && options.storage.read(desktopPromptVisibilityKey(rememberedPrincipal)) === "hidden" && getFloatingPromptChunkSnapshot().status === "idle") {
      void loadFloatingPromptRuntime()
    }
  }
  loadShellFonts(document.fonts)
  // The shell wears the prototype's own palette whatever theme the page stored; the transcript markup follows the document's theme.
  const storedTheme = document.documentElement.dataset.theme
  document.documentElement.dataset.theme = "light"
  const root = document.createElement("div")
  root.setAttribute("data-terminal-os", "")
  root.className = "terminal-os"
  // The look is on the root before React renders, so the first paint already wears it; every later change repaints it without a reload.
  paintLook(root, options.look.current())
  const stopLandscape = mountLandscape(root)
  const stopLook = options.look.subscribe(look => paintLook(root, look))
  // Attach at its final size so panes can measure before the existing startup surface is replaced.
  root.style.visibility = "hidden"
  app.append(root)
  let revealed = false
  const reveal = () => {
    if (disposed || revealed) return
    revealed = true
    const active = document.activeElement
    if (active && root.contains(active) && active.closest?.("[data-prompt-bar]")) {
      for (const child of [...app.childNodes]) if (child !== root) child.remove()
      if (root.parentNode !== app) app.append(root)
    } else {
      app.replaceChildren(root)
    }
    root.style.removeProperty("visibility"); app.inert = false; app.removeAttribute("aria-hidden"); document.documentElement.dataset.terminalBoot = "ready"; document.querySelector("[data-terminal-boot-placeholder]")?.remove(); document.querySelector("[data-terminal-loading-delay]")?.remove()
  }
  // A locked phone starts locked: the live state, not the end of a wait, opens it.
  const lock = options.localKernelId && options.screenLock ? deviceLockResource.sanitize(options.screenLock) : undefined
  if (lock?.locked) options.data.put(deviceLockResource, options.localKernelId!, undefined, lock)
  const reactRoot = createRoot(root)
  let disposed = false
  // Owned here, not by a render: the first render opens the remembered Rooms, and React may start that render over, which must reuse them.
  const roomViews = new RoomViewRegistry()
  const shell = <RoomViewRegistryContext.Provider value={roomViews}><PaneClipboardContext.Provider value={options.clipboard ?? null}><TerminalOs href={document.URL} {...options} host={root} roomViews={roomViews} onPrepared={reveal} /></PaneClipboardContext.Provider></RoomViewRegistryContext.Provider>
  const stopPresses = bindPressFeedback(document)
  // The prepared desktop reveals the shell from its layout effect. Until React commits it,
  // the startup surface can stay visible without forcing the first render into this task.
  reactRoot.render(<DataProvider store={options.data}>{shell}</DataProvider>)
  return () => {
    disposed = true
    stopLandscape()
    stopPresses()
    stopLook()
    reactRoot.unmount(); roomViews.closeAll(); root.remove(); unmountSheets()
    if (storedTheme === undefined) delete document.documentElement.dataset.theme
    else document.documentElement.dataset.theme = storedTheme
  }
}

function TerminalOs({ data, look, localKernelId: local, callScreenDrawn, ringingCalls, assistants: providedAssistants, pageUpdate, ownerViewTab, machines, remoteJobs, machineEnrollment, identity, storage, navigator, extensions, shellNotices, roomBrowser, promptCapture, promptNotes, invites, dictation, voicePlayer, voiceAudioDriver, linkCarriers, host, roomViews, onPrepared, href }: TerminalOsOptions & { readonly href: string; readonly host: HTMLElement; readonly roomViews: RoomViewRegistry; readonly onPrepared: () => void }) {
  // The press-opened surfaces' styles are asked for at once, not at the first idle moment, so that an early press does not wait for them.
  useEffect(() => { void pressStylesReady(); prefetchLazySurfaces() }, [])
  useCloseShellRegistries(navigator)
  const filesRegistry = useShellFilesRegistry(navigator, data)
  const getFilesRegistry = useCallback(async () => (await loadWindows()).filesRegistryFor(navigator, data), [navigator, data])
  // The OS is read once: it cannot change while the page lives.
  const keyPlatform = useMemo(() => browserKeyPlatform(host.ownerDocument.defaultView!), [host])
  const session = useShellState(identity, storage, !windowPopoutTarget(href))
  useLayoutEffect(() => { if (session.status === "failed") onPrepared() }, [session.status, onPrepared])
  const kernels = useStore(navigator.kernels)
  const rooms = useStore(navigator.rooms)
  const agents = useStore(navigator.agents)
  const directoryState = useSyncExternalStore(navigator.directoryPhase.subscribe, () => navigator.directoryPhase.get().state)
  const outline = useMemo(() => navigatorOutline(kernels, rooms, agents), [kernels, rooms, agents])
  const kernelChoicesOutlineRef = useRef<readonly OutlineKernel[]>([])
  if (!sameOutlineKernelChoices(kernelChoicesOutlineRef.current, outline)) {
    kernelChoicesOutlineRef.current = outline
  }
  const kernelChoicesOutline = kernelChoicesOutlineRef.current
  const ownedAssistantsController = useMemo(
    () => (providedAssistants ? null : createKernelAssistantsController(navigator)),
    [providedAssistants, navigator],
  )
  useEffect(() => () => ownedAssistantsController?.dispose(), [ownedAssistantsController])
  const assistantsController = providedAssistants ?? ownedAssistantsController!
  const assistantRows = useStore(assistantsController.rows)
  const assistantsByKernel = useStore(navigator.assistants)
  const assistantsPending = isAssistantsLoading(kernels, assistantsByKernel, assistantRows.length)
  const assistantMachinesRef = useRef<readonly { readonly id: KernelId; readonly name: string }[]>([])
  const nextAssistantMachines = useMemo(() => kernelChoicesOutline.map(kernel => ({ id: kernel.id, name: kernel.name })), [kernelChoicesOutline])
  if (nextAssistantMachines.length !== assistantMachinesRef.current.length || nextAssistantMachines.some((m, i) => m.id !== assistantMachinesRef.current[i]!.id || m.name !== assistantMachinesRef.current[i]!.name)) {
    assistantMachinesRef.current = nextAssistantMachines
  }
  const assistantMachines = assistantMachinesRef.current
  // Identical confirmations are new notices too: a repeat must reopen a toast that was dismissed.
  const [announcement, recordAnnouncement] = useState<{ readonly message: string; readonly sequence: number; readonly watchReinstall?: WatchReinstall } | null>(null)
  const announce = useCallback((message: string) => { recordAnnouncement(previous => ({ message, sequence: (previous?.sequence ?? 0) + 1 })) }, [])
  /** Takes a message back when it is still the one shown. */
  const withdraw = useCallback((message: string) => { recordAnnouncement(current => current?.message === message ? null : current) }, [])
  useEffect(() => announcement?.watchReinstall?.(() => {
    recordAnnouncement(current => current === announcement ? null : current)
  }), [announcement])
  const { entries: cards, loadedKernels: inboxLoadedKernels, served: servedInboxes } = usePersonInboxWithLoaded(navigator, outline)
  const activeAgentCalls = useActiveAgentCalls(navigator, kernelChoicesOutline, cards, announce)
  const hasAppSound = useAppSound(navigator, kernelChoicesOutline.filter(kernel => kernel.availability.listed && kernel.id !== local).map(kernel => kernel.id).join("\n"))
  const inboxCardState = useInboxCardState(navigator, announce)
  const [incomingCallErrors, setIncomingCallErrors] = useState<ReadonlyMap<string, string>>(() => new Map())
  const clearIncomingCallError = useCallback((key: string) => {
    setIncomingCallErrors(current => {
      if (!current.has(key)) return current
      const next = new Map(current)
      next.delete(key)
      return next
    })
  }, [])
  // Like every error on a call screen, it goes by itself.
  useEffect(() => {
    if (incomingCallErrors.size === 0) return
    const timer = setTimeout(() => setIncomingCallErrors(new Map()), agentCallErrorDismissMs)
    return () => clearTimeout(timer)
  }, [incomingCallErrors])
  const inboxAnswer = useInboxAnswer(navigator, {
    onFailure: (message, entry) => {
      if (entry.card.kind === "needs_you" && entry.card.interaction.cardType === "incoming_call") {
        setIncomingCallErrors(current => new Map(current).set(entry.key, message))
      }
    },
  })
  const [answeringCalls, setAnsweringCalls] = useState<ReadonlySet<string>>(() => new Set())
  const [claimedRemoteCall, setClaimedRemoteCall] = useState<{ readonly kernelId: KernelId; readonly callId: string; readonly streamId?: string } | null>(null)
  const inboxCalls = useMemo(
    () => cards.filter(entry => !entry.reconnecting && entry.card.kind === "needs_you" && entry.card.interaction.cardType === "incoming_call"),
    [cards],
  )
  const startingCalls = useStartingCalls(ringingCalls, local ?? null, outline, inboxCalls)
  const incomingCalls = startingCalls.entries.length > 0 ? startingCalls.entries : inboxCalls
  const requestedIncomingAgent = useRequestedIncomingAgentCalls({
    incomingCalls,
    answeringCalls,
    activeAgentCalls: activeAgentCalls.entries,
    answeredCalls: activeAgentCalls.answered,
    orphanDismissMs: agentCallErrorDismissMs,
  })
  useEffect(() => {
    if (incomingCallErrors.size === 0) return
    const activeKeys = new Set(incomingCalls.map(entry => entry.key))
    setIncomingCallErrors(current => {
      let changed = false
      for (const key of current.keys()) {
        if (!activeKeys.has(key) && !answeringCalls.has(key)) { changed = true; break }
      }
      if (!changed) return current
      const next = new Map<string, string>()
      for (const [key, value] of current) {
        if (activeKeys.has(key) || answeringCalls.has(key)) next.set(key, value)
      }
      return next
    })
  }, [incomingCalls, answeringCalls, incomingCallErrors.size])
  const { capable, nonSms, total: messagesUnread } = useMessagesUnread(navigator, kernelChoicesOutline)
  const smsKernels = useMemo(() => capable.size === 0 ? [] : kernelChoicesOutline.filter(k => capable.has(k.id)), [kernelChoicesOutline, capable])
  // The Notification center tile counts what waits for the person, as its Inbox tab does; Settings counts the updates waiting on the selected machine.
  const noticePrincipal = session.status === "ready" ? session.principal : null
  const shellPrincipal = session.status === "ready" ? session.principal : session.status === "loading" ? identity.lastPrincipal() : null
  const stores = useReachableStores(navigator, kernelChoicesOutline, storage, shellPrincipal)
  const machineServices = useMachineServices(storage, shellPrincipal, {
    voiceCapable: activeAgentCalls.voiceCapable,
    nonVoice: activeAgentCalls.nonVoice,
    smsCapable: capable,
    nonSms,
  })
  const kiosk = useMemo(() => {
    const view = host.ownerDocument.defaultView
    return view && kioskWindow(view, href) ? view : null
  }, [host, href])
  const compact = useCompact()
  const phone = useKioskPhone(kiosk, href, local)
  const topInset = phone?.height
  const localKernelId = local ?? (phone?.machine as KernelId | undefined) ?? null
  // One array per Inbox change: the banner keeps each change until its chunk is in.
  const inbox = useMemo(() => cards.filter(entry => askedOnThisDevice(entry, localKernelId) && (entry.card.kind !== "needs_you" ||
    (entry.card.interaction.cardType !== "incoming_call" && !activeAgentCalls.entries.some(call => call.handover === entry)))), [cards, activeAgentCalls.entries, localKernelId])
  const notSavingKey = inbox.filter(isSavingStopped).map(entry => entry.kernel.id).sort().join("\n")
  const notSaving = useMemo<ReadonlySet<string>>(() => new Set(notSavingKey ? notSavingKey.split("\n") : []), [notSavingKey])
  const componentUpdates = useComponentUpdates(navigator, kernelChoicesOutline, storage, notSaving)
  const handset = compact && topInset ? localKernelId : null
  const rawSelectedMachine = useSelectedMachineState(storage, shellPrincipal, kernelChoicesOutline, localKernelId, !!handset)
  const change = session.status === "ready" ? session.change : null
  const selectMachine = useCallback((id: KernelId) => {
    rawSelectedMachine.select(id)
    change?.(current => switchShellMachine(current, id))
  }, [rawSelectedMachine.select, change])
  const selectedMachine = useMemo(() => ({ kernel: rawSelectedMachine.kernel, select: selectMachine, handset }), [rawSelectedMachine.kernel, selectMachine, handset])
  const selectedUpdateKernel = selectedMachine.kernel?.id ?? null
  const continuityKernelId = localKernelId ?? (compact ? selectedUpdateKernel : null)
  useLayoutEffect(() => {
    if (change && selectedUpdateKernel) change(current => switchShellMachine(current, selectedUpdateKernel))
  }, [change, selectedUpdateKernel])
  const settingsUpdateBadgeCount = componentUpdates.countForKernel(selectedUpdateKernel)
  const notificationsBadgeCount = waitingCount(inbox)
  const badges = useMemo(() => ({ notifications: notificationsBadgeCount, settings: settingsUpdateBadgeCount, messages: messagesUnread }), [notificationsBadgeCount, settingsUpdateBadgeCount, messagesUnread])
  const dismissNotice = useCallback((entry: InboxEntry) => inboxCardState.change.run([entry], { dismiss: true }), [inboxCardState.change])
  const readNotice = useCallback((entry: InboxEntry) => inboxCardState.change.run([entry], { read: true }), [inboxCardState.change])
  const personNotices = usePersonNotices(inbox, dismissNotice, readNotice)
  const browserLinkNonce = useRef(Date.now())
  const openKioskWebLinkRef = useRef<(url: URL) => boolean>(() => false)
  const openKioskWebLink = useCallback((url: URL) => openKioskWebLinkRef.current(url), [])
  const kioskLink = useMemo(() => kiosk ? (href: string) => openKioskLink(kiosk, href, announce, openKioskWebLink) : null, [kiosk, announce, openKioskWebLink])
  useLayoutEffect(() => kiosk ? keepLinksInKiosk(kiosk, announce, openKioskWebLink) : undefined, [kiosk, announce, openKioskWebLink])
  useLayoutEffect(() => kiosk ? reportGlassIn(kiosk.document) : undefined, [kiosk])
  const [shellNoticeQueue, setShellNoticeQueue] = useState<readonly ShellNotice[]>([])
  const shellNotice = shellNoticeQueue[0]
  useEffect(() => {
    setShellNoticeQueue([])
    if (!shellNotices || !noticePrincipal) return
    return shellNotices(notices => setShellNoticeQueue(before => [...before, ...notices]))
  }, [shellNotices, noticePrincipal])
  const { current: download, dismiss: dismissDownload, api: downloadAnnouncements } = useDownloadQueue()
  // The remembered desk is drawn before Cloud confirms the session (docs/CLIENT_DATA_PLANE.md 14.1): its Environment windows get their models from it, so they draw their remembered records too.
  const environmentState = session.status === "ready" ? session.state : session.status === "loading" ? session.preview : null
  const wantsEnvironmentBridge = Boolean(windowPopoutTarget(href)) || (environmentState?.desks.some(desk => desk.windows.some(frame => tabsForFrame(frame).some(tab => tab.kind === "environment" || tab.kind === "project"))) ?? false)
  // Once started it stays: the hook keeps a running operation's model across a closed Environment tab, and unmounting it would drop that.
  const [environmentBridgeStarted, setEnvironmentBridgeStarted] = useState(false)
  useEffect(() => { if (wantsEnvironmentBridge) setEnvironmentBridgeStarted(true) }, [wantsEnvironmentBridge])
  const needsEnvironmentBridge = environmentBridgeStarted || wantsEnvironmentBridge
  const pendingEnvironmentMessages = useRef<{ readonly kind: "receive" | "report"; readonly frame: WindowFrame; readonly value: unknown }[]>([])
  const fallbackEnvironment = useMemo<EnvironmentPopoutsState>(() => ({
    ...idleEnvironment,
    content: {
      version: 0,
      read: () => [],
      receive: (frame, value) => { pendingEnvironmentMessages.current.push({ kind: "receive", frame, value }) },
      receiveReport: (frame, value) => { pendingEnvironmentMessages.current.push({ kind: "report", frame, value }) },
    },
  }), [])
  const [environment, setEnvironment] = useState<EnvironmentPopoutsState>(fallbackEnvironment)
  const handleEnvironmentState = useCallback((next: EnvironmentPopoutsState) => {
    setEnvironment(next)
    if (pendingEnvironmentMessages.current.length > 0) {
      const queued = pendingEnvironmentMessages.current.splice(0)
      for (const message of queued) {
        if (message.kind === "receive") next.content.receive(message.frame, message.value)
        else next.content.receiveReport(message.frame, message.value)
      }
    }
  }, [])
  useEffect(() => {
    if (!needsEnvironmentBridge) {
      pendingEnvironmentMessages.current.length = 0
      setEnvironment(fallbackEnvironment)
    }
  }, [needsEnvironmentBridge, fallbackEnvironment])
  const popoutTarget = useMemo(() => windowPopoutTarget(href), [href])
  const [initialPopups, setInitialPopups] = useState<readonly InitialPopoutHandle[]>([])
  const pendingPopoutSourceRef = useRef<{ readonly principal: string; readonly source: string; readonly storageUnavailable: boolean } | null>(null)
  const [popoutsBridgeStarted, setPopoutsBridgeStarted] = useState(false)
  const wantsPopoutsBridge = popoutTarget !== null || initialPopups.length > 0 || hasPoppedOutWindows(session.status === "ready" ? session.state : null)
  useEffect(() => { if (wantsPopoutsBridge) setPopoutsBridgeStarted(true) }, [wantsPopoutsBridge])
  const needsPopoutsBridge = popoutsBridgeStarted || wantsPopoutsBridge
  const [livePopouts, setLivePopouts] = useState<WindowPopoutsState | null>(null)
  const livePopoutsRef = useRef<WindowPopoutsState | null>(null)
  livePopoutsRef.current = livePopouts
  const popoutSessionRef = useRef(session)
  popoutSessionRef.current = session
  const popoutHrefRef = useRef(href)
  popoutHrefRef.current = href
  const handlePopoutsState = useCallback((next: WindowPopoutsState) => {
    livePopoutsRef.current = next
    setLivePopouts(next)
  }, [])
  const popoutFallbackActions = useMemo(() => ({
    showRoom: (tab: WindowTab) => {
      if (livePopoutsRef.current) return livePopoutsRef.current.showRoom(tab)
      const current = popoutSessionRef.current
      if (current.status !== "ready" || !shownRoomTab(current.state, tab)) return false
      current.change(state => applyWindowPopoutAction(state, { kind: "room", tab }))
      return true
    },
    isPoppedOut: (frameId: string) => livePopoutsRef.current?.isPoppedOut(frameId) ?? false,
    open: (deskId: string, frameId: string): { readonly opened: true } | { readonly opened: false; readonly reason: string } => {
      if (livePopoutsRef.current) return livePopoutsRef.current.open(deskId, frameId)
      const current = popoutSessionRef.current
      if (current.status !== "ready") return { opened: false, reason: "The shell is still loading." }
      const view = document.defaultView!
      if (typeof view.BroadcastChannel !== "function") {
        reportUiError("popout.open", "This browser has no BroadcastChannel")
        return { opened: false, reason: "This browser has no BroadcastChannel" }
      }
      const cachedSource = pendingPopoutSourceRef.current?.principal === current.principal ? pendingPopoutSourceRef.current : null
      const resolvedSource = cachedSource ?? { principal: current.principal, ...popoutSourceId(view, current.principal) }
      pendingPopoutSourceRef.current = resolvedSource
      const { source, storageUnavailable } = resolvedSource
      const url = new URL(popoutHrefRef.current)
      url.searchParams.set("popout", frameId); url.searchParams.set("desk", deskId); url.searchParams.set("source", source)
      const popup = view.open(url.toString(), `chariox-popout-${source}-${deskId}-${frameId}`)
      if (!popup) {
        reportUiError("popout.open", "The browser blocked the pop-up")
        return { opened: false, reason: "The browser blocked the pop-up" }
      }
      setInitialPopups(previous => [...previous, { deskId, frameId, popup, source, storageUnavailable }])
      return { opened: true }
    },
    close: (frameId: string) => {
      if (livePopoutsRef.current) { livePopoutsRef.current.close(frameId); return }
      const current = popoutSessionRef.current
      if (current.status === "ready") current.change(state => closeWindow(state, frameId))
    },
    focus: (frameId: string, tabId?: string, agentId?: string) => livePopoutsRef.current?.focus(frameId, tabId, agentId) ?? false,
    returnWindow: () => { livePopoutsRef.current?.returnWindow() },
    changeWindows: (action: WindowPopoutAction) => {
      if (livePopoutsRef.current) { livePopoutsRef.current.changeWindows(action); return }
      const current = popoutSessionRef.current
      if (current.status === "ready") current.change(state => applyWindowPopoutAction(state, action))
    },
  }), [])
  const popouts = useMemo<WindowPopoutsState>(() => ({
    ...popoutFallbackActions,
    child: livePopouts ? livePopouts.child : popoutTarget !== null,
    state: livePopouts ? livePopouts.state : null,
  }), [popoutFallbackActions, livePopouts, popoutTarget])
  const passkeys = useMemo(() => createDeferredPasskeyHub({ openLink: navigator.openViewLink, retryPolicy: id => kernelRetryPolicy(navigator.kernels, id), userAppViews: multidomainEnabled }), [navigator])
  const signedOut = cloudSignedOut(kernelChoicesOutline)
  const localRestarted = localSessionRestarted(kernelChoicesOutline)
  useEffect(() => () => passkeys.close(), [passkeys])
  // An App install waits for its owner on the kernel it was started on, wherever that owner looks: every machine that answers is followed, not only those with an open Room.
  const answering = answeringKernelIds(kernelChoicesOutline)
  useEffect(() => {
    const stops = answering.split("\n").filter(Boolean).map(id => passkeys.retain(id as KernelId))
    return () => { for (const stop of stops) stop() }
  }, [passkeys, answering])
  useNewRoomWarmth(navigator, host)
  useIdleWindowsLoad(host, compact ? phoneWarmup : undefined)
  usePhoneKeyboard(host)
  const favoriteRooms = useFavoriteRooms(storage, session.status === "ready" ? session.principal : null)
  const roomFavoritesRef = useRef<readonly string[]>([])
  const nextRoomFavorites = useMemo(() => outline.flatMap(kernel => {
    const synced = kernelPinsRooms(kernel)
    return kernel.projects.flatMap(project => project.rooms.filter(entry => synced
      ? entry.room.pinned === true
      : favoriteRooms.favorites.includes(favoriteRoomKey(kernel.id, entry.room.id)))
      .map(entry => favoriteRoomKey(kernel.id, entry.room.id)))
  }), [outline, favoriteRooms.favorites])
  if (nextRoomFavorites.length !== roomFavoritesRef.current.length || nextRoomFavorites.some((key, i) => key !== roomFavoritesRef.current[i])) {
    roomFavoritesRef.current = nextRoomFavorites
  }
  const roomFavorites = roomFavoritesRef.current
  const favoritesRef = useRef<FavoriteEntries>(emptyFavoriteEntries)
  const nextFavorites = useMemo(() => favoriteEntries(outline, roomFavorites), [outline, roomFavorites])
  if (!sameFavoriteEntries(favoritesRef.current, nextFavorites)) {
    favoritesRef.current = nextFavorites
  }
  const favorites = favoritesRef.current
  const [creatingWorkflow, setCreatingWorkflow] = useState(false)
  const [panelChoice, setPanelChoice] = useState<PanelChoice | null>(null)
  // What the agents panel shows goes to the screen's state only: a keystroke in its search redraws the UI surface, not the shell.
  const [panelShows] = useState(() => createStore<PanelShows | null>(null))
  const [showPanel] = useState(() => (shows: PanelShows) => panelShows.update(() => shows))
  const [overlay, setOverlay] = useState<Overlay | null>(null)
  const [overlayQuery, setOverlayQuery] = useState<string | undefined>(undefined)
  const [promptRequest, setPromptRequest] = useState<{ kind: "newRoom"; sequence: number } | null>(null)
  const requestPrompt = useCallback((kind: "newRoom") => setPromptRequest(previous => ({ kind, sequence: (previous?.sequence ?? 0) + 1 })), [])
  const panelOverlay = useOverlayPanel()
  const [device] = useState(() => deviceKind(host.ownerDocument.defaultView, storage))
  const claimRemoteCall = useCallback((claim: { readonly kernelId: KernelId; readonly callId: string; readonly streamId?: string }) => {
    const onThisDevice = localKernelId ? localKernelId === claim.kernelId : (device === "phone" || compact)
    if (onThisDevice) return
    setClaimedRemoteCall(claim)
  }, [localKernelId, device, compact])
  const releaseRemoteCall = useCallback((kernelId: KernelId, callId: string) => {
    setClaimedRemoteCall(current => current && current.kernelId === kernelId && current.callId === callId ? null : current)
  }, [])
  useEffect(() => {
    if (!storage.read(deviceKindKey)) storage.write(deviceKindKey, device)
  }, [storage, device])
  const layout = usePersonLayout(device, look.changeLayout)
  const machineApps = useMachineApps(navigator, kernelChoicesOutline)
  const calendarFor = (id: KernelId | null) => machineApps.find(app => app.kernelId === id && app.appId === "com.chariox.calendar" && app.channel === "release")
  const dock = useDock(layout, machineApps)
  const appIcons = useMemo(() => windowAppIcons(machineApps), [machineApps])
  const [uninstallTarget, setUninstallTarget] = useState<UninstallAppTarget | null>(null)
  const [appUninstallRevision, setAppUninstallRevision] = useState(0)
  const handleAppUninstalled = useCallback((target: UninstallAppTarget, watchReinstall: WatchReinstall) => {
    setUninstallTarget(null)
    setAppUninstallRevision(current => current + 1)
    const dockId = installedAppDockId(target.kernelId, target.installationId)
    if (dock.preferences.kept.includes(dockId)) dock.remove(dockId)
    change?.(current => closeAppViewTabs(current, target.kernelId, target.installationId))
    recordAnnouncement(previous => ({ message: `${target.name} uninstalled`, sequence: (previous?.sequence ?? 0) + 1, watchReinstall }))
  }, [dock, change, recordAnnouncement])
  const requestAppUninstall = useCallback((app: UninstallAppTarget) => {
    setUninstallTarget({
      kernelId: app.kernelId,
      kernelName: app.kernelName,
      installationId: app.installationId,
      appId: app.appId,
      name: app.name,
      ...(app.channel ? { channel: app.channel } : {}),
      ...(app.generation ? { generation: app.generation } : {}),
    })
  }, [])
  const agentsPanel = useAgentsPanel(layout, compact, shellPrincipal, panelOverlay)
  useEffect(() => {
    if (!agentsPanel.open) panelShows.update(() => null)
  }, [agentsPanel.open, panelShows])
  const totals = usePersonAgentTotals(navigator, { outline, kernels })
  const startButton = useCallback(() => host.querySelector<HTMLElement>(".shell[data-phone-window=true] [data-window-start], [data-dock-start]"), [host])
  const selectedMachineRef = useRef(selectedMachine)
  selectedMachineRef.current = selectedMachine
  const pendingRoomOpen = useRef(0)
  const openRoom = useCallback((room: RoomLaunch) => {
    const tab: WindowTab = { id: "", title: room.title, kind: "room", kernel: room.kernelId, roomId: room.sessionId, ...(room.agentId ? { agentId: room.agentId } : {}), ...(room.revealHit ? { revealHit: room.revealHit } : {}) }
    const token = ++pendingRoomOpen.current
    if (popouts.showRoom(tab)) return Promise.resolve()
    const show = () => { if (pendingRoomOpen.current === token) popouts.changeWindows({ kind: "room", tab }) }
    if (!popouts.child && !compact) {
      const held = roomViews.hold(navigator, room.kernelId, room.sessionId, room.agentId ? { agentId: room.agentId } : undefined)
      const finish = () => { show(); setTimeout(held.release, 0) }
      if (!roomReadyForFirstPaint(held.views.room)) return waitForRoomReady(held.views.room, 160).then(finish)
      finish()
      return Promise.resolve()
    }
    if (!popouts.child) roomViews.open(navigator, room.kernelId, room.sessionId, room.agentId)
    show()
    return Promise.resolve()
  }, [popouts.showRoom, popouts.child, popouts.changeWindows, roomViews, navigator, compact])
  const [settingsRequest, setSettingsRequest] = useState<SettingsRequest | null>(null)
  const [machinesFocus, setMachinesFocus] = useState<MachinesFocus | null>(null)
  const settingsRequestSequence = useRef(0)
  const acknowledgeSettingsRequest = useCallback((handled: SettingsRequest) => {
    setSettingsRequest(pending => pending === handled ? null : pending)
  }, [])
  const openSettings = useCallback((request: SettingsRequest | null = null) => {
    if (compact && agentsPanel.open) agentsPanel.setOpen(false)
    setOverlay(null)
    setSettingsRequest(request)
    change?.(state => openProgram(state, { programId: "settings", kernelId: null }))
  }, [change])
  // Opening another machine's Vault selects that machine and opens its Vault window.
  const openVaultForAction = useCallback((kernel: OutlineKernel) => {
    if (kernel.id !== selectedMachineRef.current.kernel?.id) selectedMachineRef.current.select(kernel.id)
    popouts.changeWindows({ kind: "program", launch: { programId: "vault", kernelId: kernel.id, unlockVault: true } })
  }, [popouts.changeWindows])
  const openVaultById = useCallback((kernelId: KernelId) => {
    const kernel = kernelChoicesOutlineRef.current.find(candidate => candidate.id === kernelId)
    if (kernel) openVaultForAction(kernel)
  }, [openVaultForAction])
  const openMachinesRow = useCallback((processId: string) => {
    setMachinesFocus(previous => ({ processId, sequence: (previous?.sequence ?? 0) + 1 }))
    change?.(state => openProgram(state, { programId: "machines", kernelId: null }))
  }, [change])
  const openSettingsSection = useCallback((section: SettingsRequest["section"], kernelId: KernelId | null) =>
    openSettings({ section, kernelId, sequence: ++settingsRequestSequence.current }), [openSettings])
  const openDictationSettings = useCallback((kernelId: KernelId | null) => openSettingsSection("dictation", kernelId), [openSettingsSection])
  const openAccounts = useCallback((kernelId: KernelId) => openSettingsSection("accounts", kernelId), [openSettingsSection])
  const openCallAgentRemedy = useCallback((kernelId: KernelId, remedy: CallAgentRemedy) => {
    if (remedy === "call_agent") openSettings({ section: "dictation", kernelId, callAgent: true, sequence: ++settingsRequestSequence.current })
    else openSettingsSection(remedy, kernelId)
  }, [openSettings, openSettingsSection])
  const openMessages = useCallback((kernelId: KernelId, threadId?: string, peer?: string) => {
    setOverlay(null)
    change?.(state => openProgram(state, { programId: "messages", kernelId, ...(threadId ? { threadId } : {}), ...(peer ? { peer } : {}) }))
  }, [change])
  const openPhone = useCallback((kernelId: KernelId, target?: string, callId?: string) => {
    if (kernelId !== selectedMachineRef.current.kernel?.id) selectedMachineRef.current.select(kernelId)
    const phoneTarget = target === "keypad" || target === "recents" || target === "contacts"
      ? { phoneTab: target as "keypad" | "recents" | "contacts", ...(callId ? { phoneCallId: callId } : {}) }
      : target
        ? { dialNumber: target }
        : {}
    change?.(state => openProgram(state, { programId: "phone", kernelId, ...phoneTarget }))
  }, [change])
  const openContacts = useCallback((kernelId: KernelId, importPath?: string) => {
    change?.(state => openProgram(state, { programId: "contacts", kernelId, ...(importPath ? { importPath } : {}) }))
  }, [change])
  // Software Update shows the selected machine, so the press selects the one it is about.
  const openSoftwareUpdate = useCallback((kernelId: KernelId) => {
    if (kernelId !== selectedMachineRef.current.kernel?.id) selectedMachineRef.current.select(kernelId)
    openSettingsSection("updates", null)
  }, [openSettingsSection])
  const openMachineUpdate = useCallback((kernelId: KernelId) => openSettingsSection("updates", kernelId), [openSettingsSection])
  const openAppSettings = useCallback((kernelId: KernelId) => openSettingsSection("apps", kernelId), [openSettingsSection])
  const bannerOpenAppRef = useRef<((kernelId: KernelId, appId: string, item?: OpenAppItem) => boolean) | null>(null)
  const registerBannerOpenApp = useCallback((fn: ((kernelId: KernelId, appId: string, item?: OpenAppItem) => boolean) | null) => {
    bannerOpenAppRef.current = fn
  }, [])
  const onNewRoom = useCallback(() => requestPrompt("newRoom"), [requestPrompt])
  // A person with no kernel yet starts in Settings, at the section that adds one: Add this machine on Chariox Cloud, the pairing form without it.
  const { inviteUnavailable, dismissInvite } = useStartupTarget({
    href, ready: session.status === "ready", navigator, outline, directoryLoading: directoryState === "loading", invites, openRoom,
    openWorkflow: workflow => change?.(state => openWorkflowWindow(state, { id: "", title: workflow.title, kernel: workflow.kernelId, roomId: workflow.sessionId, workflowId: workflow.workflowId })),
    announce, openSettings,
    leaveAddress: () => {
      const view = host.ownerDocument.defaultView
      if (!view) return
      const preserved = new URLSearchParams()
      try {
        const current = new URL(view.location.href).searchParams
        for (const key of ["local_ui", "kiosk", "top_inset", "local_wifi", "machine"]) {
          const value = current.get(key)
          if (value !== null) preserved.set(key, value)
        }
      } catch { /* fallback to bare /terminal */ }
      const query = preserved.toString()
      view.history.replaceState(null, "", query ? `/terminal?${query}` : "/terminal")
    },
  })
  const firstScreen = useRef(false)
  const noKernels = directoryState === "ready" && kernelChoicesOutline.length === 0
  const listing = useMemo(() => ({ directory: directoryState === "loading", kernels: loadingRoomListKernels(kernelChoicesOutline) }), [directoryState, kernelChoicesOutline])
  const hasEnrollment = Boolean(machineEnrollment) || hasContributedEnrollment(extensions)
  useEffect(() => {
    if (!hasEnrollment || !noKernels || session.status !== "ready" || firstScreen.current) return
    firstScreen.current = true
    openSettings()
  })
  const [topBarAutoHide, setTopBarAutoHide] = useState(() => loadTopBarAutoHide(storage))
  const toggleTopBar = () => {
    const next = !topBarAutoHide
    const saved = saveTopBarAutoHide(storage, next)
    setTopBarAutoHide(next)
    if (saved.saved) announce(next ? "Top bar can collapse" : "Top bar fixed"); else reportUiError("top-bar.save", saved.reason)
  }
  const [headersHidden, setHeadersHidden] = useState(() => loadHeadersHidden(storage))
  const toggleHeaders = () => {
    const next = !headersHidden
    const saved = saveHeadersHidden(storage, next)
    setHeadersHidden(next)
    if (!saved.saved) reportUiError("headers-hidden.save", saved.reason)
  }
  const desktopPrompt = useDesktopPromptHidden(storage, noticePrincipal)
  const fullscreen = useFullscreen()
  const dictationKernel = session.status === "ready" ? promptTargetKernel(resolvePromptTarget(shellPromptContext(session.state), room => agents[room.kernelId]?.[room.sessionId]?.filter(agent => !agent.hidden).map(agent => agent.id))) : null
  const { state: providerUsageState, setMenuOpen: setUsageViewerOpen, setPanelOpen: setPanelUsageOpen, refreshKernel: refreshProviderUsageKernel, refreshStaleKernel: refreshStaleProviderUsageKernel } = useOptionalProviderUsage(navigator, storage, session.status === "ready" ? session.principal : null)
  const phoneKernel = handset && !popouts.child ? kernels.byId[handset]?.id ?? null : null
  const agentAccess = useMemo(() => agentAccessThrough(navigator), [navigator])
  const settingsBase = useMemo(() => ({ phoneKernel, localKernelId, storage, principal: noticePrincipal, look, device, kernels: kernelChoicesOutline, onUninstallApp: requestAppUninstall, ...(navigator.canForgetKernels !== false ? { forgetKernel: async (id: KernelId) => { const result = await navigator.forgetKernel(id); if (!result.changed) throw new Error(result.reason) } } : {}), restartKernel: restartKernelThrough(navigator), agentAccess, ...(navigator.watchKernelRemovals && navigator.undoKernelRemoval ? { watchKernelRemovals: navigator.watchKernelRemovals, undoKernelRemoval: navigator.undoKernelRemoval } : {}), onShortcuts: () => setOverlay("shortcuts"), dictation: navigator.dictation, voiceNavigator: navigator, microphone: dictation, callNavigator: navigator, toolLoading: navigator.toolLoading, dictationKernel, ...(roomBrowser ? { roomBrowser } : {}), ...(extensions?.settings ? { extensions: extensions.settings } : {}), ...(extensions?.settings?.renderOutdatedUpgrade ? { renderOutdatedUpgrade: extensions.settings.renderOutdatedUpgrade } : {}), request: settingsRequest, acknowledgeRequest: acknowledgeSettingsRequest, updates: componentUpdates }), [phoneKernel, dictation, storage, noticePrincipal, look, device, kernelChoicesOutline, requestAppUninstall, navigator, agentAccess, dictationKernel, roomBrowser, extensions?.settings, settingsRequest, acknowledgeSettingsRequest, componentUpdates])
  const settingsFor = useMemo(() => {
    const cache = new WeakMap<ProviderAccountsRegistry, { readonly usage: ProviderUsageAccountsSlice; readonly services: SettingsServices }>()
    return (accountRegistry: ProviderAccountsRegistry, usage: ProviderUsageAccountsSlice = emptyProviderUsageAccounts): SettingsServices => {
      const cached = cache.get(accountRegistry)
      if (cached && cached.usage === usage) return cached.services
      const services: SettingsServices = {
        ...settingsBase,
        ...(machineEnrollment ? { machineEnrollment } : {}),
        accounts: { registry: accountRegistry, notify: announce, openVault: openVaultForAction, usageSummaries: usage.accountSummaries, usageFreshness: usage.accountUsageFreshness, usageAlerts: usage.accountAlerts, refreshUsageKernel: refreshProviderUsageKernel, refreshStaleUsageKernel: refreshStaleProviderUsageKernel, navigator, setUsageViewerOpen },
      }
      cache.set(accountRegistry, { usage, services })
      return services
    }
  }, [settingsBase, machineEnrollment, announce, openVaultForAction, refreshProviderUsageKernel, refreshStaleProviderUsageKernel, navigator, setUsageViewerOpen])

  const [pendingApp, setPendingApp] = useState<DockAppId | null>(null)
  // In the focused Room, the workflow is created at once; with no Room in focus, its window opens on an empty canvas where the
  // person picks the Room.
  const newWorkflowWindow = useCallback(() => {
    if (!change || creatingWorkflow || session.status !== "ready") return
    setOverlay(null)
    const focused = selectedWorkflowRoom(session.state)
    const room = focused && typeof focused.kernel === "string" && typeof focused.roomId === "string" ? { kernelId: focused.kernel as KernelId, id: focused.roomId } : null
    if (!room || !workflowRoomReady(navigator, room)) { change(current => openWindow(current, { id: "", kind: "workflow", title: "New workflow" })); return }
    setCreatingWorkflow(true)
    void createWorkflowIn(navigator, roomViews, room, tab => change(current => openWindow(current, tab))).catch(error => announce(failureText(error))).finally(() => setCreatingWorkflow(false))
  }, [change, creatingWorkflow, session, navigator, roomViews, announce])
  const closeOverlay = useCallback(() => setOverlay(null), [])
  const openNewRoomFromOverlay = useCallback(() => { setOverlay(null); requestPrompt("newRoom") }, [requestPrompt])
  const openRoomFromOverlay = useCallback((room: RoomLaunch) => {
    setOverlay(null)
    void openRoom(room).catch(error => reportUiError("room.open", error))
  }, [openRoom])
  // A click during cold discovery belongs to the person until the directory answers.
  // Its empty initial list is not evidence that they have no machine.
  useEffect(() => {
    if (!pendingApp || !change || session.status !== "ready") return
    const outcome = openDockApp(session.state, pendingApp, selectedMachine.kernel, directoryState === "ready")
    if (outcome.kind === "waiting") return
    setPendingApp(null)
    if (outcome.kind === "problem") reportUiError("dock-app", outcome.message)
    else if (outcome.kind === "changed") change(current => {
      const latest = openDockApp(current, pendingApp, selectedMachine.kernel)
      return latest.kind === "changed" ? latest.state : current
    })
  }, [pendingApp, change, session, selectedMachine.kernel, directoryState])
  const selectMachineIfDifferent = useCallback((kernelId: KernelId) => {
    if (kernelId !== selectedMachine.kernel?.id) selectedMachine.select(kernelId)
  }, [selectedMachine])
  const openShellAppView = useAppViews(popouts.changeWindows, selectMachineIfDifferent)
  const chooseOverviewWindow = useCallback((deskId: string, windowId: string, tabId: string) => {
    setOverlay(null)
    // A window open in its own browser tab is brought forward there, showing the chosen tab.
    if (popouts.focus(windowId, tabId)) return
    change?.(current => {
      const currentDesk = activeDesk(current)
      const target = current.activeDeskId === deskId
        ? currentDesk.windows.find(frame => frame.id === windowId)
        : undefined
      if (target && currentDesk.focusedWindowId === windowId && !target.minimized && activeTabForFrame(target).id === tabId) {
        return current
      }
      return bringTabForward(switchDesk(current, deskId), windowId, tabId)
    })
  }, [popouts.focus, change])
  const hostRef = useRef(host)
  hostRef.current = host
  const returnToDesk = useCallback(() => {
    dismissPhoneOverlays(hostRef.current)
    setOverlay(null)
    setOverlayQuery(undefined)
    change?.(clearActiveDeskFocus)
  }, [change])
  const onPhoneCloseTab = useCallback((id: string, tab: string) => change?.(state => closeWindowTab(state, id, tab)), [change])
  const onOpenDesks = useCallback(() => setOverlay("desks"), [])
  const onOpenShortcuts = useCallback(() => setOverlay("shortcuts"), [])
  const actions: ShellOpeners = {
    openProject: (kernel, project) => { if (compact && agentsPanel.open) agentsPanel.setOpen(false); setOverlay(null); change?.(state => openProjectWindow(state, kernel.id, project)) },
    openEnvironment: (kernel, project) => { if (compact && agentsPanel.open) agentsPanel.setOpen(false); setOverlay(null); change?.(state => openEnvironmentWindow(state, kernel.id, project)) },
    openApp: feature => {
      if (compact && agentsPanel.open) agentsPanel.setOpen(false)
      if (feature !== "apps") setOverlay(null)
      if (compact && feature === "desktop") { returnToDesk(); return }
      if (feature === "settings") { openSettings(); return }
      setPendingApp(null)
      if (!change || session.status !== "ready") return
      const eligible = feature === "messages" ? smsKernels : feature === "store" ? stores : null
      const target = eligible ? eligible.find(entry => entry.id === selectedMachine.kernel?.id) ?? eligible[0] ?? null : selectedMachine.kernel
      if (feature === "store" && !target) return
      const outcome = openDockApp(session.state, feature, target, directoryState === "ready")
      if (outcome.kind === "overview") setOverlay(outcome.of === "room" ? "rooms" : "workflows")
      else if (outcome.kind === "new-workflow") newWorkflowWindow()
      else if (outcome.kind === "apps") setOverlay("apps")
      else if (outcome.kind === "waiting") setPendingApp(feature)
      else if (outcome.kind === "problem") reportUiError("dock-app", outcome.message)
      else {
        // A single-window app whose window is popped out is brought forward in its own browser window.
        const existing = mostRecentlyFocused(session.state.desks.flatMap(desk => desk.windows.filter(frame => isFrameVisibleOnDesk(desk, frame))).filter(frame => tabsForFrame(frame).some(tab => featureId(tab) === feature)))
        if (existing && popouts.focus(existing.id)) return
        const openIt = () => change(current => { const latest = openDockApp(current, feature, target); return latest.kind === "changed" ? latest.state : current })
        if (feature === "terminal" && !existing && target && roomBrowser) {
          const prep = prepareDesktopTerminal(roomBrowser, navigator, target.id, compact)
          if (prep) { void prep.finally(openIt); return }
        }
        openIt()
      }
    },
    toggleProjectPin: async (kernel, project) => {
      if (project.id === null) return
      const result = await navigator.pinProject(kernel.id, project.id, !project.pinned)
      if (!result.changed) { reportUiError("project.pin", result.reason); announce(formatRollbackReason("Couldn’t update pin", result.reason)) }
    },
    toggleRoomFavorite: async (kernel, entry) => {
      if (!kernelPinsRooms(kernel)) {
        favoriteRooms.toggle(favoriteRoomKey(kernel.id, entry.room.id))
        return
      }
      const result = await navigator.pinRoom(kernel.id, entry.room.id, !entry.room.pinned)
      if (!result.changed) { reportUiError("room.pin", result.reason); announce(formatRollbackReason("Couldn’t update favorite", result.reason)) }
    },
    openWorkflow: (kernel, entry, id, title) => { if (compact && agentsPanel.open) agentsPanel.setOpen(false); setOverlay(null); change?.(state => openWorkflowWindow(state, { id: "", title, kernel: kernel.id, roomId: entry.room.id, workflowId: id })) },
    openRoom: (kernel, entry, agentId, at) => {
      shellPerson.current.picks += 1
      if (compact && agentsPanel.open) agentsPanel.setOpen(false)
      setOverlay(null)
      focusOverlay(false)
      if (agentId) { void openRoom({ kernelId: kernel.id, sessionId: entry.room.id, title: entry.room.title, agentId, ...(at ? { revealHit: at } : {}) }).catch(error => reportUiError("room.open", error)); return }
      if (session.status === "ready") {
        const existing = mostRecentlyFocused(session.state.desks.flatMap(desk => desk.windows).filter(frame => tabsForFrame(frame).some(tab => tab.kind === "room" && tab.kernel === kernel.id && tab.roomId === entry.room.id)))
        if (existing && popouts.focus(existing.id)) return
      }
      if (!popouts.child) roomViews.open(navigator, kernel.id, entry.room.id)
      change?.(state => openOrRevealRoomWindow(state, { id: "", title: entry.room.title, kind: "room", kernel: kernel.id, roomId: entry.room.id }))
    },
    warmRoom: (kernel, entry, agentId) => {
      if (!popouts.child) roomViews.warm(navigator, kernel.id, entry.room.id, agentId)
    },
  }
  const actionsRef = useRef(actions)
  actionsRef.current = actions
  const stableFavoriteActions = useMemo<ShellOpeners>(() => ({
    openProject: (kernel, project) => actionsRef.current.openProject(kernel, project),
    openEnvironment: (kernel, project) => actionsRef.current.openEnvironment(kernel, project),
    openApp: feature => actionsRef.current.openApp(feature),
    toggleProjectPin: (kernel, project) => actionsRef.current.toggleProjectPin(kernel, project),
    toggleRoomFavorite: (kernel, entry) => actionsRef.current.toggleRoomFavorite(kernel, entry),
    openWorkflow: (kernel, entry, id, title) => actionsRef.current.openWorkflow(kernel, entry, id, title),
    openRoom: (kernel, entry, agentId) => actionsRef.current.openRoom(kernel, entry, agentId),
    warmRoom: (kernel, entry, agentId) => actionsRef.current.warmRoom?.(kernel, entry, agentId),
  }), [])
  const desktopBuiltins = useMemo<DesktopBuiltins>(() => ({
    kept: dock.preferences.kept,
    badges,
    open: app => actionsRef.current.openApp(app.id),
    menu: dock.setMenu,
    beginDrag: dock.beginDrag,
  }), [dock.preferences.kept, badges, dock.setMenu, dock.beginDrag])
  const popOutWindowForDesktop = useCallback((deskId: string, id: string) => {
    if (compact) change?.(state => revealWindow(switchDesk(state, deskId), id))
    else popouts.open(deskId, id)
  }, [compact, change, popouts.open])
  // The panel names a Room or Project by its machine and id; the stars and openers are the shell's own, so the Desktop's tiles and the panel agree.
  const toggleRoomFavoriteAt = (kernelId: KernelId, roomId: string) => {
    for (const kernel of outline) for (const project of kernel.projects) for (const entry of project.rooms)
      if (kernel.id === kernelId && entry.room.id === roomId) { actions.toggleRoomFavorite(kernel, entry); return }
  }
  const atProject = (kernelId: KernelId, projectId: string, act: (kernel: OutlineKernel, project: OutlineKernel["projects"][number]) => void) => {
    for (const kernel of outline) for (const project of kernel.projects) if (kernel.id === kernelId && project.id === projectId) { act(kernel, project); return }
  }
  const pinnedProjectsRef = useRef<readonly string[]>([])
  const nextPinnedProjects = useMemo(
    () => outline.flatMap(kernel => kernel.projects.flatMap(project => project.pinned && project.id !== null ? [`${kernel.id}/${project.id}`] : [])),
    [outline],
  )
  if (nextPinnedProjects.length !== pinnedProjectsRef.current.length || nextPinnedProjects.some((key, i) => key !== pinnedProjectsRef.current[i])) {
    pinnedProjectsRef.current = nextPinnedProjects
  }
  const pinnedProjects = pinnedProjectsRef.current
  const panePlaces = useMemo(() => session.status === "ready" ? { storage, principal: session.principal } : null, [storage, session.status === "ready" ? session.principal : null])
  const shown = popouts.child ? popouts.state : session.status === "ready" ? session.state : session.status === "loading" ? session.preview : null
  const promptWindow = shown ? shellPromptContext(shown).window : null
  const focusedAgentId = promptWindow?.kind === "room"
    ? promptWindow.activeAgentId ?? agents[promptWindow.room.kernelId]?.[promptWindow.room.sessionId]?.find(agent => !agent.hidden)?.id ?? null
    : null
  const focusedAgentKey = promptWindow?.kind === "room" && focusedAgentId
    ? personAgentKey({ kernel_id: promptWindow.room.kernelId, room_id: promptWindow.room.sessionId, agent_id: focusedAgentId })
    : null
  const desk = shown ? activeDesk(shown) : null
  const phoneFrame = compact ? desk?.windows.find(frame => frame.id === desk.focusedWindowId && !frame.minimized) : undefined
  const needsPhoneLayout = compact && !popouts.child
  const hasInitialVisibleRoom = Boolean(
    desk && (compact
      ? phoneFrame && activeTabForFrame(phoneFrame)?.kind === "room"
      : desk.windows.some(frame => !frame.minimized && activeTabForFrame(frame)?.kind === "room")),
  )
  const phoneBarState = useSyncExternalStore(phoneBarChunk.subscribe, phoneBarChunk.state)
  const phonePromptState = useSyncExternalStore(phonePromptLayoutChunk.subscribe, phonePromptLayoutChunk.state)
  const roomWindowState = useSyncExternalStore(roomWindowChunk.subscribe, roomWindowChunk.state)
  useEffect(() => {
    if (needsPhoneLayout) {
      if (phoneBarState === "loading") void phoneBarChunk.load().catch(() => {})
      if (phonePromptState === "loading") void phonePromptLayoutChunk.load().catch(() => {})
    }
    if (hasInitialVisibleRoom && roomWindowState === "loading") void roomWindowChunk.load().catch(() => {})
  }, [needsPhoneLayout, phoneBarState, phonePromptState, hasInitialVisibleRoom, roomWindowState])
  // Prefetch phone chunks when idle on wide/landscape screens so rotating a phone or narrowing a desktop window
  // switches directly into phone layout on the very next commit with zero wide-layout flash.
  useEffect(() => {
    if (needsPhoneLayout || (phoneBarState !== "loading" && phonePromptState !== "loading")) return
    const run = () => {
      if (phoneBarChunk.state() === "loading") void phoneBarChunk.load().catch(() => {})
      if (phonePromptLayoutChunk.state() === "loading") void phonePromptLayoutChunk.load().catch(() => {})
    }
    const idle = (globalThis as { requestIdleCallback?: (cb: () => void, opts?: { readonly timeout?: number }) => number }).requestIdleCallback
    const cancelIdle = (globalThis as { cancelIdleCallback?: (id: number) => void }).cancelIdleCallback
    if (idle) {
      const id = idle(run, { timeout: 600 })
      return () => { cancelIdle?.(id) }
    }
    const timer = setTimeout(run, 250)
    return () => clearTimeout(timer)
  }, [needsPhoneLayout, phoneBarState, phonePromptState])
  const floatingPromptChunk = useFloatingPromptChunk()
  const [floatingWaitDone, setFloatingWaitDone] = useState(false)
  const waitForInitialFloatingHide = !compact && !popouts.child && desktopPrompt.hidden && floatingPromptChunk.status !== "ready" && floatingPromptChunk.status !== "failed" && !floatingWaitDone
  useEffect(() => {
    if (!waitForInitialFloatingHide) return
    const timer = setTimeout(() => setFloatingWaitDone(true), 80)
    return () => clearTimeout(timer)
  }, [waitForInitialFloatingHide])
  const initialLayoutReady = (!needsPhoneLayout || (phoneBarState !== "loading" && phonePromptState !== "loading"))
    && (!hasInitialVisibleRoom || roomWindowState !== "loading")
    && !waitForInitialFloatingHide
  useLayoutEffect(() => {
    if (!shown || !initialLayoutReady) return
    if (needsPhoneLayout) {
      if (phoneBarState !== "loading" && phoneBarState !== "failed") ensureHeadStyle(host.ownerDocument, "phone-shell", phoneBarState.phoneShellStyles)
      if (phonePromptState !== "loading" && phonePromptState !== "failed") ensureHeadStyle(host.ownerDocument, "phone-prompt", phonePromptState.phonePromptStyles)
    }
    onPrepared()
  }, [shown, initialLayoutReady, needsPhoneLayout, phoneBarState, phonePromptState, host, onPrepared])
  const windowClose = useWindowClose(shown, change ? popouts.close : null)
  const floating = compact && !popouts.child
  const [phoneAssistant, setPhoneAssistant] = useState<{ key: string; roomAgent?: PhoneFloatingRoomAgent | undefined; sequence: number; parkSequence: number; initialMode?: FloatingMode | undefined; focused: boolean } | null>(null)
  const [phoneFloatingMode, setPhoneFloatingMode] = useState<FloatingMode>("mini")
  const [resolvedTalkTarget, setResolvedTalkTarget] = useState<PhonePromptTarget | null>(null)
  const resolvedTalkTargetRef = useRef<PhonePromptTarget | null>(null)
  resolvedTalkTargetRef.current = resolvedTalkTarget
  const parkPhoneAssistant = useCallback(() => {
    setPhoneAssistant(current => current ? { ...current, parkSequence: current.parkSequence + 1 } : null)
  }, [])
  const parkPhoneAssistantForSurface = useCallback(() => {
    setPhoneAssistant(current => {
      const target = resolvedTalkTargetRef.current
      if (!target) return current ? { ...current, parkSequence: current.parkSequence + 1 } : null
      if (target.kind === "assistant" && target.key) {
        if (current && current.key === target.key && !current.roomAgent) {
          return { ...current, parkSequence: current.parkSequence + 1 }
        }
        return { key: target.key, sequence: current?.sequence ?? 0, parkSequence: (current?.parkSequence ?? 0) + 1, initialMode: "right", focused: false }
      }
      if (target.kind === "roomAgent") {
        const key = `room:${target.agent.kernelId}:${target.agent.sessionId}:${target.agent.agentId}`
        if (current && current.key === key && current.roomAgent) {
          return { ...current, parkSequence: current.parkSequence + 1 }
        }
        return {
          key,
          roomAgent: {
            key,
            kernelId: target.agent.kernelId,
            sessionId: target.agent.sessionId,
            agentId: target.agent.agentId,
            name: target.name,
            roomName: target.roomName ?? "",
            machine: target.machineName ?? "",
            status: target.status,
          },
          sequence: current?.sequence ?? 0,
          parkSequence: (current?.parkSequence ?? 0) + 1,
          initialMode: "right",
          focused: false,
        }
      }
      return current ? { ...current, parkSequence: current.parkSequence + 1 } : null
    })
  }, [])
  const rebindRef = useRef<((action: Parameters<typeof useShortcuts>[0]["handlers"] extends never ? never : import("@chariox/terminal-os-model").ShortcutAction, binding: string) => Rebind) | null>(null)
  const carryRef = useRef<CarryControls | null>(null)
  // Automation reads the shown notice; UiSurface adds the Room notice, so a Room notice does not render the shell root.
  const shownNotice = download?.name ?? shellNotice?.message ?? announcement?.message ?? null
  const dismissToast = download ? () => dismissDownload(download.key) : shellNotice ? () => setShellNoticeQueue(queue => queue.slice(1)) : announcement ? () => recordAnnouncement(null) : undefined
  const [uiPresence] = useState(() => createStore(noPresence))
  // The Apps an agent may open by name (`app.open_installed`): the machines' own lists, the ones the Apps launcher shows.
  const readyState = session.status === "ready" ? session.state : null
  const uiSurfaceHasRoomTab = readyState !== null && readyState.desks.some(candidate => candidate.windows.some(frame => typeof activeTabForFrame(frame).roomId === "string"))
  const uiSurfaceOutline = uiSurfaceHasRoomTab ? outline : kernelChoicesOutline
  const uiSurfaceTheme = look.current().theme
  const desktopPromptControlRef = useRef<((hidden: boolean) => void) | null>(null)
  const promptActiveForWidenRef = useRef<() => boolean>(() => false)
  const [promptKeptShown, setPromptKeptShown] = useState(false)
  const floatingPromptReady = floatingPromptChunk.status === "ready"
  const floatingPromptLoading = floatingPromptChunk.status !== "ready" && floatingPromptChunk.status !== "failed"
  const desktopPromptWantsHidden = !compact && !popouts.child && desktopPrompt.hidden
  const effectiveDesktopPromptHidden = desktopPromptWantsHidden && floatingPromptReady && !promptKeptShown
  const [floatingPendingTimedOut, setFloatingPendingTimedOut] = useState(false)
  const desktopPromptPendingCandidate = desktopPromptWantsHidden && floatingPromptLoading && !promptKeptShown
  useEffect(() => {
    if (!desktopPromptPendingCandidate) { setFloatingPendingTimedOut(false); return }
    const timer = setTimeout(() => setFloatingPendingTimedOut(true), FLOATING_PROMPT_HIDE_WAIT_MS)
    return () => clearTimeout(timer)
  }, [desktopPromptPendingCandidate])
  const desktopPromptHidePending = desktopPromptPendingCandidate && !floatingPendingTimedOut
  useLayoutEffect(() => {
    const list = host.ownerDocument.defaultView?.matchMedia?.(compactScreen)
    if (!list) return
    let wasCompact = list.matches
    const onChange = () => {
      if (wasCompact && !list.matches && promptActiveForWidenRef.current()) setPromptKeptShown(true)
      wasCompact = list.matches
    }
    list.addEventListener("change", onChange)
    return () => list.removeEventListener("change", onChange)
  }, [host])
  useLayoutEffect(() => {
    if (!desktopPromptWantsHidden && promptKeptShown) setPromptKeptShown(false)
  }, [desktopPromptWantsHidden, promptKeptShown])
  useEffect(() => {
    if (desktopPromptWantsHidden && getFloatingPromptChunkSnapshot().status === "idle") void loadFloatingPromptRuntime()
  }, [desktopPromptWantsHidden])
  const activeQuestionCardsKey = useMemo(() => {
    const ids: string[] = []
    for (const entry of inbox) {
      if (entry.card.kind === "needs_you") ids.push(`${entry.kernel.id}:${entry.card.interaction.id}`)
    }
    return ids.sort().join("|")
  }, [inbox])
  const uiSurfaceSnapshot = useMemo(() => readyState ? {
    state: readyState,
    outline: uiSurfaceOutline,
    dock: { kept: dock.preferences.kept, hidden: dock.preferences.hidden, revealed: dock.reveal.revealed, badges },
    panel: { open: agentsPanel.open, pinned: agentsPanel.controls.pinned, width: agentsPanel.controls.width },
    theme: uiSurfaceTheme,
    compact,
    totals,
    topBarFixed: !topBarAutoHide,
    headersHidden,
    promptHidden: effectiveDesktopPromptHidden,
    fullscreen: fullscreen.active,
    notice: shownNotice,
    desktopApps: machineApps,
  } : null, [readyState, uiSurfaceOutline, dock.preferences.kept, dock.preferences.hidden, dock.reveal.revealed, badges, agentsPanel.open, agentsPanel.controls.pinned, agentsPanel.controls.width, uiSurfaceTheme, compact, effectiveDesktopPromptHidden, totals, topBarAutoHide, headersHidden, fullscreen.active, shownNotice, machineApps])
  const uiSurface = <UiSurface presentNotices host={host} navigator={navigator} outline={kernelChoicesOutline} enabled={session.status === "ready" && !popouts.child} principal={session.status === "ready" ? session.principal : null} componentUpdates={componentUpdates} presence={uiPresence} panelShows={panelShows}
    onSurfaceOpened={floating ? parkPhoneAssistantForSurface : undefined}
    context={session.status === "ready" && change ? {
      state: session.state, change: edit => flushSync(() => change(edit)), outline, currentKernel: selectedMachine.kernel, openers: actions,
      installedApps: machineApps, openInstalledApp: app => openShellAppView(app.kernelId, app.installationId, app.name, app.windowMode),
      closeWindow: windowClose.requestClose,
      forceCloseWindow: popouts.close,
      popOutWindow: compact
        ? () => ({ opened: false, reason: "Pop-out browser tabs are unavailable in phone layout; use window.focus to show the window." })
        : popouts.open,
      focusWindow: windowId => { if (!popouts.focus(windowId)) change(current => focusWindow(current, windowId)) },
      dock: { kept: dock.preferences.kept, hidden: dock.preferences.hidden, revealed: dock.reveal.revealed, keep: dock.keep, remove: dock.remove, toggleHidden: dock.toggleHidden, show: dock.reveal.show },
      prompt: {
        hidden: effectiveDesktopPromptHidden,
        compact,
        setHidden: (next: boolean) => {
          const apply = (value: boolean) => {
            if (desktopPromptControlRef.current) desktopPromptControlRef.current(value)
            else desktopPrompt.setHidden(value)
          }
          if (!next) { apply(false); return false }
          const status = getFloatingPromptChunkSnapshot().status
          if (status === "failed") return false
          if (status === "ready") { apply(true); return true }
          return waitForFloatingPromptReady().then(ready => {
            if (!ready) return false
            apply(true)
            return true
          })
        },
      },
      panel: { open: agentsPanel.open, pinned: agentsPanel.controls.pinned, width: agentsPanel.controls.width, setOpen: agentsPanel.setOpen, setPinned: agentsPanel.controls.setPinned, setWidth: agentsPanel.controls.setWidth,
        choose: setPanelChoice },
      // A command goes to the window the call named, rendered by then: its change above is flushed before the command looks for it.
      roomPane: roomPaneCommandIn, roomTerminal: roomTerminalCommandIn, agentPane: agentPaneCommandIn,
      openMachinesRow,
      openWorkflowRun: (kernelId, roomId, title, workflowId, runId) => {
        popouts.changeWindows({ kind: "room", tab: { id: "", title, kind: "room", kernel: kernelId, roomId, roomViews: ["agents", "workflows"], activeRoomView: "workflows", workflowId, workflowRunId: runId } })
      },
      openAppView: (kernelId, installationId, name, windowMode) => {
        if (compact && agentsPanel.open) agentsPanel.setOpen(false)
        setOverlay(null)
        popouts.changeWindows({ kind: "app-view", kernel: kernelId, installationId, name, ...(windowMode ? { windowMode } : {}) })
      },
      desktopApps: machineApps,
      carryRef,
      // The Room menu's own calls: a delete leaves at once with Undo, archive and rename answer once the kernel has.
      changeRoom: async (kernel, entry, roomChange) => {
        if (roomChange.kind === "delete") { navigator.deleteRoomWithUndo(kernel.id, entry.room.id); return { changed: true } }
        return navigator.changeRoom(kernel.id, entry.room.id, roomChange)
      },
      navigator,
      overlays: { desks: () => setOverlay("desks"), shortcuts: query => { setOverlayQuery(query); setOverlay("shortcuts") }, apps: query => { setOverlayQuery(query); setOverlay("apps") } },
      topBar: { fixed: !topBarAutoHide, toggle: toggleTopBar },
      headers: { hidden: headersHidden, toggle: toggleHeaders },
      fullscreen,
      notice: shownNotice ? { dismiss: dismissToast, download } : null,
      rebindRef,
      openSettings: (section, kernelId) => openSettings(section ? { section, kernelId: kernelId ?? null, sequence: ++settingsRequestSequence.current } : null),
      setTheme: next => {
        const id = lookKit.themes.find(theme => theme.id === next || theme.base === next)?.id ?? next
        void look.document().then(doc => doc.set([{ path: "appearance.active", value: id }])).catch(error => reportUiError("appearance.theme", error))
      },
      ...(roomBrowser ? { roomBrowser } : {}),
      ...(linkCarriers ? { linkCarriers } : {}),
      newRoom: () => requestPrompt("newRoom"),
      newWorkflow: newWorkflowWindow,
    } : null}
    snapshot={uiSurfaceSnapshot} />
  const focusPrompt = useCallback(() => {
    // On a phone the agents panel lies over the Prompt bar, as the Sidebar drawer did; it closes first.
    if (compact && agentsPanel.open) agentsPanel.setOpen(false)
    // A folded phone Prompt bar hides its input; the bar unfolds itself and focuses the input once it shows.
    const folded = host.querySelector<HTMLElement>('.prompt-bar[data-phone-folded="true"], .prompt-bar[data-desktop-hidden="true"], .prompt-bar[data-desktop-hidden-pending="true"]')
    if (folded) return void folded.dispatchEvent(new (folded.ownerDocument.defaultView ?? window).Event(unfoldPromptEvent))
    const field = host.querySelector<HTMLTextAreaElement>("[data-prompt-input]")
    if (!field) return
    field.scrollIntoView?.({ block: "nearest" })
    field.focus()
  }, [compact, agentsPanel, host])
  const startTalk = useCallback(() => {
    if (compact && agentsPanel.open) agentsPanel.setOpen(false)
    const bar = host.querySelector<HTMLElement>(".prompt-bar")
    if (bar) {
      bar.dispatchEvent(new (bar.ownerDocument.defaultView ?? window).Event(startTalkEvent))
      return
    }
    focusPrompt()
  }, [compact, agentsPanel, host, focusPrompt])
  const enforcedLock = useEnforcedDeviceLock(navigator, kernelChoicesOutline)
  const deviceTalkNotice = useEnforcedDeviceTalkNotice(kernelChoicesOutline)
  const unlockedTalk = useUnlockedTalk(kernelChoicesOutline)
  useDeviceAutoLock(navigator, kernelChoicesOutline, kiosk !== null)
  const screenLocked = Boolean(enforcedLock && !popouts.child)
  const [linkTool, setLinkTool] = useState(false)
  useEffect(() => {
    if (!linkCarriers || screenLocked) { setLinkTool(false); return }
    const doc = host.ownerDocument
    const toggle = (event: KeyboardEvent) => {
      if (!isLinkDeveloperToolKey(event)) return
      event.preventDefault(); event.stopPropagation(); setLinkTool(open => !open)
    }
    doc.addEventListener("keydown", toggle, true)
    return () => doc.removeEventListener("keydown", toggle, true)
  }, [linkCarriers, screenLocked, host])
  const screenBlanked = useEnforcedScreenBlanked(kernelChoicesOutline) && !popouts.child
  const hideKeptContent = screenLocked || screenBlanked
  // Suspend and wipe kept Browser pictures and Terminal screens synchronously when locking/blanking so
  // no unmounting surface can snapshot content while the lock is going up.
  if (hideKeptContent) {
    setBrowserPicturesSuspended(true)
    setKeptTerminalScreensSuspended(true)
  }
  useEffect(() => {
    setBrowserPicturesSuspended(hideKeptContent)
    setKeptTerminalScreensSuspended(hideKeptContent)
    return () => {
      setBrowserPicturesSuspended(false)
      setKeptTerminalScreensSuspended(false)
    }
  }, [hideKeptContent])
  useEffect(() => {
    setPageScreenBlanked(screenBlanked)
    return () => setPageScreenBlanked(false)
  }, [screenBlanked])
  const desktopCalendar = !compact && !enforcedLock && !popouts.child && session.status === "ready"
    ? calendarFor(selectedMachine.kernel?.id ?? null) : undefined
  const [lockEmergencyCall, setLockEmergencyCall] = useState<{ readonly callId: string | null; readonly placing: boolean }>({ callId: null, placing: false })
  const handleLockEmergencyCallChange = useCallback((next: { readonly callId: string | null; readonly placing: boolean }) => {
    setLockEmergencyCall(prev => (prev.callId === next.callId && prev.placing === next.placing ? prev : next))
  }, [])
  // Row 2390: allow unlocking the locked phone while the agent is in a call, keeping the call alive and docked on the open phone.
  const [unlockOverCall, setUnlockOverCall] = useState<{ readonly callId: string; readonly nonce: number; readonly initialDigit?: string | undefined } | null>(null)
  const [minimizedAgentCallId, setMinimizedAgentCallId] = useState<string | null>(null)
  const unlockOverCallNonceRef = useRef(0)
  const previousLockedKernelRef = useRef<KernelId | null>(null)
  useEffect(() => {
    const currentLocked = enforcedLock?.kernel.id ?? null
    const previousLocked = previousLockedKernelRef.current
    previousLockedKernelRef.current = currentLocked
    if (previousLocked && previousLocked !== currentLocked) passkeys.wake(previousLocked)
  }, [enforcedLock?.kernel.id, passkeys])
  const cameraBuiltIn = dockApp("camera")
  const dismissShellNotice = useCallback(() => setShellNoticeQueue(queue => queue.slice(1)), [])
  const dismissAnnouncement = useCallback(() => recordAnnouncement(null), [])
  const cancelCreatingMachineRef = useRef<CancelCreatingMachine | null>(null)
  const cancelCreatingMachine = useCallback<CancelCreatingMachine>(creatingId => cancelCreatingMachineRef.current ? cancelCreatingMachineRef.current(creatingId) : Promise.resolve(true), [])
  const registerCancelMachine = useCallback((cancel: CancelCreatingMachine | null) => { cancelCreatingMachineRef.current = cancel }, [])
  const audibleTabs = useAudibleBrowserTabs()
  const pageUpdateBusy: PageUpdateBusyState = {
    hasOpenCall: incomingCalls.length > 0
      || activeAgentCalls.entries.length > 0
      || activeAgentCalls.answered.length > 0
      || activeAgentCalls.remoteCalls.length > 0
      || claimedRemoteCall !== null
      || startingCalls.entries.length > 0
      || lockEmergencyCall.placing
      || lockEmergencyCall.callId !== null,
    hasAudibleBrowser: audibleTabs.length > 0 || hasAppSound,
    hasActiveAgentUi: uiPresence.get().using.length > 0,
    hasOverlay: overlay !== null || uninstallTarget !== null || windowClose.confirmation !== null || inviteUnavailable,
  }
  const pageUpdateBusyRef = useRef<PageUpdateBusyState>(pageUpdateBusy)
  pageUpdateBusyRef.current = pageUpdateBusy
  const pageUpdateWatcherRef = useRef<PageUpdateWatcher | null>(null)
  useEffect(() => {
    if (popouts.child) return
    const doc = host.ownerDocument
    const view = doc.defaultView
    if (!view) return
    let cancelled = false
    let stopPresence: (() => void) | null = null
    void import("./page-update.js").then(({ createPageUpdateWatcher }) => {
      if (cancelled) return
      const watcher = createPageUpdateWatcher({
        view,
        document: doc,
        getBusy: () => ({ ...pageUpdateBusyRef.current, hasActiveAgentUi: uiPresence.get().using.length > 0 }),
        ...(pageUpdate ? { source: pageUpdate } : {}),
      })
      pageUpdateWatcherRef.current = watcher
      stopPresence = uiPresence.subscribe(() => watcher.notifyBusyChanged())
    }, () => { /* chunk failed to load; Reload Chariox recovery handles it */ })
    return () => {
      cancelled = true
      stopPresence?.()
      pageUpdateWatcherRef.current?.dispose()
      pageUpdateWatcherRef.current = null
    }
  }, [host, pageUpdate, popouts.child, uiPresence])
  useEffect(() => {
    pageUpdateWatcherRef.current?.notifyBusyChanged()
  }, [pageUpdateBusy.hasOpenCall, pageUpdateBusy.hasAudibleBrowser, pageUpdateBusy.hasOverlay])
  const audibleSources = useMemo(() => locateAudibleSources(audibleTabs, shown), [audibleTabs, shown])
  const hiddenDeskAudio = useMemo(() => audibleSources.some(source => source.hiddenDesk), [audibleSources])
  const hasDockBrowserAudio = audibleSources.some(source => source.hiddenDesk || source.windowMinimized)
  const dockAudioApps = useMemo<ReadonlySet<string>>(() => (hasDockBrowserAudio ? new Set(["browser"]) : emptyStringSet), [hasDockBrowserAudio])
  const revealAudibleSource = useCallback((source: LocatedAudibleSource) => {
    setOverlay(null)
    if (source.deskId && change) {
      change(current => {
        let next = switchDesk(current, source.deskId!)
        if (source.windowId) {
          next = revealWindow(next, source.windowId)
          if (source.windowTabId) next = selectWindowTab(next, source.windowId, source.windowTabId)
        }
        return next
      })
    } else if (source.windowId && change) {
      change(current => {
        let next = revealWindow(current, source.windowId!)
        if (source.windowTabId) next = selectWindowTab(next, source.windowId!, source.windowTabId)
        return next
      })
    }
    source.entry.selectTab()
  }, [change])
  const muteAllBrowserAudio = useCallback(() => { void muteAudibleSources(audibleSources) }, [audibleSources])
  const muteDeskAudio = useCallback((deskId: string) => {
    void muteAudibleSources(audibleSources.filter(source => source.deskId === deskId))
  }, [audibleSources])
  const windowAudioFor = useCallback((frameId: string) => {
    const matches = audibleSources.filter(source => source.windowId === frameId)
    return matches.length > 0 ? { playing: true, mute: () => { void muteAudibleSources(matches) } } : null
  }, [audibleSources])
  const tabAudioFor = useCallback((tab: WindowTab) => {
    const matches = audibleSources.filter(source => source.windowTabId === tab.id)
    return matches.length > 0 ? { playing: true, mute: () => { void muteAudibleSources(matches) } } : null
  }, [audibleSources])
  useLayoutEffect(() => { setPhoneAssistant(null) }, [shellPrincipal, floating])
  const focusOverlay = useCallback((focused: boolean) => setPhoneAssistant(current =>
    current && current.focused !== focused ? { ...current, focused } : current), [])
  openKioskWebLinkRef.current = (url: URL) => {
    if (!roomBrowser || !change || session.status !== "ready" || !selectedMachine.kernel) return false
    setOverlay(null)
    if (compact && agentsPanel.open) agentsPanel.setOpen(false)
    if (floating) { focusOverlay(false); parkPhoneAssistant() }
    popouts.changeWindows({ kind: "program", launch: { programId: "browser", kernelId: selectedMachine.kernel.id, show: { url: url.href, nonce: ++browserLinkNonce.current } } })
    return true
  }
  const openAssistantBrowserTab = useCallback((kernelId: KernelId, tabId: string) => {
    if (!roomBrowser || !change || session.status !== "ready") return
    setOverlay(null)
    if (compact && agentsPanel.open) agentsPanel.setOpen(false)
    if (floating) { focusOverlay(false); parkPhoneAssistant() }
    popouts.changeWindows({ kind: "program", launch: { programId: "browser", kernelId, show: { tabId, nonce: ++browserLinkNonce.current } } })
  }, [roomBrowser, change, session.status, compact, agentsPanel, floating, parkPhoneAssistant, popouts])
  useLayoutEffect(() => { focusOverlay(false) }, [desk?.id, phoneFrame?.id, phoneFrame?.activeTabId])
  // The person chose a Room (Start, the agents panel): it is in front of the composer now, even the one already behind the
  // floating assistant. A Room the Prompt bar created opens through openRoom and leaves the person's choice alone.
  const openRoomByPerson = useCallback((room: RoomLaunch) => { shellPerson.current.picks += 1; focusOverlay(false); return openRoom(room) }, [focusOverlay, openRoom])
  const openAssistant = useCallback((row: PersonAssistantRow) => {
    shellPerson.current.picks += 1
    if (floating) {
      const key = assistantKey(row)
      setPhoneAssistant(current => ({ key, sequence: (current?.sequence ?? 0) + 1, parkSequence: current?.parkSequence ?? 0, focused: true }))
      return
    }
    change?.(current => openProgram(current, { programId: "assistants", kernelId: null, assistantKey: assistantKey(row) }))
  }, [change, floating])
  const openAssistantForInbox = useCallback((kernelId: KernelId, sessionId: string | null): boolean => {
    let pick: PersonAssistantRow | undefined
    for (const row of assistantRows) {
      if (row.kernel_id !== kernelId) continue
      if (sessionId && row.session_id === sessionId) { pick = row; break }
      if (!pick || (row.is_default && !pick.is_default)) pick = row
    }
    if (!pick) return false
    setOverlay(null)
    openAssistant(pick)
    return true
  }, [assistantRows, openAssistant])
  const navFrame = shown ? activeDesk(shown).windows.find(candidate => candidate.id === activeDesk(shown).focusedWindowId && !candidate.minimized) : null
  const navTab = navFrame ? (tabsForFrame(navFrame).find(tab => tab.id === (navFrame as { activeTabId?: string }).activeTabId) ?? tabsForFrame(navFrame)[0]) : null
  const unlockedTalkSurface = useMemo(() => [
    shown ? activeDesk(shown).id : "",
    navFrame?.id ?? "",
    navTab?.id ?? "",
    navTab && typeof navTab.kind === "string" ? navTab.kind : "",
    navTab && typeof navTab.activeRoomView === "string" ? navTab.activeRoomView : "",
    navTab ? String(browserShow(navTab)?.nonce ?? "") : "",
    navTab ? String(phoneTabRequest(navTab)?.nonce ?? "") : "",
    overlay ?? "",
    agentsPanel.open ? "1" : "0",
    phoneAssistant ? `${phoneAssistant.key}:${phoneAssistant.sequence}:${phoneAssistant.focused ? 1 : 0}` : "",
    uninstallTarget ? `${uninstallTarget.kernelId}/${uninstallTarget.installationId}` : "",
    inviteUnavailable ? "1" : "0",
    windowClose.confirmation !== null ? "1" : "0",
  ].join("\0"), [shown, navFrame?.id, navTab, overlay, agentsPanel.open, phoneAssistant, uninstallTarget, inviteUnavailable, windowClose.confirmation])
  const bannerInbox = useMemo(() => bannerEntries(inbox, navTab), [inbox, navTab])
  const banners = useNotificationBanners(bannerInbox, inboxLoadedKernels, enforcedLock?.kernel.id ?? phoneKernel ?? localKernelId ?? null, storage, noticePrincipal)
  // Row 1135: any pointer, key or input the person uses in the shell. A New assistant that answers after the person did
  // anything else (typed, reselected the same Room) is listed, not opened: it never moves the composer.
  // For the composer (`shellPerson`): outside the Prompt bar's text field, `acting` is set until the event's own updates have
  // rendered, so what is in front then changes because the person moved, not because a removal or a reconnect changed it;
  // `picks` counts the person's Room and assistant picks, which may land later or choose what is already in front.
  const personInput = useRef(0), shellPerson = useRef({ acting: false, picks: 0 })
  const personActed = (event: { readonly target: EventTarget | null }) => {
    personInput.current += 1
    if (!(event.target as Element).closest("[data-prompt-input]")) { shellPerson.current.acting = true; setTimeout(() => { shellPerson.current.acting = false }, 0) }
  }
  const createAssistant = useCallback((machineId: KernelId | null) => {
    const startInput = personInput.current
    void import("./assistants/assistant-actions.js").then(m => m.runCreateAssistant({
      machineId, outline: kernelChoicesOutline, selectedKernel: selectedMachine.kernel, navigator, controller: assistantsController,
      // Opening it finishes the person's own click: that is their navigation.
      openAssistant: row => { if (personInput.current === startInput) openAssistant(row) },
      announce,
    }))
  }, [kernelChoicesOutline, selectedMachine.kernel, navigator, assistantsController, openAssistant, announce])
  const mutateAssistant = useCallback((change: () => void | Promise<void>) => { void import("./assistants/assistant-actions.js").then(m => m.runAssistantMutation(change, announce)) }, [announce])
  const setDefaultAssistant = useCallback((key: string) => mutateAssistant(() => assistantsController.setDefault(key)), [mutateAssistant, assistantsController])
  const clearDefaultAssistant = useCallback((key: string) => mutateAssistant(() => assistantsController.clearDefault?.(key)), [mutateAssistant, assistantsController])
  const renameAssistant = useCallback((key: string, name: string) => mutateAssistant(() => assistantsController.rename(key, name)), [mutateAssistant, assistantsController])
  const deleteAssistant = useCallback((key: string) => mutateAssistant(() => assistantsController.remove(key)), [mutateAssistant, assistantsController])
  const ensureDefaultAssistant = useCallback(async (draft: EnsureDefaultAssistantInput): Promise<PersonAssistantRow | null> =>
    (await import("./assistants/assistant-actions.js")).runEnsureDefaultAssistant({ draft, outline: kernelChoicesOutline, controller: assistantsController, announce }),
  [kernelChoicesOutline, assistantsController, announce])
  const defaultAssistantTargetKernel = (selectedMachine.kernel?.id ?? kernelChoicesOutline[0]?.id)
  const canEnsureDefaultAssistant = Boolean(providedAssistants)
    || Boolean(defaultAssistantTargetKernel && kernelEntryMaySupportAssistants(kernels.byId[defaultAssistantTargetKernel]))
  const phoneRow = phoneAssistant && !phoneAssistant.roomAgent ? assistantRows.find(row => assistantKey(row) === phoneAssistant.key) : null
  // A selected key can arrive before its machine lists the assistant.
  const assistantFocus = useMemo((): { readonly key: string; readonly row: PersonAssistantRow | null } | null => {
    const focus = (key: string | null) => key ? { key, row: assistantRows.find(row => assistantKey(row) === key) ?? null } : null
    if (floating && phoneAssistant?.focused && !phoneAssistant.roomAgent) return focus(phoneAssistant.key)
    // The focused window's tab (as the navigation signature reads it). A window opened without a choice shows the person's own default;
    // it records that choice (assistants-window.tsx) at once, and never steals another person's assistant when none is marked default.
    const defaultRow = defaultAssistantOf(assistantRows)
    return navTab && featureId(navTab) === "assistants" ? focus(selectedAssistantKey(navTab) ?? (defaultRow ? assistantKey(defaultRow) : null)) : null
  }, [navTab, assistantRows, floating, phoneAssistant])
  // Closing or minimizing a window can expose a different Room. Seeing it is not choosing it.
  const previous = useRef<{ tab: string | undefined; floating: boolean; picks: number; exposed: boolean; principal: string } | null>(null)
  const [, chooseExposed] = useState(0)
  const prior = session.status === "ready" && previous.current?.principal === session.principal ? previous.current : null
  const floatingFocus = !!phoneAssistant?.focused
  const exposed = !!navTab && !floatingFocus && (!prior
    ? session.status === "ready" && !!storage.read(focusKey(session.principal))
    : prior.picks === shellPerson.current.picks && (
    prior.floating || (prior.tab === navTab.id ? prior.exposed : !!prior.tab &&
      !desk?.windows.some(frame => !frame.minimized && tabsForFrame(frame).some(tab => tab.id === prior.tab)))))
  useLayoutEffect(() => {
    previous.current = session.status === "ready" ? { tab: navTab?.id, floating: floatingFocus, picks: shellPerson.current.picks, exposed, principal: session.principal } : null
  })
  const lockKernel = !popouts.child && localKernelId && localKernelId in assistantsByKernel
    ? kernelChoicesOutline.find(kernel => kernel.id === localKernelId)
    : undefined
  const [pendingLockCard, setPendingLockCard] = useState<{
    readonly kernelId: KernelId
    readonly cardId: string
    readonly cardKind: LockScreenCardKind
    readonly deadlineMs: number
    /** The Inbox the page held at the tap. A locked device is served its Inbox without notices, so only a later one says that a notice is gone. */
    readonly inboxAtTap: PersonInbox | undefined
  } | null>(null)
  const [focusedInboxCardId, setFocusedInboxCardId] = useState<string | null>(null)
  const clearFocusedInboxCard = useCallback(() => setFocusedInboxCardId(null), [])
  useEffect(() => {
    if (!pendingLockCard || screenLocked) return
    let cancelled = false
    const fallbackByKind = (target: typeof pendingLockCard) => {
      if (target.cardKind === "message") openMessages(target.kernelId)
      else if (target.cardKind === "call") openPhone(target.kernelId, "recents")
      else actions.openApp("notifications")
    }
    const remainingMs = Math.max(0, pendingLockCard.deadlineMs - Date.now())
    const timer = remainingMs > 0 ? window.setTimeout(() => {
      if (cancelled) return
      setPendingLockCard(current => {
        if (!current || current.cardId !== pendingLockCard.cardId) return current
        fallbackByKind(current)
        return null
      })
    }, remainingMs) : null
    void import("./lock-notification-routing.js").then(async ({ findLockCardInboxEntry, openUnlockedLockCard }) => {
      if (cancelled) return
      const match = await findLockCardInboxEntry(inbox, pendingLockCard.kernelId, pendingLockCard.cardId)
      if (cancelled) return
      if (!match) {
        const served = servedInboxes.get(pendingLockCard.kernelId)
        if ((served && served !== pendingLockCard.inboxAtTap) || remainingMs === 0) {
          if (timer !== null) window.clearTimeout(timer)
          setPendingLockCard(current => (current?.cardId === pendingLockCard.cardId ? null : current))
          fallbackByKind(pendingLockCard)
        }
        return
      }
      if (timer !== null) window.clearTimeout(timer)
      setPendingLockCard(current => (current?.cardId === pendingLockCard.cardId ? null : current))
      openUnlockedLockCard(match, {
        openRoom: entry => {
          void openRoom({
            kernelId: entry.kernel.id,
            sessionId: entry.card.roomId,
            title: entry.roomTitle ?? "Room",
            agentId: entry.card.kind === "needs_you" ? entry.card.interaction.shownInAgentId ?? undefined : entry.card.kind === "notice" ? entry.card.notice.agentId : undefined,
          }).catch(error => reportUiError("room.open", error))
        },
        openAssistant: (kernelId, sessionId) => {
          if (openAssistantForInbox(kernelId, sessionId)) return true
          if (!sessionId) return false
          void openRoom({ kernelId, sessionId, title: "Assistant" }).catch(error => reportUiError("room.open", error))
          return true
        },
        openPhone,
        openMessages,
        openApp: (kernelId, appId, item) => bannerOpenAppRef.current?.(kernelId, appId, item) ?? false,
        openAccounts,
        openNotifications: focusCardId => {
          if (focusCardId) setFocusedInboxCardId(focusCardId)
          actions.openApp("notifications")
        },
        onMarkRead: personNotices.opened,
      })
    }).catch(error => {
      if (cancelled) return
      reportUiError("lock-notification-routing", error instanceof Error ? error.message : String(error))
      setPendingLockCard(current => (current?.cardId === pendingLockCard.cardId ? null : current))
      fallbackByKind(pendingLockCard)
    })
    return () => {
      cancelled = true
      if (timer !== null) window.clearTimeout(timer)
    }
  }, [pendingLockCard, screenLocked, inbox, servedInboxes])

  // Dismiss any armed/open region screenshot capture overlay the moment the screen locks.
  useEffect(() => {
    if (screenLocked) cancelScreenshotCapture()
  }, [screenLocked])

  // A tap on a call the Inbox has not confirmed waits for it and is sent once, so it never answers a call that is over.
  const answerCall = async (entry: InboxEntry, choiceId: string, text?: string) => {
    const call = startingCalls.entries.includes(entry) ? await startingCalls.confirmed(entry) : entry
    if (call) return await inboxAnswer.run(call, choiceId, text)
    if (choiceId !== "decline") announce("The call was not answered. It ended or the connection was not ready in time.")
    return false
  }
  const callLock = enforcedLock?.kernel.id ?? null
  const activeAgentCallIdsKey = activeAgentCalls.entries.map(entry => entry.call.call_id).join("\n")
  useEffect(() => {
    if (!screenLocked) {
      if (unlockOverCall !== null) setUnlockOverCall(null)
      return
    }
    if (unlockOverCall && !activeAgentCallIdsKey.split("\n").includes(unlockOverCall.callId)) {
      setUnlockOverCall(null)
    }
  }, [screenLocked, unlockOverCall, activeAgentCallIdsKey])
  useEffect(() => {
    if (minimizedAgentCallId && !activeAgentCallIdsKey.split("\n").includes(minimizedAgentCallId)) {
      setMinimizedAgentCallId(null)
    }
  }, [minimizedAgentCallId, activeAgentCallIdsKey])
  // Over the lock screen only this phone's own calls are shown, whoever answers them: the person or the agent.
  const callOfLock = callLock !== null
    && [incomingCalls, activeAgentCalls.entries, activeAgentCalls.answered].some(calls => calls.some(entry => entry.kernel.id === callLock))
  const incomingCallSurface = (callLock
        ? callOfLock
        : (incomingCalls.length > 0 || activeAgentCalls.entries.length > 0 || activeAgentCalls.answered.length > 0 || claimedRemoteCall !== null)
      ) ? (
        <IncomingCallSurface
          entries={callLock ? incomingCalls.filter(entry => entry.kernel.id === callLock) : incomingCalls}
          agentCalls={callLock ? activeAgentCalls.entries.filter(entry => entry.kernel.id === callLock) : activeAgentCalls.entries}
          answered={callLock ? activeAgentCalls.answered.filter(entry => entry.kernel.id === callLock) : activeAgentCalls.answered}
          remoteCalls={callLock ? [] : activeAgentCalls.remoteCalls}
          claimedRemoteCall={callLock ? null : claimedRemoteCall}
          onClearClaimedRemoteCall={() => setClaimedRemoteCall(null)}
          device={device}
          compact={compact}
          locked={callLock !== null}
          talkNotice={!popouts.child && screenLocked && callOfLock && deviceTalkNotice ? <DeviceTalkNotice message={deviceTalkNotice} /> : null}
          lockOwnedCallId={screenLocked ? lockEmergencyCall.callId : null}
          lockPlacingEmergency={screenLocked && lockEmergencyCall.placing}
          suppressLockedAgentCallId={screenLocked ? unlockOverCall?.callId ?? null : null}
          minimizedAgentCallId={minimizedAgentCallId}
          onMinimizedAgentCallIdChange={setMinimizedAgentCallId}
          onUnlockLockedAgentCall={(callId, initialDigit) => {
            unlockOverCallNonceRef.current += 1
            setUnlockOverCall({ callId, nonce: unlockOverCallNonceRef.current, ...(initialDigit ? { initialDigit } : {}) })
          }}
          localKernelId={localKernelId}
          pendingKeys={answeringCalls}
          requestedAgentKeys={requestedIncomingAgent.keys}
          incomingActionErrors={incomingCallErrors}
          pendingAgentCallKeys={activeAgentCalls.pending}
          navigator={navigator}
          dictationRecorder={dictation}
          onOpenDictationSettings={openDictationSettings}
          onCallScreenDrawn={callScreenDrawn}
          onAnswer={(entry, choiceId, onThisDevice) => {
            clearIncomingCallError(entry.key)
            if (choiceId === "agent_answers") requestedIncomingAgent.mark(entry)
            setAnsweringCalls(current => new Set(current).add(entry.key))
            const remoteCallId = !onThisDevice && choiceId === "answer" && entry.card.kind === "needs_you"
              ? /^call-ring-(.+)$/.exec(entry.card.interaction.id.trim())?.[1]?.trim() ?? null
              : null
            if (remoteCallId) setClaimedRemoteCall({ kernelId: entry.kernel.id, callId: remoteCallId })
            void answerCall(entry, choiceId).then(answered => {
              setAnsweringCalls(current => { const next = new Set(current); next.delete(entry.key); return next })
              if (!answered && remoteCallId) {
                setClaimedRemoteCall(current => current && current.callId === remoteCallId ? null : current)
              }
            })
          }}
          onGuideIncoming={async (entry, text) => {
            clearIncomingCallError(entry.key)
            requestedIncomingAgent.mark(entry)
            setAnsweringCalls(current => new Set(current).add(entry.key))
            try {
              const answered = await answerCall(entry, "agent_answers", text)
              if (!answered) throw new Error("Couldn’t hand the call to your agent.")
            } finally {
              setAnsweringCalls(current => { const next = new Set(current); next.delete(entry.key); return next })
            }
          }}
          onAgentCallAction={(entry, action, onThisDevice) => {
            const remoteTakeOver = !onThisDevice && action === "take_over"
            if (remoteTakeOver) setClaimedRemoteCall({ kernelId: entry.kernel.id, callId: entry.call.call_id })
            void activeAgentCalls.run(
              entry,
              action,
              remoteTakeOver
                ? call => {
                  if (call.audio_owner?.kind === "remote") {
                    setClaimedRemoteCall({ kernelId: entry.kernel.id, callId: call.call_id, streamId: call.audio_owner.stream_id })
                  }
                }
                : undefined,
            ).then(ok => {
              if (!ok && remoteTakeOver) {
                setClaimedRemoteCall(current => current && current.callId === entry.call.call_id ? null : current)
              }
            })
          }}
          onAgentCallAudioRoute={(entry, muted, speaker) => {
            void activeAgentCalls.setAudioRoute(entry, muted, speaker)
          }}
          onGuideAgentCall={async (entry, text) => {
            const ok = await activeAgentCalls.guide(entry.kernel.id, entry.call.call_id, text)
            if (!ok) throw new Error("Could not send guidance to the call agent.")
          }}
        />
      ) : null

  const [topBarMenuCount, setTopBarMenuCount] = useState(0)
  const activeUnlockedTalk = !screenLocked && !popouts.child && unlockedTalk && !incomingCallSurface ? unlockedTalk : null
  const clearedAnsweredTalkRef = useRef<string | null>(null)
  useEffect(() => {
    if (!activeUnlockedTalk || activeUnlockedTalk.talk.state !== "answered") {
      clearedAnsweredTalkRef.current = null
      return
    }
    const key = `${activeUnlockedTalk.kernelId}\0${activeUnlockedTalk.talk.words}\0${activeUnlockedTalk.talk.answer}`
    if (clearedAnsweredTalkRef.current === key) return
    clearedAnsweredTalkRef.current = key
    void sendDeviceLockAction(navigator, activeUnlockedTalk.kernelId, { action: "talk", on: false })
      .catch(error => reportUiError("device.lock.talk", error))
  }, [navigator, activeUnlockedTalk])
  const onTopBarMenuOpenChange = useCallback((open: boolean) => {
    setTopBarMenuCount(current => Math.max(0, current + (open ? 1 : -1)))
  }, [])
  const topBarRight = useMemo(() => sortedTopBarRightItems(extensions), [extensions])
  const topBarSlotContext = useMemo<TopBarSlotContext>(() => ({
    compact: compact && !popouts.child,
    host,
    onMenuOpenChange: onTopBarMenuOpenChange,
    reportError: reportUiError,
  }), [compact, popouts.child, host, onTopBarMenuOpenChange])
  const shellOverlays = useMemo(() => sortedByOrder(extensions?.shellOverlays), [extensions?.shellOverlays])
  const shellOverlayContext = useMemo<ShellOverlayContext>(() => ({
    signedOut,
    compact: compact && !popouts.child,
  }), [signedOut, compact, popouts.child])

  const phoneCameraIndicator = useMemo(() => <CameraInUsePill navigator={navigator} kernelId={selectedUpdateKernel} compact />, [navigator, selectedUpdateKernel])
  const phoneAgentPresence = useMemo(() => <AgentPresencePill presence={uiPresence} />, [uiPresence])
  const phoneAudioIndicator = useMemo(() => audibleSources.length > 0 ? <Suspense fallback={null}><LazyBrowserAudioPill sources={audibleSources} compact onReveal={revealAudibleSource} onMuteAll={muteAllBrowserAudio} /></Suspense> : null, [audibleSources, revealAudibleSource, muteAllBrowserAudio])
  const phoneFocusedRoomRef = useRef<MachineChipFocusedRoom | null>(null)
  const nextPhoneFocusedRoom = machineChipFocusedRoom(desk)
  if (
    phoneFocusedRoomRef.current?.kernelId !== nextPhoneFocusedRoom?.kernelId
    || phoneFocusedRoomRef.current?.roomId !== nextPhoneFocusedRoom?.roomId
    || phoneFocusedRoomRef.current?.agentId !== nextPhoneFocusedRoom?.agentId
  ) {
    phoneFocusedRoomRef.current = nextPhoneFocusedRoom
  }
  const phoneFocusedRoom = phoneFocusedRoomRef.current
  const phoneInSettings = compact && machineChipInSettings(desk)
  const phoneMachineChip = useMemo(() => <MachineChip compact navigator={navigator} kernels={kernelChoicesOutline} focusedRoom={phoneFocusedRoom} inSettings={phoneInSettings} />, [navigator, kernelChoicesOutline, phoneFocusedRoom, phoneInSettings])
  const phoneUsagePill = useMemo(() => <ProviderUsage compact navigator={navigator} storage={storage} principal={shellPrincipal} />, [navigator, storage, shellPrincipal])
  const activeDeskIdForPhone = desk?.id
  const onPhoneChooseWindow = useCallback((id: string, tab: string) => { if (activeDeskIdForPhone) chooseOverviewWindow(activeDeskIdForPhone, id, tab) }, [activeDeskIdForPhone, chooseOverviewWindow])
  const hasPhoneWindow = Boolean(phoneFrame)
  const openDockRef = useRef<ReadonlySet<string>>(new Set())
  const nextOpenDock = openDockApps(shown)
  if (nextOpenDock.size !== openDockRef.current.size || [...nextOpenDock].some(id => !openDockRef.current.has(id))) {
    openDockRef.current = nextOpenDock
  }
  const openDock = openDockRef.current
  const dockHandlersRef = useRef({
    openApp: (app: { readonly id: DockAppId }) => { if (compact && app.id === "desktop") returnToDesk(); else actions.openApp(app.id) },
    openInstalledApp: (app: MachineAppEntry) => openShellAppView(app.kernelId, app.installationId, app.name, app.windowMode),
    openSettings: () => openSettings(),
    toggleAgentsPanel: agentsPanel.toggle,
  })
  dockHandlersRef.current = {
    openApp: app => { if (compact && app.id === "desktop") returnToDesk(); else actions.openApp(app.id) },
    openInstalledApp: app => openShellAppView(app.kernelId, app.installationId, app.name, app.windowMode),
    openSettings: () => openSettings(),
    toggleAgentsPanel: agentsPanel.toggle,
  }
  const onDockOpenApp = useCallback((app: { readonly id: DockAppId }) => dockHandlersRef.current.openApp(app), [])
  const onDockOpenInstalled = useCallback((app: MachineAppEntry) => dockHandlersRef.current.openInstalledApp(app), [])
  const onDockOpenSettings = useCallback(() => dockHandlersRef.current.openSettings(), [])
  const onDockToggleAgentsPanel = useCallback(() => dockHandlersRef.current.toggleAgentsPanel(), [])
  const phoneCalendar = useMemo(() => machineApps.find(app => app.kernelId === phoneKernel && app.appId === "com.chariox.calendar" && app.channel === "release"), [machineApps, phoneKernel])
  const onAssistantPromptSubmitted = floating
    ? (row: PersonAssistantRow) => {
        if (!phoneAssistant?.focused && navTab && featureId(navTab) === "assistants") {
          change?.(current => openProgram(current, { programId: "assistants", kernelId: null, assistantKey: assistantKey(row) }))
          return
        }
        setPhoneAssistant(current => ({ key: assistantKey(row), sequence: current?.sequence ?? 1, parkSequence: current?.parkSequence ?? 0, focused: true }))
      }
    : openAssistant
  const shellChromeHandlersRef = useRef({
    onDesk: returnToDesk,
    onSettingsSection: openSettingsSection,
    openAccounts,
    openDictationSettings,
    openVaultById,
    openRoom,
    onAssistantPromptSubmitted,
  })
  shellChromeHandlersRef.current = {
    onDesk: returnToDesk,
    onSettingsSection: openSettingsSection,
    openAccounts,
    openDictationSettings,
    openVaultById,
    openRoom,
    onAssistantPromptSubmitted,
  }
  const onPanelChoiceApplied = useCallback((applied: PanelChoice) => {
    setPanelChoice(current => current === applied ? null : current)
  }, [])
  const onPanelOpenArchive = useCallback(() => openSettingsSection("archived", null), [openSettingsSection])
  const onPanelNewRoom = useCallback(() => requestPrompt("newRoom"), [requestPrompt])
  const panelActionsRef = useRef({ toggleRoomFavoriteAt, atProject, actions })
  panelActionsRef.current = { toggleRoomFavoriteAt, atProject, actions }
  const onPanelToggleFavorite = useCallback((room: { readonly kernel_id: KernelId; readonly room_id: string }) => {
    panelActionsRef.current.toggleRoomFavoriteAt(room.kernel_id, room.room_id)
  }, [])
  const onPanelOpenProject = useCallback((project: { readonly kernel_id: KernelId; readonly project_id: string }) => {
    panelActionsRef.current.atProject(project.kernel_id, project.project_id, panelActionsRef.current.actions.openProject)
  }, [])
  const onPanelToggleProjectPin = useCallback((project: { readonly kernel_id: KernelId; readonly project_id: string }) => {
    panelActionsRef.current.atProject(project.kernel_id, project.project_id, panelActionsRef.current.actions.toggleProjectPin)
  }, [])
  const panelSelectedAssistant = phoneAssistant?.key ?? assistantFocus?.key ?? null
  const renderAgentsPanel = useCallback((controls: AgentsPanelControls) => (
    shellPrincipal
      ? <AgentsPanelUsageBridge usageState={providerUsageState} place={controls} focusedAgent={focusedAgentKey} shows={showPanel} openArchive={onPanelOpenArchive} choice={panelChoice} choiceApplied={onPanelChoiceApplied} navigator={navigator} layout={layout} openRoom={openRoomByPerson} startButton={startButton} onUsageVisible={setPanelUsageOpen}
        assistants={assistantRows} assistantsLoading={assistantsPending} assistantMachines={assistantMachines} selectedAssistant={panelSelectedAssistant} onOpenAssistant={openAssistant} onCreateAssistant={createAssistant} onSetDefaultAssistant={setDefaultAssistant} onClearDefaultAssistant={clearDefaultAssistant} onRenameAssistant={renameAssistant} onDeleteAssistant={deleteAssistant} onNewRoom={onPanelNewRoom}
        favoriteRooms={roomFavorites} toggleFavorite={onPanelToggleFavorite} pinnedProjects={pinnedProjects}
        openProject={onPanelOpenProject} toggleProjectPin={onPanelToggleProjectPin} />
      : null
  ), [shellPrincipal, providerUsageState, focusedAgentKey, showPanel, onPanelOpenArchive, panelChoice, onPanelChoiceApplied, navigator, layout, openRoomByPerson, startButton, setPanelUsageOpen, assistantRows, assistantsPending, assistantMachines, panelSelectedAssistant, openAssistant, createAssistant, setDefaultAssistant, clearDefaultAssistant, renameAssistant, deleteAssistant, onPanelNewRoom, roomFavorites, onPanelToggleFavorite, pinnedProjects, onPanelOpenProject, onPanelToggleProjectPin])
  const turnOnBatterySaving = useTurnOnBatterySaving(navigator, announce)
  const bannerTargetsRef = useRef({ openMessages, openPhone, openAssistantForInbox, openAccounts, openSoftwareUpdate, openRoom, actions, inboxCardState, personNotices, turnOnBatterySaving })
  bannerTargetsRef.current = { openMessages, openPhone, openAssistantForInbox, openAccounts, openSoftwareUpdate, openRoom, actions, inboxCardState, personNotices, turnOnBatterySaving }
  const bannerTargets = useMemo<BannerTargets>(() => ({
    openMessages: (kernelId, threadId) => bannerTargetsRef.current.openMessages(kernelId, threadId),
    openPhone: (kernelId, tab) => bannerTargetsRef.current.openPhone(kernelId, tab),
    openApp: (kernelId, appId, item) => bannerOpenAppRef.current?.(kernelId, appId, item) ?? false,
    openAssistant: (kernelId, sessionId) => {
      if (bannerTargetsRef.current.openAssistantForInbox(kernelId, sessionId)) return true
      if (!sessionId) return false
      return bannerTargetsRef.current.openRoom({ kernelId, sessionId, title: "Assistant" }).then(() => true, () => false)
    },
    openAccounts: kernelId => bannerTargetsRef.current.openAccounts(kernelId),
    openSoftwareUpdate: kernelId => bannerTargetsRef.current.openSoftwareUpdate(kernelId),
    openRoom: room => bannerTargetsRef.current.openRoom(room),
    openNotifications: () => bannerTargetsRef.current.actions.openApp("notifications"),
    onMarkRead: entry => bannerTargetsRef.current.personNotices.opened(entry),
    onDismiss: entry => { void bannerTargetsRef.current.inboxCardState.change.run([entry], { dismiss: true }) },
    turnOnBatterySaving: kernelId => bannerTargetsRef.current.turnOnBatterySaving.run(kernelId),
  }), [])
  const onPhoneStatusDesk = useCallback(() => shellChromeHandlersRef.current.onDesk(), [])
  const onPhoneStatusSettings = useCallback((section: SettingsRequest["section"], kernelId: KernelId | null) => shellChromeHandlersRef.current.onSettingsSection(section, kernelId), [])
  const onPromptOpenAccounts = useCallback((kernelId: KernelId) => shellChromeHandlersRef.current.openAccounts(kernelId), [])
  const onPromptOpenMachines = useCallback(() => shellChromeHandlersRef.current.onSettingsSection("machines", null), [])
  const onDeskOpenVault = useCallback((kernelId: KernelId) => shellChromeHandlersRef.current.openVaultById(kernelId), [])
  const onPromptOpenDictationSettings = useCallback((kernelId: KernelId | null) => shellChromeHandlersRef.current.openDictationSettings(kernelId), [])
  const onPromptOpenRoom = useCallback((room: RoomLaunch) => shellChromeHandlersRef.current.openRoom(room), [])
  const onPromptAssistantSubmitted = useCallback((row: PersonAssistantRow) => shellChromeHandlersRef.current.onAssistantPromptSubmitted(row), [])
  const promptCreation = useMemo(() => ({
    begin: (kernelId: KernelId, creating: import("@chariox/terminal-os-model").CreatingRoom, title: string) => {
      shellPerson.current.picks += 1
      focusOverlay(false)
      popouts.changeWindows({ kind: "room", tab: { id: "", title, kind: "room", kernel: kernelId, roomId: `creating:${creating.id}`, creating } })
    },
    update: (creatingId: string, progress: { readonly progress?: string | null; readonly failure?: string; readonly machine?: import("@chariox/terminal-os-model").CreatingRoom["machine"] }) => popouts.changeWindows({ kind: "update", creatingId, progress }),
    resolve: (creatingId: string, agent: import("@chariox/terminal-domain").AgentRef & { readonly title: string }) => popouts.changeWindows({ kind: "resolve", creatingId, room: { kernelId: agent.kernelId, roomId: agent.sessionId, agentId: agent.agentId, title: agent.title } }),
    drop: (creatingId: string) => popouts.changeWindows({ kind: "drop", creatingId }),
  }), [popouts.changeWindows, focusOverlay])
  const onSelectPhoneAssistant = useCallback((key: string) => {
    shellPerson.current.picks += 1
    setPhoneAssistant(current => current && { ...current, key, roomAgent: undefined, focused: true })
  }, [])
  const onClosePhoneAssistant = useCallback(() => setPhoneAssistant(null), [])
  const onOpenPhoneTarget = useCallback((target: PhonePromptTarget) => {
    if (!floating) return
    setOverlay(null)
    if (agentsPanel.open) agentsPanel.setOpen(false)
    if (target.kind === "assistant" && target.key) {
      setPhoneAssistant(current => ({ key: target.key!, sequence: (current?.sequence ?? 0) + 1, parkSequence: current?.parkSequence ?? 0, focused: false }))
      return
    }
    const key = `room:${target.agent.kernelId}:${target.agent.sessionId}:${target.agent.agentId}`
    setPhoneAssistant(current => ({
      key,
      roomAgent: {
        key,
        kernelId: target.agent.kernelId,
        sessionId: target.agent.sessionId,
        agentId: target.agent.agentId,
        name: target.name,
        roomName: target.roomName ?? "",
        machine: target.machineName ?? "",
        status: target.status,
      },
      sequence: (current?.sequence ?? 0) + 1,
      parkSequence: current?.parkSequence ?? 0,
      focused: false,
    }))
  }, [floating, agentsPanel])
  const phoneTargetVisible = useMemo(() => {
    if (!floating || !resolvedTalkTarget) return false
    if (phoneAssistant && (phoneFloatingMode === "mini" || phoneFloatingMode === "full")) {
      if (phoneAssistant.roomAgent && resolvedTalkTarget.kind === "roomAgent") {
        if (
          phoneAssistant.roomAgent.kernelId === resolvedTalkTarget.agent.kernelId
          && phoneAssistant.roomAgent.sessionId === resolvedTalkTarget.agent.sessionId
          && phoneAssistant.roomAgent.agentId === resolvedTalkTarget.agent.agentId
        ) return true
      } else if (!phoneAssistant.roomAgent && resolvedTalkTarget.kind === "assistant" && phoneAssistant.key === resolvedTalkTarget.key) {
        return true
      }
    }
    if (!phoneFrame || overlay !== null) return false
    const activeTab = activeTabForFrame(phoneFrame)
    if (resolvedTalkTarget.kind === "roomAgent") {
      return activeTab.kind === "room"
        && activeTab.roomId === resolvedTalkTarget.agent.sessionId
        && (activeTab.kernel ?? null) === resolvedTalkTarget.agent.kernelId
        && (!activeTab.agentId || activeTab.agentId === resolvedTalkTarget.agent.agentId)
    }
    if (resolvedTalkTarget.kind === "assistant" && featureId(activeTab) === "assistants") {
      const defaultRow = defaultAssistantOf(assistantRows)
      const shownKey = selectedAssistantKey(activeTab) ?? (defaultRow ? assistantKey(defaultRow) : null)
      return shownKey === resolvedTalkTarget.key
    }
    return false
  }, [floating, resolvedTalkTarget, phoneAssistant, phoneFloatingMode, phoneFrame, overlay, assistantRows])
  const livePhoneRoomAgent = useMemo<PhoneFloatingRoomAgent | null>(() => {
    const saved = phoneAssistant?.roomAgent
    if (!saved) return null
    const kernelRooms = rooms[saved.kernelId]
    if (kernelRooms?.phase.state === "ready") {
      const liveRoom = kernelRooms.rooms.find(r => r.id === saved.sessionId)
      if (!liveRoom) return null
      const kernelAgents = agents[saved.kernelId]?.[saved.sessionId]
      if (kernelAgents) {
        const liveAgent = kernelAgents.find(a => a.id === saved.agentId)
        if (!liveAgent) return null
        return {
          ...saved,
          name: liveAgent.name || saved.name,
          roomName: liveRoom.title || saved.roomName,
          status: liveAgent.status,
        }
      }
      return { ...saved, roomName: liveRoom.title || saved.roomName }
    }
    return saved
  }, [phoneAssistant?.roomAgent, rooms, agents])
  useEffect(() => {
    if (phoneAssistant?.roomAgent && !livePhoneRoomAgent) setPhoneAssistant(null)
  }, [phoneAssistant?.roomAgent, livePhoneRoomAgent])
  const lockScreenTalkTarget = useMemo<LockScreenTalkTarget | null>(() => {
    const talkTo = enforcedLock?.state.talk_to
    const phoneId = enforcedLock?.kernel.id ?? localKernelId ?? null
    if (talkTo) {
      const targetKernelId = (talkTo.kernel_id as KernelId | undefined) ?? phoneId
      const remoteMachine = targetKernelId && phoneId && targetKernelId !== phoneId
        ? (outline.find(k => k.id === targetKernelId)?.name ?? null)
        : null
      const matchedAsst = assistantRows.find(row =>
        row.kernel_id === targetKernelId && row.session_id === talkTo.session_id && row.agent_id === talkTo.agent_id)
      if (matchedAsst) {
        return { name: matchedAsst.name || talkTo.name || "Assistant", roomName: null, machineName: remoteMachine }
      }
      const roomList = targetKernelId ? rooms[targetKernelId]?.rooms : undefined
      const matchedRoom = roomList?.find(r => r.id === talkTo.session_id)
      const agentList = targetKernelId ? agents[targetKernelId]?.[talkTo.session_id] : undefined
      const matchedAgent = agentList?.find(a => a.id === talkTo.agent_id)
      const resolvedName = talkTo.name || matchedAgent?.name || matchedRoom?.title || ""
      if (resolvedName) {
        return { name: resolvedName, roomName: matchedRoom?.title || talkTo.room_title || null, machineName: remoteMachine }
      }
      if (resolvedTalkTarget
        && resolvedTalkTarget.agent.kernelId === targetKernelId
        && resolvedTalkTarget.agent.sessionId === talkTo.session_id
        && resolvedTalkTarget.agent.agentId === talkTo.agent_id) {
        return {
          name: resolvedTalkTarget.name,
          roomName: resolvedTalkTarget.roomName,
          machineName: resolvedTalkTarget.machineName,
        }
      }
      // talk_to explicitly targets an agent; never fall back to defaultAssistantOf while its name is still loading.
      return null
    }
    if (resolvedTalkTarget) {
      return {
        name: resolvedTalkTarget.name,
        roomName: resolvedTalkTarget.roomName,
        machineName: resolvedTalkTarget.machineName,
      }
    }
    const fallbackAsst = defaultAssistantOf(assistantRows)
    if (fallbackAsst) {
      const remoteMachine = phoneId && fallbackAsst.kernel_id !== phoneId
        ? (outline.find(k => k.id === fallbackAsst.kernel_id)?.name ?? null)
        : null
      return { name: fallbackAsst.name || "Assistant", roomName: null, machineName: remoteMachine }
    }
    return null
  }, [resolvedTalkTarget, enforcedLock, localKernelId, outline, assistantRows, rooms, agents])
  const machineNameOf = useCallback((id: string) => assistantMachines.find(kernel => kernel.id === id)?.name, [assistantMachines])
  const hasPhoneOverlay = compact && overlay !== null
  const prevCompact = useRef(compact)
  const phoneResizedFrameId = useRef<string | null>(null)
  if (compact && !prevCompact.current && phoneFrame) phoneResizedFrameId.current = phoneFrame.id
  else if (!compact || phoneFrame?.id !== phoneResizedFrameId.current) phoneResizedFrameId.current = null
  prevCompact.current = compact
  const phoneResized = phoneResizedFrameId.current !== null && phoneResizedFrameId.current === phoneFrame?.id
  useLayoutEffect(() => {
    if (!hasPhoneWindow) return
    host.dataset.phoneWindow = "true"
    return () => { delete host.dataset.phoneWindow }
  }, [host, hasPhoneWindow])
  useEffect(() => {
    const view = host.ownerDocument.defaultView
    if (!view) return
    let clear: ReturnType<typeof setTimeout> | null = null
    const onResize = () => {
      host.dataset.viewportResizing = "true"
      if (clear !== null) clearTimeout(clear)
      clear = setTimeout(() => { clear = null; delete host.dataset.viewportResizing }, 120)
    }
    view.addEventListener("resize", onResize, { passive: true })
    return () => {
      view.removeEventListener("resize", onResize)
      if (clear !== null) clearTimeout(clear)
      delete host.dataset.viewportResizing
    }
  }, [host])
  usePhoneOverlay(() => host, hasPhoneOverlay)

  return (
    <KioskWifiContext.Provider value={phone?.localWifi && phone.machine === localKernelId ? localKernelId : null}>
    {continuityKernelId && <LocalUiContinuity kernelId={continuityKernelId} identity={identity} navigator={navigator} storage={storage} session={session}
      hostWindow={host.ownerDocument.defaultView} hostDocument={host.ownerDocument} />}
    <LocalDeviceKernelContext.Provider value={localKernelId}>
    <NotSavingContext.Provider value={notSaving}>
    <KioskLinkContext.Provider value={kioskLink}>
    <ScreenLockedContext.Provider value={screenLocked}>
    <ScreenBlankedContext.Provider value={screenBlanked}>
    <ActionNoticeProvider notify={announce}>
    <KeyPlatformContext.Provider value={keyPlatform}>
    <SelectedMachineContext.Provider value={selectedMachine}>
    <MachineServicesContext.Provider value={machineServices}>
    <LinkCarriersContext.Provider value={linkCarriers ?? null}>
    <PanePlaceContext.Provider value={panePlaces}>
    <PasskeyContext.Provider value={passkeys}>
    <MachineContributionsContext.Provider value={machines}>
    <CreatingMachineContext.Provider value={cancelCreatingMachine}>
    <PersonNoticesContext.Provider value={personNotices}>
    <RemoteJobsContext.Provider value={remoteJobs ?? null}>
    <OpenSoftwareUpdateContext.Provider value={openSoftwareUpdate}><OpenAccountsContext.Provider value={openAccounts}><OpenCallAgentRemedyContext.Provider value={openCallAgentRemedy}><OpenAssistantContext.Provider value={openAssistantForInbox}><OpenPhoneContext.Provider value={openPhone}><OpenContactsContext.Provider value={openContacts}><OpenMessagesContext.Provider value={openMessages}><StoreAvailable.Provider value={stores.length > 0}><SmsKernels.Provider value={capable}><NonSmsKernels.Provider value={nonSms}><OpenMachinesRowContext.Provider value={openMachinesRow}>
    <DownloadAnnouncementContext.Provider value={downloadAnnouncements}><WindowAppIcons.Provider value={appIcons}>
    <CarryProvider key={session.status === "ready" ? session.principal : identity.lastPrincipal() ?? "loading"} state={session.status === "ready" ? session.state : null} change={change ?? undefined} navigator={navigator} controlsRef={carryRef}>
    <DeviceBatteryMode navigator={navigator} kernel={localKernelId} host={host} />
    {compact && topInset && !popouts.child ? <Suspense fallback={null}><PhoneStatusBar navigator={navigator} kernel={phoneKernel}
      calendar={phoneCalendar}
      openApp={onDockOpenInstalled} height={topInset} locked={Boolean(enforcedLock)} onDesk={onPhoneStatusDesk} onSettings={onPhoneStatusSettings} onSimNotice={announce} cards={cards} /></Suspense> : null}
    <div onPointerDownCapture={event => {
      personActed(event)
      const target = event.target as Element
      if (exposed && target.closest("[data-window-id]") && !target.closest("[data-action=close-window],[data-action=minimize-window]")) {
        shellPerson.current.picks += 1
        chooseExposed(sequence => sequence + 1)
      }
      if (!phoneAssistant) return
      if (target.closest(".phone-assistant")) {
        if (!phoneAssistant.focused) shellPerson.current.picks += 1
        focusOverlay(true)
      } else if (target.closest("[data-window-id]")) {
        if (phoneAssistant.focused) shellPerson.current.picks += 1
        focusOverlay(false)
      }
    }} onClickCapture={personActed} onKeyDownCapture={personActed} onInputCapture={personActed} data-phone-window={phoneFrame ? "true" : undefined} data-phone-resized={phoneResized ? "true" : undefined} data-local-restarted={localRestarted ? "true" : undefined} data-shell-locked={screenLocked ? "true" : undefined} inert={screenLocked && !compact || undefined} aria-hidden={screenLocked || undefined} className={`shell variant-a${popouts.child ? " browser-popout-shell" : ""}${!compact && topBarAutoHide ? " topbar-auto-hide" : ""}${topBarMenuCount > 0 ? " top-bar-menu-open" : ""}${!compact && headersHidden ? " headers-hidden" : ""}${effectiveDesktopPromptHidden ? " prompt-hidden" : ""}${dock.preferences.hidden ? " dock-hidden" : ""}${agentsPanel.beside ? " agents-panel-beside" : ""}`}>
      {session.status === "ready" && (!popouts.child || shown) ? <button type="button" className="skip-to-prompt" data-action="skip-to-prompt" onClick={focusPrompt}>Skip to prompt</button> : null}
      {floating && !enforcedLock && session.status === "ready" && phoneAssistant && (phoneRow || livePhoneRoomAgent) &&
        <PhoneAssistantHostSlot rows={assistantRows} navigator={navigator} storage={storage}
          selectedId={phoneAssistant.key} roomAgent={livePhoneRoomAgent} openSequence={phoneAssistant.sequence} parkSequence={phoneAssistant.parkSequence} initialMode={phoneAssistant.initialMode} focused={phoneAssistant.focused}
          roomBrowser={roomBrowser}
          onOpenBrowserTab={openAssistantBrowserTab}
          onSelect={onSelectPhoneAssistant}
          onClose={onClosePhoneAssistant}
          onModeChange={setPhoneFloatingMode} />}
      {ownerViewTab && <Suspense fallback={null}><LazyOwnerViewIndicator tabIdentity={ownerViewTab} navigator={navigator} kernelIds={kernelChoicesOutline.filter(kernel => kernel.availability.listed).map(kernel => kernel.id).join("\n")} principal={session.status === "ready" ? session.principal : null} host={host} /></Suspense>}
      {compact && !popouts.child ? <PhoneBarSlot key={desk?.id} desk={desk} frame={phoneFrame} name={shown && desk ? deskName(shown, desk) : "Desk"} totals={totals}
        cameraIndicator={phoneCameraIndicator}
        agentPresence={phoneAgentPresence}
        uiPresence={uiPresence}
        talkNotice={!screenLocked && deviceTalkNotice ? <DeviceTalkNotice message={deviceTalkNotice} /> : null}
        audioIndicator={phoneAudioIndicator}
        onCloseTab={onPhoneCloseTab}
        outline={kernelChoicesOutline} roomsStore={navigator.rooms}
        machine={phoneMachineChip}
        usage={phoneUsagePill}
        onDesk={returnToDesk} onDesks={onOpenDesks} onChoose={onPhoneChooseWindow}
        startOrigin={agentsPanel.controls.phone?.opened} onStart={agentsPanel.toggle} onClose={windowClose.requestClose} shortcuts={onOpenShortcuts} fullscreen={fullscreen.active} toggleFullscreen={fullscreen.toggle} topBarRight={topBarRight} topBarSlotContext={topBarSlotContext} /> : <SystemBar
        talkNotice={!popouts.child && !screenLocked && deviceTalkNotice ? <DeviceTalkNotice message={deviceTalkNotice} /> : null}
        clock={<Clock calendar={desktopCalendar && {
          navigator, app: desktopCalendar,
          openCalendar: () => openShellAppView(desktopCalendar.kernelId, desktopCalendar.installationId, desktopCalendar.name, desktopCalendar.windowMode),
        }} />}
        status={<><BatterySavingSign navigator={navigator} kernel={localKernelId} /><AgentPresencePill presence={uiPresence} /><CameraInUsePill navigator={navigator} kernelId={selectedUpdateKernel} />{audibleSources.length > 0 ? <Suspense fallback={null}><LazyBrowserAudioPill sources={audibleSources} onReveal={revealAudibleSource} onMuteAll={muteAllBrowserAudio} /></Suspense> : null}</>} isPoppedOut={popouts.isPoppedOut} navigator={navigator} storage={storage} principal={session.status === "ready" ? session.principal : null} kernels={kernelChoicesOutline} updateBadge={componentUpdates.countForKernel} desk={shown ? activeDesk(shown) : null} deskOverviewOpen={overlay === "desks"} windowAudio={windowAudioFor} hiddenDeskAudio={hiddenDeskAudio}
        topBarAutoHide={topBarAutoHide} onToggleTopBar={toggleTopBar} headersHidden={headersHidden} onToggleHeaders={toggleHeaders} fullscreen={fullscreen.active} onToggleFullscreen={fullscreen.toggle}
        onClose={windowClose.requestClose} onReveal={windowId => { if (!popouts.focus(windowId)) change?.(state => revealWindow(state, windowId)) }} onDesks={() => setOverlay("desks")} onShortcuts={() => setOverlay("shortcuts")} dockHidden={dock.preferences.hidden} onToggleDock={dock.toggleHidden} topBarRight={topBarRight} topBarSlotContext={topBarSlotContext} />}
      {!compact && topBarAutoHide ? <ActionControl action="bar.fixed"><button type="button" className="transient-chrome-reveal" aria-label="Show top bar"><span className="transient-chrome-pill" /></button></ActionControl> : null}
      <DockLayer dock={dock} host={host} open={openDock} badges={badges} audioApps={dockAudioApps} totals={totals} panelOpen={agentsPanel.open}
        installedApps={machineApps}
        openApp={onDockOpenApp}
        openInstalledApp={onDockOpenInstalled}
        deleteInstalledApp={requestAppUninstall}
        openSettings={onDockOpenSettings} toggleAgentsPanel={onDockToggleAgentsPanel} />
      <AgentsPanelSlot compact={compact} panel={agentsPanel} start={startButton}>{renderAgentsPanel}</AgentsPanelSlot>
      {shellOverlays.map(item => <Fragment key={item.id}>{item.render(shellOverlayContext)}</Fragment>)}
      {localRestarted ? (
        <div className="local-restarted-notice" role="alert" data-local-session-restarted="true">
          <strong>Chariox was restarted.</strong>
          <span>Open Chariox again from its icon to go on.</span>
        </div>
      ) : null}
      {needsEnvironmentBridge ? <Suspense fallback={null}><LazyEnvironmentPopoutsBridge navigator={navigator} kernels={outline} state={environmentState} onState={handleEnvironmentState} /></Suspense> : null}
      {needsPopoutsBridge ? <Suspense fallback={null}><LazyWindowPopoutsBridge session={session} href={href} content={environment.content} initialPopups={initialPopups} onState={handlePopoutsState} /></Suspense> : null}
      {shown ? <ReadyDesktop directoryReady={directoryState === "ready"} rememberedPrincipal={session.status === "loading" ? identity.lastPrincipal() : null} environment={environment} machines={machines} machinesFocus={machinesFocus} extensions={extensions} notify={announce} withdraw={withdraw} dictationRecorder={dictation} openDictationSettings={openDictationSettings} openVault={onDeskOpenVault} favorites={favorites} favoriteActions={stableFavoriteActions} builtins={desktopBuiltins} machineApps={machineApps} onAppUninstalled={handleAppUninstalled} appUninstallRevision={appUninstallRevision} roomViews={roomViews} openRoom={openRoom} onCloseWindow={windowClose.requestClose} state={shown} focusPopout={popouts.focus} changeWindows={popouts.changeWindows} popOutWindow={popOutWindowForDesktop} returnWindow={popouts.child ? popouts.returnWindow : undefined} change={session.status === "ready" ? session.change : previewChange} compact={compact || popouts.child} sidePanelOpen={!compact && !popouts.child && agentsPanel.open} desktopCovered={overlay !== null || Boolean(phoneAssistant?.focused) || uninstallTarget !== null || windowClose.confirmation !== null} navigator={navigator} data={data} outline={desktopNeedsFullOutline(shown) ? outline : kernelChoicesOutline} kernelChoices={kernelChoicesOutline} roomBrowser={roomBrowser} storage={storage} look={look} principal={noticePrincipal} settingsRequest={settingsRequest} hasEnrollment={hasEnrollment} settingsFor={settingsFor} providerUsageState={providerUsageState} files={filesRegistry} inbox={inbox} focusedInboxCardId={focusedInboxCardId} clearFocusedInboxCard={clearFocusedInboxCard} onNewRoom={onNewRoom} assistants={assistantRows} onCreateAssistant={createAssistant} onSetDefaultAssistant={setDefaultAssistant} onClearDefaultAssistant={clearDefaultAssistant} onRenameAssistant={renameAssistant} onDeleteAssistant={deleteAssistant} onOpenAssistantBrowserTab={openAssistantBrowserTab} onOpenMachineUpdate={openMachineUpdate} hasCharioxUpdateForKernel={componentUpdates.hasCharioxUpdateForKernel} onOpenAppSettings={openAppSettings} onClaimRemoteCall={claimRemoteCall} onReleaseRemoteCall={releaseRemoteCall} tabAudio={tabAudioFor} registerOpenApp={registerBannerOpenApp} /> : popouts.child ? <main className="popout-unavailable"><h1>Window unavailable</h1><p>Return to the original Chariox tab and open it again.</p></main> : <main className="desktop" aria-label="Desktop" />}
      {session.status === "ready" && (!popouts.child || shown) ? <PromptBar machineContributions={machines} assistants={assistantRows} assistantFocus={exposed ? null : assistantFocus} exposed={exposed} lockKernel={lockKernel} localKernelId={localKernelId} shellPerson={shellPerson}
        desktopPromptHidden={effectiveDesktopPromptHidden}
        desktopPromptHidePending={desktopPromptHidePending}
        desktopPromptWantsHidden={desktopPromptWantsHidden}
        onDesktopPromptKeptShownChange={popouts.child ? undefined : setPromptKeptShown}
        promptActiveForWidenRef={popouts.child ? undefined : promptActiveForWidenRef}
        onDesktopPromptHiddenChange={popouts.child ? undefined : desktopPrompt.setHidden}
        desktopPromptControlRef={popouts.child ? undefined : desktopPromptControlRef}
        desktopQuestionSignal={popouts.child ? "" : activeQuestionCardsKey}
        canEnsureDefaultAssistant={canEnsureDefaultAssistant}
        onEnsureDefaultAssistant={ensureDefaultAssistant}
        // The Prompt bar calls it only while that assistant is still the composer's recipient (a dismissed float is not).
        // Leave an already-open or edge-parked floating window where the person put it (Row 1366).
        onAssistantPromptSubmitted={onPromptAssistantSubmitted} registerCancelMachine={registerCancelMachine} openAccounts={onPromptOpenAccounts} openMachines={onPromptOpenMachines} openDictationSettings={onPromptOpenDictationSettings} dictationRecorder={dictation} voicePlayer={voicePlayer} voiceAudioDriver={voiceAudioDriver} capture={promptCapture} notes={promptNotes} request={promptRequest} notify={announce} getFiles={getFilesRegistry} key={session.principal} navigator={navigator} state={shown ?? session.state} storage={storage} principal={session.principal}
        unlockedTalk={activeUnlockedTalk}
        unlockedTalkSurfaceKey={activeUnlockedTalk?.talk.state === "nothing_heard" ? unlockedTalkSurface : undefined}
        onPhone={Boolean(kiosk)}
        phoneTargetVisible={phoneTargetVisible}
        onOpenPhoneTarget={floating ? onOpenPhoneTarget : undefined}
        onResolvedTargetChange={setResolvedTalkTarget}
        creation={promptCreation} openRoom={onPromptOpenRoom} /> : null}
      {session.status !== "ready" && activeUnlockedTalk && isUnlockedTalkRunning(activeUnlockedTalk.talk.state) ? <UnlockedTalkGlassMark /> : null}
      {session.status === "ready" && !popouts.child && !screenLocked ? <ShellKeys rebindRef={rebindRef} onCloseWindow={windowClose.requestClose} closingWindow={windowClose.confirmation !== null || uninstallTarget !== null} session={session} storage={storage} overlay={overlay} overlayQuery={overlayQuery} setOverlay={next => { if (next === null) setOverlayQuery(undefined); setOverlay(next) }} requestPrompt={requestPrompt} focusPrompt={focusPrompt} toggleDock={dock.toggleHidden} toggleTopBar={toggleTopBar} toggleHeaders={toggleHeaders} toggleFullscreen={fullscreen.toggle} audioSources={audibleSources} onMuteDesk={muteDeskAudio} /> : null}
      {session.status === "ready" && overlay === "workflows" ? <WorkflowWindows state={session.state} navigator={navigator} close={closeOverlay} newWorkflow={newWorkflowWindow} choose={chooseOverviewWindow} /> : null}
      {session.status === "ready" && overlay === "apps" ? <AppsLauncher kernel={selectedMachine.kernel} kept={dock.preferences.kept} badges={badges} open={openDock} initialQuery={overlayQuery} openApp={app => actions.openApp(app.id)} keep={dock.keep} remove={dock.remove}
        onDeleteApp={requestAppUninstall} modalOpen={uninstallTarget !== null}
        onClose={opened => { setOverlayQuery(undefined); setOverlay(null); if (opened) openShellAppView(opened.kernelId, opened.installationId, opened.name) }} /> : null}
      {session.status === "ready" && overlay === "rooms" ? <RoomWindows state={session.state} navigator={navigator} outline={outline} close={closeOverlay} newRoom={openNewRoomFromOverlay} choose={chooseOverviewWindow} openRoom={openRoomFromOverlay} /> : null}
      {uninstallTarget ? <UninstallAppConfirm navigator={navigator} target={uninstallTarget} host={host} onClose={() => setUninstallTarget(null)} onUninstalled={handleAppUninstalled} /> : null}
      {inviteUnavailable && <InviteOverlay label="Invite" className="app-popup work-editor-popup" layer="app-popup-layer" onClose={dismissInvite}><PlaceholderView icon="link" title="Invite links are unavailable" line="This build does not accept invite links." /></InviteOverlay>}
      {windowClose.confirmation}
      {uiSurface}
      {linkTool && linkCarriers && !screenLocked ? <LinkDeveloperTool carriers={linkCarriers} kernelName={id => navigator.kernels.get().byId[id as KernelId]?.name ?? id} onClose={() => setLinkTool(false)} /> : null}
      {!screenLocked ? <AgentPresenceLayer presence={uiPresence} /> : null}
      <ShellPasskeyPopup machineName={machineNameOf} />
      <ShellToasts
        host={host}
        navigator={navigator}
        download={download}
        onDismissDownload={dismissDownload}
        shellNotice={shellNotice}
        onDismissShellNotice={dismissShellNotice}
        announcement={announcement}
        onDismissAnnouncement={dismissAnnouncement}
      />
      {banners ? (
        <banners.Host
          waiting={banners.waiting}
          entries={bannerInbox}
          loadedKernels={inboxLoadedKernels}
          doNotDisturb={banners.doNotDisturb}
          quietKernels={banners.quietKernels}
          preferences={banners.preferences}
          hidden={Boolean(enforcedLock || popouts.child)}
          compact={compact}
          targets={bannerTargets}
          storage={storage}
        />
      ) : null}
      {!screenLocked ? incomingCallSurface : null}
    </div>
    {screenLocked && enforcedLock ? (
      <DeviceLockScreen
        navigator={navigator}
        kernelId={enforcedLock.kernel.id}
        machineName={enforcedLock.kernel.name}
        initialState={enforcedLock.state}
        talkTarget={lockScreenTalkTarget}
        notificationTargets={{
          openMessages,
          openPhone: kernelId => openPhone(kernelId, "recents"),
          openNotifications: () => actions.openApp("notifications"),
          openCard: (kernelId, cardId, cardKind) => {
            setPendingLockCard({ kernelId, cardId, cardKind, deadlineMs: Date.now() + 5_000, inboxAtTap: servedInboxes.get(kernelId) })
          },
        }}
        onPhone={Boolean(kiosk)}
        onOpenCamera={cameraBuiltIn ? () => actions.openApp(cameraBuiltIn.id) : undefined}
        onEmergencyCallChange={handleLockEmergencyCallChange}
        callActive={callOfLock}
        unlockRequest={unlockOverCall}
        onCancelUnlockRequest={() => setUnlockOverCall(null)}
        onUnlocked={({ startTalk: wantsTalk }) => {
          const unlockedCallId = unlockOverCall?.callId ?? null
          if (unlockedCallId) setMinimizedAgentCallId(unlockedCallId)
          setUnlockOverCall(null)
          previousLockedKernelRef.current = null
          passkeys.wake(enforcedLock.kernel.id)
          if (wantsTalk) startTalk()
        }}
      />
    ) : null}
    {screenLocked ? incomingCallSurface : null}
    </CarryProvider>
    </WindowAppIcons.Provider></DownloadAnnouncementContext.Provider>
    </OpenMachinesRowContext.Provider></NonSmsKernels.Provider></SmsKernels.Provider></StoreAvailable.Provider></OpenMessagesContext.Provider></OpenContactsContext.Provider></OpenPhoneContext.Provider></OpenAssistantContext.Provider></OpenCallAgentRemedyContext.Provider></OpenAccountsContext.Provider></OpenSoftwareUpdateContext.Provider>
    </RemoteJobsContext.Provider>
    </PersonNoticesContext.Provider>
    </CreatingMachineContext.Provider>
    </MachineContributionsContext.Provider>
    </PasskeyContext.Provider>
    </PanePlaceContext.Provider>
    </LinkCarriersContext.Provider>
    </MachineServicesContext.Provider>
    </SelectedMachineContext.Provider>
    </KeyPlatformContext.Provider>
    </ActionNoticeProvider>
    </ScreenBlankedContext.Provider>
    </ScreenLockedContext.Provider>
    </KioskLinkContext.Provider>
    </NotSavingContext.Provider>
    </LocalDeviceKernelContext.Provider>
    </KioskWifiContext.Provider>
  )
}


const PhoneStatusBar = lazy(() => withWindowDecoders(import("./phone-status-bar.js")))
const LazyBrowserAudioPill = lazy(() => import("./browser-audio-indicator.js").then(m => ({ default: m.BrowserAudioPill })))
const phoneAssistantHost = deferredChunk("phone-assistant-host", () => import("./phone-assistant-host.js"))
export const loadPhoneAssistantHost = phoneAssistantHost.load
export const PhoneAssistantHostSlot = memo(function PhoneAssistantHostSlot(props: ComponentProps<typeof import("./phone-assistant-host.js")["default"]>) {
  const chunk = useDeferredChunk(phoneAssistantHost)
  return chunk === "loading" || chunk === "failed" ? null : <chunk.default {...props} />
})
const phoneWarmup = [loadIncomingCallSurface, loadDeviceLockScreen, loadPromptVoiceConversation, loadPromptSound, loadDeviceTalkNotice, loadPhoneSheetControls, loadPhoneModelSheet, loadPhoneAssistantHost, loadAgentsPanelChunk, loadSettingsWindow, loadNotificationCenter]

function closeAppViewTabs(state: ShellState, kernelId: KernelId, installationId: string): ShellState {
  let next = state
  for (const desk of state.desks) {
    const shown = desk.windows.flatMap(frame =>
      tabsForFrame(frame)
        .filter(tab => tab.kind === "app-view" && tab.kernel === kernelId && tab.installationId === installationId)
        .map(tab => [frame.id, tab.id] as const),
    )
    if (shown.length === 0) continue
    let onDesk = switchDesk(next, desk.id)
    for (const [windowId, tabId] of shown) onDesk = closeWindowTab(onDesk, windowId, tabId)
    next = { ...onDesk, activeDeskId: next.activeDeskId }
  }
  return next
}

type PhoneBarProps = ComponentProps<typeof import("./phone-bar.js")["default"]>

const PhoneBarSlot = memo(function PhoneBarSlot(props: PhoneBarProps) {
  const chunk = useDeferredChunk(phoneBarChunk)
  if (chunk === "loading" || chunk === "failed") return null
  return <chunk.default {...props} />
})

const preloadRoomTerminal = () => { if (roomTerminalChunk.state() === "loading") void roomTerminalChunk.load().catch(() => {}) }

type Overlay = "desks" | "shortcuts" | "workflows" | "rooms" | "apps"

type ReadySession = Extract<ShellSession, { status: "ready" }>

/** The shell's keyboard: runs the person's shortcuts and shows the overlays they open. */
function ShellKeys({ rebindRef, onCloseWindow, closingWindow, session, storage, overlay, overlayQuery, setOverlay, toggleDock, toggleTopBar, toggleHeaders, toggleFullscreen, requestPrompt, focusPrompt, audioSources, onMuteDesk }: {
  readonly rebindRef: { current: ((action: import("@chariox/terminal-os-model").ShortcutAction, binding: string) => Rebind) | null }
  readonly audioSources?: readonly LocatedAudibleSource[]
  readonly onMuteDesk?: (deskId: string) => void
  readonly onCloseWindow: (windowId: string) => void
  readonly closingWindow: boolean
  readonly session: ReadySession
  readonly storage: ClientStorage
  readonly overlay: Overlay | null
  readonly overlayQuery?: string
  readonly setOverlay: (overlay: Overlay | null) => void
  readonly toggleDock: () => void
  readonly toggleTopBar: () => void
  readonly toggleHeaders: () => void
  readonly toggleFullscreen: () => void
  readonly requestPrompt: (kind: "newRoom") => void
  readonly focusPrompt: () => void
}) {
  const { state, change } = session
  const carry = useCarryAgent()
  const carriedKeyboard = carry?.carried?.mode === "panel" && carry.carried.focused
  const [capturing, setCapturing] = useState(false)
  const platform = useKeyPlatform()
  const shortcuts = useShortcuts({
    storage, platform, principal: session.principal, state, change, suspended: capturing || overlay !== null || closingWindow, onCloseWindow, onWindowFocus: carry?.releaseFocus,
    handlers: {
      carryAgent: () => { if (carry?.carried) carry.toggle(); else paneControl(state, '[data-pane-action="carry"]', false) },
      returnCarried: () => carry?.returnToPane(),
      maximizeWindow: () => {
        if (carry?.carried?.mode === "panel" && carry.carried.focused) { carry.maximize(); return }
        const focused = activeDesk(state).focusedWindowId
        if (focused) change(current => toggleWindowMaximized(current, focused))
      },
      popOutWindow: () => windowControl(state, "[data-window-popout]"),
      arrangeWindowTabs: () => windowControl(state, "[data-window-tab-arrangement]"),
      toggleRoomPanel: () => roomPaneCommand(state, "togglePanel"),
      openRoomView: () => roomControl(state, '[data-action="open-room-view"]'),
      agentSettings: () => paneControl(state, ".agent-config-menu-trigger", carriedKeyboard),
      toggleRoomOverview: () => roomPaneCommand(state, "overview"),
      toggleRoomPanesFullscreen: () => roomPaneCommand(state, "fullScreen"),
      focusPaneAbove: () => roomPaneCommand(state, "focusAbove"),
      focusPaneBelow: () => roomPaneCommand(state, "focusBelow"),
      cycleColumnWidth: () => roomPaneCommand(state, "cycleWidth"),
      moveColumnLeft: () => roomPaneCommand(state, "moveLeft"),
      moveColumnRight: () => roomPaneCommand(state, "moveRight"),
      stackIntoLeft: () => roomPaneCommand(state, "stackLeft"),
      stackIntoRight: () => roomPaneCommand(state, "stackRight"),
      hidePane: () => roomPaneCommand(state, "hide"),
      newPane: () => roomPaneCommand(state, "newPane"),
      commandCenter: () => setOverlay("shortcuts"),
      newRoom: () => requestPrompt("newRoom"),
      deskOverview: () => setOverlay("desks"),
      toggleDock,
      toggleTopBar,
      toggleHeaders,
      toggleFullscreen,
      previousRoomPane: () => { carry?.releaseFocus(); roomPaneCommand(state, "focusLeft") },
      nextRoomPane: () => { carry?.releaseFocus(); roomPaneCommand(state, "focusRight") },
      shortcutHelp: () => setOverlay("shortcuts"),
      focusPrompt,
    },
  })
  rebindRef.current = shortcuts.rebind
  const close = useCallback(() => { setCapturing(false); setOverlay(null) }, [setOverlay])
  const addDeskFromOverview = useCallback(() => { change(addDesk); close() }, [change, close])
  const removeDeskFromOverview = useCallback((deskId: string) => change(current => removeDesk(current, deskId)), [change])
  const switchDeskFromOverview = useCallback((deskId: string) => { change(current => switchDesk(current, deskId)); close() }, [change, close])
  let content: React.ReactNode = null
  if (overlay === "desks") {
    content = <DeskOverview state={state} audioSources={audioSources} onMuteDesk={onMuteDesk} onClose={close} onAdd={addDeskFromOverview} onRemove={removeDeskFromOverview}
      onSwitch={switchDeskFromOverview} />
  }
  if (overlay === "shortcuts") content = <ShortcutHelp shortcuts={shortcuts} initialQuery={overlayQuery} onCapture={setCapturing} onClose={close} />
  return <><Tooltip bindings={shortcuts.bindings} platform={platform} />{carry?.carried ? <CarryLayer shortcut={shortcuts.bindings.carryAgent} /> : null}{content}</>
}

type Change = (update: (state: ShellState) => ShellState) => void
// Nothing is changed or saved until the session confirms whose Desk the preview is.
const previewChange: Change = () => {}
const emptyStringSet: ReadonlySet<string> = new Set()
const emptyKernelChoices: readonly OutlineKernel[] = []
const singletonKernelChoices = new WeakMap<OutlineKernel, readonly [OutlineKernel]>()

/** Clears the active Desk's focused window with structural sharing (0 structuredClone) so swipe-home keeps every Desk and WindowFrame reference intact. */
export function clearActiveDeskFocus(state: ShellState): ShellState {
  const index = state.desks.findIndex(desk => desk.id === state.activeDeskId)
  if (index === -1) return state
  const current = state.desks[index]!
  if (current.focusedWindowId === null) return state
  const desks = [...state.desks] as [Desk, ...Desk[]]
  desks[index] = { ...current, focusedWindowId: null }
  return { ...state, desks }
}

export function desktopNeedsFullOutline(state: ShellState | null): boolean {
  if (!state) return false
  for (const desk of state.desks) {
    for (const frame of desk.windows) {
      for (const tab of tabsForFrame(frame)) {
        if (awaitsWorkflowRoom(tab)) return true
        const key = windowKeyOf(tab)
        if (key === "room" || key === "workflow" || key === "environment" || key === "machines" || key === "vault" || key === "messages") return true
      }
    }
  }
  return false
}

export function singletonKernelChoice(kernel: OutlineKernel | null): readonly OutlineKernel[] {
  if (!kernel) return emptyKernelChoices
  let cached = singletonKernelChoices.get(kernel)
  if (!cached) {
    cached = [kernel]
    singletonKernelChoices.set(kernel, cached)
  }
  return cached
}

const AgentsPanelUsageBridge = memo(function AgentsPanelUsageBridge({ usageState, ...props }: Omit<Parameters<typeof AgentsPanelHost>[0], "usageSummaries"> & { readonly usageState: ProviderUsageStateStore }) {
  const usageSummaries = useProviderUsageSummaries(usageState)
  return <AgentsPanelHost {...props} usageSummaries={usageSummaries} />
})

export const SettingsWindowSlot = memo(function SettingsWindowSlot({ entry, settingsFor, providerUsageState, navigator, state, current, openAppView, request, section }: {
  readonly entry: Parameters<Parameters<typeof SettingsChunkedWindow>[0]["render"]>[0]
  readonly settingsFor: (accountRegistry: ProviderAccountsRegistry, usage?: ProviderUsageAccountsSlice) => SettingsServices
  readonly providerUsageState?: ProviderUsageStateStore
  readonly navigator: Navigator
  readonly state: ShellState
  readonly current: boolean
  readonly openAppView: (kernelId: KernelId, installationId: string, name: string) => void
  readonly request: SettingsRequest | null
  readonly section: SettingsSection
}) {
  const usage = useProviderUsageAccounts(providerUsageState)
  const openApp = useCallback(
    (kernelId: KernelId, app: { readonly installationId: string; readonly name: string }) => openAppView(kernelId, app.installationId, app.name),
    [openAppView],
  )
  const programs = useMemo(() => ({ navigator, shell: state, current, openApp }), [navigator, state, current, openApp])
  const services = settingsFor(entry.accountRegistryFor(navigator), usage)
  return <entry.SettingsWindow services={services} programs={programs} request={request} section={section} />
})

const ReadyDesktop = memo(function ReadyDesktop({ directoryReady, rememberedPrincipal, environment, machines, machinesFocus, extensions, focusPopout, changeWindows, popOutWindow, returnWindow, favorites, favoriteActions, builtins, machineApps, onAppUninstalled, appUninstallRevision = 0, roomViews, openRoom, onCloseWindow, state, change, compact, sidePanelOpen, desktopCovered = false, navigator, data, outline, kernelChoices = outline, roomBrowser, storage, look, principal, settingsRequest, hasEnrollment, settingsFor, providerUsageState, files, inbox, focusedInboxCardId, clearFocusedInboxCard, onNewRoom, onOpenMachineUpdate, hasCharioxUpdateForKernel, onOpenAppSettings, onClaimRemoteCall, onReleaseRemoteCall, notify, withdraw, dictationRecorder, openDictationSettings, openVault, tabAudio, assistants, onCreateAssistant, onSetDefaultAssistant, onClearDefaultAssistant, onRenameAssistant, onDeleteAssistant, onOpenAssistantBrowserTab, registerOpenApp }: { /** Whose saved Room layouts the Desks draw until the session confirms the person. */ readonly rememberedPrincipal: string | null; readonly directoryReady: boolean; readonly files: FilesRegistryApi | undefined; readonly inbox: readonly InboxEntry[]; readonly focusedInboxCardId: string | null; readonly clearFocusedInboxCard: () => void; readonly environment: EnvironmentPopoutsState; readonly machines?: MachineContributions; readonly machinesFocus: MachinesFocus | null; readonly extensions?: TerminalOsExtensions; readonly focusPopout: (frameId: string) => boolean; readonly changeWindows: (action: WindowPopoutAction) => void; readonly popOutWindow: (deskId: string, frameId: string) => void; readonly returnWindow?: () => void; readonly favorites: FavoriteEntries; readonly favoriteActions: ShellOpeners; readonly builtins: DesktopBuiltins; readonly machineApps: readonly MachineAppEntry[]; readonly onAppUninstalled?: (target: UninstallAppTarget, watchReinstall: WatchReinstall) => void; readonly appUninstallRevision?: number; readonly roomViews: RoomViewRegistry; readonly openRoom: (room: RoomLaunch) => Promise<void>; readonly onCloseWindow: (windowId: string) => void; readonly outline: readonly OutlineKernel[]; readonly kernelChoices?: readonly OutlineKernel[]; readonly storage: ClientStorage; readonly look: SettingsServices["look"]; readonly principal: string | null; readonly settingsRequest: SettingsRequest | null; readonly hasEnrollment: boolean; readonly settingsFor: (accountRegistry: ProviderAccountsRegistry, usage?: ProviderUsageAccountsSlice) => SettingsServices; readonly providerUsageState: ProviderUsageStateStore; readonly state: ShellState; readonly change: Change; readonly compact: boolean; readonly sidePanelOpen: boolean; readonly desktopCovered?: boolean; readonly navigator: Navigator; readonly data: DataStore; readonly roomBrowser: RoomBrowserHost | undefined; readonly onNewRoom: () => void; readonly onOpenMachineUpdate?: (kernelId: KernelId) => void; readonly hasCharioxUpdateForKernel?: (kernelId: KernelId | null) => boolean; readonly onOpenAppSettings?: (kernelId: KernelId) => void; readonly onClaimRemoteCall: (claim: { readonly kernelId: KernelId; readonly callId: string; readonly streamId?: string }) => void; readonly onReleaseRemoteCall: (kernelId: KernelId, callId: string) => void; readonly notify: (message: string) => void; readonly withdraw: (message: string) => void; readonly dictationRecorder?: DictationRecorder | undefined; readonly openDictationSettings?: ((kernelId: KernelId | null) => void) | undefined; readonly openVault?: ((kernelId: KernelId) => void) | undefined; readonly assistants: readonly PersonAssistantRow[]; readonly onCreateAssistant: (machineId: KernelId | null) => void; readonly onSetDefaultAssistant: (key: string) => void; readonly onClearDefaultAssistant: (key: string) => void; readonly onRenameAssistant: (key: string, name: string) => void; readonly onDeleteAssistant: (key: string) => void; readonly onOpenAssistantBrowserTab?: ((kernelId: KernelId, tabId: string) => void) | undefined; readonly tabAudio?: ((tab: WindowTab) => { readonly playing: boolean; readonly mute: () => void } | null) | undefined; readonly registerOpenApp?: (fn: ((kernelId: KernelId, appId: string, item?: OpenAppItem) => boolean) | null) => void }) {
  const { drafts: environmentDrafts, models: environmentModels } = environment
  const { kernel: machine, select: selectMachine } = useSelectedMachine()
  usePreparedWindowData(navigator, data, machine?.id ?? null, compact)
  const selectAppMachine = useCallback((kernelId: KernelId) => {
    if (kernelId !== machine?.id) selectMachine(kernelId)
  }, [machine?.id, selectMachine])
  const openAppView = useAppViews(changeWindows, selectAppMachine)
  // The Desktop shows the selected machine's Apps; links in a transcript still open the App of their own machine.
  const desktopApps = useMemo(() => machineApps.filter(app => app.kernelId === machine?.id), [machineApps, machine?.id])
  const [appLinkUi, setAppLinkUi] = useState<typeof import("./app-deep-links-ui.js") | null>(null)
  const [openWithQueue, setOpenWithQueue] = useState<readonly import("./data/use-app-file-handoff.js").OpenWithDelivery[]>([])
  const openWithCtrl = useRef<import("./desktop-open-with.js").DesktopOpenWithController | null>(null)
  const latestOpenWith = useRef({ desktopApps, openAppView })
  latestOpenWith.current = { desktopApps, openAppView }
  const ackOpenWith = useCallback((id: string) => openWithCtrl.current?.ack(id) ?? Promise.resolve(true), [])
  useEffect(() => {
    const host = (globalThis as { readonly __charioxDesktopOpenWith?: { readonly subscribe?: (l: (e: import("./data/use-app-file-handoff.js").OpenWithDelivery) => void, onSnapshot?: (ids: readonly string[]) => void) => (() => void) | void } }).__charioxDesktopOpenWith
    if (!host?.subscribe) return
    let dead = false
    void import("./desktop-open-with.js").then(m => {
      if (dead) return
      openWithCtrl.current = m.startDesktopOpenWith(host, latestOpenWith.current.desktopApps, latestOpenWith.current.openAppView, setOpenWithQueue, storage)
    })
    return () => { dead = true; openWithCtrl.current?.close(); openWithCtrl.current = null }
  }, [storage])
  useEffect(() => { openWithCtrl.current?.sync(desktopApps, openAppView) }, [desktopApps, openAppView])
  useEffect(() => {
    if (machineApps.length === 0 || appLinkUi) return
    let dead = false
    void import("./app-deep-links-ui.js").then(m => { if (!dead) setAppLinkUi(m) })
    return () => { dead = true }
  }, [machineApps.length, appLinkUi])
  const appLinkContext = useMemo(() => (machineApps.length > 0 && appLinkUi ? appLinkUi.createDesktopAppLinkRenderer(machineApps, openAppView) : undefined), [machineApps, appLinkUi, openAppView])
  const carry = useCarryAgent()
  useEffect(() => syncRoomBrowsers(roomBrowser, state), [roomBrowser, state])
  useEffect(() => () => syncRoomBrowsers(roomBrowser), [roomBrowser])
  useEffect(() => keepTerminalLinksOf(roomBrowser), [roomBrowser])
  useEffect(() => keepTerminalScreensOf(roomBrowser), [roomBrowser])
  const closeRoom = useCallback((kernelId: string, roomId: string) => {
    forgetBrowserRoomPictures(kernelId, roomId)
    clearKeptTerminalScreensForRoom(roomBrowser, kernelId, roomId)
    change(current => closeRoomWindows(current, kernelId, roomId))
  }, [change, roomBrowser])
  // An Inbox card opens its Room on the agent it is about, when it is about one.
  const openInboxRoom = (entry: InboxEntry) => openRoom({ kernelId: entry.kernel.id, sessionId: entry.card.roomId, title: entry.roomTitle ?? "Room",
    agentId: entry.card.kind === "needs_you" ? entry.card.interaction.shownInAgentId ?? undefined : entry.card.kind === "notice" ? entry.card.notice.agentId : undefined })
  const panePlaces = useContext(PanePlaceContext)
  const notificationHandlersRef = useRef({
    openRoom: (entry: InboxEntry) => { void openInboxRoom(entry).catch(error => reportUiError("room.open", error)) },
    openPage: (entry: InboxEntry, page: import("@chariox/terminal-os-model").RoomBrowserPage) => { void openInboxRoom(entry).then(() => changeWindows({ kind: "browser-page", kernel: entry.kernel.id, roomId: entry.card.roomId, page })).catch(error => reportUiError("room.open", error)) },
    openTurn: (entry: import("./data/use-person-subscriptions.js").SubscriptionEntry, turn: import("@chariox/terminal-domain").NotificationTraceTurn) => {
      const placed = panePlaces ? savePanePlace(panePlaces.storage, panePlaces.principal, { kernelId: entry.kernel.id, roomId: entry.roomId, agentId: turn.agentId }, { turnId: turn.promptId, offset: 0 }) : { saved: true as const }
      if (!placed.saved) reportUiError("pane-place.save", placed.reason)
      void openRoom({ kernelId: entry.kernel.id, sessionId: entry.roomId, title: entry.roomTitle ?? "Room", agentId: turn.agentId }).catch(error => reportUiError("room.open", error))
    },
  })
  notificationHandlersRef.current = {
    openRoom: entry => { void openInboxRoom(entry).catch(error => reportUiError("room.open", error)) },
    openPage: (entry, page) => { void openInboxRoom(entry).then(() => changeWindows({ kind: "browser-page", kernel: entry.kernel.id, roomId: entry.card.roomId, page })).catch(error => reportUiError("room.open", error)) },
    openTurn: (entry, turn) => {
      // The agent's pane opens at the delivered turn the way it returns to a reader's place, paging older history back to it.
      const placed = panePlaces ? savePanePlace(panePlaces.storage, panePlaces.principal, { kernelId: entry.kernel.id, roomId: entry.roomId, agentId: turn.agentId }, { turnId: turn.promptId, offset: 0 }) : { saved: true as const }
      if (!placed.saved) reportUiError("pane-place.save", placed.reason)
      void openRoom({ kernelId: entry.kernel.id, sessionId: entry.roomId, title: entry.roomTitle ?? "Room", agentId: turn.agentId }).catch(error => reportUiError("room.open", error))
    },
  }
  const onNotificationOpenRoom = useCallback((entry: InboxEntry) => notificationHandlersRef.current.openRoom(entry), [])
  const onNotificationOpenPage = useCallback((entry: InboxEntry, page: import("@chariox/terminal-os-model").RoomBrowserPage) => notificationHandlersRef.current.openPage(entry, page), [])
  const onNotificationOpenTurn = useCallback((entry: import("./data/use-person-subscriptions.js").SubscriptionEntry, turn: import("@chariox/terminal-domain").NotificationTraceTurn) => notificationHandlersRef.current.openTurn(entry, turn), [])
  const prepared = useRoomDeskViews(navigator, state, Date.now, roomViews, carry?.carried ? [carry.carried.tab] : [], closeRoom)
  // Archiving or deleting a Room takes every window of it away, whichever Desk or tab shows it.
  useEffect(() => navigator.onRoomRemoved((kernelId, roomId) => {
    closeRoom(kernelId, roomId)
    if (!panePlaces) return
    const forgotten = forgetRoomPlaces(panePlaces.storage, panePlaces.principal, kernelId, roomId)
    if (!forgotten.saved) reportUiError("pane-place.forget", forgotten.reason)
  }), [navigator, closeRoom, panePlaces])
  // Reveal is coordinated by TerminalOs once the desk and any required compact/room first-paint chunks have committed.
  const activeDeskIdRef = useRef(state.activeDeskId)
  activeDeskIdRef.current = state.activeDeskId
  const actions: DesktopActions = useMemo(() => ({
    popOutWindow: windowId => popOutWindow(activeDeskIdRef.current, windowId),
    returnWindow,
    setFloatRect: (windowId, rect) => change(current => setFloatRect(current, windowId, rect)),
    focusWindow: windowId => { if (!focusPopout(windowId)) change(current => focusWindow(current, windowId)) },
    selectTab: (windowId, tabId) => change(current => selectWindowTab(current, windowId, tabId)),
    closeTab: (windowId, tabId) => change(current => closeWindowTab(current, windowId, tabId)),
    closeWindow: onCloseWindow,
    maximizeWindow: windowId => change(current => toggleWindowMaximized(current, windowId)),
    minimizeWindow: windowId => change(current => minimizeWindow(current, windowId)),
    arrangeTabs: (windowId, draft) => change(current => arrangeWindowTabs(current, windowId, draft)),
    swapWindows: (first, second) => change(current => swapWindows(current, first, second)),
    resizeSplit: (path, ratio) => change(current => resizeSplit(current, path, ratio)),
    moveTab: (sourceWindowId, tabId, targetWindowId, beforeTabId) => change(current => moveWindowTab(current, sourceWindowId, tabId, targetWindowId, beforeTabId)),
    detachTab: (windowId, tabId, besideWindowId) => change(current => detachWindowTab(current, windowId, tabId, besideWindowId)),
  }), [popOutWindow, returnWindow, change, focusPopout, onCloseWindow])
  const openDesktopApp = useCallback(
    (app: MachineAppEntry) => openAppView(app.kernelId, app.installationId, app.name, app.windowMode),
    [openAppView],
  )
  const outlineRef = useRef(outline)
  outlineRef.current = outline
  const assistantsRef = useRef(assistants)
  assistantsRef.current = assistants
  const assistantsTabStatus = (rows: readonly PersonAssistantRow[]): "waiting" | "unread" | null =>
    rows.some(row => assistantStatusDot(row) === "waiting") ? "waiting"
      : rows.some(row => assistantStatusDot(row) === "unread") ? "unread"
        : null
  // Keep Desktop/WindowView tab callbacks stable when no open room or assistants tab's label or status changed.
  const roomTabMetaKey = useMemo(() => {
    const parts: string[] = []
    const visit = (tab: WindowTab) => {
      if (featureId(tab) === "assistants") {
        const status = assistantsTabStatus(assistants) ?? ""
        parts.push(`${tab.id}\u0000assistants\u0000${status}`)
        return
      }
      if (tab.kind !== "room" || typeof tab.roomId !== "string") return
      const kernel = outline.find(candidate => candidate.id === tab.kernel)
      const label = roomContextLabel(kernel, tab.roomId, String(tab.title ?? tab.id))
      const rawStatus = kernel?.projects.flatMap(project => project.rooms).find(entry => entry.room.id === tab.roomId)?.room.status
      const status = rawStatus === "waiting" || rawStatus === "unread" ? rawStatus : ""
      parts.push(`${tab.id}\u0000${label}\u0000${status}`)
    }
    for (const desk of prepared.desks) {
      for (const frame of desk.windows) {
        for (const tab of tabsForFrame(frame)) visit(tab)
      }
    }
    if (carry?.carried) visit(carry.carried.tab)
    return parts.join("\u0001")
  }, [outline, assistants, prepared.desks, carry?.carried])
  const desktopTabLabel = useCallback(
    (tab: WindowTab) => tab.kind === "room" && typeof tab.roomId === "string"
      ? roomContextLabel(outlineRef.current.find(kernel => kernel.id === tab.kernel), tab.roomId, String(tab.title ?? tab.id))
      : String(tab.title ?? tab.id),
    [roomTabMetaKey],
  )
  const desktopTabStatus = useCallback(
    (tab: WindowTab) => {
      if (featureId(tab) === "assistants") return assistantsTabStatus(assistantsRef.current)
      const status = tab.kind === "room"
        ? outlineRef.current.find(kernel => kernel.id === tab.kernel)?.projects.flatMap(project => project.rooms).find(entry => entry.room.id === tab.roomId)?.room.status
        : null
      return status === "waiting" || status === "unread" ? status : null
    },
    [roomTabMetaKey],
  )
  // A listed Room offers its star in the gear menu; the Desktop's favourite tiles show what it sets.
  const roomFavorite = (tab: WindowTab): { favorite?: RoomFavorite } => {
    const kernel = outline.find(candidate => candidate.id === tab.kernel)
    const entry = kernel?.projects.flatMap(project => project.rooms).find(candidate => candidate.room.id === tab.roomId)
    if (tab.kind !== "room" || !kernel || !entry) return {}
    return { favorite: { on: favorites.rooms.some(item => item.kernel.id === kernel.id && item.entry.room.id === entry.room.id), toggle: () => favoriteActions.toggleRoomFavorite(kernel, entry) } }
  }
  const renderTab = (tab: WindowTab, windowId: string, focused: boolean, deskActive = true, covered = false) => {
    const key = windowKeyOf(tab)
    const tabKernel = typeof tab.kernel === "string" ? outline.find(candidate => candidate.id === tab.kernel) ?? null : machine
    const tabKernelChoice = typeof tab.kernel === "string" ? kernelChoices.find(candidate => candidate.id === tab.kernel) ?? null : machine
    return awaitsWorkflowRoom(tab)
    ? <ChunkedWindow key={tab.id} render={windows => <windows.NewWorkflowCanvas kernels={outline} newRoom={onNewRoom} create={room => createWorkflowIn(navigator, roomViews, room, workflow => change(current => placeNewWorkflow(current, tab.id, workflow))).catch(error => notify(failureText(error)))} />} />
    : (key === "room" || key === "workflow")
    ? <RoomWindow key={tab.id} {...roomFavorite(tab)} deskActive={deskActive} prepared={prepared.views(tab)} navigator={navigator} tab={tab} focused={deskActive && focused} files={files} onClose={() => actions.closeTab(windowId, tab.id)} onRenamed={title => change(current => retitleWindowTab(current, windowId, tab.id, title))} roomBrowser={roomBrowser} onTarget={id => change(current => selectWindowPromptTarget(current, windowId, tab.id, "promptAgentId", id))}
      storage={storage} principal={principal} rememberedPrincipal={rememberedPrincipal} dictationRecorder={dictationRecorder} openDictationSettings={openDictationSettings}
      views={{ openWorkflow: (id, title) => change(current => openWorkflowWindow(current, { id: "", title, kernel: tab.kernel, roomId: tab.roomId, workflowId: id })), workflow: id => change(current => selectRoomWorkflow(current, windowId, tab.id, id)), surface: surface => change(current => setWorkflowSurface(current, windowId, tab.id, surface)), run: (workflowId, runId) => change(current => showWorkflowRun(current, windowId, tab.id, workflowId, runId)), node: id => change(current => selectWindowPromptTarget(current, windowId, tab.id, "selectedNodeId", id)), select: view => change(current => selectRoomView(current, windowId, tab.id, view)), selectSubAgent: id => change(current => selectRoomSubAgent(current, windowId, tab.id, id)), takeBrowserPage: () => change(current => takeRoomBrowserPage(current, windowId, tab.id)), takeRevealHit: () => change(current => takeRoomRevealHit(current, windowId, tab.id)), subAgents: agents => change(current => setRoomSubAgents(current, windowId, tab.id, agents)), filesSplit: ratio => change(current => setFilesSplit(current, windowId, tab.id, ratio)), open: view => change(current => openRoomView(current, windowId, tab.id, view)), remove: view => change(current => removeRoomView(current, windowId, tab.id, view)), closeTile: view => change(current => closeRoomViewTile(current, windowId, tab.id, view)), arrange: () => change(current => arrangeRoomViewTiles(current, windowId, tab.id)), move: (view, tile, options) => change(current => moveRoomView(current, windowId, tab.id, view, tile, options)), fullScreen: () => change(current => toggleRoomViewsFullScreen(current, windowId, tab.id)), resize: (first, second, ratio) => change(current => resizeRoomViews(current, windowId, tab.id, first, second, ratio)), openRoom: title => change(current => openOrRevealRoomWindow(current, { id: "", title, kind: "room", kernel: tab.kernel, roomId: tab.roomId })), openApp: (installationId, name, windowMode) => openAppView(tab.kernel as KernelId, installationId, name, windowMode, undefined, typeof tab.roomId === "string" ? tab.roomId : undefined) }} />
    : key === "project"
      ? <ChunkedWindow key={tab.id} cached="project" render={windows => <windows.ProjectWindow deskActive={deskActive} awaitEnvironmentReady={() => environment.awaitReady(tab.id, tab.kernel as KernelId)} openEnvironment={project => change(current => openEnvironmentWindow(current, tab.kernel as KernelId, project))} navigator={navigator} kernel={tab.kernel as KernelId} projectId={tab.projectId as string | null} openWorkflow={(entry, id, title) => change(current => openWorkflowWindow(current, { id: "", title, kernel: tab.kernel, roomId: entry.room.id, workflowId: id }))} warmRoom={(entry, agentId) => { if (!returnWindow) roomViews.warm(navigator, tab.kernel as KernelId, entry.room.id, agentId) }} openRoom={(entry, agentId) => { void openRoom({ kernelId: tab.kernel as KernelId, sessionId: entry.room.id, title: entry.room.title, ...(agentId ? { agentId } : {}) }).catch(error => reportUiError("room.open", error)) }} />} />
    : key === "environment"
      ? <ChunkedWindow key={tab.id} cached="environment" render={windows => <windows.EnvironmentWindow navigator={navigator} drafts={environmentDrafts(tab.id)} models={environmentModels(tab.id)} vaults={windows.accountRegistryFor(navigator)} kernels={outline} machine={tabKernel} kernelId={tab.kernel as KernelId} projectId={tab.projectId as string} title={String(tab.title)} />} />
    : key === "machines" ? <ChunkedWindow key={tab.id} cached="machines" render={windows => extensions?.machines?.renderWindow ? extensions.machines.renderWindow({ navigator, outline, focus: machinesFocus, notify, active: deskActive && (!compact || focused), accountRegistry: windows.accountRegistryFor(navigator) }) : <windows.MachinesWindow navigator={navigator} outline={outline} focus={machinesFocus} notify={notify} active={deskActive && (!compact || focused)} />} />
    : key === "files" ? <ChunkedWindow key={tab.id} cached="files" render={windows => <windows.FilesWindow files={windows.filesRegistryFor(navigator, data)} kernel={tabKernelChoice} initial={typeof tab.kernel === "string" ? tab.kernel as KernelId : null} kernels={kernelChoices} directoryReady={directoryReady} place={{ saved: filesLocationOf(tab), save: place => change(current => setFilesLocation(current, windowId, tab.id, place)) }} split={{ ratio: filesSplitOf(tab), set: ratio => change(current => setFilesSplit(current, windowId, tab.id, ratio)) }} />} />
    : key === "notifications" ? <ChunkedWindow key={tab.id} cached="notifications" render={windows => <windows.NotificationCenterView navigator={navigator} kernels={kernelChoices} machines={machines} entries={inbox} storage={storage} principal={principal} roomBrowser={roomBrowser} notify={notify} active={deskActive && !covered && !desktopCovered && (!compact || focused)} openRoom={onNotificationOpenRoom} openPage={onNotificationOpenPage} openTurn={onNotificationOpenTurn} focusedCardId={focusedInboxCardId} onFocusedCardHandled={clearFocusedInboxCard} />} />
    : key === "vault" ? <ChunkedWindow key={`${tab.id}:${vaultUnlockRequest(tab)}`} cached="vault" render={windows => <windows.VaultWindow vaults={windows.accountRegistryFor(navigator)} directoryReady={directoryReady} kernel={tabKernel} kernels={outline} deskActive={deskActive && (!compact || focused)} requestedUnlock={vaultUnlockRequest(tab) > 0} />} />
    : key === "terminal" ? <ChunkedWindow key={tab.id} secondary="terminal" preload={preloadRoomTerminal} render={windows => <windows.TerminalWindow navigator={navigator} host={roomBrowser} kernel={tabKernelChoice} kernels={singletonKernelChoice(tabKernelChoice)} title={String(tab.title)} deskActive={deskActive && (!compact || focused)} dictationRecorder={dictationRecorder} openDictationSettings={openDictationSettings} />} />

    : key === "extensions" ? <ChunkedWindow key={tab.id} cached="extensions" render={windows => <windows.ExtensionsWindow navigator={navigator} shell={state} kernelId={tab.kernel as KernelId} title={String(tab.title)} current={deskActive && focused} open={app => openAppView(tab.kernel as KernelId, app.installationId, app.name, app.windowMode)} />} />
    : key === "skills" ? <ChunkedWindow key={tab.id} cached="skills" render={windows => <windows.SkillsWindow navigator={navigator} shell={state} kernelId={tab.kernel as KernelId} title={String(tab.title)} current={deskActive && focused} />} />
    : key === "app-view" ? (() => { const appEntry = machineApps.find(entry => entry.kernelId === tab.kernel && entry.installationId === tab.installationId); return <ChunkedWindow key={tab.id} render={windows => <windows.AppViewWindow developer={appEntry?.channel === "dev"} navigator={navigator} shell={state} inbox={inbox} storage={storage} look={look} windowId={tab.id} kernelId={tab.kernel as KernelId} installationId={tab.installationId as string} appId={appEntry?.appId} title={String(tab.title)} appIcon={appEntry?.icon ?? null} roomId={typeof tab.roomId === "string" ? tab.roomId : null} tab={tab} openWithDeliveries={openWithQueue.filter(item => item.installationId === tab.installationId)} onAckOpenWith={ackOpenWith} onOpenMachineUpdate={onOpenMachineUpdate} hasMachineUpdate={hasCharioxUpdateForKernel?.(tab.kernel as KernelId) ?? false} onOpenAppSettings={onOpenAppSettings} deskActive={deskActive} focused={deskActive && focused} dictationRecorder={dictationRecorder} onOpenDictationSettings={openDictationSettings} onOpenCommittedInstallation={(nextInstallationId, nextRoomId) => { const found = machineApps.find(entry => entry.kernelId === tab.kernel && entry.installationId === nextInstallationId); openAppView(tab.kernel as KernelId, nextInstallationId, found?.name ?? String(tab.title), found?.windowMode, undefined, nextRoomId ?? undefined) }} />} /> })()
    : key === "browser" ? <ChunkedWindow key={tab.id} secondary="browser" render={windows => <windows.BrowserWindow navigator={navigator} host={roomBrowser} shell={state} kernelId={tabKernelChoice?.id ?? null} title={String(tab.title)} focused={deskActive && focused} visible={deskActive && (!compact || focused)} compact={compact} show={browserShow(tab)} shown={nonce => change(current => clearBrowserShow(current, windowId, tab.id, nonce))} onNewRoom={onNewRoom} />} />
    : key === "phone" ? <ChunkedWindow key={tab.id} render={windows => <windows.PhoneWindow key={machine?.id} navigator={navigator} initial={machine?.id ?? null} initialDialNumber={tab.kernel === machine?.id ? phoneDialNumber(tab) : null} initialTab={phoneTab(tab) ?? "keypad"} tabRequest={phoneTabRequest(tab)} kernels={kernelChoices} onClaimRemoteCall={onClaimRemoteCall} onReleaseRemoteCall={onReleaseRemoteCall} onOpenVoiceSettings={openDictationSettings} onOpenVault={openVault} />} />
    : key === "messages" ? <ChunkedWindow key={tab.id} render={windows => <windows.MessagesWindow navigator={navigator} initial={typeof tab.kernel === "string" ? tab.kernel as KernelId : null} initialThreadId={messagesThread(tab)} initialPeer={messagesPeer(tab)} kernels={outline} dictationRecorder={dictationRecorder} storage={storage} principal={principal} openDictationSettings={openDictationSettings} notify={notify} onOpenVault={openVault} />} />
    : key === "assistants" ? <ChunkedWindow key={tab.id} render={windows => <windows.AssistantsWindow tab={tab} navigator={navigator} kernels={kernelChoices} assistants={assistants} selectedKey={selectedAssistantKey(tab)} focused={deskActive && focused} deskActive={deskActive} sidePanelOpen={sidePanelOpen} roomBrowser={roomBrowser} onOpenBrowserTab={onOpenAssistantBrowserTab} onSelect={assistant => change(current => windows.selectTabAssistant(current, windowId, tab.id, assistant))} onCreate={onCreateAssistant} onSetDefault={onSetDefaultAssistant} onClearDefault={onClearDefaultAssistant} onRename={onRenameAssistant} onDelete={onDeleteAssistant} />} />
    : key === "contacts" ? <ChunkedWindow key={tab.id} render={windows => <windows.ContactsWindow navigator={navigator} initial={typeof tab.kernel === "string" ? tab.kernel as KernelId : null} initialImportPath={contactsImportPath(tab)} kernels={kernelChoices} />} />
    : key === "store" ? <ChunkedWindow key={tab.id} render={windows => <windows.StoreWindow navigator={navigator} kernels={kernelChoices} initialKernelId={typeof tab.kernel === "string" ? tab.kernel as KernelId : null} compact={compact} onAppUninstalled={onAppUninstalled} uninstallRevision={appUninstallRevision} openApp={(kernelId, installationId, name) => { const found = machineApps.find(entry => entry.kernelId === kernelId && entry.installationId === installationId); openAppView(kernelId, installationId, name, found?.windowMode) }} />} />
    : key === "settings" ? <SettingsChunkedWindow key={tab.id} cached="settings" render={entry => <SettingsWindowSlot entry={entry} settingsFor={settingsFor} providerUsageState={providerUsageState} navigator={navigator} state={state} current={deskActive && focused} openAppView={openAppView} request={deskActive && focused ? settingsRequest : null} section={(hasEnrollment && kernelChoices.length === 0 ? "machines" : "appearance")} />} /> : renderProgramTab(tab)
  }
  const openAppForNotification = useNotificationAppOpener(navigator, machineApps, kernelChoices, openAppView, notify, withdraw)
  useEffect(() => {
    if (!registerOpenApp) return
    registerOpenApp(openAppForNotification)
    return () => { registerOpenApp(null) }
  }, [registerOpenApp, openAppForNotification])
  return <OpenAppContext.Provider value={openAppForNotification}><PaneAppLinkContext.Provider value={appLinkContext}>
    {prepared.desks.map(desk => {
      const deskActive = desk.id === state.activeDeskId
      return <Desktop favorites={favorites} favoriteActions={favoriteActions} builtins={builtins} apps={desktopApps} openApp={openDesktopApp} key={desk.id} desk={desk} active={deskActive} compact={compact} actions={actions} tabLabel={desktopTabLabel} tabStatus={desktopTabStatus} tabAudio={tabAudio} renderTab={(tab, windowId, focused, tabActive = true, covered = false) => renderTab(tab, windowId, focused, deskActive && tabActive && !isTabPutAway(tab, desk.activeMachineId) && (!compact || desk.focusedWindowId === windowId), covered)} />
    })}
  </PaneAppLinkContext.Provider></OpenAppContext.Provider>
})

/** Creates a workflow in `room`. The Room's workflow session stays open until `place` has put its window on the Desk, so the Desk cleanup cannot close it while the kernel answers. */
async function createWorkflowIn(navigator: Navigator, roomViews: RoomViewRegistry, room: WorkflowRoom, place: (tab: WindowTab) => void): Promise<void> {
  const held: ReturnType<RoomViewRegistry["hold"]>[] = []
  try { place(await newWorkflow(navigator, room, (kernel, roomId) => { const hold = roomViews.hold(navigator, kernel, roomId); held.push(hold); return hold.views.workflows })) }
  finally { for (const hold of held) hold.release() }
}

const failureText = (error: unknown) => error instanceof Error ? error.message : String(error)
