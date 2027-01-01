// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// An installed App's view, in a window of its own: the kernel's signed view, verified here and mounted in the trusted static host,
// flanked by Chariox-owned chrome (declarative footer, isolated Agent Pane, and terminal recovery actions) strictly outside the opaque iframe.
import { memo, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react"
import { heldViewLink, type ClientStorage, type DictationRecorder, type KernelId, type Navigator, type RoomInteraction } from "@chariox/terminal-domain"
import type { ShellState, WindowTab } from "@chariox/terminal-os-model"

import { mountAppView, type AppViewTheme, type MountedAppView } from "@chariox/app-view-host/client.mjs"
import {
  formatAppUpdateRequiredMessage,
  formatAppViewUpdateNeededMessage,
  type AppViewLoadProgress,
} from "../../user-app-views/native-app-view.js"
import type { LookHost } from "@chariox/ui-web-platform/look-host"
import { appViewThemeOf } from "../theme-paint.js"
import { createBuiltInAppThemeDeliverer, loadBuiltInAppFontFaces } from "./app-view-fonts.js"
import type { AppNavigationRequest } from "../app-deep-links.js"
import { useAction } from "../data/use-action.js"
import { startStoppedAppWorker } from "../data/app-worker-start.js"
import { useAppContractUpdate } from "../data/use-app-contract-update.js"
import { readAppStartFailure } from "./app-start-failure.js"
import type { RemoteDevPackPayload } from "../data/use-app-dev-mode.js"
import {
  claimOpenWithDelivery,
  clearOpenWithClaim,
  hasUnpersistedOpenWithReceipts,
  isOpenWithAcked,
  isOpenWithCompleted,
  markOpenWithAcked,
  markOpenWithCompleted,
  releaseOpenWithClaim,
  retryUnpersistedOpenWithReceipts,
  useAppFileHandoff,
  type AppFileGestureKind,
  type OpenWithDelivery,
} from "../data/use-app-file-handoff.js"
import type { InboxEntry } from "../data/use-person-inbox.js"
import { AppDevModePanel, type RemoteDevFolderWatchHandle } from "./app-dev-mode-panel.js"
import { AppConnectCard } from "./app-connect-card.js"
import { AppFolderGrantsPanel } from "./app-folder-grants-panel.js"
import {
  applyAppAgentPaneHint,
  applyManifestAgentPane,
  defaultAgentPaneConfig,
  initialAgentPaneState,
  isAgentPaneVisible,
  readManifestAgentPane,
  userResizeAgentPane,
  userSelectAgentPanePlacement,
  userToggleAgentPane,
  type AppAgentPaneConfig,
  type AppAgentPanePlacement,
  type AppAgentPaneState,
} from "./app-view-agent-pane.js"
import { AppViewAgentPane } from "./app-view-agent-pane-view.js"
import { createAppChromeBridge, type AppChromeBridge, type AppDictationAction } from "./app-view-chrome-bridge.js"
import { checkAppViewContainment } from "./app-view-containment.js"
import { emptyAppFooter, type AppFooterActionEvent, type AppFooterState } from "./app-view-footer.js"
import { AppViewFooter } from "./app-view-footer-view.js"
import { formatRecoveryExport, type AppViewHandoffPhase, type AppViewRecoveryState } from "./app-view-handoff.js"
import { startAppViewSession, type AppViewFailure, type AppViewSession } from "./app-view-session.js"
import { writeAppClipboard } from "./app-view-clipboard.js"
import { openAppLink } from "./app-view-link.js"
import { createAppFileSaver } from "./app-view-save-file.js"
import { saveBlob } from "./files/save-blob.js"
import { ActionControl } from "../action-control.js"
import { AppIconArtwork } from "../app-icon.js"
import { InstalledAppIcon } from "../dock.js"
import { useScreenBlanked, useScreenLocked } from "../screen-lock-context.js"
import { useCompact } from "../use-compact.js"
import { useAppAgentPick } from "./use-app-agent-pick.js"
import { isDictationLive, useDictation, useDictationKernel } from "../use-dictation.js"
import { reportUiError } from "../ui-error.js"
import { notifyEmbeddedUserActivity } from "../../embedded-user-activity.js"
import { KioskLinkContext } from "../shell-link.js"
import { ensureHeadStyle, useHeadStyle, warmHeadStyle } from "../head-style.js"
import { appViewStyles } from "./app-view-styles.js"

const appViewPhoneStyles = `@media (max-width: 700px) {
  .terminal-os .workspace-app-view { box-sizing: border-box; padding: 0 0 var(--phone-prompt-reserve, calc(var(--px) * 64)); min-width: 0; }
  .terminal-os .workspace-app-view .app-view-frame { min-width: 0; overflow: hidden; }
  .terminal-os .app-view-agent-pane.placement-floating { max-width: calc(100% - var(--ap-gap) * 2); }
}`
warmHeadStyle("app-view", appViewStyles)
warmHeadStyle("app-view-phone", appViewPhoneStyles)
import { AppRequestCards } from "./app-request-cards.js"
import { CAMERA_APP_ID } from "./open-camera.js"
import { PlaceholderView } from "./program-window.js"

// The kernel's tier picks the host: AV1's for untrusted Apps, the trusted host (declared origins only) for Chariox-signed ones.
declare const __CHARIOX_APP_HOST_BASE__: string | undefined
const hostBase = typeof __CHARIOX_APP_HOST_BASE__ === "string" ? __CHARIOX_APP_HOST_BASE__ : "/assets/app-view-host/"
const hostUrl = hostBase + "host.html"
const trustedHostUrl = hostBase + "trusted-host.html"

// The static host is same-origin. Its App iframe has an opaque origin and owns its own controls.
function appFrames(surface: HTMLElement) {
  const host = surface.querySelector<HTMLIFrameElement>('.app-view-frame[data-app-view-slot="active"] > iframe')
    ?? surface.querySelector<HTMLIFrameElement>(".app-view-frame > iframe")
  const page = host?.contentDocument?.querySelector<HTMLIFrameElement>('iframe[title="App"]')
  return { host, page }
}

function focusAppContent(surface: HTMLElement) {
  const { host, page } = appFrames(surface)
  const target = page ?? host ?? surface
  if (target.ownerDocument.activeElement !== target || (host && surface.ownerDocument.activeElement !== host)) {
    target.focus({ preventScroll: true })
    // A visible host can remember its iframe as active after another window took the keyboard.
    page?.contentWindow?.focus()
  }
}

interface FailureCard { readonly kind: AppViewFailure["kind"]; readonly line: string }

interface MountSlotBridge {
  readonly bridge: AppChromeBridge
  readonly viewId?: string
  readonly trusted: boolean
  footer: AppFooterState
  readonly manifestAgentPane: AppAgentPaneConfig
  agentPaneHint: AppAgentPaneConfig | null
}

export const AppViewWindow = memo(function AppViewWindow({
  navigator,
  kernelId,
  installationId,
  appId,
  windowId = "default",
  title,
  appIcon = null,
  focused,
  deskActive = true,
  developer = false,
  shell,
  inbox,
  storage,
  look,
  roomId,
  tab,
  navigation,
  openWithDeliveries,
  onAckOpenWith,
  onOpenMachineUpdate,
  hasMachineUpdate = false,
  onOpenAppSettings,
  onCopyDraft,
  onPackRemoteFolder,
  onWatchRemoteFolder,
  onPushToApp,
  onOpenCommittedInstallation,
  dictationRecorder,
  onOpenDictationSettings,
}: {
  readonly navigator: Navigator
  readonly kernelId: KernelId
  readonly installationId: string
  readonly appId?: string
  readonly windowId?: string
  readonly title: string
  readonly appIcon?: string | null
  readonly focused: boolean
  readonly deskActive?: boolean
  readonly developer?: boolean
  readonly shell?: ShellState
  readonly inbox?: readonly InboxEntry[]
  readonly storage?: ClientStorage | null
  readonly look?: LookHost
  readonly roomId?: string | null
  readonly tab?: WindowTab
  readonly navigation?: AppNavigationRequest
  readonly openWithDeliveries?: readonly OpenWithDelivery[]
  readonly onAckOpenWith?: (deliveryId: string) => unknown
  readonly onOpenMachineUpdate?: (kernelId: KernelId) => void
  readonly hasMachineUpdate?: boolean
  readonly onOpenAppSettings?: (kernelId: KernelId) => void
  readonly onCopyDraft?: (text: string) => void | Promise<void>
  readonly onPackRemoteFolder?: (directory: string) => Promise<RemoteDevPackPayload>
  readonly onWatchRemoteFolder?: (
    directory: string,
    onPush: (packed: RemoteDevPackPayload) => Promise<void>,
    onError?: (error: Error, info?: { readonly fatal?: boolean }) => void,
  ) => RemoteDevFolderWatchHandle
  readonly onPushToApp?: (message: Record<string, unknown>) => void
  readonly onOpenCommittedInstallation?: (installationId: string, roomId: string | null) => void
  readonly dictationRecorder?: DictationRecorder | undefined
  readonly onOpenDictationSettings?: ((kernelId: KernelId | null) => void) | undefined
}) {
  const effectiveRoomId = roomId ?? null
  const surface = useRef<HTMLElement>(null)
  const phone = useCompact()
  const phoneRef = useRef(phone)
  phoneRef.current = phone
  useHeadStyle("app-view", appViewStyles)
  useLayoutEffect(() => {
    if (phone) ensureHeadStyle(surface.current?.ownerDocument ?? document, "app-view-phone", appViewPhoneStyles)
  }, [phone])
  const screenLocked = useScreenLocked()
  const screenBlanked = useScreenBlanked()
  const foreground = useRef(false)
  const viewVisible = !screenLocked && !screenBlanked && deskActive && !tab?.minimized && (!phone || focused)
  const viewVisibleRef = useRef(viewVisible)
  viewVisibleRef.current = viewVisible
  const slot0Ref = useRef<HTMLDivElement>(null)
  const mountedHandlesRef = useRef<Map<MountedAppView, boolean>>(new Map())
  const builtInThemeDelivererRef = useRef(createBuiltInAppThemeDeliverer())
  const lookRef = useRef(look)
  lookRef.current = look
  const slot1Ref = useRef<HTMLDivElement>(null)
  const activeSlotRef = useRef<0 | 1>(0)
  const activeBridgeRef = useRef<MountSlotBridge | null>(null)
  const stagedBridgeRef = useRef<MountSlotBridge | null>(null)
  const sessionRef = useRef<AppViewSession | null>(null)
  const mountedRef = useRef(true)
  const lastNavNonce = useRef<string | number | null>(null)
  const failedOpenWithIdsRef = useRef(new Set<string>())
  const openWithInFlightRef = useRef(false)
  const [hasFailedOpenWith, setHasFailedOpenWith] = useState(false)
  const [openWithRetryEpoch, setOpenWithRetryEpoch] = useState(0)
  const mountCounter = useRef(0)
  const dragDepthRef = useRef(0)
  const onPushToAppRef = useRef(onPushToApp)
  onPushToAppRef.current = onPushToApp
  const onOpenDictationSettingsRef = useRef(onOpenDictationSettings)
  onOpenDictationSettingsRef.current = onOpenDictationSettings
  const kioskLinkRef = useRef<((href: string) => Promise<boolean>) | null>(null)
  kioskLinkRef.current = useContext(KioskLinkContext)
  const dictationActionRef = useRef<(action: AppDictationAction) => void>(() => {})

  const dispatchTrustedDictation = (payload: Parameters<AppChromeBridge["dispatchDictation"]>[0]) => {
    const active = activeBridgeRef.current
    if (active?.trusted) active.bridge.dispatchDictation(payload)
  }

  const dictationKernelId = useDictationKernel(kernelId)
  const dictation = useDictation(
    { recorder: dictationRecorder, navigator, kernelId: dictationKernelId },
    words => { dispatchTrustedDictation({ phase: "idle", words }) },
    message => {
      if (message) reportUiError("app-view.dictation", message)
      dispatchTrustedDictation({ phase: "idle", error: message })
    },
    `app-view:${kernelId}:${installationId}:${windowId}`,
    () => {
      dispatchTrustedDictation({ phase: "idle", error: "Set up dictation in Settings → Dictation, then try again." })
      onOpenDictationSettingsRef.current?.(dictationKernelId)
    },
  )
  dictationActionRef.current = action => {
    if (action === "toggle") dictation.toggle()
    else if (action === "stop") void dictation.finish()
    else dictation.cancel()
  }
  const { pickAgent, closeAgentPick, agentPicker } = useAppAgentPick({
    navigator, kernelId, installationId, appName: title, phone,
    onClosed: () => { if (foreground.current && surface.current) focusAppContent(surface.current) },
  })
  const reportedDictationPhase = isDictationLive(dictation.phase) ? dictation.phase : "idle"
  const prevDictationRef = useRef({ phase: reportedDictationPhase, partialText: dictation.partialText })
  useEffect(() => {
    const prev = prevDictationRef.current
    if (prev.phase === reportedDictationPhase && prev.partialText === dictation.partialText) return
    prevDictationRef.current = { phase: reportedDictationPhase, partialText: dictation.partialText }
    dispatchTrustedDictation({
      phase: reportedDictationPhase,
      ...(dictation.partialText ? { partialText: dictation.partialText } : {}),
    })
  }, [reportedDictationPhase, dictation.partialText])

  useEffect(() => {
    mountedRef.current = true
    return () => { mountedRef.current = false }
  }, [])

  // The window selected from the menu takes the keyboard before the menu can return it to its opener.
  useLayoutEffect(() => {
    foreground.current = focused
    if (focused && surface.current) focusAppContent(surface.current)
  }, [focused])

  useEffect(() => {
    for (const handle of mountedHandlesRef.current.keys()) {
      void handle.setVisible(viewVisible).catch(() => undefined)
    }
  }, [viewVisible])

  const [activeSlot, setActiveSlot] = useState<0 | 1>(0)
  const [phase, setPhase] = useState<"opening" | "ready" | "failed" | "blocked">("opening")
  const [contentReady, setContentReady] = useState(false)
  const contentReadyRef = useRef(false)
  const [loadProgress, setLoadProgress] = useState<AppViewLoadProgress | null>(null)
  const [resumingHint, setResumingHint] = useState(false)
  const activeMountTokenRef = useRef(0)
  const contentReadySignaledRef = useRef(false)
  const bootCallInFlightRef = useRef<Promise<unknown> | null>(null)
  const contentReadyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const bootCallTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const wasReadyRef = useRef(false)
  const [failure, setFailure] = useState<AppViewFailure | null>(null)
  /** What the failure card said before the App opened again, by a press or by itself; it stays until the App shows or fails again. */
  const [reopening, setReopening] = useState<FailureCard | null>(null)
  const shownCard = useRef<FailureCard | null>(null)
  const failureLine = useRef<(failure: AppViewFailure) => string>(() => "")
  const [viewGeneration, setViewGeneration] = useState<string | null>(null)
  const [containmentGuidance, setContainmentGuidance] = useState<string>("")
  const [footer, setFooter] = useState<AppFooterState>(emptyAppFooter)
  const [agentPane, setAgentPane] = useState<AppAgentPaneState>(() => initialAgentPaneState())
  const [agentPromptDraft, setAgentPromptDraft] = useState({ text: "", rev: 0 })
  const updateAgentPromptDraft = useCallback((next: string) => {
    setAgentPromptDraft(current => ({ text: next, rev: current.rev + 1 }))
  }, [])
  const clearSubmittedAgentPromptDraft = useCallback((submittedRev: number, submittedText: string) => {
    setAgentPromptDraft(current =>
      current.rev === submittedRev && current.text === submittedText
        ? { text: "", rev: current.rev + 1 }
        : current,
    )
  }, [])
  // Keep prompt submission state above placement branches so relocating right <-> left while a send is in flight keeps Send disabled and blocks duplicate submissions.
  const sendAgentPrompt = useAction(
    "app-view.agent-prompt",
    async (targetRoomId: string, agentId: string, text: string, submittedRev: number, submittedText: string) => {
      if (!navigator.prompts) return
      await navigator.prompts.submit(
        { kind: "agent", source: "explicit", agent: { kernelId, sessionId: targetRoomId, agentId } },
        text,
        [],
      )
      clearSubmittedAgentPromptDraft(submittedRev, submittedText)
    },
  )
  const handleSubmitAgentPrompt = useCallback((targetRoomId: string, agentId: string, text: string, submittedRev: number, submittedText: string) => {
    void sendAgentPrompt.run(targetRoomId, agentId, text, submittedRev, submittedText)
  }, [sendAgentPrompt.run])
  const [devModeOpen, setDevModeOpen] = useState(false)
  const [activeViewId, setActiveViewId] = useState<string | null>(null)
  const [foldersOpen, setFoldersOpen] = useState(false)
  const [dragOver, setDragOver] = useState(false)
  const [handoffPhase, setHandoffPhase] = useState<AppViewHandoffPhase>("idle")
  const [fenced, setFenced] = useState(false)
  const [recovery, setRecovery] = useState<AppViewRecoveryState | null>(null)
  const [copiedDraft, setCopiedDraft] = useState(false)

  const fileHandoff = useAppFileHandoff({ navigator, kernelId, installationId, roomId: effectiveRoomId, viewGeneration })

  const showReopening = reopening !== null && (phase === "opening" || (phase === "ready" && !contentReady))
  const showLoading = !showReopening && (phase === "opening" || (phase === "ready" && !contentReady))

  useEffect(() => {
    if (!showLoading) {
      setResumingHint(false)
      return
    }
    if (wasReadyRef.current) {
      setResumingHint(true)
      return
    }
    const timer = setTimeout(() => setResumingHint(true), 250)
    return () => clearTimeout(timer)
  }, [showLoading])

  useEffect(() => {
    const viewWindow = surface.current?.ownerDocument.defaultView
    const clearContentTimers = () => {
      if (contentReadyTimerRef.current !== null) {
        clearTimeout(contentReadyTimerRef.current)
        contentReadyTimerRef.current = null
      }
      if (bootCallTimerRef.current !== null) {
        clearTimeout(bootCallTimerRef.current)
        bootCallTimerRef.current = null
      }
    }
    let startFailedToken = -1
    const updateContentReady = (ready: boolean) => {
      contentReadyRef.current = ready
      setContentReady(ready)
      if (ready) setReopening(null)
    }
    const fail = (next: AppViewFailure) => {
      clearContentTimers()
      bootCallInFlightRef.current = null
      updateContentReady(false)
      setLoadProgress(null)
      setReopening(null)
      // The page may open the App again before this card is drawn; the reason has to be known by then.
      shownCard.current = { kind: next.kind, line: failureLine.current(next) }
      setFailure(next)
      setPhase("failed")
    }
    const revealContent = (token: number) => {
      if (!mountedRef.current || activeMountTokenRef.current !== token || startFailedToken === token) return
      clearContentTimers()
      updateContentReady(true)
      setLoadProgress(null)
    }
    const revealAfterBootCall = (token: number) => {
      const bootCall = bootCallInFlightRef.current
      if (!bootCall) {
        revealContent(token)
        return
      }
      if (bootCallTimerRef.current !== null) clearTimeout(bootCallTimerRef.current)
      bootCallTimerRef.current = setTimeout(() => revealContent(token), 4_000)
      void bootCall.finally(() => revealContent(token))
    }
    wasReadyRef.current = false
    closeAgentPick()
    clearContentTimers()
    activeMountTokenRef.current += 1
    contentReadySignaledRef.current = false
    bootCallInFlightRef.current = null
    activeSlotRef.current = 0
    setActiveSlot(0)
    setPhase("opening")
    updateContentReady(false)
    setLoadProgress(null)
    setFailure(null)
    setReopening(null)
    setFooter(emptyAppFooter)
    setRecovery(null)
    setHandoffPhase("idle")
    setFenced(false)
    setCopiedDraft(false)

    // Delivery and host verification finish separately. A prompt or another window may own the keyboard by then.
    const handOffFocus = () => {
      const area = surface.current
      if (foreground.current && area && area.ownerDocument.visibilityState !== "hidden" && area.contains(area.ownerDocument.activeElement)) focusAppContent(area)
    }

    const paneForSurface = (config: AppAgentPaneConfig): AppAgentPaneConfig =>
      phoneRef.current ? defaultAgentPaneConfig : config

    const createMountBridge = (staged: boolean, manifestAgentPane: AppAgentPaneConfig, viewId: string | undefined, trusted: boolean): MountSlotBridge => {
      const slotBridge: MountSlotBridge = {
        bridge: null as unknown as AppChromeBridge,
        viewId,
        trusted,
        footer: emptyAppFooter,
        manifestAgentPane,
        agentPaneHint: null,
      }
      const isActive = () => activeBridgeRef.current === slotBridge
      const isRestoreTarget = () => stagedBridgeRef.current === slotBridge || (stagedBridgeRef.current === null && activeBridgeRef.current === slotBridge)
      const bridge = createAppChromeBridge({
        onSetFooter: next => {
          slotBridge.footer = next
          if (isActive()) setFooter(next)
        },
        onSetAgentPane: hint => {
          slotBridge.agentPaneHint = hint
          if (isActive()) setAgentPane(current => applyAppAgentPaneHint(current, paneForSurface(hint)))
        },
        onOpenLink: (input: unknown) => openAppLink(input, slotContainer(0).ownerDocument, kioskLinkRef.current),
        onClipboardWrite: (input: unknown) => writeAppClipboard(input, slotContainer(0).ownerDocument),
        onSaveFile: createAppFileSaver(slotContainer(0).ownerDocument, saveBlob),
        ...(trusted ? {
          onDictation: (action: AppDictationAction) => {
            if (isActive()) dictationActionRef.current(action)
          },
          onPickAgent: known => isActive() ? pickAgent(known) : Promise.resolve(null),
        } : {}),
        onPrepareReady: input => {
          if (isActive()) sessionRef.current?.completePrepare(input)
        },
        onHandoffApplied: input => {
          if (isRestoreTarget()) sessionRef.current?.completeHandoffStep(input)
        },
        onDraftConflict: input => {
          if (isRestoreTarget()) sessionRef.current?.reportDraftConflict(input)
        },
        pushToApp: message => onPushToAppRef.current?.(message),
      })
      ;(slotBridge as { bridge: AppChromeBridge }).bridge = bridge
      if (staged) {
        stagedBridgeRef.current?.bridge.close()
        stagedBridgeRef.current = slotBridge
      } else {
        activeBridgeRef.current?.bridge.close()
        activeBridgeRef.current = slotBridge
        setActiveViewId(viewId ?? null)
        setFooter(emptyAppFooter)
        setAgentPane(current => applyManifestAgentPane(current, paneForSurface(manifestAgentPane)))
      }
      return slotBridge
    }

    lastNavNonce.current = null
    const slotContainer = (slot: 0 | 1) => (slot === 0 ? slot0Ref.current! : slot1Ref.current!)
    const prefetchLook = lookRef.current?.current()
    const prefetchShellHost = surface.current?.closest<HTMLElement>(".shell") ?? surface.current?.closest<HTMLElement>(".terminal-os")
    const prefetchThemeTokens = prefetchLook ? appViewThemeOf(prefetchLook, prefetchShellHost, { builtIn: true }).tokens : undefined
    void loadBuiltInAppFontFaces(prefetchThemeTokens, viewWindow)

    const session = startAppViewSession({
      link: heldViewLink(navigator, kernelId),
      kernelId,
      installationId,
      windowId,
      storage,
      mount: (view, options) => {
        const isStaged = options?.staged === true
        const token = isStaged ? activeMountTokenRef.current : ++activeMountTokenRef.current
        if (!isStaged) {
          clearContentTimers()
          contentReadySignaledRef.current = false
          bootCallInFlightRef.current = null
          updateContentReady(false)
          setViewGeneration(String(++mountCounter.current))
        }
        const manifestAgentPane = readManifestAgentPane(view.bundle)
        const mountBridge = createMountBridge(isStaged, manifestAgentPane, view.viewId, view.tier.kind === "trusted")
        const targetSlot: 0 | 1 = isStaged ? (activeSlotRef.current === 0 ? 1 : 0) : activeSlotRef.current
        const activeLook = lookRef.current?.current()
        const shellHost = surface.current?.closest<HTMLElement>(".shell") ?? surface.current?.closest<HTMLElement>(".terminal-os")
        const isBuiltIn = view.tier.kind === "trusted"
        const baseInitialTheme: AppViewTheme = activeLook
          ? appViewThemeOf(activeLook, shellHost, { builtIn: isBuiltIn })
          : { base: viewWindow?.document.documentElement.dataset.theme === "dark" ? "dark" : "light", tokens: {} }
        const initialBuiltIn = isBuiltIn ? builtInThemeDelivererRef.current.prepareInitial(baseInitialTheme) : null
        const initialTheme: AppViewTheme = initialBuiltIn ? initialBuiltIn.initialTheme : baseInitialTheme
        const trackedCall: typeof view.call = (method, input, callOptions) => {
          const pending = view.call(method, input, callOptions)
          const isBackgroundPoll = method === "view_changes" || method === "chariox.lease"
          // Only foreground boot calls before the App has shown content can fail the window open;
          // once the App is already visible, background polling failures during worker restart
          // backoff keep the last-known view on screen and recover on the next successful poll.
          const openingCall = !isStaged && !isBackgroundPoll && !contentReadyRef.current
          if (openingCall) {
            void pending.then(
              () => undefined,
              error => {
                if (!mountedRef.current || activeMountTokenRef.current !== token || contentReadyRef.current) return
                const detail = readAppStartFailure(error)
                if (!detail) return
                startFailedToken = token
                fail(
                  detail.action === "update-app"
                    ? { kind: "app-needs-update" }
                    : {
                        kind: "start-failed",
                        message: detail.message,
                        action: detail.action,
                      },
                )
              },
            )
          }
          if (
            !isStaged
            && activeMountTokenRef.current === token
            && bootCallInFlightRef.current === null
            && !isBackgroundPoll
          ) {
            const tracked = pending.then(() => undefined, () => undefined)
            bootCallInFlightRef.current = tracked
            void tracked.finally(() => {
              if (bootCallInFlightRef.current === tracked) bootCallInFlightRef.current = null
            })
          }
          return pending
        }
        const mountedHandle = mountAppView(slotContainer(targetSlot), {
          ...(isBuiltIn ? { hostUrl: trustedHostUrl, allowedOrigins: view.tier.allowedOrigins } : { hostUrl }),
          bundle: view.bundle,
          trust: view.trust,
          theme: initialTheme,
          call: mountBridge.bridge.wrapCall(trackedCall),
          onContentReady: isStaged ? null : () => {
            if (!mountedRef.current || activeMountTokenRef.current !== token) return
            contentReadySignaledRef.current = true
            revealAfterBootCall(token)
          },
          onUserActivity: () => {
            if (!mountedRef.current) return
            notifyEmbeddedUserActivity(surface.current?.ownerDocument ?? document)
          },
        })
        mountedHandlesRef.current.set(mountedHandle, isBuiltIn)
        if (initialBuiltIn && !initialBuiltIn.complete) {
          void builtInThemeDelivererRef.current.completeInitial(
            initialBuiltIn.seq,
            baseInitialTheme,
            mountedHandle,
            () => mountedHandlesRef.current.has(mountedHandle),
            viewWindow,
          )
        }
        mountBridge.bridge.attachMount(mountedHandle)
        if (!viewVisibleRef.current) void mountedHandle.setVisible(false).catch(() => undefined)
        if (!isStaged) handOffFocus()
        return {
          ready: mountedHandle.ready,
          close: () => {
            mountedHandlesRef.current.delete(mountedHandle)
            mountBridge.bridge.close()
            if (activeBridgeRef.current === mountBridge) activeBridgeRef.current = null
            if (stagedBridgeRef.current === mountBridge) stagedBridgeRef.current = null
            // Session close is unconditional teardown (handoff retirement, rollback, reconnect, unmount);
            // force-close immediately instead of arming the async BEFORE_CLOSE leave-confirmation timer.
            void mountedHandle.close({ force: true })
          },
        }
      },
      onOpening: () => {
        clearContentTimers()
        contentReadySignaledRef.current = false
        bootCallInFlightRef.current = null
        setFailure(null)
        updateContentReady(false)
        setReopening(shownCard.current)
        setLoadProgress(null)
        setPhase("opening")
      },
      onProgress: progress => {
        if (!mountedRef.current) return
        setLoadProgress(progress)
      },
      startFailed: () => startFailedToken === activeMountTokenRef.current,
      onReady: () => {
        // The App's first call already said why it cannot start; its empty page being mounted changes nothing.
        if (startFailedToken === activeMountTokenRef.current) return
        wasReadyRef.current = true
        setFailure(null)
        setPhase("ready")
        handOffFocus()
        const token = activeMountTokenRef.current
        const area = surface.current
        if (!area) {
          revealContent(token)
          return
        }
        const { host, page } = appFrames(area)
        if (!page || contentReadySignaledRef.current) {
          revealAfterBootCall(token)
        } else {
          if (contentReadyTimerRef.current !== null) clearTimeout(contentReadyTimerRef.current)
          contentReadyTimerRef.current = setTimeout(() => revealContent(token), 8_000)
        }
        // The signed document may still be loading when the host reports that it mounted the iframe.
        // Transfer keyboard ownership to that document once it replaces the initial about:blank.
        page?.addEventListener("load", () => {
          if (foreground.current && host && host.ownerDocument.visibilityState !== "hidden"
            && host.ownerDocument.activeElement === host && page.ownerDocument.activeElement === page) {
            page.contentWindow?.focus()
          }
        }, { once: true })
      },
      refuse: tier => {
        const containment = checkAppViewContainment(viewWindow, tier)
        return containment.allowed ? null : containment.guidance
      },
      onFailed: reason => fail(reason ?? { kind: "failed" }),
      onRefused: guidance => {
        clearContentTimers()
        bootCallInFlightRef.current = null
        updateContentReady(false)
        setLoadProgress(null)
        setFailure(null)
        setReopening(null)
        setContainmentGuidance(guidance)
        setPhase("blocked")
      },
      onHandoffPhase: (nextPhase, nextFenced) => {
        setHandoffPhase(nextPhase)
        setFenced(nextFenced)
      },
      onRecovery: nextRecovery => {
        setRecovery(nextRecovery)
        setCopiedDraft(false)
      },
      onBeforeUpdate: request => activeBridgeRef.current?.bridge.dispatchEvent({ type: "before-update", ...request }),
      onHandoffRestore: ({ handoffId, draft, target }) => {
        const targetBridge = target === "staged" ? stagedBridgeRef.current : activeBridgeRef.current
        targetBridge?.bridge.dispatchEvent({
          type: "handoff-restore",
          handoffId,
          entityId: draft.entityId,
          baseRevision: draft.baseRevision,
          draft: draft.draft,
          draftRef: draft.draftRef,
        })
      },
      onHandoffInput: ({ handoffId, seq, payload, target }) => {
        const targetBridge = target === "staged" ? stagedBridgeRef.current : activeBridgeRef.current
        targetBridge?.bridge.dispatchEvent({ type: "handoff-input", handoffId, seq, payload })
      },
      onHandoffAbort: handoffId => activeBridgeRef.current?.bridge.dispatchEvent({ type: "handoff-abort", handoffId }),
      // Promote the staged slot and its chrome state atomically in place via CSS visibility toggling — never move an attached iframe via DOM append().
      onSwapMounted: () => {
        const nextSlot: 0 | 1 = activeSlotRef.current === 0 ? 1 : 0
        activeSlotRef.current = nextSlot
        setActiveSlot(nextSlot)
        clearContentTimers()
        // From here on a late answer to the replaced page says nothing about the page on screen.
        activeMountTokenRef.current += 1
        bootCallInFlightRef.current = null
        contentReadySignaledRef.current = true
        updateContentReady(true)
        setLoadProgress(null)
        const promoted = stagedBridgeRef.current
        if (promoted) {
          closeAgentPick()
          stagedBridgeRef.current = null
          activeBridgeRef.current = promoted
          setActiveViewId(promoted.viewId ?? null)
          setFooter(promoted.footer)
          setAgentPane(current => {
            let next = applyManifestAgentPane(current, paneForSurface(promoted.manifestAgentPane))
            if (promoted.agentPaneHint) next = applyAppAgentPaneHint(next, paneForSurface(promoted.agentPaneHint))
            return next
          })
        }
      },
    })
    sessionRef.current = session
    return () => {
      clearContentTimers()
      bootCallInFlightRef.current = null
      stagedBridgeRef.current?.bridge.close()
      activeBridgeRef.current?.bridge.close()
      stagedBridgeRef.current = null
      activeBridgeRef.current = null
      sessionRef.current = null
      void session.close()
    }
  }, [navigator, kernelId, installationId, windowId, storage])

  const deskActiveRef = useRef(deskActive)
  deskActiveRef.current = deskActive
  const flushHiddenThemePushRef = useRef<() => void>(() => {})

  useEffect(() => {
    if (!look) return
    const viewWindow = surface.current?.ownerDocument.defaultView
    let lastSerializedPublic = ""
    let lastSerializedBuiltIn = ""
    let rafId: number | null = null
    let pendingHiddenPush = false
    const nonThemeStyleProps = new Set(["height", "bottom", "--phone-keyboard", "--phone-vh", "--terminal-keyboard", "--keyboard-offset"])
    const themeStyleSignature = (root: HTMLElement): string => {
      let sig = root.getAttribute("data-look") ?? ""
      const style = root.style
      for (let i = 0; i < style.length; i++) {
        const prop = style[i]
        if (!prop || nonThemeStyleProps.has(prop)) continue
        sig += `\0${prop}=${style.getPropertyValue(prop)}`
      }
      return sig
    }
    const isSurfaceHidden = () => !deskActiveRef.current || Boolean(surface.current?.closest("[hidden]"))
    const pushNow = (overrideLook?: ReturnType<LookHost["current"]>) => {
      if (mountedHandlesRef.current.size === 0) return
      if (isSurfaceHidden()) {
        pendingHiddenPush = true
        return
      }
      pendingHiddenPush = false
      const currentLook = overrideLook ?? look.current()
      const shellHost = surface.current?.closest<HTMLElement>(".shell") ?? surface.current?.closest<HTMLElement>(".terminal-os")
      let builtInTheme: AppViewTheme | null = null
      let publicTheme: AppViewTheme | null = null
      let builtInChanged = false
      let publicChanged = false
      for (const isBuiltIn of mountedHandlesRef.current.values()) {
        if (isBuiltIn && builtInTheme === null) {
          builtInTheme = appViewThemeOf(currentLook, shellHost, { builtIn: true })
          const serialized = JSON.stringify(builtInTheme)
          builtInChanged = serialized !== lastSerializedBuiltIn
          if (builtInChanged) lastSerializedBuiltIn = serialized
        } else if (!isBuiltIn && publicTheme === null) {
          publicTheme = appViewThemeOf(currentLook, shellHost, { builtIn: false })
          const serialized = JSON.stringify(publicTheme)
          publicChanged = serialized !== lastSerializedPublic
          if (publicChanged) lastSerializedPublic = serialized
        }
      }
      const builtInHandles: MountedAppView[] = []
      for (const [handle, isBuiltIn] of mountedHandlesRef.current) {
        if (isBuiltIn) {
          builtInHandles.push(handle)
        } else if (publicChanged && publicTheme) {
          void handle.setTheme(publicTheme).catch(() => undefined)
        }
      }
      if (builtInChanged && builtInTheme && builtInHandles.length > 0) {
        void builtInThemeDelivererRef.current.deliverUpdate(
          builtInTheme,
          builtInHandles,
          sink => mountedHandlesRef.current.has(sink as MountedAppView),
          viewWindow,
        )
      }
    }
    const schedulePush = (overrideLook?: ReturnType<LookHost["current"]>) => {
      if (isSurfaceHidden()) {
        pendingHiddenPush = true
        if (rafId !== null && viewWindow && typeof viewWindow.cancelAnimationFrame === "function") {
          viewWindow.cancelAnimationFrame(rafId)
          rafId = null
        }
        return
      }
      // Push synchronously when rAF is unavailable (tests); otherwise wait one frame so paintLook
      // and CSS media/attribute cascades settle before getComputedStyle reads the new tokens.
      if (!viewWindow || typeof viewWindow.requestAnimationFrame !== "function") {
        pushNow(overrideLook)
        return
      }
      if (rafId !== null) viewWindow.cancelAnimationFrame(rafId)
      rafId = viewWindow.requestAnimationFrame(() => {
        rafId = null
        pushNow(overrideLook)
      })
    }
    flushHiddenThemePushRef.current = () => {
      if (pendingHiddenPush && !isSurfaceHidden()) {
        pendingHiddenPush = false
        schedulePush()
      }
    }
    const unsubLook = look.subscribe(nextLook => {
      pushNow(nextLook)
      schedulePush(nextLook)
    })
    const cleanups: (() => void)[] = [unsubLook]
    const ObserverCtor = viewWindow?.MutationObserver ?? (typeof MutationObserver === "function" ? MutationObserver : null)
    const themeRoot = surface.current?.closest<HTMLElement>(".terminal-os")
    if (themeRoot && ObserverCtor) {
      let lastStyleSig = themeStyleSignature(themeRoot)
      const observer = new ObserverCtor(() => {
        const nextSig = themeStyleSignature(themeRoot)
        if (nextSig === lastStyleSig) return
        lastStyleSig = nextSig
        schedulePush()
      })
      observer.observe(themeRoot, { attributes: true, attributeFilter: ["data-look", "style"] })
      cleanups.push(() => observer.disconnect())
    }
    const hiddenHost = surface.current?.closest<HTMLElement>(".window-frame")
    if (hiddenHost && ObserverCtor) {
      const revealObserver = new ObserverCtor(() => {
        if (!hiddenHost.hasAttribute("hidden")) flushHiddenThemePushRef.current()
      })
      revealObserver.observe(hiddenHost, { attributes: true, attributeFilter: ["hidden"] })
      cleanups.push(() => revealObserver.disconnect())
    }
    if (viewWindow && typeof viewWindow.matchMedia === "function") {
      const mql = viewWindow.matchMedia("(prefers-reduced-transparency: reduce)")
      const onMediaChange = () => schedulePush()
      mql.addEventListener?.("change", onMediaChange)
      cleanups.push(() => mql.removeEventListener?.("change", onMediaChange))
    }
    if (mountedHandlesRef.current.size > 0) schedulePush()
    return () => {
      flushHiddenThemePushRef.current = () => {}
      if (rafId !== null && viewWindow && typeof viewWindow.cancelAnimationFrame === "function") {
        viewWindow.cancelAnimationFrame(rafId)
      }
      for (const cleanup of cleanups) cleanup()
    }
  }, [look, phone])

  // On compact phone viewports, keep an App's Agent Pane closed unless the person explicitly opens it so the App fills the screen.
  useEffect(() => {
    setAgentPane(current => {
      if (current.userOverridden) return current
      if (phone) return applyManifestAgentPane(current, defaultAgentPaneConfig)
      const active = activeBridgeRef.current
      if (!active) return current
      let next = applyManifestAgentPane(current, active.manifestAgentPane)
      if (active.agentPaneHint) next = applyAppAgentPaneHint(next, active.agentPaneHint)
      return next
    })
  }, [phone])

  useEffect(() => {
    if (deskActive) flushHiddenThemePushRef.current()
  }, [deskActive])

  // Deliver deep-link `navigate({ route, params })` through the active per-mount App chrome bridge once mounted.
  const activeNavigation = useMemo<AppNavigationRequest | undefined>(() => {
    if (navigation) return navigation
    if (!tab || typeof tab.appRoute !== "string" || (typeof tab.appNavNonce !== "string" && typeof tab.appNavNonce !== "number")) return undefined
    const raw = tab.appParams, params: Record<string, string> = {}
    if (raw && typeof raw === "object" && !Array.isArray(raw)) {
      for (const [k, v] of Object.entries(raw as Record<string, unknown>)) if (typeof v === "string") params[k] = v
    }
    return { route: tab.appRoute, params, nonce: tab.appNavNonce }
  }, [navigation, tab])
  useEffect(() => {
    if (!activeNavigation || lastNavNonce.current === activeNavigation.nonce || !activeBridgeRef.current) return
    lastNavNonce.current = activeNavigation.nonce
    activeBridgeRef.current.bridge.dispatchNavigate({ route: activeNavigation.route, params: activeNavigation.params })
  }, [activeNavigation, phase, kernelId, installationId])

  // Drag-drop and OS Open-With ALWAYS send `OpenAppExternalFiles` — never hijacking another or pending picker operation.
  const submitFileGesture = useCallback(async (files: readonly File[], gesture: AppFileGestureKind): Promise<boolean> => {
    const targetBridge = activeBridgeRef.current
    const isMountLive = () => mountedRef.current && targetBridge !== null && activeBridgeRef.current === targetBridge
    const result = await fileHandoff.handoffFiles(files, gesture, { isMountLive })
    if (!result || result.grantIds.length === 0) return false
    if (!isMountLive()) return false
    targetBridge!.bridge.dispatchExternalFiles({ grantIds: result.grantIds, files: result.files })
    return true
  }, [fileHandoff])

  const submitFileGestureRef = useRef(submitFileGesture)
  submitFileGestureRef.current = submitFileGesture
  const onAckOpenWithRef = useRef(onAckOpenWith)
  onAckOpenWithRef.current = onAckOpenWith
  const openWithDeliveriesRef = useRef(openWithDeliveries)
  openWithDeliveriesRef.current = openWithDeliveries

  // Readiness transitions (new mount/promotion) clear paused Open-With failures so deliveries can resume cleanly.
  useEffect(() => {
    if (failedOpenWithIdsRef.current.size > 0) {
      failedOpenWithIdsRef.current.clear()
      setHasFailedOpenWith(false)
    }
  }, [phase, viewGeneration, kernelId, installationId])

  // Drain queued OS Open-With deliveries FIFO:
  // - Synchronously claim a single window per `deliveryId` across all mounted windows.
  // - Completed `deliveryId`s stay recorded in a shared module-level Set so neither a sibling window
  //   before React state commits nor an SSE reconnect after a failed DELETE can upload the same batch twice.
  // - Failed/refused/busy deliveries are paused (never infinitely retried in `.finally()`) until explicit retry or readiness change.
  useEffect(() => {
    const queue = openWithDeliveries ?? []
    retryUnpersistedOpenWithReceipts(storage)
    // On a new queue/reconnect snapshot or manual retry, idempotently re-ack any already-delivered batch whose DELETE previously failed, without re-uploading.
    for (const delivery of queue) {
      if (
        isOpenWithCompleted(delivery.deliveryId, storage)
        && !isOpenWithAcked(delivery.deliveryId)
        && (!delivery.targetWindowId || delivery.targetWindowId === windowId)
      ) {
        void Promise.resolve(onAckOpenWithRef.current?.(delivery.deliveryId)).then(res => {
          if (res !== false) markOpenWithAcked(delivery.deliveryId, storage)
          else if (hasUnpersistedOpenWithReceipts() && mountedRef.current) setHasFailedOpenWith(true)
        }, () => {
          if (hasUnpersistedOpenWithReceipts() && mountedRef.current) setHasFailedOpenWith(true)
        })
      }
    }
    const drain = () => {
      if (openWithInFlightRef.current || !activeBridgeRef.current) return
      const currentQueue = openWithDeliveriesRef.current ?? []
      const next = currentQueue.find(delivery =>
        delivery.files.length > 0
        && !isOpenWithCompleted(delivery.deliveryId, storage)
        && !failedOpenWithIdsRef.current.has(delivery.deliveryId)
        && (!delivery.targetWindowId || delivery.targetWindowId === windowId)
        && claimOpenWithDelivery(delivery.deliveryId, kernelId, windowId, storage),
      )
      if (!next) return
      openWithInFlightRef.current = true
      void submitFileGestureRef.current(next.files, "open_with").then(async delivered => {
        if (delivered) {
          // Record completed synchronously across ALL windows & persistent origin storage BEFORE awaiting DELETE .../open-with!
          const receipt = markOpenWithCompleted(next.deliveryId, storage)
          failedOpenWithIdsRef.current.delete(next.deliveryId)
          const tryAck = async (): Promise<boolean> => {
            try {
              return (await onAckOpenWithRef.current?.(next.deliveryId)) !== false
            } catch {
              return false
            }
          }
          try {
            let acked = await tryAck()
            if (!acked && !receipt.persisted) {
              // Dual failure (storage write failed AND first DELETE failed): immediately retry both persistence and DELETE once
              // before leaving explicit Retry armed so the batch cannot silently fall through on reload.
              const retryPersist = retryUnpersistedOpenWithReceipts(storage)
              acked = await tryAck()
              if (!acked && !retryPersist.persisted && mountedRef.current) {
                setHasFailedOpenWith(true)
              }
            }
            if (acked) {
              markOpenWithAcked(next.deliveryId, storage)
            }
          } finally {
            clearOpenWithClaim(next.deliveryId)
          }
        } else {
          // Pause failed/refused/busy delivery instead of spinning in an infinite retry loop.
          failedOpenWithIdsRef.current.add(next.deliveryId)
          if (mountedRef.current) setHasFailedOpenWith(true)
          releaseOpenWithClaim(next.deliveryId, kernelId, windowId)
        }
      }, () => {
        failedOpenWithIdsRef.current.add(next.deliveryId)
        if (mountedRef.current) setHasFailedOpenWith(true)
        releaseOpenWithClaim(next.deliveryId, kernelId, windowId)
      }).finally(() => {
        openWithInFlightRef.current = false
        if (mountedRef.current) drain()
      })
    }
    drain()
  }, [openWithDeliveries, openWithRetryEpoch, windowId, phase, viewGeneration, kernelId, installationId, storage])

  const retryFailedOpenWith = useCallback(() => {
    failedOpenWithIdsRef.current.clear()
    setHasFailedOpenWith(false)
    fileHandoff.clearError()
    setOpenWithRetryEpoch(epoch => epoch + 1)
  }, [fileHandoff])

  // Track file drags across the host document so a trusted drop overlay covers the opaque App iframe before the pointer crosses into it.
  useEffect(() => {
    const doc = surface.current?.ownerDocument
    if (!doc) return
    const hasFiles = (event: DragEvent) =>
      Boolean(event.dataTransfer?.types && Array.from(event.dataTransfer.types).includes("Files"))
    const onDocDragEnter = (event: DragEvent) => {
      if (!hasFiles(event)) return
      dragDepthRef.current += 1
      setDragOver(true)
    }
    const onDocDragOver = (event: DragEvent) => {
      if (!hasFiles(event)) return
      setDragOver(true)
    }
    const onDocDragLeave = (event: DragEvent) => {
      if (dragDepthRef.current > 0) dragDepthRef.current -= 1
      if (dragDepthRef.current === 0 || event.relatedTarget === null) {
        dragDepthRef.current = 0
        setDragOver(false)
      }
    }
    const clearDrag = () => {
      dragDepthRef.current = 0
      setDragOver(false)
    }
    doc.addEventListener("dragenter", onDocDragEnter)
    doc.addEventListener("dragover", onDocDragOver)
    doc.addEventListener("dragleave", onDocDragLeave)
    doc.addEventListener("drop", clearDrag)
    doc.addEventListener("dragend", clearDrag)
    return () => {
      doc.removeEventListener("dragenter", onDocDragEnter)
      doc.removeEventListener("dragover", onDocDragOver)
      doc.removeEventListener("dragleave", onDocDragLeave)
      doc.removeEventListener("drop", clearDrag)
      doc.removeEventListener("dragend", clearDrag)
    }
  }, [])

  const handleFooterAction = useCallback((event: AppFooterActionEvent) => {
    activeBridgeRef.current?.bridge.dispatchFooterAction(event)
  }, [])

  const handleToggleAgentPane = useCallback(() => {
    setAgentPane(current => userToggleAgentPane(current, phone ? "floating" : undefined))
  }, [phone])

  const handleSelectPlacement = useCallback((placement: AppAgentPanePlacement) => {
    setAgentPane(current => userSelectAgentPanePlacement(current, placement))
  }, [])

  const handleResizeAgentPane = useCallback((size: number) => {
    setAgentPane(current => userResizeAgentPane(current, size))
  }, [])

  const handleCollapseAgentPane = useCallback(() => {
    setAgentPane(current => current.placement === "floating"
      ? { ...current, drawerOpen: false, userOverridden: true }
      : userSelectAgentPanePlacement(current, "hidden"))
  }, [])

  const handleCopyDraft = useCallback(() => {
    const exported = formatRecoveryExport(recovery?.checkpoint ?? null)
    if (!exported) return
    if (onCopyDraft) {
      void Promise.resolve(onCopyDraft(exported)).then(() => setCopiedDraft(true), () => undefined)
      return
    }
    const clipboard = surface.current?.ownerDocument.defaultView?.navigator?.clipboard
    if (clipboard && typeof clipboard.writeText === "function") {
      void clipboard.writeText(exported).then(() => setCopiedDraft(true), () => undefined)
    }
  }, [recovery, onCopyDraft])

  const agentPaneElement = (
    <AppViewAgentPane
      navigator={navigator}
      kernelId={kernelId}
      shell={shell}
      pane={agentPane}
      deskActive={viewVisible}
      draft={agentPromptDraft.text}
      draftRevision={agentPromptDraft.rev}
      sending={sendAgentPrompt.busy}
      onDraftChange={updateAgentPromptDraft}
      onClearSubmittedDraft={clearSubmittedAgentPromptDraft}
      onSubmitPrompt={handleSubmitAgentPrompt}
      onSelectPlacement={handleSelectPlacement}
      onResize={handleResizeAgentPane}
      onCollapse={handleCollapseAgentPane}
    />
  )

  const desktopDevBridge = (globalThis as {
    readonly __charioxDesktopDevFolder?: {
      readonly pack?: (directory: string) => Promise<RemoteDevPackPayload>
      readonly readSignedPackage?: (packagePath: string) => Promise<RemoteDevPackPayload>
      readonly watch?: (
        directory: string,
        onPush: (packed: RemoteDevPackPayload) => Promise<void>,
        onError?: (error: Error, info?: { readonly fatal?: boolean }) => void,
      ) => RemoteDevFolderWatchHandle
    }
  }).__charioxDesktopDevFolder
  const effectivePackRemoteFolder = onPackRemoteFolder ?? desktopDevBridge?.pack
  const effectiveReadSignedPackage = desktopDevBridge?.readSignedPackage
  const effectiveWatchRemoteFolder = onWatchRemoteFolder ?? desktopDevBridge?.watch
  const kernelEntry = navigator.kernels?.get?.()?.byId?.[kernelId]
  const machineLabel = kernelEntry?.machineName?.trim() || kernelEntry?.name?.trim() || null
  const isUpdateNeeded = failure?.kind === "needs-update"
  const isAppUpdateNeeded = phase === "failed" && failure?.kind === "app-needs-update"
  const isStartFailed = phase === "failed" && failure?.kind === "start-failed"
  const startAppWorker = useAction("app-view.start-worker", async () => {
    await startStoppedAppWorker(navigator, kernelId, installationId)
    // It runs now, so "The App is stopped." must not stay while the window opens it.
    shownCard.current = null
    openAgain()
  })
  const appContractUpdate = useAppContractUpdate({
    active: isAppUpdateNeeded,
    developer,
    navigator,
    kernelId,
    installationId,
    appId,
    title,
    onUpdated: () => {
      shownCard.current = null
      sessionRef.current?.retry({ replace: true })
    },
  })
  failureLine.current = next => next.kind === "needs-update"
    ? formatAppViewUpdateNeededMessage(machineLabel, title)
    : next.kind === "app-needs-update"
      ? formatAppUpdateRequiredMessage(title)
      : next.kind === "start-failed"
        ? next.message
        : `Could not open ${title}. Open it again.`
  const failureMessage = isAppUpdateNeeded && appContractUpdate.state.kind !== "idle"
    ? appContractUpdate.state.message
    : failureLine.current(failure ?? { kind: "failed" })
  useLayoutEffect(() => {
    shownCard.current = phase === "failed" ? { kind: failure?.kind ?? "failed", line: failureMessage } : showReopening ? reopening : null
  })
  const openAgain = () => sessionRef.current?.retry({ replace: true })
  const retryView = () => phase === "failed" ? openAgain() : sessionRef.current?.retry()
  const appIconNode = appIcon
    ? <span className="app-view-placeholder-icon" data-app-view-icon="image"><AppIconArtwork src={appIcon} /></span>
    : <span className="app-view-placeholder-icon" data-app-view-icon="fallback"><InstalledAppIcon icon={null} /></span>
  return (
    <section
      ref={surface}
      tabIndex={-1}
      className="workspace-surface workspace-app-view"
      data-app-view-window
      data-app-id={appId}
      data-installation-id={installationId}
      data-window-id={windowId}
      data-state={phase}
      data-handoff-phase={handoffPhase}
      data-edit-fenced={fenced ? "true" : "false"}
      data-file-drop-active={dragOver ? "true" : "false"}
      onDragOver={event => {
        if (event.dataTransfer?.types && Array.from(event.dataTransfer.types).includes("Files")) {
          event.preventDefault()
          setDragOver(true)
        }
      }}
      onDragLeave={event => {
        if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setDragOver(false)
      }}
      onDrop={event => {
        const dropped = Array.from(event.dataTransfer?.files ?? [])
        dragDepthRef.current = 0
        setDragOver(false)
        if (dropped.length === 0) return
        event.preventDefault()
        void submitFileGesture(dropped, "drop")
      }}
    >
      <AppConnectCard navigator={navigator} kernelId={kernelId} installationId={installationId} name={title} onConnected={retryView} />
      {fileHandoff.error || hasFailedOpenWith ? (
        <div className="app-view-recovery" role="alert" data-app-file-handoff-error>
          <span className="app-view-recovery-text">{fileHandoff.error ?? "Could not open the selected file."}</span>
          <div className="app-view-recovery-actions">
            {hasFailedOpenWith ? (
              <button type="button" className="app-view-footer-btn variant-primary" data-action="retry-open-with" onClick={retryFailedOpenWith}>
                <span>Retry</span>
              </button>
            ) : null}
            <button type="button" className="app-view-footer-btn" data-action="dismiss-file-handoff-error" onClick={() => { setHasFailedOpenWith(false); fileHandoff.clearError() }}>
              <span>Dismiss</span>
            </button>
          </div>
        </div>
      ) : null}
      {recovery ? (
        <div className="app-view-recovery" role="region" aria-label="Draft recovery" data-app-view-recovery={recovery.reason}>
          <span className="app-view-recovery-text">{recovery.message}</span>
          <div className="app-view-recovery-actions">
            <ActionControl action="room.app_open"><button type="button" className="app-view-footer-btn variant-primary" data-recovery-action="retry" onClick={() => sessionRef.current?.retry()}>
              <span>Retry</span>
            </button></ActionControl>
            {recovery.hasDraft ? (
              <ActionControl action="pane.copy"><button type="button" className="app-view-footer-btn" data-recovery-action="copy" onClick={handleCopyDraft}>
                <span>{copiedDraft ? "Copied" : "Copy draft"}</span>
              </button></ActionControl>
            ) : null}
            {recovery.hasDraft ? (
              <ActionControl action="room.app_open"><button type="button" className="app-view-footer-btn variant-danger" data-recovery-action="discard" onClick={() => sessionRef.current?.discardDraft()}>
                <span>Discard draft</span>
              </button></ActionControl>
            ) : null}
          </div>
        </div>
      ) : null}
      <AppRequestCards navigator={navigator} inbox={inbox} kernelId={kernelId} installationId={installationId} roomId={effectiveRoomId} visible={viewVisible} />
      <div className={`app-view-workspace placement-${agentPane.placement}`} data-app-view-workspace>
        {agentPane.placement === "left" ? agentPaneElement : null}
        <div className="app-view-stage" inert={fenced || Boolean(agentPicker) || undefined}>
          <div
            ref={slot0Ref}
            className={activeSlot === 0 ? "app-view-frame" : "app-view-frame app-view-frame-staged"}
            data-app-view-slot={activeSlot === 0 ? "active" : "staged"}
            aria-hidden={activeSlot === 0 ? undefined : true}
          />
          <div
            ref={slot1Ref}
            className={activeSlot === 1 ? "app-view-frame" : "app-view-frame app-view-frame-staged"}
            data-app-view-slot={activeSlot === 1 ? "active" : "staged"}
            aria-hidden={activeSlot === 1 ? undefined : true}
          />
          {dragOver && phase !== "failed" && phase !== "blocked" ? (
            <div
              className="app-view-drop-overlay"
              data-app-file-drop-overlay
              onDragOver={event => {
                if (event.dataTransfer?.types && Array.from(event.dataTransfer.types).includes("Files")) {
                  event.preventDefault()
                  event.stopPropagation()
                }
              }}
              onDrop={event => {
                const dropped = Array.from(event.dataTransfer?.files ?? [])
                dragDepthRef.current = 0
                setDragOver(false)
                if (dropped.length === 0) return
                event.preventDefault()
                event.stopPropagation()
                void submitFileGesture(dropped, "drop")
              }}
            >
              <span>Drop files to share with {title}</span>
            </div>
          ) : null}
          {showLoading ? (() => {
            const determinatePercent = loadProgress && loadProgress.stage === "downloading" && loadProgress.totalBytes > 0
              ? Math.max(0, Math.min(100, Math.round((loadProgress.loadedBytes / loadProgress.totalBytes) * 100)))
              : null
            return (
              <div className="app-view-loading-overlay" data-app-view-loading>
                <PlaceholderView icon="extensions" iconNode={appIconNode} title={title} line={resumingHint ? "Resuming…" : ""}>
                  <div
                    className={`app-view-progress${determinatePercent !== null ? " is-determinate" : " is-indeterminate"}`}
                    role="progressbar"
                    aria-label={`Loading ${title}`}
                    aria-valuemin={0}
                    aria-valuemax={100}
                    aria-valuenow={determinatePercent ?? undefined}
                    data-app-view-progress={determinatePercent !== null ? String(determinatePercent) : "indeterminate"}
                  >
                    <span
                      className="app-view-progress-bar"
                      style={determinatePercent !== null ? { transform: `scaleX(${determinatePercent / 100})` } : undefined}
                    />
                  </div>
                </PlaceholderView>
              </div>
            )
          })() : null}
          {showReopening ? (
            <PlaceholderView
              icon="extensions"
              iconNode={appIconNode}
              title={title}
              line={reopening.line}
              data-app-view-failed
              data-app-view-failure-kind={reopening.kind}
              data-app-view-reopening
            >
              <button type="button" className="button-inverted" data-action="retry-app-view" disabled>Opening…</button>
            </PlaceholderView>
          ) : null}
          {phase === "failed" ? (
            <PlaceholderView
              icon="extensions"
              iconNode={appIconNode}
              title={title}
              line={failureMessage}
              data-app-view-failed
              data-app-view-failure-kind={failure?.kind ?? "failed"}
            >
              {isUpdateNeeded ? (
                <button
                  type="button"
                  className="button-inverted"
                  data-action="update-app-machine"
                  onClick={() => onOpenMachineUpdate?.(kernelId)}
                >
                  Update
                </button>
              ) : isAppUpdateNeeded ? (
                appContractUpdate.state.kind === "update-available" || appContractUpdate.state.kind === "failed" ? (
                  <button
                    type="button"
                    className="button-inverted"
                    data-action="update-app-contract"
                    onClick={() => void appContractUpdate.startUpdate()}
                  >
                    Update
                  </button>
                ) : appContractUpdate.state.kind === "updating" || appContractUpdate.state.kind === "checking" ? (
                  <button
                    type="button"
                    className="button-inverted"
                    data-action="update-app-contract"
                    disabled
                  >
                    {appContractUpdate.state.kind === "checking" ? "Checking…" : "Updating…"}
                  </button>
                ) : appContractUpdate.state.kind === "developer" ? (
                  <button
                    type="button"
                    className="button-inverted"
                    data-action="retry-app-view"
                    onClick={openAgain}
                  >
                    Retry
                  </button>
                ) : (
                  <button
                    type="button"
                    className="button-inverted"
                    data-action="check-app-update"
                    onClick={() => void appContractUpdate.checkAvailability()}
                  >
                    {appContractUpdate.state.kind === "store-error" ? "Try again" : "Check again"}
                  </button>
                )
              ) : isStartFailed ? (
                <div className="app-view-failure-actions">
                  {failure.action === "start" ? (
                    <button
                      type="button"
                      className="button-inverted"
                      data-action="start-app-worker"
                      disabled={startAppWorker.busy}
                      onClick={() => void startAppWorker.run()}
                    >
                      {startAppWorker.busy ? "Starting…" : "Start App"}
                    </button>
                  ) : failure.action === "open-settings" && onOpenAppSettings ? (
                    <button
                      type="button"
                      className="button-inverted"
                      data-action="open-app-settings"
                      onClick={() => onOpenAppSettings(kernelId)}
                    >
                      Open Settings
                    </button>
                  ) : failure.action === "update-machine" && hasMachineUpdate && onOpenMachineUpdate ? (
                    <>
                      <button
                        type="button"
                        className="button-inverted"
                        data-action="update-app-machine"
                        onClick={() => onOpenMachineUpdate(kernelId)}
                      >
                        Update Chariox
                      </button>
                      <button
                        type="button"
                        className="button-secondary"
                        data-action="retry-app-view"
                        onClick={openAgain}
                      >
                        Open again
                      </button>
                    </>
                  ) : (
                    <button
                      type="button"
                      className="button-inverted"
                      data-action="retry-app-view"
                      onClick={openAgain}
                    >
                      Open again
                    </button>
                  )}
                </div>
              ) : (
                <button
                  type="button"
                  className="button-inverted"
                  data-action="retry-app-view"
                  onClick={openAgain}
                >
                  Open again
                </button>
              )}
            </PlaceholderView>
          ) : null}
          {phase === "blocked" ? <PlaceholderView icon="extensions" iconNode={appIconNode} title={title} line={containmentGuidance} data-app-view-blocked /> : null}
        </div>
        {agentPane.placement === "right" || agentPane.placement === "bottom" || agentPane.placement === "floating" ? agentPaneElement : null}
      </div>
      {developer && devModeOpen ? (
        <AppDevModePanel
          navigator={navigator}
          kernelId={kernelId}
          roomId={roomId ?? null}
          installationId={installationId}
          viewTargetId={activeViewId ?? windowId}
          onClose={() => setDevModeOpen(false)}
          onHotReload={(_generation, committedInstallationId, targetRoomId) => {
            if (committedInstallationId && committedInstallationId !== installationId && onOpenCommittedInstallation) {
              onOpenCommittedInstallation(committedInstallationId, targetRoomId ?? roomId ?? null)
              return
            }
            retryView()
          }}
          onPackRemoteFolder={effectivePackRemoteFolder}
          onReadSignedPackage={effectiveReadSignedPackage}
          onWatchRemoteFolder={effectiveWatchRemoteFolder}
        />
      ) : null}
      {foldersOpen ? (
        <AppFolderGrantsPanel
          navigator={navigator}
          kernelId={kernelId}
          installationId={installationId}
          roomId={effectiveRoomId}
          folderInteractions={resolvePendingFolderInteractions(inbox, kernelId, effectiveRoomId, installationId)}
          onClose={() => setFoldersOpen(false)}
        />
      ) : null}
      {agentPicker}
      {agentPane.placement === "inline-prompt" ? agentPaneElement : null}
      {appId === CAMERA_APP_ID && phone && footer.items.length === 0 && !devModeOpen && !foldersOpen ? (
        <button
          type="button"
          hidden
          data-phone-window-action="toggle-app-agent-pane"
          data-action="toggle-app-agent-pane"
          aria-pressed={isAgentPaneVisible(agentPane) ? "true" : "false"}
          aria-label={isAgentPaneVisible(agentPane) ? "Hide Agent" : "Show Agent"}
          onClick={handleToggleAgentPane}
        >
          {isAgentPaneVisible(agentPane) ? "Hide Agent" : "Show Agent"}
        </button>
      ) : (
        <AppViewFooter
          footer={footer}
          agentPane={agentPane}
          onAction={handleFooterAction}
          onToggleAgentPane={handleToggleAgentPane}
          devModeOpen={devModeOpen}
          onToggleDevMode={!developer || appId === CAMERA_APP_ID ? undefined : () => { setFoldersOpen(false); setDevModeOpen(open => !open) }}
          foldersOpen={foldersOpen}
          onToggleFolders={appId === CAMERA_APP_ID ? undefined : () => { setDevModeOpen(false); setFoldersOpen(open => !open) }}
          onOpenFiles={appId === CAMERA_APP_ID ? undefined : files => void submitFileGesture(files, "open_with")}
          fileHandoffBusy={fileHandoff.busy}
        />
      )}
    </section>
  )
})

function resolvePendingFolderInteractions(
  inbox: readonly InboxEntry[] | undefined,
  kernelId: KernelId,
  roomId: string | null,
  installationId: string,
): readonly RoomInteraction[] {
  if (!inbox) return []
  return inbox.flatMap(entry => {
    if (!entry.answerable || entry.kernel.id !== kernelId || entry.card.kind !== "needs_you") return []
    const interaction = entry.card.interaction
    if (!interaction.folderPick) return []
    if (interaction.folderPick.installationId && interaction.folderPick.installationId !== installationId) return []
    if (roomId && entry.card.roomId && entry.card.roomId !== roomId) return []
    return [interaction]
  })
}
