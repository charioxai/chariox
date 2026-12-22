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
import { evictAllRoomBrowsers, evictRoomBrowser, holdRoomBrowserLink, parkRoomBrowser, peekParkedRoomBrowser, roomBrowserGiveUpAfter, syncParkedRoomBrowsers, takeParkedRoomBrowser } from "./room-browser-link.js"
export { evictAllRoomBrowsers, evictRoomBrowser, syncParkedRoomBrowsers }
import type { RoomBrowserPage } from "@chariox/terminal-os-model"
import { RoomBoundBrowser } from "./room-bound-browser.js"
import type { BoundRoomBrowserContext } from "@chariox/ui-web-platform/room-browser-bound-host"
import { LoadingMark } from "./loading-mark.js"
import { PERSON_BROWSER_KEY, registerRoomBrowserAudio } from "./browser-audio.js"
import { useScreenBlanked, useScreenLocked } from "./screen-lock-context.js"
import { useCompact } from "./use-compact.js"

// Stable, so the view reports a failure once, not on every render.
const logFailure = (message: string) => reportUiError("room-browser", message)

type Browser = { readonly controller: KernelBrowserController }

/** The Room's Browser view: the kernel's own browser, the one its agents use, filling the view. */
const RoomBrowser = memo(function RoomBrowser(props: Parameters<typeof KernelRoomBrowser>[0] & {readonly context?:BoundRoomBrowserContext}) {
  const [selection,setSelection]=useState({request:props.selectedTab,card:true})
  const selectedInteractionId=props.selectedTab?.interactionId
  const latest=useMemo(()=>selectedInteractionId ? props.interactions?.find(item=>item.id===selectedInteractionId) : undefined,[props.interactions,selectedInteractionId])
  const bound=latest?.browserRoom && latest.browserRegion ? {binding:latest.browserRoom,region:latest.browserRegion} : props.selectedTab?.roomBrowser
  const card=(selection.request!==props.selectedTab||selection.card)&&!props.showTab
  if(bound) return <div data-room-browser-pages className="room-browser">
    <div className="view-tabs" role="tablist" aria-label="Browser pages">
      <button type="button" className="view-tab" role="tab" aria-selected={!card} onClick={()=>setSelection({request:props.selectedTab,card:false})}>Room browser</button>
      <button type="button" className="view-tab" role="tab" aria-selected={card} onClick={()=>setSelection({request:props.selectedTab,card:true})}>Card page</button>
    </div>
    <div className="room-browser">{card ? props.context ? <RoomBoundBrowser key={JSON.stringify([bound.binding,bound.region.generation,bound.region.document_id])} host={props.host} kernelId={props.kernelId} binding={bound.binding} region={bound.region} focused={props.focused} context={props.context} /> : <LoadingMark /> : <KernelRoomBrowser {...props} selectedTab={null}/>}</div>
  </div>
  return <KernelRoomBrowser {...props} />
})

export default RoomBrowser

const KernelRoomBrowser = memo(function KernelRoomBrowser({ chooseRoom, selectedTab, interactions = [], host, navigator, kernelId, roomId, ownerScope, agents, focused, visible = true, suspendWhenHidden, showTab, onShown }: { readonly chooseRoom?: (() => void) | undefined; readonly selectedTab?: RoomBrowserPage | null; readonly interactions?: readonly RoomInteraction[]; readonly showTab?: ShowRequest | null; readonly onShown?: (nonce: number) => void; readonly host: RoomBrowserHost; readonly navigator?: Pick<Navigator, "watchKernelFeed"> | undefined; readonly kernelId: KernelId; readonly roomId: string | null; readonly ownerScope?: "person"; readonly name: string; readonly agents: readonly Pick<RoomAgent, "id" | "name" | "status">[]; readonly focused: boolean; readonly visible?: boolean; readonly suspendWhenHidden?: boolean }) {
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
  const [browser, setBrowser] = useState<Browser | null>(() => {
    const parked = peekParkedRoomBrowser<KernelBrowserController>(host, kernelId, parkKey)
    return parked ? { controller: parked.controller } : null
  })
  const [failures, setFailures] = useState(0)
  const onShownRef = useRef(onShown)
  onShownRef.current = onShown
  // "Show tab" from a person card or a kiosk web link (row 1374): show the listed tab or open the URL in a new foreground tab.
  useEffect(() => {
    if (!showTab || !browser) return
    let live = true
    // A request that was handled is consumed, so a Browser mounted later never replays it over the person's own choice.
    const work = "url" in showTab
      ? browser.controller.openUrl(showTab.url, () => live)
      : showListedTab(browser.controller, showTab.tabId, () => live)
    void work.then(() => { if (live) onShownRef.current?.(showTab.nonce) })
    return () => { live = false }
  }, [showTab, browser])
  useEffect(() => {
    const parked = takeParkedRoomBrowser<KernelBrowserController>(host, kernelId, parkKey)
    let client: RoomBrowserClient | null = parked?.client ?? null
    let controller: KernelBrowserController | null = parked?.controller ?? null
    const bindingKey = () => JSON.stringify([kernelId])
    let held: { close(): void; setOnChange?(onChange: (state: { readonly client: RoomBrowserClient | null; readonly failures: number }) => void): void }
    if (parked) {
      held = parked.held
      if (held.setOnChange) {
        held.setOnChange(state => {
          if (state.client) client = state.client
          setFailures(state.failures)
        })
      } else {
        setFailures(0)
      }
      setBrowser(previous => previous?.controller === controller ? previous : { controller: controller! })
    } else {
      setBrowser(null)
      // An editable address before the link is ready would lose the submitted navigation.
      held = holdRoomBrowserLink(host, kernelId, state => {
        client = state.client
        setFailures(state.failures)
        if (!client || controller) return
        controller = new KernelBrowserController({
          client: () => client,
          bindingKey,
          withoutBand: true,
          ...(roomId ? { roomId } : {}),
          ...(ownerScope ? { ownerScope } : {}),
          focused,
        })
        setBrowser({ controller })
      })
    }
    // A reload or closed tab ends the pages' streams in the kernel too, best effort: the kernel's idle wait is the safety net.
    // A BFCache pagehide (persisted=true) keeps parking enabled on return.
    const release = (event: PageTransitionEvent) => { if (!event.persisted) evictRoomBrowser(host, kernelId, parkKey); void controller?.closePages() }
    window.addEventListener("pagehide", release)
    return () => {
      window.removeEventListener("pagehide", release)
      if (controller && client) parkRoomBrowser(host, kernelId, parkKey, { held, controller, client })
      else held.close()
    }
  }, [host, kernelId, roomId, ownerScope])
  useEffect(() => { browser?.controller.setFocused(effectiveFocused) }, [browser, effectiveFocused])
  // Row 1264: declared after the parking lifecycle effect so unmount parks (and retains audio ref) BEFORE this cleanup releases its mounted ref.
  useEffect(() => {
    if (!browser || (roomId === null && !ownerScope)) return
    return registerRoomBrowserAudio(kernelId, parkKey, browser.controller)
  }, [browser, kernelId, parkKey, roomId, ownerScope])
  // Row 1347: stream remote browser tab audio over `browser_audio` when viewing a remote machine.
  const audioAttachment = useRef<RemoteBrowserAudioAttachment | null>(null)
  const audioFocused = useRef(effectiveFocused)
  audioFocused.current = effectiveFocused
  useEffect(() => {
    if (!browser || !navigator || suspended) return
    const attachment = attachRemoteBrowserAudio({
      watchKernelFeed: (id, feed, params, watcher) => navigator.watchKernelFeed(id, feed, params, watcher),
      kernelId,
      controller: browser.controller,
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
  }, [browser, navigator, kernelId, suspended])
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
    browser?.controller.setInteractionInput(interaction && interaction.generation === shownTab?.generation
      ? { tabId: interaction.tab_id, generation: interaction.generation, documentId: interaction.document_id } : null)
  }, [browser, shownTab?.generation, interaction?.tab_id, interaction?.generation, interaction?.document_id])
  // Only an explicit request to show the card's page selects it: the card's new binding after a reload updates its consent above
  // and leaves a Tab the person selected themselves shown. The request runs with the latest binding generation, also when the card
  // was bound again before the link was ready or the view is opened again after a reload.
  const bindingGeneration = useRef(shownTab?.generation)
  bindingGeneration.current = shownTab?.generation
  useEffect(() => { if (browser && selectedTab) void browser.controller.show(selectedTab.tabId, bindingGeneration.current ?? selectedTab.generation) }, [browser, selectedTab])
  const unreachable = failures >= roomBrowserGiveUpAfter
  // The link retries in the background; an established view keeps what it last showed.
  useEffect(() => { if (unreachable) reportUiError("room-browser.link", "The browser did not answer") }, [unreachable])
  const notifyFailure = useActionFailureNotice()
  const notifyActionFailure = useCallback((message: string) => {
    reportUiError("room-browser", message)
    notifyFailure?.(message)
  }, [notifyFailure])
  const agentLine = useMemo(() => roomAgentLine(agents), [agents])
  return <section tabIndex={-1} data-room-browser className="room-browser" aria-label="Room browser" ref={section}>
    {/* Until the kernel's browser link is up the window shows the loading mark, never a blank body (docs/CLIENT_DATA_PLANE.md 11.4, W9). */}
    {browser ? <KernelBrowserModal chooseRoom={chooseRoom} embedded open suspendSurfaces={suspended} controller={browser.controller} agentLine={agentLine} onFailure={logFailure} onActionFailure={notifyActionFailure} /> : <LoadingMark />}
  </section>
})
