// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { osViewCacheMarkup } from "./os-view-cache-markup.js"
import { osBrowserPreview } from "./os-browser-preview.js"
import { hideCachedStatus } from "./os-view-cache-status.js"
import { isCachedChromeKind, isCachedViewKind, type CachedViewKind } from "./os-view-cache-window.js"
import { shellStateStorageName } from "@chariox/terminal-os-model"
import { lastBrowserPicture, rememberBrowserPicture } from "../kernel-browser/last-picture.js"
// inert first paint; cached pixels never enter a kernel observation.
import { browserCachePrincipal, lastBrowserCachePrincipal } from "../terminal/browser-cache-principal.js"
import { terminalViewCacheEpoch, terminalViewStorageEpoch, terminalViewCacheInvalidatedEvent } from "../terminal/terminal-view-cache-store.js"
import { copySlices, inertTerminalViewHtml, type CopyYield } from "../terminal/terminal-view-cache-html.js"
import { pageRuntimeState } from "@chariox/kernel-transport/page-runtime-state"
import { visibleScreenshotSurfaces } from "../screenshot/registry.js"
import { preloadShellFonts, shellFontFaces } from "../terminal-os/fonts.js"
import { discardEarlyPromptTyping, startEarlyPromptTyping } from "./early-prompt-typing.js"

const storageKey = "chariox.os.painted-view.v1"
const limit = 2 * 1024 * 1024

/** The window and tab a Room's view was shown in. */
type Place = { readonly windowId: string | null; readonly tabId: string | null }
type Rect = { x: number; y: number; width: number; height: number }
/** `frame`: where the window the view was in stood. */
type Preview = { html: string; rect: Rect; frame?: Rect | null } & (
  | { kind: "agent"; kernel: string; room: string; agent: string } & Place
  | { kind: "room"; kernel: string; room: string } & Place
  | { kind: "browser"; kernel: string; room: string; part: "page" | "chrome"; documentId: string } & Place
  | { kind: "workflow"; kernel: string; room: string; workflow: string } & Place
  | { kind: CachedViewKind; window: string | null }
)
type PagePreview = { principal: string; epoch: string; path: string; shell: string | null; width: number; height: number; recipient?: string | null; panes: Preview[] }
const state = pageRuntimeState("os-view-first-paint", () => ({ overlays: new Map<Preview, HTMLElement>(), started: false }))
const invalidate = () => { discardEarlyPromptTyping(document); forget(); try { window.sessionStorage.removeItem(storageKey) } catch { /* storage may be disabled in private contexts */ } }
/** A pane read back from storage is trusted only when every field the paint reads is there. */
const isRect = (r: Rect | null | undefined): boolean => !!r && [r.x, r.y, r.width, r.height].every(value => typeof value === "number" && Number.isFinite(value)) && r.width > 0 && r.height > 0
const wellFormed = (p: Preview): boolean => !!p && typeof p.html === "string" && isRect(p.rect) && (p.frame == null || isRect(p.frame))
  && ("window" in p ? isCachedViewKind(p.kind) && (typeof p.window === "string" || p.window === null)
    : typeof p.kernel === "string" && typeof p.room === "string" && (typeof p.windowId === "string" || p.windowId === null) && (typeof p.tabId === "string" || p.tabId === null) && (p.kind === "room" || p.kind === "agent" && typeof p.agent === "string" || p.kind === "browser" && (p.part === "page" || p.part === "chrome") && typeof p.documentId === "string" || p.kind === "workflow" && typeof p.workflow === "string"))
const syncPresence = () => document.documentElement.toggleAttribute("data-os-view-cached", state.overlays.size > 0)
const forget = () => { for (const overlay of state.overlays.values()) overlay.remove(); state.overlays.clear(); syncPresence() }
const shell = (principal: string) => { try { const key = `${shellStateStorageName}:${encodeURIComponent(principal)}`; return window.sessionStorage.getItem(key) ?? window.localStorage.getItem(key) } catch { return null } }
const path = () => window.location.pathname + window.location.search
const visible = (e: Element) => { const r = e.getBoundingClientRect(); return r.width > 0 && r.height > 0 && getComputedStyle(e).visibility !== "hidden" && !e.closest("[inert], [data-under-sheet]") }
/** The Room a view belongs to: its Room window, or the Browser window that shows the Room's browser. */
const identity = (e: Element) => {
  const room = e.closest<HTMLElement>("[data-room-window]"), browser = e.closest<HTMLElement>("[data-browser-room], [data-browser-owner]")
  return room ? { kernel: room.dataset.roomKernelId!, room: room.dataset.roomWindow! } : browser ? { kernel: browser.dataset.browserKernel!, room: browser.dataset.browserRoom ?? `owner:${browser.dataset.browserOwner!}` } : null
}
const tabPlaces = "[data-tab-panel], [data-tab-subwindow]"
const tabOf = (e: Element | null | undefined) => { const tab = e?.closest<HTMLElement>(tabPlaces); return tab?.dataset.tabPanel ?? tab?.dataset.tabSubwindow ?? null }
const placeOf = (e: Element): Place => ({ windowId: e.closest<HTMLElement>("[data-window-id]")?.dataset.windowId ?? null, tabId: tabOf(e) })
const rectOf = (e: Element): Rect => { const { x, y, width, height } = e.getBoundingClientRect(); return { x, y, width, height } }
/** Where a view and its window stand. */
const standing = (e: Element) => { const frame = e.closest("[data-window-id]"); return { rect: rectOf(e), frame: frame && rectOf(frame) } }
const frameOf = (windowId: string | null) => windowId === null ? null : document.querySelector<HTMLElement>(`[data-window-id="${CSS.escape(windowId)}"]`)
const shellDrawn = () => { for (const root of document.querySelectorAll("[data-terminal-os]")) if (visible(root)) return true; return false }
/** The drawn shell no longer shows the window or tab a view was in: it was closed, or put behind another. The shell draws with every open
 * window's frame, so a Room that is only slow to load still has its place. */
const placeGone = ({ windowId, tabId }: Place): boolean => {
  if (!shellDrawn()) return false
  const frame = frameOf(windowId)
  if (!frame || !visible(frame)) return true
  if (tabId === null) return false
  for (const tab of frame.querySelectorAll<HTMLElement>(tabPlaces)) if (tabOf(tab) === tabId) return !visible(tab)
  return true
}
// The copy starts at the last scroll position. Draw the live file rows at that position before exposing them.
function restoreFilesScroll(overlay: HTMLElement, live: HTMLElement): void {
  const scrollers = ["files-columns", "files-column", "files-list", "files-icons", "files-tree-pane"]
  for (const saved of overlay.querySelectorAll<HTMLElement>("[data-cached-scroll]")) {
    const kind = scrollers.find(kind => saved.classList.contains(kind))
    if (!kind) continue
    const label = saved.getAttribute("aria-label")
    const target = [...live.querySelectorAll<HTMLElement>(`.${kind}`)].find(candidate => candidate.getAttribute("aria-label") === label)
    if (!target) continue
    const [top, left] = saved.dataset.cachedScroll!.split(" ").map(Number)
    target.scrollTop = top!
    target.scrollLeft = left!
  }
}
const roomViews = '[data-room-window], [data-browser-room], [data-browser-owner]'
const hostsOf = (pane: { kernel: string; room: string }, selector: string): HTMLElement[] => {
  const matched: HTMLElement[] = []
  const candidates = document.querySelectorAll<HTMLElement>(selector)
  for (let i = 0; i < candidates.length; i++) {
    const e = candidates[i]!
    if ((e.dataset.roomWindow ?? e.dataset.browserRoom ?? (e.dataset.browserOwner ? `owner:${e.dataset.browserOwner}` : undefined)) === pane.room && (e.dataset.roomKernelId ?? e.dataset.browserKernel) === pane.kernel) {
      matched.push(e)
    }
  }
  return matched
}

export function startOsViewFirstPaint(): void {
  if (state.started || window.location.pathname !== "/terminal") return
  state.started = true
  window.addEventListener(terminalViewCacheInvalidatedEvent, invalidate)
  window.addEventListener("storage", e => { if (e.key === "chariox.terminal-view-cache-epoch" || e.key === "chariox.browser-cache-principal-v1") invalidate() })
  const principal = lastBrowserCachePrincipal()
  let preview: PagePreview | null = null
  try {
    const raw = window.sessionStorage.getItem(storageKey)
    if (raw && raw.length <= limit) {
      const parsed = JSON.parse(raw) as PagePreview
      if (parsed && parsed.principal === principal && parsed.epoch === terminalViewStorageEpoch() && parsed.path === path() && parsed.shell === shell(parsed.principal)
        && parsed.width === window.innerWidth && parsed.height === window.innerHeight && Array.isArray(parsed.panes) && parsed.panes.length <= 24
        && parsed.panes.every(wellFormed)) {
        preview = parsed
      }
    }
  } catch { preview = null }
  startEarlyPromptTyping(document, {
    expectedPrincipal: principal,
    expectedRecipient: typeof preview?.recipient === "string" && preview.recipient.length > 0 ? preview.recipient : null,
  })
  if (!preview) return
  // The copy keeps its text's font-family and widths, but the shell's faces come with its sheets: without them here, its first frames
  // lay the text out in a fallback font and cut labels short ("Fil…") until the live view replaces it.
  const faces = document.createElement("style")
  faces.textContent = shellFontFaces
  document.head.append(faces)
  preloadShellFonts(document)
  const paint = () => {
    if (preview.epoch !== terminalViewStorageEpoch() || preview.principal !== lastBrowserCachePrincipal() || preview.shell !== shell(preview.principal)) return
    for (const pane of preview.panes) {
      const overlay = document.createElement("div")
      overlay.dataset.osCachedView = pane.kind === "agent" ? pane.agent : pane.kind === "room" ? "room" : pane.kind === "workflow" ? "workflow" : "window" in pane ? pane.kind : pane.part === "chrome" ? "browser-chrome" : "browser"
      if (pane.kind === "workflow" && pane.windowId !== null) overlay.dataset.osCachedWindow = pane.windowId
      overlay.inert = true
      Object.assign(overlay.style, { position: "fixed", zIndex: "30", pointerEvents: "none", overflow: "hidden", background: "var(--skin-page, var(--page))", left: `${pane.rect.x}px`, top: `${pane.rect.y}px`, width: `${pane.rect.width}px`, height: `${pane.rect.height}px` })
      overlay.append(inertTerminalViewHtml(document, pane.html, true))
      hideCachedStatus(overlay)
      document.body.append(overlay)
      for (const scroller of overlay.querySelectorAll<HTMLElement>("[data-cached-scroll]")) { const [top, left] = scroller.dataset.cachedScroll!.split(" ").map(Number); scroller.scrollTop = top!; scroller.scrollLeft = left! }
      state.overlays.set(pane, overlay)
    }
    syncPresence()
  }
  if (document.body) paint()
  else { const observer = new MutationObserver(() => { if (document.body) { observer.disconnect(); paint() } }); observer.observe(document.documentElement, { childList: true }) }
}

/** Markdown in the view still shows as text until the markdown library loads (terminal-os/markdown-library-chunk.ts). */
const markdownPending = (view: Element) => view.querySelector("[data-markdown-pending]") !== null

/** A visible Room pane is running a turn. */
export const viewWorking = (document: Document): boolean => document.querySelector('[data-room-phase="ready"] [data-room-pane] .ap-turn[aria-busy="true"]') !== null

/**
 * The cached view of a Browser page costs a 110 KB screenshot over the link. A person clicking or typing repaints the page
 * every second or two, and each screenshot made the next answer wait behind it (a click answered in 450 ms instead of 140 ms),
 * so a page is copied only once nothing has painted for this long.
 */
export const browserPreviewQuietMs = 3_000

/** What keeps a Browser page from being quiet: its paints, and its navigations (a page copied while a navigation is in flight holds
 * the kernel's display requests behind its screenshot, so the new page's preview waits for it). */
export const browserActivityEvents = ["chariox:browser-painted", "chariox:browser-navigated"] as const

/** Runs `run` once `quietMs` have passed since the last of `events` on `target`; returns what stops the wait. */
export function whenQuiet(target: EventTarget, events: string | readonly string[], quietMs: number, run: () => void): () => void {
  let timer: ReturnType<typeof setTimeout> | undefined
  const names = typeof events === "string" ? [events] : events
  const onEvent = () => {
    if (timer) clearTimeout(timer)
    timer = setTimeout(() => { timer = undefined; run() }, quietMs)
  }
  for (const name of names) target.addEventListener(name, onEvent)
  return () => { for (const name of names) target.removeEventListener(name, onEvent); if (timer) clearTimeout(timer); timer = undefined }
}

export function startOsViewCache(document: Document): void {
  let owner = lastBrowserCachePrincipal()
  const epoch = terminalViewCacheEpoch()
  const valid = () => { owner ??= lastBrowserCachePrincipal(); return owner !== null && owner === browserCachePrincipal() && epoch === terminalViewCacheEpoch() }
  let timer: ReturnType<typeof setTimeout> | undefined, saving = false
  /** The warm pass under way, which the leaving page's save stops (it waits between slices; the leaving page cannot). */
  let warming: { stopped: boolean } | null = null
  const images = new Map<string, string>()
  /** False from a Browser page's paint or navigation until `browserPreviewQuietMs` pass without another. Saves scheduled before (or by a
   * markup change during) that time reach the capture below too, so the kernel is asked for no screenshot in between: one taken while a
   * navigation is in flight holds the tab's display requests, and the new page's preview waits behind it. */
  let browserQuiet = true
  // A private cached view is not an observation surface for Notes or model-bound captures.
  void import("../screenshot/capture-exclusions.js").then(({ excludeCaptureNode }) => { for (const overlay of state.overlays.values()) excludeCaptureNode(overlay) })
  /** The pictures whose window has stood where it stood when they were taken: until then the shell is still placing it. */
  const placed = new WeakSet<Preview>()
  /** Moves a picture along with its window. False once the window changed size: the picture no longer fits it. */
  const follows = (pane: Preview, overlay: HTMLElement): boolean => {
    const was = pane.frame, frame = was && frameOf("window" in pane ? pane.window : pane.windowId)
    if (!frame || !visible(frame)) return true
    const now = rectOf(frame), x = now.x - was.x, y = now.y - was.y
    const fits = Math.abs(now.width - was.width) < 1 && Math.abs(now.height - was.height) < 1
    if (!placed.has(pane)) { if (fits && Math.abs(x) < 1 && Math.abs(y) < 1) placed.add(pane); return true }
    if (fits) Object.assign(overlay.style, { left: `${pane.rect.x + x}px`, top: `${pane.rect.y + y}px` })
    return fits
  }
  const retire = () => {
    if (!valid()) { forget(); return }
    for (const [pane, overlay] of state.overlays) {
      if (!follows(pane, overlay)) { overlay.remove(); state.overlays.delete(pane); syncPresence(); continue }
      if ("window" in pane) {
        const frame = frameOf(pane.window)
        const live = (frame ?? document).querySelector<HTMLElement>(`[data-cached-window="${pane.kind}"]`)
        // The shell's chrome has no window: it is replaced once it is drawn, and dropped if it is hidden or absent once the shell mounts.
        const gone = pane.window === null
          ? (live !== null ? !visible(live) : [...document.querySelectorAll<HTMLElement>("[data-terminal-os]")].some(visible))
          : frame && visible(frame) && (!live || !visible(live)) || !frame && [...document.querySelectorAll<HTMLElement>("[data-terminal-os]")].some(visible)
        if (gone) {
          overlay.remove(); state.overlays.delete(pane); syncPresence()
        } else if (live?.dataset.cachedWindowReady === "true" && visible(live) && !markdownPending(live)) {
          requestAnimationFrame(() => requestAnimationFrame(() => {
            if (state.overlays.get(pane) !== overlay || !visible(live) || live.dataset.cachedWindowReady !== "true") return
            if (pane.kind === "files") restoreFilesScroll(overlay, live)
            overlay.remove(); state.overlays.delete(pane); syncPresence()
          }))
        }
        continue
      }
      if (placeGone(pane)) { overlay.remove(); state.overlays.delete(pane); syncPresence(); continue }
      if (pane.kind === "workflow") {
        const frame = frameOf(pane.windowId)
        const room = (frame?.matches("[data-room-window]") ? frame : frame?.querySelector<HTMLElement>("[data-room-window]")) ?? hostsOf(pane, "[data-room-window]")[0]
        const roomSettled = room?.dataset.roomPhase !== undefined && room.dataset.roomPhase !== "loading"
        const scope = frame ?? room
        const live = scope?.querySelector<HTMLElement>(`[data-workflow-workbench="${CSS.escape(pane.workflow)}"]`) ?? null
        const replaced = !live && scope?.querySelector<HTMLElement>("[data-workflow-workbench]") !== null
        const gone = (roomSettled && room?.dataset.roomPhase !== "ready")
          || (roomSettled && live !== null && !visible(live))
          || (roomSettled && !live && (replaced || !scope?.querySelector(".workspace-workflow") || scope?.querySelector(".workflow-stage-empty") !== null))
        if (gone) {
          overlay.remove(); state.overlays.delete(pane); syncPresence()
        } else if (roomSettled && live && visible(live) && live.dataset.workflowReady === "true") {
          requestAnimationFrame(() => requestAnimationFrame(() => {
            if (state.overlays.get(pane) !== overlay || !visible(live) || live.dataset.workflowReady !== "true") return
            overlay.remove(); state.overlays.delete(pane); syncPresence()
          }))
        }
        continue
      }
      const room = hostsOf(pane, "[data-room-window]")[0], browsers = hostsOf(pane, roomViews)
      // Once the Room settles (ready, offline, failed or archived), the live view replaces the inert first-paint overlay so offline notices and dots are never covered by stale pixels.
      const roomSettled = room?.dataset.roomPhase !== undefined && room.dataset.roomPhase !== "loading"
      if (roomSettled && pane.kind === "agent" && !room.querySelector(`[data-room-pane="${CSS.escape(pane.agent)}"]`)) { overlay.remove(); state.overlays.delete(pane); syncPresence(); continue }
      const live = pane.kind === "room" ? room : pane.kind === "browser" ? browsers.flatMap(host => [...host.querySelectorAll('[data-paint-mode="mirror"], [data-paint-mode="video"]')]).find(visible) : room?.querySelector(`[data-room-pane="${CSS.escape(pane.agent)}"] .agent-terminal`)
      if (!live || !visible(live) || pane.kind !== "browser" && (!roomSettled || markdownPending(live))) continue
      // React has committed the corresponding live pane; give its compositor a complete frame.
      requestAnimationFrame(() => requestAnimationFrame(() => { overlay.remove(); state.overlays.delete(pane); syncPresence() }))
    }
  }
  const roomsReady = (): boolean => {
    const rooms = document.querySelectorAll<HTMLElement>("[data-room-window]")
    for (let i = 0; i < rooms.length; i++) {
      const room = rooms[i]!
      if (visible(room) && (room.dataset.roomPhase !== "ready" || markdownPending(room))) return false
    }
    return true
  }
  /** Counts the changes of the page's markup: a view copied in slices is dropped when one came between them. */
  let changes = 0
  /** Counts what changes the view apart from its markup: scrolls, typing, resizes and Browser paints. */
  let moves = 0
  /** The part of `moves` that can change any part's copy: the page's own scroll, a resize, a Browser paint. A scroll or typing inside an
   * element changes only the parts it happens in (or that it holds), which drop their copies (moved()). */
  let shifts = 0
  // A moved or resized window changes only its inline geometry and the stored shell, which a copy is valid for.
  const seen = () => `${changes}:${moves}:${path()}:${owner === null ? "" : shell(owner)}`
  /** What the stored view was copied at: a leaving page that has seen nothing since keeps it instead of copying it again. */
  let stored: string | null = null
  /**
   * Each part's last copy, kept until something in it, or an attribute of an element above it, changes. A running turn
   * changes one pane, so a page leaving mid-turn copies that pane again and keeps the copies of the idle ones beside it (each a long walk of style reads).
   */
  let copies = new Map<HTMLElement, { html: string; width: number; height: number; address: string | undefined; shifts: number }>()
  /** The parts being copied, and whether each is still unchanged since its copy began. */
  const copying = new Map<HTMLElement, boolean>()
  const drop = (part: HTMLElement) => {
    copies.delete(part)
    if (copying.has(part)) copying.set(part, false)
  }
  /** A scroll or typing in `target`: the copies of the parts holding it, or held by it, are outdated (review c#778: the busy pane follows
   * its tail at every output, and that outdated the idle parts' copies too). The page's own scroll moves every part. */
  const moved = (target: EventTarget | null) => {
    moves++
    if (!(target instanceof Element) || target === document.documentElement || target === document.body) { shifts++; return }
    for (const part of copies.keys()) if (part.contains(target) || target.contains(part)) drop(part)
    for (const part of copying.keys()) if (part.contains(target) || target.contains(part)) copying.set(part, false)
  }
  /** Toggling a window's focus or a retained tab panel's visibility does not change painted descendant styles (and `copy` re-checks size). */
  const elementTarget = (node: Node): Element | null => node.nodeType === 1 ? node as Element : null
  const onlyFocusClass = (record: MutationRecord) => {
    const target = elementTarget(record.target)
    if (record.attributeName !== "class" || !target?.hasAttribute("data-window-id")) return false
    const strip = (value: string | null) => (value ?? "").split(/\s+/).filter(name => name && name !== "focused").join(" ")
    return strip(record.oldValue) === strip(target.getAttribute("class"))
  }
  const keepsDescendantStyle = (record: MutationRecord) => {
    if (record.type !== "attributes") return false
    const target = elementTarget(record.target)
    return record.attributeName === "hidden"
      || record.attributeName === "inert"
      || record.attributeName === "data-under-sheet"
      || record.attributeName === "aria-hidden"
      || onlyFocusClass(record)
      || (record.attributeName === "data-focused" && Boolean(target?.hasAttribute("data-window-id")))
      || (record.attributeName === "style" && Boolean(target && (target.hasAttribute("data-tab-panel") || target.hasAttribute("data-window-id"))))
  }
  const changed = (records: MutationRecord[]) => {
    for (const part of copies.keys()) if (!part.isConnected) drop(part)
    for (let i = 0; i < records.length; i++) {
      const record = records[i]!
      for (let node: Node | null = record.target; node; node = node.parentNode) drop(node as HTMLElement)
      // An attribute of an ancestor (a theme's colours on the shell's root, a class) changes how every part inside it looks.
      if (record.type === "attributes" && !keepsDescendantStyle(record)) {
        for (const part of copies.keys()) if (record.target.contains(part)) drop(part)
        for (const part of copying.keys()) if (record.target.contains(part)) copying.set(part, false)
      }
    }
  }
  const copy = async (element: HTMLElement, address: string | undefined, yieldNow: CopyYield | undefined, maxBytes?: number): Promise<string | null> => {
    const { width, height } = element.getBoundingClientRect(), at = shifts, kept = copies.get(element)
    if (kept && kept.shifts === at && kept.address === address && kept.width === width && kept.height === height) return kept.html
    copying.set(element, true)
    try {
      const html = await osViewCacheMarkup(element, address, yieldNow, maxBytes)
      if (html !== null && copying.get(element)) copies.set(element, { html, width, height, address, shifts: at })
      return html
    } finally { copying.delete(element) }
  }
  /** A part a running turn is changing: a busy pane, or a view holding one. */
  const busy = (element: Element) => element.closest("[data-room-pane]")?.querySelector('.ap-turn[aria-busy="true"]') != null || element.querySelector('.ap-turn[aria-busy="true"]') != null
  /**
   * `sliced`: copies the panes in slices between which the browser draws; a leaving page copies them at once. `warm` (R1-C): only keeps
   * copies of the parts no turn is changing, for a leaving page to reuse; it copies no busy part and stores nothing.
   */
  const save = async (sliced: boolean, warm = false) => {
    retire()
    // A disconnected Room must not overwrite its complete snapshot with Browser-only pixels.
    if (!valid() || !roomsReady()) return
    // The leaving page's save (unsliced) goes first: a warm pass waiting between slices stops there and leaves it the copies (review c#778).
    if (saving && (sliced || !warming)) return
    if (warming) warming.stopped = true
    saving = true
    const run = warm ? (warming = { stopped: false }) : null
    const began = changes, at = seen(), token = interactionToken
    // A change meanwhile has scheduled the next copy, which takes the panes as they are then.
    // A warm pass stores nothing, so a change elsewhere does not stop it: a part that changes drops its own copy (changed()).
    const yieldNow = sliced ? copySlices(() => (run ? !run.stopped : changes === began) && token === interactionToken && valid()) : undefined
    const stale = () => (run ? run.stopped : changes !== began) || token !== interactionToken
    try {
      const panes: Preview[] = []
      for (const live of document.querySelectorAll<HTMLElement>('[data-cached-window][data-cached-window-ready="true"]')) {
        const kind = live.dataset.cachedWindow
        if (!visible(live) || !isCachedViewKind(kind)) continue
        // Pending interaction cards are deliberately stripped from cached HTML; skip caching a Notification center that shows one so it never paints a half-stripped Inbox.
        if (kind === "notifications" && live.querySelector("[data-interaction-id]")) continue
        // A window is copied with its frame; the chrome is the live root itself (or its enclosing agents panel frame).
        const view = kind === "agents-panel" ? live.closest<HTMLElement>("[data-agents-panel]") ?? live : isCachedChromeKind(kind) ? live : live.closest<HTMLElement>("[data-window-id]")
        if (!view || warm && busy(view)) continue
        const html = await copy(view, undefined, yieldNow, limit)
        if (sliced && stale()) return
        if (html !== null) panes.push({ window: view.dataset.windowId ?? null, kind, html, ...standing(view) })
      }
      for (const output of document.querySelectorAll<HTMLElement>('[data-room-phase="ready"] [data-room-pane] .agent-terminal')) {
        if (!visible(output)) continue
        const id = identity(output), agent = output.closest<HTMLElement>("[data-room-pane]")?.dataset.roomPane
        if (!id || !agent || warm && busy(output)) continue
        const html = await copy(output, undefined, yieldNow)
        if (sliced && stale()) return
        if (html === null) continue
        panes.push({ ...id, ...placeOf(output), kind: "agent", agent, html, ...standing(output) })
      }
      for (const workbench of document.querySelectorAll<HTMLElement>('[data-room-phase="ready"] [data-workflow-workbench][data-workflow-ready="true"]')) {
        if (!visible(workbench)) continue
        const id = identity(workbench), workflow = workbench.dataset.workflowWorkbench
        if (!id || !workflow || warm && busy(workbench)) continue
        const html = await copy(workbench, undefined, yieldNow)
        if (sliced && stale()) return
        if (html === null) continue
        panes.push({ ...id, ...placeOf(workbench), kind: "workflow", workflow, html, ...standing(workbench) })
      }
      const cachedHeaders = new Set<HTMLElement>()
      for (const room of document.querySelectorAll<HTMLElement>('[data-room-phase="ready"]')) {
        const id = identity(room), place = placeOf(room)
        if (!id || !visible(room)) continue
        const frameHeader = room.closest<HTMLElement>("[data-window-id]")?.querySelector<HTMLElement>(":scope > .window-header")
        const header = frameHeader && !cachedHeaders.has(frameHeader) ? (cachedHeaders.add(frameHeader), [frameHeader]) : []
        for (const element of [...header, ...room.querySelectorAll<HTMLElement>(".room-panel, .room-window-footer, .room-view-header, [data-room-pane] .agent-head")]) {
          if (!visible(element) || warm && busy(element)) continue
          const html = await copy(element, undefined, yieldNow)
          if (sliced && stale()) return
          const agent = element.closest<HTMLElement>("[data-room-pane]")?.dataset.roomPane
          if (html !== null) panes.push({ ...id, ...place, ...(agent ? { kind: "agent" as const, agent } : { kind: "room" as const }), html, ...standing(element) })
        }
      }
      // A warm pass ends here: Browser pictures are captured when the view is stored, and a warm pass stores nothing.
      if (warm) return
      // Row 486 (review c#839): a mirrored page with no picture of its document is left out on purpose; it must not keep the
      // rest of the view (agent panes, other windows) from being stored.
      let unpictured = 0
      for (const { element, surface } of visibleScreenshotSurfaces()) {
        if (surface.source.kind !== "kernel_browser" || !surface.client || !visible(element)) continue
        const id = identity(element), documentId = element.getAttribute("data-browser-document")
        if (!id || !documentId) continue
        const address = element.getAttribute("data-browser-url") ?? undefined
        const key = JSON.stringify([id.kernel, surface.source, documentId, address])
        let image = images.get(key)
        const video = element.querySelector("canvas.screenshot-kernel-browser-surface:not([hidden])")
        if (!image || video) {
          // A video surface is read from its canvas, with no kernel request. Any other picture waits for the quiet window: with the Browser's
          // pictures short the view is not stored (the last complete one stays), and the quiet timer's schedule() makes the save that captures.
          if (!browserQuiet && !video) return
          // Row 486: a mirrored page has no new picture (no kernel screenshot): the one this document already has stands.
          const captured = await osBrowserPreview(element, surface, documentId, () => valid() && browserQuiet && JSON.stringify(identity(element)) === JSON.stringify(id))
            ?? lastBrowserPicture({ tab_id: surface.source.tab_id, generation: surface.source.generation, document_id: documentId, url: address ?? "" }, id.kernel)
          if (!captured) { if (element.getAttribute("data-paint-mode") === "mirror") unpictured++; continue }
          image = captured
          images.set(key, image)
          const rect = element.getBoundingClientRect()
          rememberBrowserPicture({ tab_id: surface.source.tab_id, generation: surface.source.generation, document_id: documentId, url: address ?? "" }, image, id.kernel, rect.width > 0 && rect.height > 0 ? { width: rect.width, height: rect.height } : null, id.room ?? null)
          while (images.size > 6) images.delete(images.keys().next().value!)
        }
        const place = placeOf(element)
        panes.push({ ...id, ...place, kind: "browser", part: "page", documentId, html: `<img alt="" src="${image}" style="display:block;width:100%;height:100%">`, ...standing(element) })
        // The cached address and tab strip belong to the same painted document as its pixels.
        const window = element.closest(".kernel-browser-window")
        for (const chrome of window?.querySelectorAll<HTMLElement>(".kernel-browser-toolbar, .kernel-browser-tabstrip") ?? []) {
          if (!visible(chrome)) continue
          const html = await copy(chrome, address, yieldNow)
          if (sliced && stale()) return
          if (html !== null) panes.push({ ...id, ...place, kind: "browser", part: "chrome", documentId, html, ...standing(chrome) })
        }
        for (const band of window?.querySelectorAll<HTMLCanvasElement>("canvas.kernel-browser-band") ?? []) {
          if (!visible(band)) continue
          const image = band.toDataURL("image/jpeg", 0.8)
          panes.push({ ...id, ...place, kind: "browser", part: "chrome", documentId, html: `<img alt="" src="${image}" style="display:block;width:100%;height:100%">`, ...standing(band) })
        }
      }
      // A rejected or pending Browser capture must retain the last complete view.
      let browsers = 0
      const surfaceNodes = document.querySelectorAll<HTMLElement>("[data-room-window] .kernel-browser-layer:not([inert]) .kernel-browser-page-surface, [data-browser-room] .kernel-browser-layer:not([inert]) .kernel-browser-page-surface, [data-browser-owner] .kernel-browser-layer:not([inert]) .kernel-browser-page-surface")
      for (let i = 0; i < surfaceNodes.length; i++) if (visible(surfaceNodes[i]!)) browsers++
      let picturedBrowsers = 0
      for (let i = 0; i < panes.length; i++) {
        const pane = panes[i]!
        if (pane.kind === "browser" && pane.part === "page") picturedBrowsers++
      }
      if (!valid() || state.overlays.size || !roomsReady() || picturedBrowsers + unpictured !== browsers) return
      const recipient = document.querySelector<HTMLElement>("[data-prompt-bar]")?.dataset.composerTarget || null
      const preview: PagePreview = { principal: owner!, epoch: terminalViewStorageEpoch(), path: path(), shell: shell(owner!), width: window.innerWidth, height: window.innerHeight, recipient, panes: panes.slice(0, 24) }
      const raw = JSON.stringify(preview)
      if (raw.length <= limit) { window.sessionStorage.setItem(storageKey, raw); stored = at === seen() ? at : null }
      else { window.sessionStorage.removeItem(storageKey); stored = null }
    } catch { /* Losing a preview must not interrupt the live view. */ }
    finally {
      // A warm pass the leaving page took over from leaves `saving` to that save.
      if (!run?.stopped) saving = false
      if (run && warming === run) warming = null
    }
  }
  // A running turn changes the panes many times a second; a snapshot then would copy every element's styles mid-stream
  // (a long frame each time) only to be outdated at once. The view is saved once the turn settles, and when the page goes; meanwhile
  // only the parts the turn is not changing are kept (a warm pass, below).
  // R1: the visibility reads of retire() run where the browser has already laid the page out, once per frame: a resize observer made in the
  // frame is delivered after its layout and before paint. Run from the mutation callback, they laid out the page React had just built
  // inside the commit's task (12-15 ms of layout per reload). Without ResizeObserver they run in the frame.
  let retiring = false
  const retireInFrame = () => {
    if (retiring || state.overlays.size === 0) return
    retiring = true
    requestAnimationFrame(() => {
      const run = () => { retiring = false; retire() }
      if (typeof ResizeObserver !== "function") { run(); return }
      const late = new ResizeObserver(() => { late.disconnect(); run() })
      late.observe(document.documentElement)
    })
  }
  // R1-C: while a turn runs, the parts it is not changing are still copied in the background, at most every `warmEveryMs`, so a page
  // leaving mid-turn copies only the busy pane (b3: 66-81 ms of copying every part from scratch at each reload during a turn).
  const warmEveryMs = 2_000
  const interactionQuietMs = 2_000
  let warmedAt = -Infinity
  let interactingUntil = 0
  let interactionToken = 0
  const schedule = () => { retireInFrame(); if (!timer) { const delay = Math.max(700, Math.ceil(interactingUntil - performance.now())); timer = setTimeout(() => {
    timer = undefined
    if (performance.now() < interactingUntil) { schedule(); return }
    if (!viewWorking(document)) { void save(true); return }
    if (performance.now() - warmedAt < warmEveryMs) return
    warmedAt = performance.now()
    void save(true, true)
  }, delay) } }
  const onInteract = () => {
    interactingUntil = performance.now() + interactionQuietMs
    interactionToken++
    if (timer) { clearTimeout(timer); timer = undefined; schedule() }
    else if (saving) schedule()
  }
  const interactionEvents = ["pointerdown", "touchstart", "keydown"] as const
  for (const name of interactionEvents) document.addEventListener(name, onInteract, { capture: true, passive: true })
  // Any change marks the part it is in as changed; only these attributes, beside the markup and its text, call for a new copy.
  // A pane whose markdown library failed to load keeps its text and loses only its pending mark: that retires its cached view too.
  const copied = new Set(["data-room-phase", "data-paint-mode", "data-browser-document", "data-browser-url", "data-cached-window-ready", "data-workflow-ready", "data-markdown-pending"])
  const counts = (records: MutationRecord[]): boolean => {
    for (let i = 0; i < records.length; i++) {
      const record = records[i]!
      if (record.type !== "attributes" || copied.has(record.attributeName!)) return true
    }
    return false
  }
  const observer = new MutationObserver(records => { changed(records); retireInFrame(); if (counts(records)) { changes++; schedule() } })
  observer.observe(document.getElementById("app")!, { subtree: true, childList: true, characterData: true, attributes: true, attributeOldValue: true })
  document.addEventListener("scroll", event => { moved(event.target); schedule() }, { capture: true, passive: true })
  document.addEventListener("input", event => { moved(event.target) }, { capture: true, passive: true })
  for (const name of browserActivityEvents) document.addEventListener(name, () => { browserQuiet = false; moves++; shifts++ })
  // Changes to a mirrored document settle before another preview is captured; this is never a display transport.
  const stopPainted = whenQuiet(document, browserActivityEvents, browserPreviewQuietMs, () => { browserQuiet = true; images.clear(); schedule() })
  // Copying the whole view as the page goes delays the next page; the copy made once the view settled is kept when it is current.
  window.addEventListener("pagehide", () => { const records = observer.takeRecords(); changed(records); if (counts(records)) changes++; if (seen() !== stored) void save(false) })
  window.addEventListener("popstate", forget)
  window.addEventListener("resize", () => { moves++; shifts++; forget() })
  window.addEventListener(terminalViewCacheInvalidatedEvent, () => { observer.disconnect(); for (const name of interactionEvents) document.removeEventListener(name, onInteract, true); if (timer) clearTimeout(timer); stopPainted(); images.clear(); stored = null; copies = new Map(); invalidate() })
  schedule()
}

export function retireOsRoomPreview(kernel: string, room: string): void {
  for (const [pane, overlay] of state.overlays) if ("room" in pane && pane.kernel === kernel && pane.room === room) { overlay.remove(); state.overlays.delete(pane); syncPresence() }
}
