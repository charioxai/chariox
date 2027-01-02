// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react"
import { claimFocus } from "./claim-focus.js"
import { useActionFailureNotice } from "./data/data-context.js"
import { reportUiError } from "./ui-error.js"
import type { KernelId, Navigator, RoomAgent, RoomInteraction } from "@chariox/terminal-domain"
import { KernelBrowserController } from "../kernel-browser/controller.js"
import { KernelBrowserModal } from "../kernel-browser/modal.js"
import { attachRemoteBrowserAudio, type RemoteBrowserAudioAttachment } from "../kernel-browser/remote-browser-audio.js"
import { roomAgentLine } from "./room-agent-line.js"
import type { RoomBrowserClient, RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { showListedTab } from "./room-browser-show.js"
import type { ShowRequest } from "./programs/open-program.js"
import { coordinateRoomBrowserHomeOpen, evictAllRoomBrowsers, evictRoomBrowser, holdRoomBrowserLink, parkRoomBrowser, peekParkedRoomBrowser, roomBrowserGiveUpAfter, syncParkedRoomBrowsers, takeParkedRoomBrowser } from "./room-browser-link.js"
export { evictAllRoomBrowsers, evictRoomBrowser, syncParkedRoomBrowsers }
import type { RoomBrowserPage } from "@chariox/terminal-os-model"
import { RoomBoundBrowser } from "./room-bound-browser.js"
import type { BoundRoomBrowserContext } from "@chariox/ui-web-platform/room-browser-bound-host"
import { LoadingMark } from "./loading-mark.js"
import { PERSON_BROWSER_KEY, registerRoomBrowserAudio } from "./browser-audio.js"
import { useScreenBlanked, useScreenLocked } from "./screen-lock-context.js"
import { useCompact } from "./use-compact.js"
import { ActionControl } from "./action-control.js"
import { browserWindowIdOf, setBrowserChromeSnapshot, useBrowserCommands, type BrowserChromeSnapshot, type BrowserCommandEnvelope } from "./ui-actions/browser-commands.js"

// Stable, so the view reports a failure once, not on every render.
const logFailure = (message: string) => reportUiError("room-browser", message)

type Browser = { readonly controller: KernelBrowserController; readonly scope: string; client: RoomBrowserClient | null; readonly fromPark: boolean; disposed?: boolean }

function browserSnapshot(controller: KernelBrowserController | null, element: Element | null, kernelId: KernelId, roomId: string | null, hasCardPage: boolean): BrowserChromeSnapshot {
  const visible = controller ? controller.tabs.filter(tab => !controller.closing.has(tab.tab_id)) : []
  const current = controller?.current ?? null
  return {
    windowId: browserWindowIdOf(element),
    kernelId,
    roomId,
    mode: "room",
    hasCardPage,
    activeTabId: current?.tab.tab_id ?? null,
    url: current?.tab.url ?? null,
    canGoBack: current?.tab.can_go_back ?? null,
    canGoForward: current?.tab.can_go_forward ?? null,
    tabs: visible.map(tab => ({
      id: tab.tab_id,
      url: tab.url,
      title: tab.title,
      active: current?.tab.tab_id === tab.tab_id,
      readOnly: false,
      canGoBack: tab.can_go_back ?? null,
      canGoForward: tab.can_go_forward ?? null,
      ...(tab.opened_by ? { openedBy: { id: tab.opened_by.actor_id, kind: tab.opened_by.kind, label: tab.opened_by.display_label } } : {}),
    })),
  }
}

function handleBrowserCommand(controller: KernelBrowserController | null, envelope: BrowserCommandEnvelope, hasCardPage: boolean, onSwitchView?: (mode: "room" | "card") => void): void {
  const { command } = envelope
  if (command.kind === "view") {
    envelope.handled = true
    if (command.mode === "card") {
      if (!hasCardPage || !onSwitchView) {
        envelope.code = "no_card_page"
        envelope.message = "No interaction card page is attached to this Room Browser."
        return
      }
      onSwitchView("card")
      envelope.detail = { mode: "card" }
      return
    }
    onSwitchView?.("room")
    envelope.detail = { mode: "room" }
    return
  }
  if (!controller) {
    envelope.handled = true
    envelope.code = "browser_connecting"
    envelope.message = "The Browser is still connecting to the kernel; try again in a moment."
    return
  }
  const visibleTabs = () => controller.tabs.filter(tab => !controller.closing.has(tab.tab_id))
  const resolveTab = (tabId?: string, index?: number) => {
    const visible = visibleTabs()
    if (tabId !== undefined) return visible.find(tab => tab.tab_id === tabId)
    if (index !== undefined) return visible[index]
    return undefined
  }
  envelope.handled = true
  // While a tab is opening or closing the controller ignores tab changes (the person's buttons are disabled), so an agent's call
  // would be answered for a change that never happened, or land on another tab: refuse it with the reason instead.
  if (controller.busy) {
    envelope.code = "browser_busy"
    envelope.message = "The Browser is still opening or closing a tab; try again in a moment."
    return
  }
  /** Fails the call when the tab the command acted on is not the one shown now: the Browser changed tabs meanwhile. */
  const stillOn = (tabId: string) => {
    if (controller.current?.tab.tab_id === tabId) return true
    envelope.code = "browser_busy"
    envelope.message = "The Browser changed tabs while this ran; check browser state in ui_state and try again."
    return false
  }
  switch (command.kind) {
    case "tabOpen":
      envelope.pending = (async () => {
        const before = new Set(controller.tabs.map(tab => tab.tab_id))
        controller.error = null
        await controller.open(command.url)
        if (controller.error) { envelope.code = "browser_action_failed"; envelope.message = controller.error; return }
        const opened = controller.current?.tab
        if (!opened || before.has(opened.tab_id)) { envelope.code = "browser_busy"; envelope.message = "The Browser did not open a new tab; try again in a moment."; return }
        envelope.detail = { tab_id: opened.tab_id, url: opened.url ?? command.url ?? null }
      })()
      return
    case "tabShow": {
      const tabId = command.tabId
      if (!tabId) { envelope.code = "invalid_input"; envelope.message = "tab_id is required to show a tab in the Browser."; return }
      envelope.pending = (async () => {
        if (!controller.tabs.some(tab => tab.tab_id === tabId)) await controller.refreshWindowAccess(true)
        const tab = controller.tabs.find(candidate => candidate.tab_id === tabId)
        if (!tab) { envelope.code = "tab_not_found"; envelope.message = `No Browser tab "${tabId}" is open on this kernel.`; return }
        await controller.showTab(tabId)
        envelope.detail = { tab_id: tabId, url: controller.current?.tab.url ?? tab.url, title: controller.current?.tab.title ?? tab.title }
      })()
      return
    }
    case "tabFocus": {
      const target = resolveTab(command.tabId, command.index)
      if (!target) {
        envelope.code = "tab_not_found"
        envelope.message = command.tabId !== undefined
          ? `No Browser tab "${command.tabId}" is open.`
          : `No Browser tab at index ${command.index}.`
        return
      }
      controller.selectTab(target.tab_id)
      if (!stillOn(target.tab_id)) return
      envelope.detail = { tab_id: target.tab_id, url: target.url, title: target.title }
      return
    }
    case "tabClose": {
      const target = command.tabId !== undefined || command.index !== undefined
        ? resolveTab(command.tabId, command.index)
        : controller.current?.tab
      if (!target) {
        envelope.code = command.tabId !== undefined || command.index !== undefined ? "tab_not_found" : "no_active_tab"
        envelope.message = command.tabId !== undefined
          ? `No Browser tab "${command.tabId}" is open.`
          : command.index !== undefined
            ? `No Browser tab at index ${command.index}.`
            : "No Browser tab is currently active."
        return
      }
      envelope.pending = (async () => {
        controller.error = null
        await controller.close(target.tab_id)
        if (controller.error) { envelope.code = "browser_close_refused"; envelope.message = controller.error; return }
        if (controller.tabs.some(tab => tab.tab_id === target.tab_id)) { envelope.code = "browser_close_refused"; envelope.message = "The tab is still open; try again in a moment."; return }
        envelope.detail = { closed: target.tab_id, active_tab_id: controller.current?.tab.tab_id ?? null }
      })()
      return
    }
    case "navigate": {
      if (command.tabId !== undefined) {
        const target = resolveTab(command.tabId)
        if (!target) { envelope.code = "tab_not_found"; envelope.message = `No Browser tab "${command.tabId}" is open.`; return }
        if (controller.current?.tab.tab_id !== target.tab_id) controller.selectTab(target.tab_id)
        if (!stillOn(target.tab_id)) return
      }
      const navigated = controller.current?.tab.tab_id ?? null
      envelope.pending = (async () => {
        controller.error = null
        await controller.navigate(command.url)
        if (controller.error) { envelope.code = "browser_navigate_failed"; envelope.message = controller.error; return }
        if (navigated !== null && !stillOn(navigated)) return
        envelope.detail = { tab_id: controller.current?.tab.tab_id ?? null, url: controller.current?.tab.url ?? command.url }
      })()
      return
    }
    case "back":
    case "forward": {
      const view = controller.current
      if (!view) { envelope.code = "no_active_tab"; envelope.message = "No Browser tab is currently active."; return }
      if (command.kind === "back" && view.tab.can_go_back === false) { envelope.code = "cannot_go_back"; envelope.message = "The active Browser tab has no previous page in its history."; return }
      if (command.kind === "forward" && view.tab.can_go_forward === false) { envelope.code = "cannot_go_forward"; envelope.message = "The active Browser tab has no next page in its history."; return }
      envelope.pending = (async () => {
        controller.error = null
        await controller.history(command.kind)
        if (controller.error) { envelope.code = "browser_history_failed"; envelope.message = controller.error; return }
        if (!stillOn(view.tab.tab_id)) return
        envelope.detail = { direction: command.kind, tab_id: controller.current?.tab.tab_id ?? view.tab.tab_id, url: controller.current?.tab.url ?? view.tab.url }
      })()
      return
    }
    case "reload": {
      const view = controller.current
      if (!view) { envelope.code = "no_active_tab"; envelope.message = "No Browser tab is currently active."; return }
      envelope.pending = (async () => {
        controller.error = null
        await controller.reload()
        if (controller.error) { envelope.code = "browser_reload_failed"; envelope.message = controller.error; return }
        if (!stillOn(view.tab.tab_id)) return
        envelope.detail = { tab_id: controller.current?.tab.tab_id ?? view.tab.tab_id, url: controller.current?.tab.url ?? view.tab.url }
      })()
      return
    }
  }
}

/** The Room's Browser view: the kernel's own browser, the one its agents use, filling the view. */
const RoomBrowser = memo(function RoomBrowser(props: Omit<Parameters<typeof KernelRoomBrowser>[0], "hasCardPage" | "onSwitchView"> & {readonly context?:BoundRoomBrowserContext}) {
  const [selection,setSelection]=useState({request:props.selectedTab,card:true})
  const pagesRef = useRef<HTMLDivElement>(null)
  const cardToken = useRef(Symbol("room-browser-card")).current
  const selectedInteractionId=props.selectedTab?.interactionId
  const latest=useMemo(()=>selectedInteractionId ? props.interactions?.find(item=>item.id===selectedInteractionId) : undefined,[props.interactions,selectedInteractionId])
  const bound=latest?.browserRoom && latest.browserRegion ? {binding:latest.browserRoom,region:latest.browserRegion} : props.selectedTab?.roomBrowser
  const card=(selection.request!==props.selectedTab||selection.card)&&!props.showTab
  const switchView = useCallback((mode: "room" | "card") => setSelection({ request: props.selectedTab, card: mode === "card" }), [props.selectedTab])
  useBrowserCommands(pagesRef, envelope => {
    if (envelope.command.kind !== "view") return
    switchView(envelope.command.mode)
    envelope.handled = true
    envelope.detail = { mode: envelope.command.mode }
  })
  useEffect(() => {
    if (!bound || !card) { setBrowserChromeSnapshot(cardToken, null); return }
    setBrowserChromeSnapshot(cardToken, {
      windowId: browserWindowIdOf(pagesRef.current),
      kernelId: props.kernelId,
      roomId: props.roomId,
      mode: "card",
      hasCardPage: true,
      activeTabId: bound.region.tab_id,
      url: bound.region.origin,
      canGoBack: null,
      canGoForward: null,
      tabs: [],
    })
    return () => setBrowserChromeSnapshot(cardToken, null)
  }, [cardToken, bound, card, props.kernelId, props.roomId])
  if(bound) return <div ref={pagesRef} data-room-browser-pages className="room-browser">
    <div className="view-tabs" role="tablist" aria-label="Browser pages">
      <ActionControl action="browser.view"><button type="button" className="view-tab" role="tab" aria-selected={!card} onClick={()=>switchView("room")}>Room browser</button></ActionControl>
      <ActionControl action="browser.view"><button type="button" className="view-tab" role="tab" aria-selected={card} onClick={()=>switchView("card")}>Card page</button></ActionControl>
    </div>
    <div className="room-browser">{card ? props.context ? <RoomBoundBrowser key={JSON.stringify([bound.binding,bound.region.generation,bound.region.document_id])} host={props.host} kernelId={props.kernelId} binding={bound.binding} region={bound.region} focused={props.focused} context={props.context} /> : <LoadingMark /> : <KernelRoomBrowser {...props} selectedTab={null} hasCardPage onSwitchView={switchView} />}</div>
  </div>
  return <KernelRoomBrowser {...props} hasCardPage={false} />
})

export default RoomBrowser

const KernelRoomBrowser = memo(function KernelRoomBrowser({ chooseRoom, selectedTab, interactions = [], host, navigator, kernelId, roomId, ownerScope, agents, focused, visible = true, suspendWhenHidden, showTab, onShown, hasCardPage = false, onSwitchView }: { readonly chooseRoom?: (() => void) | undefined; readonly selectedTab?: RoomBrowserPage | null; readonly interactions?: readonly RoomInteraction[]; readonly showTab?: ShowRequest | null; readonly onShown?: (nonce: number) => void; readonly host: RoomBrowserHost; readonly navigator?: (Pick<Navigator, "watchKernelFeed"> & Partial<Pick<Navigator, "kernels">>) | undefined; readonly kernelId: KernelId; readonly roomId: string | null; readonly ownerScope?: "person"; readonly name: string; readonly agents: readonly Pick<RoomAgent, "id" | "name" | "status">[]; readonly focused: boolean; readonly visible?: boolean; readonly suspendWhenHidden?: boolean; readonly hasCardPage?: boolean; readonly onSwitchView?: (mode: "room" | "card") => void }) {
  const compact = useCompact()
  const screenLocked = useScreenLocked()
  const screenBlanked = useScreenBlanked()
  const [pageVisible, setPageVisible] = useState(() => typeof document === "undefined" ? true : document.visibilityState !== "hidden")
  useEffect(() => {
    if (typeof document === "undefined" || typeof window === "undefined") return
    const sync = () => setPageVisible(document.visibilityState !== "hidden")
    const onHide = () => setPageVisible(false)
    document.addEventListener("visibilitychange", sync)
    window.addEventListener("pagehide", onHide)
    window.addEventListener("pageshow", sync)
    return () => {
      document.removeEventListener("visibilitychange", sync)
      window.removeEventListener("pagehide", onHide)
      window.removeEventListener("pageshow", sync)
    }
  }, [])
  const suspended = Boolean((suspendWhenHidden ?? compact) && (!visible || !pageVisible || screenLocked || screenBlanked))
  const effectiveFocused = focused && !suspended
  const section = useRef<HTMLElement>(null)
  // A Browser that was just opened has the keys, like a new Terminal: the view itself until its mirror is there, then the mirror.
  const opened = useRef(focused)
  useEffect(() => {
    const element = section.current
    if (!opened.current || !element) return
    return claimFocus(() => {
      // Another view was opened or picked while this one was still loading: the keys are theirs now.
      const tile = element.closest(".room-view-surface")
      if (tile && !tile.classList.contains("view-focused")) return false
      const frame = element.querySelector<HTMLIFrameElement>(".kernel-browser-layer:not([inert]) iframe:not([inert])")
      if (frame) { frame.focus({ preventScroll: true }); frame.contentWindow?.focus() } else element.focus({ preventScroll: true })
    }, element)
  }, [])
  useEffect(() => {
    if (!selectedTab?.interactionId || !section.current) return
    const element = section.current
    // The card's closing focus restoration runs before this effect. Keep typing
    // in the browser while its shared page attaches, then hand it to the mirror.
    element.focus({ preventScroll: true })
    const ready = () => {
      const surface = element.querySelector<HTMLElement>(`[data-browser-tab="${CSS.escape(selectedTab.tabId)}"]`)
      const frame = surface?.closest(".kernel-browser-layer:not([inert])")?.querySelector<HTMLIFrameElement>("iframe:not([inert])")
      if (!frame) return false
      frame.focus({ preventScroll: true })
      frame.contentWindow?.focus()
      return true
    }
    const observer = new MutationObserver(() => { if (ready()) observer.disconnect() })
    if (!ready()) observer.observe(element, { childList: true, subtree: true, attributes: true, attributeFilter: ["inert", "data-browser-tab", "class"] })
    return () => observer.disconnect()
  }, [selectedTab?.tabId, selectedTab?.interactionId])
  const parkKey = roomId ?? (ownerScope ? PERSON_BROWSER_KEY : "default")
  const scope = `${kernelId}\0${parkKey}`
  const navigatorRef = useRef(navigator)
  navigatorRef.current = navigator
  const makeFreshBrowser = (): Browser => {
    const entry: Browser = {
      scope,
      client: null,
      fromPark: false,
      controller: new KernelBrowserController({
        client: () => entry.client,
        bindingKey: () => JSON.stringify([kernelId]),
        machineName: () => navigatorRef.current?.kernels?.get?.().byId?.[kernelId]?.name,
        withoutBand: true,
        ...(roomId ? { roomId } : {}),
        ...(ownerScope ? { ownerScope } : {}),
        focused,
        coordinateHomeOpen: run => coordinateRoomBrowserHomeOpen(host, kernelId, parkKey, run),
      }),
    }
    return entry
  }
  const [browser, setBrowser] = useState<Browser>(() => {
    const parked = peekParkedRoomBrowser<KernelBrowserController>(host, kernelId, parkKey)
    return parked ? { controller: parked.controller, scope, client: parked.client, fromPark: true } : makeFreshBrowser()
  })
  const [connected, setConnected] = useState<boolean>(() => browser.client !== null)
  const retryLinkRef = useRef<(() => void) | null>(null)
  const activeBrowser = browser.scope === scope ? browser : null
  const activeController = connected && activeBrowser ? activeBrowser.controller : null
  const chromeToken = useRef(Symbol("room-browser")).current
  useEffect(() => {
    const publish = () => setBrowserChromeSnapshot(chromeToken, browserSnapshot(activeController, section.current, kernelId, roomId, hasCardPage))
    publish()
    const stop = activeController?.subscribe(publish)
    return () => { stop?.(); setBrowserChromeSnapshot(chromeToken, null) }
  }, [chromeToken, activeController, kernelId, roomId, hasCardPage])
  useBrowserCommands(section, envelope => handleBrowserCommand(activeController, envelope, hasCardPage, onSwitchView))
  const [failures, setFailures] = useState(0)
  const onShownRef = useRef(onShown)
  onShownRef.current = onShown
  // "Show tab" from a person card or a kiosk web link (row 1374): show the listed tab or open the URL in a new foreground tab.
  useEffect(() => {
    if (!showTab || !activeController) return
    let live = true
    // A request that was handled is consumed, so a Browser mounted later never replays it over the person's own choice.
    const work = "url" in showTab
      ? activeController.openUrl(showTab.url, () => live)
      : showListedTab(activeController, showTab.tabId, () => live)
    void work.then(() => { if (live) onShownRef.current?.(showTab.nonce) })
    return () => { live = false }
  }, [showTab, activeController])
  const browserRef = useRef(browser)
  browserRef.current = browser
  useEffect(() => {
    const parked = takeParkedRoomBrowser<KernelBrowserController>(host, kernelId, parkKey)
    let entry: Browser
    let held: { close(): void; retryNow?(): void; setOnChange?(onChange: (state: { readonly client: RoomBrowserClient | null; readonly failures: number }) => void): void }
    const disposeBrowser = (target: Browser) => { target.disposed = true; target.controller.dispose() }
    if (parked) {
      entry = browserRef.current.scope === scope && browserRef.current.controller === parked.controller && !browserRef.current.disposed
        ? browserRef.current
        : { controller: parked.controller, scope, client: parked.client, fromPark: true }
      entry.client = parked.client
      if (browserRef.current !== entry && browserRef.current.scope === scope && !browserRef.current.fromPark && !browserRef.current.disposed) {
        disposeBrowser(browserRef.current)
      }
      held = parked.held
      if (held.setOnChange) {
        held.setOnChange(state => {
          if (state.client) entry.client = state.client
          setFailures(state.failures)
        })
      } else {
        setFailures(0)
      }
      setBrowser(entry)
      setConnected(true)
    } else {
      entry = browserRef.current.scope === scope && !browserRef.current.fromPark && !browserRef.current.disposed ? browserRef.current : makeFreshBrowser()
      entry.client = null
      setBrowser(entry)
      setConnected(false)
      held = holdRoomBrowserLink(host, kernelId, state => {
        entry.client = state.client
        setFailures(state.failures)
        if (!state.client) return
        setConnected(true)
        void entry.controller.refreshWindowAccess(true)
      })
    }
    retryLinkRef.current = () => held.retryNow?.()
    // A reload or closed tab ends the pages' streams in the kernel too, best effort: the kernel's idle wait is the safety net.
    // A BFCache pagehide (persisted=true) keeps parking enabled on return.
    const release = (event: PageTransitionEvent) => { if (!event.persisted) { disposeBrowser(entry); evictRoomBrowser(host, kernelId, parkKey) } void entry.controller.closePages() }
    window.addEventListener("pagehide", release)
    return () => {
      retryLinkRef.current = null
      window.removeEventListener("pagehide", release)
      if (entry.client) parkRoomBrowser(host, kernelId, parkKey, { held, controller: entry.controller, client: entry.client })
      else { disposeBrowser(entry); held.close() }
    }
  }, [host, kernelId, roomId, ownerScope])
  useEffect(() => { browser.controller.setFocused(effectiveFocused) }, [browser, effectiveFocused])
  // Row 1264: declared after the parking lifecycle effect so unmount parks (and retains audio ref) BEFORE this cleanup releases its mounted ref.
  useEffect(() => {
    if (!activeController || (roomId === null && !ownerScope)) return
    return registerRoomBrowserAudio(kernelId, parkKey, activeController)
  }, [activeController, kernelId, parkKey, roomId, ownerScope])
  // Row 1347: stream remote browser tab audio over `browser_audio` when viewing a remote machine.
  const audioAttachment = useRef<RemoteBrowserAudioAttachment | null>(null)
  const audioFocused = useRef(effectiveFocused)
  audioFocused.current = effectiveFocused
  useEffect(() => {
    if (!activeController || !navigator || suspended) return
    const attachment = attachRemoteBrowserAudio({
      watchKernelFeed: (id, feed, params, watcher) => navigator.watchKernelFeed(id, feed, params, watcher),
      kernelId,
      controller: activeController,
      focused: audioFocused.current,
    })
    audioAttachment.current = attachment
    const onPageHide = (event: PageTransitionEvent) => { if (!event.persisted) attachment.stop() }
    window.addEventListener("pagehide", onPageHide)
    return () => {
      window.removeEventListener("pagehide", onPageHide)
      if (audioAttachment.current === attachment) audioAttachment.current = null
      attachment.stop()
    }
  }, [activeController, navigator, kernelId, suspended])
  useEffect(() => {
    audioAttachment.current?.setFocused(effectiveFocused)
  }, [effectiveFocused])
  const selectedInteractionId = selectedTab?.interactionId
  const interaction = useMemo(() => selectedInteractionId ? interactions.find(item => item.id === selectedInteractionId)?.browserRegion : undefined, [interactions, selectedInteractionId])
  // A hot reload brings the browser back at a new generation and the kernel binds the same card again to the same Tab: the Tab the
  // person was shown from the card moves with the card's newer binding; it does not keep the generation it was opened at.
  const shownTab = useMemo(() => selectedTab && interaction && interaction.tab_id === selectedTab.tabId && interaction.generation > selectedTab.generation
    ? { ...selectedTab, generation: interaction.generation } : selectedTab, [selectedTab, interaction?.tab_id, interaction?.generation])
  // The card's consent belongs to the card's own tab, whichever tab the full view shows: a popup the card followed returns to it.
  useEffect(() => {
    activeController?.setInteractionInput(interaction && interaction.generation === shownTab?.generation
      ? { tabId: interaction.tab_id, generation: interaction.generation, documentId: interaction.document_id } : null)
  }, [activeController, shownTab?.generation, interaction?.tab_id, interaction?.generation, interaction?.document_id])
  // Only an explicit request to show the card's page selects it: the card's new binding after a reload updates its consent above
  // and leaves a Tab the person selected themselves shown. The request runs with the latest binding generation, also when the card
  // was bound again before the link was ready or the view is opened again after a reload.
  const bindingGeneration = useRef(shownTab?.generation)
  bindingGeneration.current = shownTab?.generation
  useEffect(() => { if (activeController && selectedTab) void activeController.show(selectedTab.tabId, bindingGeneration.current ?? selectedTab.generation) }, [activeController, selectedTab])
  const unreachable = failures >= roomBrowserGiveUpAfter
  // The link retries in the background; an established view keeps what it last showed.
  useEffect(() => { if (unreachable) reportUiError("room-browser.link", "The browser did not answer") }, [unreachable])
  const notifyFailure = useActionFailureNotice()
  const notifyActionFailure = useCallback((message: string) => {
    reportUiError("room-browser", message)
    notifyFailure?.(message)
  }, [notifyFailure])
  // A press or choice the page never got is gone for good, so the person is told (lost typing is drawn on the page); an interruption the view gets over by itself stays in the log.
  const notifyInputLost = useCallback((message: string) => notifyFailure?.(message), [notifyFailure])
  const agentLine = useMemo(() => roomAgentLine(agents), [agents])
  const onRetryConnection = useCallback(() => { retryLinkRef.current?.() }, [])
  return <section tabIndex={-1} data-room-browser className="room-browser" aria-label="Room browser" ref={section}>
    {/* Mount the final Browser chrome from frame 1 (wide and phone) with a single quiet loading sign while the link connects. */}
    {activeBrowser ? <KernelBrowserModal key={scope} kernelId={kernelId} roomId={roomId} chooseRoom={chooseRoom} embedded open connecting={!connected} onRetryConnection={onRetryConnection} suspendSurfaces={suspended} controller={activeBrowser.controller} agentLine={agentLine} onFailure={logFailure} onActionFailure={notifyActionFailure} onInputLost={notifyInputLost} /> : <LoadingMark />}
  </section>
})
