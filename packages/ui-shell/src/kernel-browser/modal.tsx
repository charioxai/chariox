// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCompact } from "../terminal-os/use-compact.js"
import { PhoneBrowserPages } from "./phone-browser-pages.js"
import type { BrowserAgentLine } from "./tab-text.js"
import { useCallback, useEffect, useId, useLayoutEffect, useReducer, useRef, useState, useSyncExternalStore, type ReactNode } from "react"
import { createRoot } from "react-dom/client"
import { multidomainEnabled } from "../platform/multidomain-feature.js"
import { BrowserPagePlaceholder, BrowserPageSurface } from "./BrowserPageSurface.js"
import { isVideoFallback, type BrowserPaintMode } from "./page-runtime.js"
import { KernelBrowserController, type BrowserView, type ChromeWindow } from "./controller.js"
import { WindowRebindHold, WINDOW_REBIND_HOLD_MS, BAND_OFFER_WAIT_MS, bandLayoutSettled } from "./window-rebind-hold.js"
import { addressArrived, addressText, submittedAddress, type SubmittedAddress } from "./address-box.js"
import { typeAfterAddress } from "./address-typing.js"
import { browserHistoryEvent, historyShortcut } from "./history-shortcut.js"
import { omniboxUrl } from "./omnibox.js"
import { ChromeBand } from "./ChromeBand.js"
import { bindPreview, previewShowing, reportPreview, useBandNavigation, useLinkNavigation, useOpenPopups, windowLayerDemand, type NavigationPreview } from "./band-navigation.js"
import { WindowLayer } from "./WindowLayer.js"
import { browserWindowDisplayMinimumProtocol } from "./display.js"
import { holdBrowserClient } from "./client-hold.js"
import { emitBrowserDiagnostic } from "./diagnostics.js"
import { browserRestartingNotice, isMacosKeychainNotice } from "./failure-wording.js"
import { holdRecoveryClick } from "./recovery-typing.js"
import { WINDOW_CLICK_MAX_AGE_MS, captureWindowClick, heldClickState, liveFrame, replayHeldClick, type HeldClick } from "./held-click.js"
import { screenshotCaptureAvailable, startScreenshotCapture, subscribeScreenshotCapture } from "../screenshot/overlay.js"
import { ChromePopups } from "./ChromePopups.js"
import { supportsBrowserChromePopups, supportsBrowserLiveResize, supportsBrowserMute } from "./mirror-policy.js"
import { browserMirrorViewport, type BrowserViewport } from "./input.js"
import { BrowserDialog } from "./BrowserDialog.js"
import { BrowserSessionTools } from "./BrowserSessionTools.js"
import { forgetBrowserTabPictures, newestBrowserPicture, pruneBrowserTabPictures, type PictureSize } from "./last-picture.js"
import { HOVER_WARM_MS } from "./warm-tabs.js"
import { excludeCaptureNode } from "../screenshot/capture-exclusions.js"
import { useAgentPointer } from "./AgentPointer.js"
import { bindBrowserNavigation } from "./navigation.js"
import { setKernelBrowserVisible } from "./visibility.js"
import { browserTabShortcut, browserTabShortcutEvent, tabStripKey, type BrowserTabShortcut } from "./tab-strip-keys.js"
import { IconArrowLeft, IconArrowRight, IconReload, IconVolume, IconVolumeOff, IconWorld } from "@tabler/icons-react"
import { browserHeaderMinimumProtocol } from "@chariox/kernel-transport/multidomain-protocol"
import "./browser-styles.js"

/** How long the first open of the home page may take before the pane stops saying it is opening and offers Try again. */
export const browserOpeningGiveUpMs = 20_000
const PHONE_KEYBOARD_SETTLE_MS = 350
const viewKey = (view: BrowserView) => `${view.tab.tab_id}:${view.generation}:${view.attachmentRevision}`
const tabLabel = (tab: { title: string; url: string }) => {
  if (tab.title) return tab.title
  try { const url = new URL(tab.url); return url.protocol === "about:" ? "New Tab" : url.hostname } catch { return "New Tab" }
}

export type ModalModeState = {
  navigating: boolean
  paintMode: BrowserPaintMode | null
  preview: NavigationPreview | null
  displayError: string | null
}

/** Compare a paint-mode report against the latest queued state so same-batch video+mirror transitions never stall on video. */
export function applyModalModeReport(cur: ModalModeState, mode: BrowserPaintMode, nextPreview: NavigationPreview | null) {
  const previewChanged = (nextPreview?.view ?? null) !== (cur.preview?.view ?? null)
    || (nextPreview?.document ?? null) !== (cur.preview?.document ?? null)
    || (nextPreview?.navigation ?? null) !== (cur.preview?.navigation ?? null)
  const modeChanged = mode !== cur.paintMode
  const errorCleared = cur.displayError !== null
  const reportBumped = cur.navigating || modeChanged || previewChanged
  return {
    next: { ...cur, paintMode: mode, preview: nextPreview, displayError: null },
    modeChanged,
    previewChanged,
    errorCleared,
    reportBumped,
  }
}


export function openingPlaceholderText(openingUrl: string | null): string {
  if (!openingUrl) return "Opening the home page…"
  try {
    const host = new URL(openingUrl).host
    if (host) return `Opening ${host}…`
  } catch {
    return "Opening the page…"
  }
  return "Opening the page…"
}

/** the kernel browser is a full window with Chromium-like chrome
 * (tab strip, toolbar, session controls). Status and errors float over the
 * page; nothing above the page explains the product. */
export function KernelBrowserModal({ controller, open, kernelId, roomId = null, connecting = false, onRetryConnection, suspendSurfaces = false, chooseRoom, onClose, embedded = false, agentLine, onFailure, onActionFailure, onInputLost, openingGiveUpMs = browserOpeningGiveUpMs }: { controller: KernelBrowserController; open: boolean
  /** Machine owning this browser instance (scopes kept page pictures cleanly across machines). */
  kernelId?: string
  /** Enclosing Room when embedded in a Room (evicts pictures when the Room closes). */
  roomId?: string | null
  /** True while the kernel browser link is still connecting on initial open. */
  connecting?: boolean
  /** Retries a stalled kernel browser link when the person clicks Try again. */
  onRetryConnection?: () => void
  /** Phone off-screen suspension: unmount live page/display streams while preserving controller tabs for instant return. */
  suspendSurfaces?: boolean
  /** How long the home page may stay opening before the pane offers Try again. */
  openingGiveUpMs?: number
  chooseRoom?: (() => void) | undefined
  /** Without one there is no Close control: the host decides when the browser is shown. */
  onClose?(): void
  /** The browser fills the box its host gives it (a Room view) instead of covering the main content area. */
  embedded?: boolean
  /** Embedded in a Room: what the second line of a Tab says about the agent working in it. */
  agentLine?(actor: { readonly actor_id: string; readonly display_label: string }): BrowserAgentLine | undefined
  /** Embedded in a Room: a failure the view met. The view draws no sentence for it, so the host logs it. */
  onFailure?(message: string): void
  /** Embedded in a Room: a direct user action (navigate, close, open) that could not be performed. */
  onActionFailure?(message: string): void
  /** Embedded in a Room: what the person pressed or chose did not reach the page and is gone (lost typing is drawn on the page). The view logs it through `onFailure`; the host tells the person. */
  onInputLost?(message: string): void }) {
  // The window covers the prompt tools on Room routes, so touch users start a capture from here.
  const compact = useCompact()
  const phone = compact && embedded
  const captureAvailable = useSyncExternalStore(subscribeScreenshotCapture, screenshotCaptureAvailable, screenshotCaptureAvailable)
  const [, refresh] = useReducer(n => n + 1, 0), [url, setUrl] = useState(""), [editingTab, setEditingTab] = useState<{ tabId: string | null } | null>(null), [submitted, setSubmitted] = useState<SubmittedAddress | null>(null)
  //: the browser lives in the main content area (the
  // Rooms/Workflows position); the icon rail and collapsible side panel stay usable.
  const mainArea = useMainArea(open && !embedded), area = embedded ? null : mainArea
  useEffect(() => controller.subscribe(refresh), [controller])
  const address = useRef<HTMLInputElement>(null), windowElement = useRef<HTMLElement>(null)
  // Alt+Left / Alt+Right typed into the mirrored page arrive here as one request.
  useEffect(() => {
    const element = windowElement.current
    const asked = (event: Event) => { void controller.history((event as CustomEvent<"back" | "forward">).detail) }
    element?.addEventListener(browserHistoryEvent, asked)
    return () => element?.removeEventListener(browserHistoryEvent, asked)
  }, [controller])
  const active = open && !suspendSurfaces
  useEffect(() => active ? controller.watch(() => document.visibilityState === "hidden") : undefined, [controller, active])
  // Row 924 (M6e): follow live display DPR changes (moving between Retina and 1x displays).
  useEffect(() => {
    if (!active || typeof window === "undefined") return
    let media: MediaQueryList | null = null
    let onChange: (() => void) | null = null
    const arm = () => {
      if (media && onChange) media.removeEventListener?.("change", onChange)
      media = null; onChange = null
      if (typeof window.matchMedia !== "function") return
      const dpr = typeof devicePixelRatio === "number" && devicePixelRatio > 0 ? devicePixelRatio : (window.devicePixelRatio || 1)
      media = window.matchMedia(`(resolution: ${dpr}dppx)`)
      onChange = () => { controller.syncDeviceScaleFactor(); arm() }
      media.addEventListener?.("change", onChange)
    }
    const onResize = () => { controller.syncDeviceScaleFactor() }
    controller.syncDeviceScaleFactor()
    arm()
    window.addEventListener("resize", onResize)
    return () => {
      if (media && onChange) media.removeEventListener?.("change", onChange)
      window.removeEventListener("resize", onResize)
    }
  }, [controller, active])
  const current = controller.current
  // Track an in-flight New tab click so the old Tab's URL never snaps back while open() runs
  // and typing during open() transfers to the incoming Tab instead of being overwritten by google.com.
  const [openingFrom, setOpeningFrom] = useState<{ tabId: string | null; tabs: readonly string[] } | null>(null)
  const openingFromRef = useRef<{ tabId: string | null; tabs: readonly string[] } | null>(null)
  const awaitingNewTab = openingFrom !== null && (current?.tab.tab_id ?? null) === openingFrom.tabId
  // An address being typed belongs to the Tab it was typed in: another Tab shown never inherits it.
  const editing = editingTab !== null && (editingTab.tabId === null || editingTab.tabId === current?.tab.tab_id)
  // On phone, focusing the URL bar opens the soft keyboard and transiently shrinks the viewport; hold BrowserResize
  // while editing and briefly while the keyboard dismisses so typing a URL sends zero resize RPCs.
  const [phoneKeyboardSettling, setPhoneKeyboardSettling] = useState(false)
  const phoneKeyboardTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)
  useEffect(() => () => clearTimeout(phoneKeyboardTimer.current), [])
  const setEditing = (on: boolean) => {
    if (!on) {
      if (phone && editingTab !== null) {
        clearTimeout(phoneKeyboardTimer.current)
        setPhoneKeyboardSettling(true)
        phoneKeyboardTimer.current = setTimeout(() => setPhoneKeyboardSettling(false), PHONE_KEYBOARD_SETTLE_MS)
      }
      setEditingTab(null); return
    }
    clearTimeout(phoneKeyboardTimer.current)
    setPhoneKeyboardSettling(false)
    const liveTabId = controller.current?.tab.tab_id ?? null
    const stillWaiting = openingFromRef.current !== null && liveTabId === openingFromRef.current.tabId
    setEditingTab({ tabId: stillWaiting ? null : liveTabId })
  }
  // Text entered before the first state answer (or while New tab is opening) belongs to the Tab it reveals.
  useLayoutEffect(() => {
    if (openingFrom && !awaitingNewTab) { openingFromRef.current = null; setOpeningFrom(null) }
    if (editingTab?.tabId === null && current && !awaitingNewTab) setEditingTab({ tabId: current.tab.tab_id })
  }, [editingTab, current?.tab.tab_id, openingFrom, awaitingNewTab])
  // Release the pending New tab wait if open() fails without creating a Tab.
  useEffect(() => {
    if (openingFrom && !controller.busy && controller.error) {
      const untouched = selectNewTabAddress.current
      openingFromRef.current = null; setOpeningFrom(null); selectNewTabAddress.current = false; pendingNewTabFocus.current = false
      if (untouched) setEditing(false)
    }
  }, [openingFrom, controller.busy, controller.error])
  // The New tab button selects the new Tab's address once the box shows it, however late the Tab arrives.
  const selectNewTabAddress = useRef(false)
  const pendingNewTabFocus = useRef(false)
  const focusingNewTab = useRef(false)
  const keepFocusSelection = useRef(false)
  const focusNewTabAddress = () => {
    const field = address.current
    if (!field) return false
    // Row 2465: clear the DOM value before focusing so synchronous typing before React commits never merges with the old Tab's URL.
    field.value = ""
    focusingNewTab.current = true
    try { field.focus() } finally { focusingNewTab.current = false }
    return field.ownerDocument.activeElement === field
  }
  useLayoutEffect(() => {
    if (!pendingNewTabFocus.current || !openingFrom) return
    if (focusNewTabAddress()) pendingNewTabFocus.current = false
  }, [openingFrom, editing])
  // The pointer of the agent working in the shown Tab; the person has no use for it elsewhere, and it dims while they drive.
  const actingAgent = embedded && current ? controller.agentIn(current.tab.tab_id) : undefined
  const actingLine = actingAgent ? agentLine?.(actingAgent) : undefined
  const pointerPlace = useAgentPointer(controller, actingAgent ? current : null, actingAgent?.actor_id, actingLine?.working !== false)
  const pointer = pointerPlace && actingAgent ? { ...pointerPlace, name: actingLine?.name ?? actingAgent.display_label, dimmed: false } : null
  const headerProtocol = current?.client.localDaemonProtocolVersion ?? controller.rawClient()?.localDaemonProtocolVersion
  // While the link is still connecting, keep Back/Forward in their final slots so the address bar never shifts once connected.
  const headerAvailable = headerProtocol === undefined ? connecting : headerProtocol >= browserHeaderMinimumProtocol
  const historyAvailable = !!current && !controller.busy && (current.client.localDaemonProtocolVersion ?? 0) >= browserHeaderMinimumProtocol
  // The open view keeps its kernel client through a kernel blip (its pending keys replay on reconnect).
  const heldClient = current ? controller.rawClient() : null
  useEffect(() => (heldClient ? holdBrowserClient(heldClient) : undefined), [heldClient])
  // Addresses submitted while the kernel browser link is still connecting are held and dispatched as soon as it connects.
  const pendingConnectAddress = useRef<{ readonly url: string; readonly pending: SubmittedAddress } | null>(null)
  // A fresh browser opens on the home page, like a browser window does, unless the person already submitted an address while connecting.
  useEffect(() => { if (active && !connecting && !pendingConnectAddress.current) void controller.openHome() }, [active, connecting, controller.stateLoaded, current, controller.tabs.length, controller.busy, controller])
  // No Tab left (the last one closed): an empty address, never the closed Tab's.
  useEffect(() => { if ((!editing || (selectNewTabAddress.current && !url)) && !awaitingNewTab) setUrl(addressText(current?.tab ?? null, submitted)) }, [current?.tab.url, current?.tab.tab_id, editing, submitted, awaitingNewTab, url])
  useEffect(() => { if (submitted && addressArrived(current?.tab ?? null, submitted, !!controller.error)) setSubmitted(null) }, [submitted, current?.tab.url, current?.tab.tab_id, controller.error])
  useLayoutEffect(() => {
    if (selectNewTabAddress.current && url && !awaitingNewTab && address.current && address.current === document.activeElement) {
      selectNewTabAddress.current = false
      address.current.select()
      // Claim editing for the new Tab so later redirects (e.g. google.com) do not overwrite the selection.
      setEditingTab({ tabId: current?.tab.tab_id ?? null })
    }
  }, [url, current?.tab.tab_id, awaitingNewTab])
  // The shown view stays painted until the incoming one has painted (tab switch, close, new Tab).
  // Bind held state to the active controller so switching Rooms never retains an old Room's view.
  const [heldState, setHeldState] = useState<{ readonly controller: KernelBrowserController; readonly view: BrowserView } | null>(null)
  const held = heldState?.controller === controller ? heldState.view : null
  const setShown = useCallback(
    (next: BrowserView | null | ((previous: BrowserView | null) => BrowserView | null)) => {
      setHeldState(previousState => {
        const previous = previousState?.controller === controller ? previousState.view : null
        const resolved = typeof next === "function" ? next(previous) : next
        return resolved ? { controller, view: resolved } : null
      })
    },
    [controller],
  )
  const shown = current ? held ?? current : null
  useEffect(() => { if (!current) setShown(null); else if (!held) setShown(current) }, [current, held, setShown])
  const incoming = current && shown && viewKey(current) !== viewKey(shown) ? current : null
  // Row 486: a switch to another Tab takes effect at once. Until the new Tab paints, the page area shows
  // that Tab's own last picture (or nothing) with a loading indicator, never the previous Tab's picture. The same
  // Tab's own new attachment (a reconnect) keeps its picture until the new one paints.
  const leaving = incoming && shown && incoming.tab.tab_id !== shown.tab.tab_id ? shown : null
  // Row 486: the pointer resting on a tab warms that Tab, so the click shows it at once.
  const hoverWarm = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)
  const pendingClaim = useRef<{ tabId: string; key: string; timer: ReturnType<typeof setTimeout> } | null>(null)
  const cancelPendingClaim = useCallback(() => {
    if (!pendingClaim.current) return
    clearTimeout(pendingClaim.current.timer)
    pendingClaim.current = null
  }, [])
  const [draggingTabId, setDraggingTabId] = useState<string | null>(null)
  const [dropTarget, setDropTarget] = useState<{ tabId: string; place: "before" | "after" } | null>(null)
  useEffect(() => () => { clearTimeout(hoverWarm.current); cancelPendingClaim() }, [cancelPendingClaim])
  useEffect(() => {
    const pending = pendingClaim.current
    if (!pending) return
    if (!open || !controller.current || controller.current.tab.tab_id !== pending.tabId || viewKey(controller.current) !== pending.key) {
      cancelPendingClaim()
    }
  }, [open, current?.tab.tab_id, current?.generation, current?.attachmentRevision, controller, cancelPendingClaim])
  // A Tab shown moments ago is still attached and painted (BROWSER-UX-14): it comes back at once.
  const paintedKeys = useRef(new Set<string>())
  const paintedController = useRef(controller)
  if (paintedController.current !== controller) {
    paintedController.current = controller
    paintedKeys.current.clear()
  }
  useLayoutEffect(() => { if (incoming && paintedKeys.current.has(viewKey(incoming))) setShown(incoming) }, [incoming, setShown])
  const [paintMode,setPaintMode]=useState<BrowserPaintMode|null>(null),[preview,setPreview]=useState<NavigationPreview|null>(null),[displayError,setDisplayError]=useState<string|null>(null),[bandError,setBandError]=useState<string|null>(null)
  // Only the Tab being shown reports its mode and errors; a hidden, retained one stays quiet.
  const [modeReports,setModeReports]=useState(0)
  const bandNavigation = useBandNavigation(paintMode, current?.tab.document_id, modeReports, current?.tab.url)
  const linkNavigation = useLinkNavigation(paintMode, current?.tab.document_id, modeReports, current?.tab.url)
  // The header's own navigations (address, Back, Forward, Reload) show a loading sign until the page paints. Chrome's band draws its own.
  const headerNavigation = useBandNavigation(paintMode, current?.tab.document_id, modeReports, current?.tab.url)
  const cancelHeaderNavigation = headerNavigation.cancel, keepHeaderNavigation = headerNavigation.keepWaiting, answeredHeaderNavigation = headerNavigation.stopWaiting
  useEffect(() => { if (controller.error) cancelHeaderNavigation() }, [controller.error, cancelHeaderNavigation])
  const navigationStarts=bandNavigation.started+linkNavigation.started+headerNavigation.started,bandStarts=bandNavigation.starts,linkStarts=linkNavigation.starts,headerStarts=headerNavigation.starts
  const previewing=previewShowing(preview,current?viewKey(current):null,navigationStarts)
  const isCurrent=useCallback((view:BrowserView)=>!controller.current||viewKey(view)===viewKey(controller.current),[controller])
  const onLinkNavigation=linkNavigation.onNavigation
  // A commit binds its document's preview to the navigation counted then (a link's own commit has just started it), before
  // the preview's first frame: a frame held back past the next Enter still belongs to the earlier navigation.
  const committed=useRef<NavigationPreview|null>(null)
  const modeStateRef=useRef({navigating:false,paintMode:null as BrowserPaintMode|null,preview:null as NavigationPreview|null,displayError:null as string|null})
  modeStateRef.current={navigating:bandNavigation.navigating||linkNavigation.navigating||headerNavigation.navigating,paintMode,preview,displayError}
  const onNavigation=useCallback((phase:"link"|"committed",view:BrowserView,document?:string)=>{if(!isCurrent(view))return;onLinkNavigation(phase);if(document!==undefined)committed.current=bindPreview(committed.current,viewKey(view),document,bandStarts.current+linkStarts.current+headerStarts.current)},[isCurrent,onLinkNavigation,bandStarts,linkStarts,headerStarts])
  const onMode=useCallback((mode:BrowserPaintMode,view:BrowserView,preview:string|null)=>{
    if(!isCurrent(view))return
    const update=applyModalModeReport(modeStateRef.current,mode,reportPreview(committed.current,viewKey(view),preview))
    modeStateRef.current=update.next
    if(update.modeChanged)setPaintMode(update.next.paintMode)
    if(update.reportBumped)setModeReports(n=>n+1)
    if(update.previewChanged)setPreview(update.next.preview)
    if(update.errorCleared)setDisplayError(null)
  },[isCurrent])
  const onError=useCallback((message:string,view:BrowserView)=>{if(isCurrent(view)){modeStateRef.current={...modeStateRef.current,displayError:message};setDisplayError(message);cancelHeaderNavigation()}},[isCurrent,cancelHeaderNavigation])
  const onPageInputLost=useCallback((message:string,view:BrowserView)=>{if(isCurrent(view))onInputLost?.(message)},[isCurrent,onInputLost])
  const onBandError=useCallback((message:string)=>setBandError(message),[])
  // PERF_AUDIT 4.2.2/4.2.6 (540): the reply's window is shown now; without one the state is read now.
  const onBandReply=useCallback((reply:unknown,input?:{kind?:string})=>{ if(input?.kind==="click"||input?.kind==="drag")controller.followSoon(); const native=(reply as {chrome_window?:ChromeWindow}|null)?.chrome_window; if(native&&Number.isSafeInteger(native.window_generation))controller.followWindow(native); else void controller.refreshWindowAccess(true) },[controller])
  useEffect(()=>{setBandError(null)},[open])
  const onPlaying=useCallback((view:BrowserView,playing:boolean)=>controller.notePlaying(view,playing),[controller])
  const onGeneration=useCallback((tab:string,from:number,to:number)=>controller.follow(tab,from,to),[controller])
  const onActivity=useCallback((shown:BrowserView)=>controller.claimTab(shown.tab.tab_id),[controller])
  const onPainted=useCallback((view:BrowserView)=>{const paintedKey=viewKey(view);paintedKeys.current.add(paintedKey);controller.presented(view.attachmentRevision);const pending=pendingClaim.current;if(pending&&pending.tabId===view.tab.tab_id&&pending.key===paintedKey){cancelPendingClaim();if(controller.current&&controller.current.tab.tab_id===view.tab.tab_id&&viewKey(controller.current)===paintedKey){controller.claimTab(view.tab.tab_id,true)}}setShown(previous=>previous&&controller.current&&viewKey(controller.current)===paintedKey?view:previous)},[controller,cancelPendingClaim])
  useEffect(()=>{modeStateRef.current={...modeStateRef.current,paintMode:null,displayError:null};setPaintMode(null);setDisplayError(null)},[current?.tab.tab_id,current?.generation,current?.attachmentRevision])
  // many Tabs scroll in the strip; the shown one is kept in view.
  const strip = useRef<HTMLDivElement>(null)
  const panelId = useId()
  useEffect(() => { strip.current?.querySelector("[data-selected]")?.scrollIntoView({ block: "nearest", inline: "nearest" }) }, [current?.tab.tab_id, awaitingNewTab, open])
  const tabs = controller.closing.size === 0 ? controller.tabs : controller.tabs.filter(tab => !controller.closing.has(tab.tab_id))
  const comingTab = awaitingNewTab && tabs.length > 0 && tabs.every(tab => openingFrom.tabs.includes(tab.tab_id))
  // (BROWSER-UX-14): with a kernel band (519), Chrome's own tab strip and
  // omnibox replace the client-built ones. The band subscription is held by one Tab per
  // window epoch (it survives that Tab's close); the kernel routes its input to the active Tab.
  const liveWindow = !phone && (current?.client.localDaemonProtocolVersion ?? 0) >= 519 ? controller.chromeWindow : null
  const rebindHold = useRef(new WindowRebindHold()).current, [, setRebindExpired] = useState(0)
  const { window: chromeWindow, rebinding } = rebindHold.resolve(liveWindow, current?.generation ?? null, !!current && supportsBrowserLiveResize(current.client.localDaemonProtocolVersion))
  useEffect(() => { if (!rebinding) return; const timer = setTimeout(() => setRebindExpired(n => n + 1), WINDOW_REBIND_HOLD_MS); return () => clearTimeout(timer) }, [rebinding])
  const popups = useOpenPopups(chromeWindow?.auxiliary, bandNavigation.started)
  const offered = chromeWindow && current ? `${current.generation}:${chromeWindow.window_generation}` : ""
  // An address being typed in the client address bar is never dropped: the band replaces it after its Enter or blur.
  const bandKey = offered && controller.bandUnavailable !== offered && !editing ? offered : ""
  const bandTab = useRef<{ key: string; tabId: string } | null>(null)
  if (!bandKey) bandTab.current = null
  else if (bandTab.current?.key !== bandKey || !controller.tabs.some(tab => tab.tab_id === bandTab.current!.tabId)) bandTab.current = { key: bandKey, tabId: current!.tab.tab_id }
  const [bandViewport, setBandViewport] = useState<BrowserViewport | null>(null)
  const bandKeyRef = useRef(bandKey); bandKeyRef.current = bandKey
  const [bandPaintedKey, setBandPaintedKey] = useState<string | null>(null)
  const onBandViewport = useCallback((viewport: BrowserViewport | null) => { if (viewport) setBandPaintedKey(bandKeyRef.current); setBandViewport(previous => previous && viewport && previous.width === viewport.width && previous.height === viewport.height ? previous : viewport) }, [])
  const bandCapable = !phone && !controller.withoutBand && !!current && (current.client.localDaemonProtocolVersion ?? 0) >= 519 && supportsBrowserLiveResize(current.client.localDaemonProtocolVersion)
  const unoffered = useRef<number | null>(null), [, setOfferWaited] = useState(0)
  if (!bandCapable || chromeWindow) unoffered.current = null; else unoffered.current ??= performance.now()
  useEffect(() => { if (unoffered.current === null) return; const timer = setTimeout(() => setOfferWaited(n => n + 1), BAND_OFFER_WAIT_MS); return () => clearTimeout(timer) }, [unoffered.current])
  const sizeSettled = bandLayoutSettled({ capable: bandCapable, key: bandKey, paintedKey: bandPaintedKey, rebinding, unavailable: !!offered && controller.bandUnavailable === offered, unofferedFor: unoffered.current === null ? null : performance.now() - unoffered.current })
  const [pageViewport,setPageViewport]=useState<{key:string;size:BrowserViewport}|null>(null)
  const onPageViewport=useCallback((size:BrowserViewport,view:BrowserView)=>{if(!isCurrent(view))return;const key=viewKey(view);setPageViewport(previous=>previous?.key===key&&previous.size.width===size.width&&previous.size.height===size.height?previous:{key,size})},[isCurrent])
  const liveResize=!!current&&supportsBrowserLiveResize(current.client.localDaemonProtocolVersion)
  const pageSize=current&&supportsBrowserLiveResize(current.client.localDaemonProtocolVersion)&&pageViewport?.key===viewKey(current)?pageViewport.size:browserMirrorViewport
  const pageArea = useElementSize()
  const native = bandKey ? nativeWindowBox(pageArea.size, bandViewport, pageSize, liveResize) ?? { box: undefined, band: 0 } : null
  const nativeBand = !suspendSurfaces && !!native && !!current && !!chromeWindow
  // Protocol 560: Chrome's own window pixels show through while a Tab opens or changes, before that Tab has a surface.
  const [windowPainted, setWindowPainted] = useState(false)
  const windowLayer = !!native && !!current && !!chromeWindow && current.client.localDaemonProtocolVersion! >= browserWindowDisplayMinimumProtocol
  const windowChanging = controller.busy || !!incoming
  // The new document's own native preview is on screen: it is in front, not Chrome's window display.
  const windowFront = windowLayer && windowPainted && windowChanging && !previewing
  const windowDemand = windowLayerDemand({ changing: windowChanging, paintMode, previewing })
  // A click on the window pixels, or on a page that is not taking input yet, waits here and goes to the page when it does.
  const nativePage = useRef<HTMLDivElement>(null), windowClick = useRef<{ held: HeldClick; target: string; timer?: ReturnType<typeof setTimeout> } | null>(null)
  const windowTarget = `${current?.generation}:${chromeWindow?.window_generation}:${current?.tab.tab_id}`
  const activeWindowTarget = useRef(windowTarget); activeWindowTarget.current = windowTarget
  useEffect(() => { clearTimeout(windowClick.current?.timer); windowClick.current = null; return () => clearTimeout(windowClick.current?.timer) }, [windowTarget])
  const replayWindowClick = () => {
    const pending = windowClick.current, root = nativePage.current
    if (!pending || !root) return
    if (pending.target !== activeWindowTarget.current) { windowClick.current = null; return }
    const frame = liveFrame(root), delivered = frame ? replayHeldClick(frame, pending.held, performance.now()) : false
    if (!delivered && performance.now() - pending.held.at < WINDOW_CLICK_MAX_AGE_MS) { pending.timer = setTimeout(replayWindowClick, 50); return }
    windowClick.current = null
    emitBrowserDiagnostic(root, { stage: "window_click", reason: delivered ? "replayed" : frame ? "stale" : "no_page", elapsed_ms: Math.round(performance.now() - pending.held.at), detail: heldClickState(frame, pending.held) })
  }
  const holdWindowClick = (root: HTMLElement, event: MouseEvent) => {
    clearTimeout(windowClick.current?.timer); windowClick.current = null
    if (!windowFront && liveFrame(root)) return
    const held = captureWindowClick(root, event, performance.now(), current?.tab.document_id)
    if (held && holdRecoveryClick(root, event)) return
    if (held) { windowClick.current = { held, target: windowTarget }; emitBrowserDiagnostic(root, { stage: "window_click", reason: "held", elapsed_ms: 0 }); replayWindowClick() }
  }
  const front: BrowserView[] = []
  const frontKeys = new Set<string>()
  if (shown) { front.push(shown); frontKeys.add(viewKey(shown)) }
  if (incoming) { front.push(incoming); frontKeys.add(viewKey(incoming)) }
  const background: BrowserView[] = []
  const backgroundSet = new Set<BrowserView>()
  for (const view of controller.retained) {
    if (!frontKeys.has(viewKey(view))) { background.push(view); backgroundSet.add(view) }
  }
  const currentKey = current ? viewKey(current) : null
  const shownKey = shown ? viewKey(shown) : null
  // Row 2253: while suspended (phone off-screen, locked, or dark), keep the pages that were already mounted and painted when
  // suspension began, without a stream; never mount a tab while suspended. Row 2285: the tabs behind the shown one are kept
  // too: dropped, each of them would be copied in full, all at the same moment, when the person comes back to one of them.
  const suspendedKeyRef = useRef<string | null>(null)
  const suspendedControllerRef = useRef(controller)
  if (suspendedControllerRef.current !== controller) {
    suspendedControllerRef.current = controller
    suspendedKeyRef.current = null
  }
  if (!suspendSurfaces) {
    suspendedKeyRef.current = open && shownKey && shownKey === currentKey && paintedKeys.current.has(shownKey) ? shownKey : null
  } else if (!open || !currentKey || currentKey !== suspendedKeyRef.current) {
    suspendedKeyRef.current = null
  }
  const suspendedKept = suspendSurfaces && suspendedKeyRef.current && shown && shownKey === suspendedKeyRef.current ? shown : null
  // One stable DOM order (moving an iframe reloads it): oldest attachment first.
  const oldestFirst = (a: BrowserView, b: BrowserView) => (a.attachmentRevision ?? 0) - (b.attachmentRevision ?? 0)
  const layers = suspendSurfaces
    ? [...(suspendedKept ? [suspendedKept] : []), ...background.filter(view => paintedKeys.current.has(viewKey(view)))].sort(oldestFirst)
    : [...front, ...background].sort(oldestFirst)
  const mountedKeys = new Set(layers.map(viewKey))
  for (const key of paintedKeys.current) {
    if (!mountedKeys.has(key)) paintedKeys.current.delete(key)
  }
  // A fresh browser's first open (cold Chrome on a new machine takes seconds) shows the home
  // Tab opening, never an empty strip over a blank page (BROWSER-UX-01).
  const waiting = !current && !controller.error && !controller.cannotStart && !controller.keychainWaiting && (controller.busy || controller.homeOpening || !!controller.openingUrl || !controller.stateLoaded || !controller.homeOpened)
  // A browser that cannot start would otherwise keep the pane "opening" for ever: the wait is bounded, then Try again.
  // The bound counts the time the pane is open; mounted closed, it neither runs nor keeps an expired state.
  const [gaveUp, setGaveUp] = useState(false), [attempt, setAttempt] = useState(0)
  useEffect(() => {
    if (!waiting || !open) { setGaveUp(false); return }
    const timer = setTimeout(() => setGaveUp(true), openingGiveUpMs)
    return () => clearTimeout(timer)
  }, [waiting, open, attempt, openingGiveUpMs])
  const opening = waiting && !gaveUp
  // In a Room the Tab's inline agent pill shows who works in that tab; no sentence repeats it.
  const failure = controller.error ?? bandError ?? displayError
  // Row 548 / 954: a browser the kernel is bringing back is a state, not a failure sentence; name its exit cause when known.
  // A permanent cannotStart reason ends the restarting notice so the person sees why instead of restarting forever.
  const restarting = controller.restarting && !controller.cannotStart ? browserRestartingNotice(controller.restartReason) : null
  // A shown page whose state reads keep failing has its own plain status with the one action below; the failure sentence is not repeated.
  const pageStopped = controller.pageStopped && !!current && !restarting
  const keychainEmpty = !current && !opening && !restarting && !layers.length && !!controller.keychainWaiting
  // Row 2647: when a tab is already painted (mirror/video) and a subsequent navigation triggers macOS Keychain,
  // BrowserPageSurface stays in paintMode="mirror"/"video", so show the status notice here without duplicating
  // what BrowserPageSurface draws during null/unavailable/recovering.
  const surfaceShowsKeychain = Boolean(
    current && (
      (paintMode === null && controller.keychainWaiting)
      || ((paintMode === "unavailable" || paintMode === "recovering") && displayError && isMacosKeychainNotice(displayError))
    ),
  )
  const keychainStatus = current && !restarting && !surfaceShowsKeychain ? controller.keychainWaiting : null
  const emptyFailed = !current && !opening && !restarting && !keychainEmpty && !layers.length && (controller.failed || gaveUp || !!controller.error || !!controller.cannotStart)
  const emptyFailureText = emptyFailed ? (controller.cannotStart ?? failure ?? (gaveUp ? "The browser did not open in time." : "The browser could not start on this machine.")) : null
  const videoFallback = Boolean(current && isVideoFallback(paintMode, previewing))
  const notice = restarting ?? keychainStatus ?? (embedded || pageStopped || emptyFailed ? null : failure)
  // The Room's Browser view draws no failure sentence; its host logs it, and surfaces each direct user-action failure once.
  useEffect(() => { if (embedded && failure) onFailure?.(failure) }, [embedded, failure, onFailure])
  useEffect(() => {
    if (!embedded || !onActionFailure) return
    const message = controller.consumeActionError()
    // An empty pane says it itself, beside Try again.
    if (message && !emptyFailed) onActionFailure(message)
  }, [embedded, controller, controller.actionError?.id, onActionFailure, emptyFailed])
  useEffect(() => { if (embedded && gaveUp) onFailure?.("The browser did not open in time") }, [embedded, gaveUp, onFailure])
  useEffect(() => {
    const queued = pendingConnectAddress.current
    if (!queued || connecting) return
    pendingConnectAddress.current = null
    void controller.navigate(queued.url).finally(() => setSubmitted(latest => latest === queued.pending ? { ...queued.pending, settled: true } : latest))
  }, [connecting, controller])
  // The last input edit can precede React's state commit; Enter uses the visible value.
  const submitAddress = (value: string) => {
    const waitingNew = (openingFromRef.current !== null && (controller.current?.tab.tab_id ?? null) === openingFromRef.current.tabId) || controller.isReplacingLoadingHomeTab()
    openingFromRef.current = null
    setOpeningFrom(null)
    selectNewTabAddress.current = false
    pendingNewTabFocus.current = false
    setEditing(false)
    if (!phone) bandNavigation.begin()
    const pending = submittedAddress(waitingNew ? null : current?.tab ?? null, value)
    setSubmitted(pending)
    if (connecting) {
      pendingConnectAddress.current = { url: omniboxUrl(value), pending }
      return Promise.resolve()
    }
    return controller.navigate(omniboxUrl(value)).finally(() => setSubmitted(latest => latest === pending ? { ...pending, settled: true } : latest))
  }
  const addressTyping = useRef<(() => void) | null>(null)
  useEffect(() => () => addressTyping.current?.(), [])
  // Enter gives the focus to the Browser window: what is typed there next is for the page this address opens.
  const enterAddress = (value: string, browser: HTMLElement | null) => {
    const waitingNew = (openingFromRef.current !== null && (controller.current?.tab.tab_id ?? null) === openingFromRef.current.tabId) || controller.isReplacingLoadingHomeTab()
    const before = waitingNew ? undefined : controller.current?.tab, navigated = submitAddress(value), opened = navigated.then(() => {
      const tab = controller.current?.tab
      // A download, a refused address or another tab: this address opened no page here.
      if (!tab || before && tab.tab_id !== before.tab_id) return undefined
      if (!before) return { tab_id: tab.tab_id, ...(tab.url !== "about:blank" ? { document_id: tab.document_id, url: tab.url } : {}) }
      if (tab.document_id !== before.document_id) return { tab_id: tab.tab_id, document_id: tab.document_id, url: tab.url, left: before.document_id }
      // Still the page before it. Another place on that page is that page; any other address is still on its way, or opened nothing.
      const place = (url: string) => url.split("#", 1)[0]
      if (tab.url !== before.url && place(tab.url) === place(before.url)) return { tab_id: tab.tab_id, document_id: tab.document_id, url: tab.url }
      if (tab.url === before.url && !controller.addressUnanswered) return undefined
      return { tab_id: tab.tab_id, url: tab.url === before.url ? omniboxUrl(value) : tab.url, left: before.document_id }
    })
    address.current?.blur()
    addressTyping.current?.()
    if (browser) { addressTyping.current = typeAfterAddress(browser, opened); browser.focus() }
    return navigated
  }
  const startHeaderNavigation = (action: () => Promise<void>) => {
    const token = headerNavigation.begin()
    keepHeaderNavigation(token)
    void action().then(
      () => {
        if (controller.error || controller.busy) cancelHeaderNavigation(token)
        else if (!controller.stillLoading) answeredHeaderNavigation(token)
      },
      () => { cancelHeaderNavigation(token) },
    )
  }
  const openNewTab = () => {
    if (controller.busy || controller.homeOpening) return
    cancelPendingClaim()
    const from = { tabId: controller.current?.tab.tab_id ?? null, tabs: tabs.map(tab => tab.tab_id) }
    openingFromRef.current = from; setOpeningFrom(from)
    setSubmitted(null); setUrl(""); selectNewTabAddress.current = true
    setEditing(true)
    // Row 2465: put the cursor in the address field immediately at press time. On phone, the tab sheet marks the bar inert
    // until React unmounts the sheet in this commit, so if synchronous focus cannot take yet, the layout effect completes it.
    pendingNewTabFocus.current = !focusNewTabAddress()
    void controller.open().then(
      () => {
        if (openingFromRef.current === from && (controller.current?.tab.tab_id ?? null) === from.tabId) {
          const untouched = selectNewTabAddress.current
          openingFromRef.current = null; setOpeningFrom(null); selectNewTabAddress.current = false; pendingNewTabFocus.current = false
          if (untouched) setEditing(false)
        }
      },
      () => {
        if (openingFromRef.current === from) {
          const untouched = selectNewTabAddress.current
          openingFromRef.current = null; setOpeningFrom(null); selectNewTabAddress.current = false; pendingNewTabFocus.current = false
          if (untouched) setEditing(false)
        }
      },
    )
  }
  const resolvedKernel = kernelId || windowElement.current?.closest<HTMLElement>("[data-room-window]")?.dataset.roomKernelId || windowElement.current?.closest<HTMLElement>("[data-browser-window]")?.dataset.browserKernel || ""
  const prevTabIds = useRef<ReadonlySet<string>>(new Set())
  if (resolvedKernel && (!opening || tabs.length > 0 || prevTabIds.current.size > 0)) {
    const openIds = new Set(tabs.map(tab => tab.tab_id))
    let removed = false
    for (const previousId of prevTabIds.current) {
      if (!openIds.has(previousId)) {
        forgetBrowserTabPictures(resolvedKernel, previousId)
        removed = true
      }
    }
    if (removed || openIds.size > 0 || !opening) pruneBrowserTabPictures(resolvedKernel, openIds, roomId)
    prevTabIds.current = openIds
  }
  const closeTab = (tabId?: string) => {
    const targetId = tabId ?? current?.tab.tab_id
    if (resolvedKernel && targetId) forgetBrowserTabPictures(resolvedKernel, targetId)
    if (!tabId || pendingClaim.current?.tabId === tabId) cancelPendingClaim()
    void controller.close(tabId)
  }
  const activateTab = (tabId: string) => {
    clearTimeout(hoverWarm.current)
    cancelPendingClaim()
    openingFromRef.current = null; setOpeningFrom(null); selectNewTabAddress.current = false; pendingNewTabFocus.current = false
    const alreadyWarm = controller.isTabWarm(tabId)
    controller.selectTab(tabId)
    // Row 1066: on an uncached tab, let mirror_subscribe reach the kernel before show_tab so the first paint is not delayed.
    if (alreadyWarm) {
      controller.claimTab(tabId, true)
    } else if (controller.current && controller.current.tab.tab_id === tabId) {
      const expectedKey = viewKey(controller.current)
      pendingClaim.current = {
        tabId,
        key: expectedKey,
        timer: setTimeout(() => {
          const pending = pendingClaim.current
          if (!pending || pending.tabId !== tabId || pending.key !== expectedKey) return
          pendingClaim.current = null
          if (controller.current && controller.current.tab.tab_id === tabId && viewKey(controller.current) === expectedKey) {
            controller.claimTab(tabId, true)
          }
        }, 600),
      }
    }
  }
  const handleTabShortcut = (tabShortcut: BrowserTabShortcut) => {
    if (tabShortcut === "new") { openNewTab() }
    else if (tabShortcut === "close") { closeTab() }
    else if (tabs.length > 1) {
      const idx = tabs.findIndex(tab => tab.tab_id === current?.tab.tab_id)
      const nextIdx = idx < 0 ? 0 : (idx + (tabShortcut === "next" ? 1 : -1) + tabs.length) % tabs.length
      activateTab(tabs[nextIdx]!.tab_id)
    }
  }
  const tabShortcutRef = useRef(handleTabShortcut)
  tabShortcutRef.current = handleTabShortcut
  useEffect(() => {
    const element = windowElement.current
    const asked = (event: Event) => { tabShortcutRef.current((event as CustomEvent<BrowserTabShortcut>).detail) }
    element?.addEventListener(browserTabShortcutEvent, asked)
    return () => element?.removeEventListener(browserTabShortcutEvent, asked)
  }, [])
  const renderSession = (onVaultFilled?: () => void) => embedded
    ? <BrowserSessionTools controller={controller} vaultOnly onVaultFilled={onVaultFilled} />
    : <BrowserSessionTools controller={controller} onClose={onClose} onVaultFilled={onVaultFilled}
      capture={captureAvailable ? event => { startScreenshotCapture(event) } : undefined}
      />
  const session = renderSession()
  const pages = layers.map(view => {
    const key = viewKey(view)
    const isSuspendedLayer = suspendSurfaces && view === suspendedKept
    const isBackground = backgroundSet.has(view) || isSuspendedLayer
    const isCurrentView = !suspendSurfaces && currentKey !== null && key === currentKey
    return <div key={key} className="kernel-browser-layer" data-incoming={view === incoming || undefined} data-left={view === leaving || undefined}
      data-background={isBackground || undefined} inert={suspendSurfaces || view === incoming || isBackground || windowFront || !isCurrentView}>
      <BrowserPageSurface view={view} kernelId={resolvedKernel || undefined} roomId={roomId} paneSize={pageArea.size} quiet={embedded} keychainWaiting={isCurrentView ? controller.keychainWaiting : null} machineName={() => controller.machineName()} displayReady={controller.displayReadinessFor(view.generation, view.attachmentRevision)} retention={controller.retention} resizeCache={controller.resizeCache} track={controller.trackPage} registerHistoryPreview={controller.registerHistoryPreview} contextMenuActions={{ openTab: url => { void controller.open(url) }, back: () => { void controller.history("back") }, forward: () => { void controller.history("forward") }, reload: () => { void controller.reload() }, canGoBack: Boolean(historyAvailable && view.tab.can_go_back), canGoForward: Boolean(historyAvailable && view.tab.can_go_forward) }} pointer={isCurrentView ? pointer : null} anchor={native ? "top" : "center"} current={(embedded || !!area) && view !== incoming && !isBackground && isCurrentView} covered={windowFront} suspended={suspendSurfaces} layoutSettled={sizeSettled && !(phone && (editing || phoneKeyboardSettling))} onNavigation={onNavigation} onPlaying={onPlaying} onMode={onMode} onError={onError} {...embedded&&onInputLost?{onInputLost:onPageInputLost}:{}} onPainted={onPainted} onViewport={onPageViewport} onGeneration={onGeneration} onActivity={onActivity} />
    </div>
  })
  return <><section ref={windowElement} role={embedded ? "region" : "dialog"} aria-modal={embedded ? undefined : "false"} data-embedded={embedded || undefined} data-phone={phone || undefined} data-suspended={suspendSurfaces ? "true" : undefined} aria-hidden={!open || undefined} inert={!open} className="kernel-browser-window" aria-label="Browser" onWheelCapture={event => { if (event.isTrusted && !(event.target as Element).closest?.("[role=tab], .kernel-browser-tab")) controller.noteForegroundInput() }} onPointerDownCapture={event => { if (!(event.target as Element).closest?.("[role=tab], .kernel-browser-tab")) controller.claimShown() }} onKeyDownCapture={event => { const tabShortcut = browserTabShortcut(event); if (tabShortcut) { event.preventDefault(); event.stopPropagation(); handleTabShortcut(tabShortcut); return } if (event.isTrusted && !(event.target as Element).closest?.("[role=tab], .kernel-browser-tab")) controller.claimShown(); const direction = historyShortcut(event.nativeEvent); if (direction) { event.preventDefault(); event.stopPropagation(); void controller.history(direction) } }} data-band={native ? "" : undefined}
    style={area ? { left: area.left, top: area.top, width: area.width, height: area.height } : undefined}
    onKeyDown={event => event.stopPropagation()} onKeyUp={event => event.stopPropagation()} onKeyPress={event => event.stopPropagation()}>
    {phone && open && <PhoneBrowserPages addressRef={address} onAddressNode={node => { if (node && pendingNewTabFocus.current && openingFromRef.current && focusNewTabAddress()) pendingNewTabFocus.current = false }} url={url} editing={editing} loading={opening || !!leaving || bandNavigation.navigating || linkNavigation.navigating || headerNavigation.navigating} headerAvailable={headerAvailable} chooseRoom={chooseRoom} controller={controller} historyAvailable={historyAvailable} session={closeTabs => renderSession(closeTabs)} label={tabLabel} agentLine={agentLine} onUrlChange={value => { selectNewTabAddress.current = false; setEditing(true); setUrl(value) }} onUrlFocus={hasValue => { if (!focusingNewTab.current && hasValue) selectNewTabAddress.current = false; setEditing(true) }} onUrlBlur={() => { selectNewTabAddress.current = false; setEditing(false) }} onSubmit={(value, browser) => startHeaderNavigation(() => enterAddress(value, browser))} onHistory={direction => { if (!controller.current || controller.busy) return; startHeaderNavigation(() => controller.history(direction)) }} onReload={() => { if (!controller.current) return; startHeaderNavigation(() => controller.reload()) }} onNewTab={openNewTab} onSelectTab={activateTab} onCloseTab={closeTab} />}
    {phone ? null : native ? (embedded ? null : <div className="kernel-browser-sessionbar">{session}</div>) : <><div className="kernel-browser-tabstrip">
      <div className="kernel-browser-tabs" role="tablist" aria-label="Browser tabs" ref={strip} onKeyDown={event => tabStripKey(event, tab => { closeTab(tab) })}
        onWheel={event => { if (!event.deltaX) event.currentTarget.scrollLeft += event.deltaY }}>
        {tabs.map(tab => {
          const selected = !comingTab && current?.tab.tab_id === tab.tab_id, label = tabLabel(tab)
          const tabAgent = controller.agentIn(tab.tab_id)
          const tabAgentLine = tabAgent ? agentLine?.(tabAgent) : undefined
          const agentName = tabAgentLine?.name ?? tabAgent?.display_label
          const isDropBefore = dropTarget?.tabId === tab.tab_id && dropTarget.place === "before"
          const isDropAfter = dropTarget?.tabId === tab.tab_id && dropTarget.place === "after"
          const playing = Boolean(tab.audible) && !tab.muted
          return <div key={tab.tab_id} className="kernel-browser-tab" data-selected={selected || undefined} data-audible={playing ? "true" : undefined} data-muted={tab.muted ? "true" : undefined} data-agent-tab={tabAgent ? "true" : undefined} data-dragging={draggingTabId === tab.tab_id || undefined} data-drop-before={isDropBefore || undefined} data-drop-after={isDropAfter || undefined}
            draggable
            onMouseDown={event => { if (event.button === 1) event.preventDefault() }}
            onAuxClick={event => { if (event.button === 1) { event.preventDefault(); closeTab(tab.tab_id) } }}
            onDragStart={event => { setDraggingTabId(tab.tab_id); event.dataTransfer.effectAllowed = "move"; event.dataTransfer.setData("text/plain", tab.tab_id) }}
            onDragOver={event => {
              const fromId = draggingTabId ?? event.dataTransfer.getData("text/plain")
              if (!fromId || fromId === tab.tab_id) return
              event.preventDefault(); event.dataTransfer.dropEffect = "move"
              const rect = event.currentTarget.getBoundingClientRect()
              const place = rect.width > 0 && event.clientX >= rect.left + rect.width / 2 ? "after" : "before"
              setDropTarget(prev => prev?.tabId === tab.tab_id && prev.place === place ? prev : { tabId: tab.tab_id, place })
            }}
            onDragLeave={event => { if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setDropTarget(prev => prev?.tabId === tab.tab_id ? null : prev) }}
            onDrop={event => {
              event.preventDefault()
              const fromId = draggingTabId || event.dataTransfer.getData("text/plain")
              const rect = event.currentTarget.getBoundingClientRect()
              const place = dropTarget?.tabId === tab.tab_id ? dropTarget.place : (rect.width > 0 && event.clientX >= rect.left + rect.width / 2 ? "after" : "before")
              setDraggingTabId(null); setDropTarget(null)
              if (fromId && fromId !== tab.tab_id) controller.moveTab(fromId, tab.tab_id, place)
            }}
            onDragEnd={() => { setDraggingTabId(null); setDropTarget(null) }}>
            <button type="button" role="tab" id={`${panelId}-${tab.tab_id}`} aria-selected={selected} aria-controls={selected ? panelId : undefined} tabIndex={(current ? current.tab.tab_id === tab.tab_id : tab === tabs[0]) ? 0 : -1} data-tab-id={tab.tab_id} title={agentName ? `${label} (${agentName}) — ${tab.url}` : `${label} — ${tab.url}`} onClick={() => { activateTab(tab.tab_id) }}
              onPointerEnter={selected ? undefined : () => { clearTimeout(hoverWarm.current); hoverWarm.current = setTimeout(() => controller.prewarm(tab.tab_id), HOVER_WARM_MS) }} onPointerLeave={() => clearTimeout(hoverWarm.current)}>
              {headerAvailable && tab.favicon_png_base64 ? <img className="kernel-browser-tab-icon" src={`data:image/png;base64,${tab.favicon_png_base64}`} width={16} height={16} alt="" /> : <IconWorld className="kernel-browser-tab-icon" size={16} aria-hidden="true" />}
              <span className="kernel-browser-tab-title">{label}</span>
              {tabAgent ? <span className="kernel-browser-tab-agent-pill" title={`Agent: ${agentName}`}>{tabAgentLine?.mark ?? <span className="kernel-browser-tab-agent-dot" aria-hidden="true" />}<span className="kernel-browser-tab-agent-name">{agentName}</span></span> : null}
            </button>
            {(playing || tab.muted) && supportsBrowserMute(current?.client.localDaemonProtocolVersion ?? controller.rawClient()?.localDaemonProtocolVersion) ? (
              <button type="button" className={`kernel-browser-tab-audio${playing ? " playing" : ""}`} draggable={false} data-tab-audio={tab.muted ? "muted" : "playing"} aria-label={tab.muted ? `Unmute tab ${label}` : `Mute tab ${label}`} aria-pressed={Boolean(tab.muted)} title={tab.muted ? "Unmute tab" : "Mute tab"} onMouseDown={event => event.stopPropagation()} onDragStart={event => { event.preventDefault(); event.stopPropagation() }} onClick={event => { event.stopPropagation(); void controller.setMuted(!tab.muted, tab.tab_id) }}>
                {tab.muted ? <IconVolumeOff size={14} aria-hidden="true" /> : <IconVolume size={14} aria-hidden="true" />}
              </button>
            ) : null}
            <button type="button" className="kernel-browser-tab-close" draggable={false} aria-label={`Close tab ${label}`} aria-hidden="true" tabIndex={-1} title="Close tab" onMouseDown={event => event.stopPropagation()} onDragStart={event => { event.preventDefault(); event.stopPropagation() }} onClick={() => { closeTab(tab.tab_id) }}>×</button>
          </div>
        })}
        {(opening && !tabs.length) || comingTab ? <div className="kernel-browser-tab" data-selected data-opening-tab><button type="button" role="tab" aria-selected aria-busy disabled><IconWorld className="kernel-browser-tab-icon" size={16} aria-hidden="true" /><span className="kernel-browser-tab-title">New Tab</span></button></div> : null}
      </div>
      <button type="button" className="kernel-browser-new-tab" aria-label="New tab" title="New tab" disabled={connecting || controller.busy || controller.homeOpening} onClick={openNewTab}>+</button>
    </div>
    <form className="kernel-browser-toolbar" onSubmit={event => { event.preventDefault(); startHeaderNavigation(() => submitAddress(url)) }}>
      {headerAvailable ? <><button type="button" className="kernel-browser-tool" aria-label="Back" title="Back" disabled={!historyAvailable || current?.tab.can_go_back !== true} onClick={() => { startHeaderNavigation(() => controller.history("back")) }}><IconArrowLeft size={18} aria-hidden="true" /></button>
      <button type="button" className="kernel-browser-tool" data-browser-nav="forward" aria-label="Forward" title="Forward" disabled={!historyAvailable || current?.tab.can_go_forward !== true} onClick={() => { startHeaderNavigation(() => controller.history("forward")) }}><IconArrowRight size={18} aria-hidden="true" /></button></> : null}
      <button type="button" className="kernel-browser-tool" aria-label="Reload" title="Reload" disabled={!current} onClick={() => { startHeaderNavigation(() => controller.reload()) }}><IconReload size={18} aria-hidden="true" /></button>
      <input ref={address} className="kernel-browser-omnibox" aria-label="Browser address" placeholder="Search Google or type a URL" spellCheck={false} autoComplete="off"
        // Like Chrome's omnibox, Enter hands focus back to the page: a focused field would keep its selected address (a
        // Notes selection) and hold focus away from the page's own focused element. W0-T2: the Browser window takes it, as a
        // window whose focus is on its own chrome: the navigation's new page receives it (page-navigation.ts), not the body.
        onKeyDown={event => { if (event.key === "Enter" && !event.nativeEvent.isComposing) { event.preventDefault(); const value = event.currentTarget.value, browser = event.currentTarget.closest<HTMLElement>("[data-room-browser]"); startHeaderNavigation(() => enterAddress(value, browser)) } }}
        value={url}
        onMouseDown={event => { keepFocusSelection.current = event.currentTarget !== document.activeElement }}
        onMouseUp={event => { if (!keepFocusSelection.current) return; keepFocusSelection.current = false; const field = event.currentTarget; if (field.value && field.selectionStart === 0 && field.selectionEnd === field.value.length) event.preventDefault() }}
        onFocus={event => {
          if (!focusingNewTab.current && event.currentTarget.value) { selectNewTabAddress.current = false; setEditing(true); event.currentTarget.select() }
          else if (!selectNewTabAddress.current) setEditing(true)
        }}
        onBlur={event => { event.currentTarget.scrollLeft = 0; keepFocusSelection.current = false; selectNewTabAddress.current = false; setEditing(false) }}
        onChange={event => { keepFocusSelection.current = false; selectNewTabAddress.current = false; setEditing(true); setUrl(event.target.value) }}
        />
      {!phone && session}
    </form></>}
    <div className="kernel-browser-page" ref={pageArea.ref} data-paint-mode={current ? (paintMode ?? "loading") : undefined} data-video-fallback={videoFallback || undefined} data-has-notice={notice || pageStopped ? "true" : undefined} {...(native ? {} : { role: "tabpanel", "aria-labelledby": current ? `${panelId}-${current.tab.tab_id}` : undefined })} id={panelId}>
      {/* The pages keep one place in the tree whether or not Chrome's band is shown: a band that gives up must not remount them. */}
      <div className={nativeBand ? "kernel-browser-native" : "kernel-browser-plain"} style={nativeBand ? native.box ?? { inset: 0 } : undefined}>
        {nativeBand ? <div className="kernel-browser-band-slot" style={native.box ? { height: native.band } : undefined}>
          {embedded && !phone ? <div className="kernel-browser-band-actions">{session}</div> : null}
          <ChromeBand client={controller.bandClient() ?? current.client} tabId={bandTab.current!.tabId} generation={current.generation} deviceScaleFactor={current.deviceScaleFactor}
            windowGeneration={chromeWindow.window_generation} unscaled={liveResize} fitWidth={liveResize ? native.box?.width : undefined} holdKeys={bandNavigation.navigating} displayReady={controller.displayReadinessFor(current.generation, undefined, { windowGeneration: chromeWindow.window_generation, tabId: bandTab.current!.tabId })} onViewport={onBandViewport} onInputError={onBandError} onReply={onBandReply} onInput={bandNavigation.onInput}
            onUnavailable={() => controller.bandFailed(current.generation, chromeWindow.window_generation)} />
        </div> : null}
        <div className={nativeBand ? "kernel-browser-native-page" : "kernel-browser-plain-page"} ref={nativePage} data-window-front={nativeBand && windowFront || undefined}
          onClickCapture={nativeBand ? event => holdWindowClick(event.currentTarget, event.nativeEvent) : undefined}>
          {nativeBand && windowLayer ? <WindowLayer client={controller.bandClient() ?? current.client} tabId={bandTab.current!.tabId} generation={current.generation} deviceScaleFactor={current.deviceScaleFactor}
            windowGeneration={chromeWindow.window_generation} unscaled={liveResize} wanted={windowDemand.wanted} immediate={windowDemand.immediate} displayReady={controller.displayReadinessFor(current.generation, undefined, { windowGeneration: chromeWindow.window_generation, tabId: bandTab.current!.tabId })} onPainted={setWindowPainted} /> : null}
          {pages}
          {leaving ? <div className="kernel-browser-tab-loading" role="progressbar" aria-label={`Loading ${tabLabel(incoming!.tab)}`} aria-busy="true"><span className="kernel-browser-tab-loading-bar" /><span className="kernel-browser-tab-loading-spinner" /></div>
            : !phone && !nativeBand && headerNavigation.navigating && current ? <div className="kernel-browser-tab-loading" role="progressbar" aria-label={`Loading ${tabLabel(current.tab)}`} aria-busy="true"><span className="kernel-browser-tab-loading-bar" /></div> : null}
        </div>
        {nativeBand && native.box && popups?.length && supportsBrowserChromePopups(current.client.localDaemonProtocolVersion) ?
          <ChromePopups client={controller.bandClient() ?? current.client} tabId={bandTab.current!.tabId} generation={current.generation} deviceScaleFactor={current.deviceScaleFactor}
            windowGeneration={chromeWindow.window_generation} popups={popups} scale={liveResize ? 1 : native.box.width / pageSize.width} displayReady={controller.displayReadinessFor(current.generation, undefined, { windowGeneration: chromeWindow.window_generation, tabId: bandTab.current!.tabId })} onInputError={onBandError} onReply={onBandReply} /> : null}
      </div>
      {opening && !layers.length ? <NewestPicture kernelId={resolvedKernel || undefined} roomId={roomId} paneSize={pageArea.size}>{<BrowserPagePlaceholder role="status">Loading page…</BrowserPagePlaceholder>}</NewestPicture> : null}
      {keychainEmpty ? <BrowserPagePlaceholder role="status">{controller.keychainWaiting}</BrowserPagePlaceholder> : null}
      {!current && !opening && !keychainEmpty && !layers.length ? <BrowserPagePlaceholder className="kernel-browser-empty">
        {emptyFailed
          ? <div className="kernel-browser-empty-failed" role="alert">
              <p className="kernel-browser-empty-message">{emptyFailureText}</p>
              <button type="button" className="button-secondary" onClick={() => { setGaveUp(false); setAttempt(count => count + 1); onRetryConnection?.(); void controller.retry() }}>Try again</button>
            </div>
          : <button type="button" className="kernel-browser-new-tab" aria-label="Open a new tab" title="New tab" disabled={connecting || controller.busy || controller.homeOpening} onClick={openNewTab}>+</button>}
      </BrowserPagePlaceholder> : null}
      {pageStopped ? <p className="kernel-browser-notice" role="status">The page view stopped. <button type="button" className="kernel-browser-notice-action" onClick={() => { void controller.retry() }}>Try again</button></p> : null}
      {notice ? <p className="kernel-browser-notice" role={!embedded && !pageStopped && !restarting && !keychainStatus && failure && !isMacosKeychainNotice(notice) ? "alert" : "status"}>{notice}</p> : null}

    </div>
  </section>{open && controller.dialogs[0] ? <BrowserDialog key={JSON.stringify([controller.dialogs[0].tab_id, controller.dialogs[0].generation, controller.dialogs[0].document_id, controller.dialogs[0].dialog_id])} dialog={controller.dialogs[0]} controller={controller} viewport={pageArea.element} /> : null}</>
}

type Area = { left: number; top: number; width: number; height: number }
/** The kernel Chrome window as one box: its band above its page, at one scale, top-aligned
 * in the page area, so the native strip spans exactly the page below it. The band height is
 * Chrome's (87 CSS px at the kernel's scale) until the first band frame reports it. */
export function nativeWindowBox(area: { width: number; height: number } | null, band: BrowserViewport | null, page: BrowserViewport = browserMirrorViewport, liveResize=false): { box: Area; band: number } | null {
  if (!area || area.width <= 0 || area.height <= 0) return null
  if(liveResize){
    // BH: the shown page fills the area's width (a page bounded below it is scaled up to it; panes narrower than 320 px stay inside the area and scale the 320 px floor down to fit).
    const width=Math.max(1,Math.floor(area.width/2)*2)
    return {box:{left:Math.max(0,Math.floor((area.width-width)/2)),top:0,width,height:area.height},band:Math.min(band?.height??87,area.height)}
  }
  const bandHeight = band && band.width === page.width ? band.height : 87
  const scale = Math.min(area.width / page.width, area.height / (bandHeight + page.height))
  const width = page.width * scale, height = (bandHeight + page.height) * scale
  return { box: { left: (area.width - width) / 2, top: 0, width, height }, band: bandHeight * scale }
}
/** BROWSER-UX-COLD-OPEN: until the view knows which Tab it shows, this surface paints the last picture it had for its `(kernel, roomId)`; `children` when there is none. */
function NewestPicture({ kernelId, roomId = null, paneSize, children }: { readonly kernelId?: string; readonly roomId?: string | null; readonly paneSize?: PictureSize | null; readonly children: ReactNode }) {
  const [image, setImage] = useState<string | null>(() => kernelId ? newestBrowserPicture(kernelId, paneSize, roomId) : null)
  const marker = useCallback((element: HTMLElement | null) => {
    const kernel = kernelId || element?.closest<HTMLElement>("[data-room-window]")?.dataset.roomKernelId || element?.closest<HTMLElement>("[data-browser-window]")?.dataset.browserKernel
    setImage(kernel ? newestBrowserPicture(kernel, paneSize, roomId) : null)
  }, [kernelId, roomId, paneSize?.width, paneSize?.height])
  useEffect(() => {
    if (kernelId) setImage(newestBrowserPicture(kernelId, paneSize, roomId))
  }, [kernelId, roomId, paneSize?.width, paneSize?.height])
  return <><i hidden ref={marker} />{image ? <img className="kernel-browser-page-picture" alt="" draggable={false} src={image} ref={element => { if (element) excludeCaptureNode(element) }} /> : children}</>
}
function useElementSize(): { ref: (element: HTMLDivElement | null) => void; element: HTMLDivElement | null; size: { width: number; height: number } | null } {
  const [element, setElement] = useState<HTMLDivElement | null>(null)
  const [size, setSize] = useState<{ width: number; height: number } | null>(null)
  const observer = useRef<ResizeObserver | null>(null)
  const ref = useCallback((node: HTMLDivElement | null) => {
    setElement(previous => previous === node ? previous : node)
    observer.current?.disconnect(); observer.current = null
    if (!node || typeof ResizeObserver === "undefined") return
    observer.current = new ResizeObserver(([entry]) => { const { width, height } = entry!.contentRect; setSize(previous => previous?.width === width && previous.height === height ? previous : { width, height }) })
    observer.current.observe(node)
  }, [])
  return { ref, element, size }
}
/** the main content area can extend past the viewport (e.g. 150% zoom); the browser
 * window stays inside the viewport so its session controls and Close remain reachable. */
export function visibleArea(box: Area, viewport: { width: number; height: number }): Area {
  return { left: box.left, top: box.top, width: Math.max(0, Math.min(box.width, viewport.width - box.left)), height: Math.max(0, Math.min(box.height, viewport.height - box.top)) }
}
/** The visible main content area's box, followed across resizes and route changes. */
function useMainArea(open: boolean): Area | null {
  const [area, setArea] = useState<Area | null>(null)
  // Measured before the first paint: the window never flashes over the rail and side panel.
  useLayoutEffect(() => {
    if (!open || typeof document === "undefined") return
    let observed: Element | null = null
    const observer = new ResizeObserver(() => measure())
    const measure = () => {
      const main = [...document.querySelectorAll(".terminal-main, .workflow-stage, .view-stage")].find(element => element.getClientRects().length > 0) ?? null
      if (main !== observed) { if (observed) observer.unobserve(observed); observed = main; if (main) observer.observe(main) }
      const rect = main?.getBoundingClientRect(), box = rect && visibleArea(rect, { width: innerWidth, height: innerHeight })
      setArea(previous => !box ? null : previous && previous.left === box.left && previous.top === box.top && previous.width === box.width && previous.height === box.height ? previous : box)
    }
    let timer: ReturnType<typeof setInterval> | undefined
    const stop = () => { if (timer !== undefined) { clearInterval(timer); timer = undefined } }
    const start = () => { if (timer === undefined && !document.hidden) timer = setInterval(measure, 500) }
    const onVisibility = () => { if (document.hidden) stop(); else { measure(); start() } }
    measure(); start(); addEventListener("resize", measure); document.addEventListener("visibilitychange", onVisibility)
    return () => { stop(); removeEventListener("resize", measure); document.removeEventListener("visibilitychange", onVisibility); observer.disconnect() }
  }, [open])
  return area
}

export function mountKernelBrowserModal(deps: ConstructorParameters<typeof KernelBrowserController>[0]): { open(): void; show(tabId: string, generation: number): Promise<void> } | undefined {
  if (!multidomainEnabled()) return
  const element = document.createElement("div")
  document.body.append(element)
  const root = createRoot(element), controller = new KernelBrowserController(deps)
  const render = (open: boolean) => {
    setKernelBrowserVisible(open)
    root.render(<KernelBrowserModal controller={controller} open={open} onClose={() => render(false)} />)
  }
  render(false)
  bindBrowserNavigation(() => render(false))
  // an App opens as one more Tab of this browser.
  return { open: () => render(true), show: async (tabId, generation) => { render(true); await controller.show(tabId, generation) } }
}
