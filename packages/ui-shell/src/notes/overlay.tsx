// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { overlayParent } from "./overlay-parent.js"
import { excludeCaptureNode } from "../screenshot/capture-exclusions.js"
import { isNoteBlockedGesture, isNoteBlockedTarget, isNoteResizeGesture, isSelectionGesture, type GestureEvent } from "./selection-gesture.js"
import { multidomainEnabled } from "../platform/multidomain-feature.js"
import { memo, useEffect, useLayoutEffect, useReducer, useRef, useState } from "react"
import { createRoot } from "react-dom/client"
import { flushSync } from "react-dom"
import { IconArrowUp, IconMessagePlus } from "@tabler/icons-react"
import { noteOverlayBox } from "@chariox/kernel-client/notes"
import { NoteSelectionLayer } from "./selection-layer.js"
import { NotesController } from "./controller.js"
import { composerPosition } from "./composer-position.js"
import { noteComposer, type NoteComposerRequest } from "./composer-store.js"
import type { PromptNote } from "@chariox/terminal-domain"
import { hasNoteSurfaces, subscribeNoteSelection, subscribeNoteSurfaces, type NoteSurface } from "./registry.js"
import { privateOverlaySelector } from "../screenshot/protection.js"
import type { Rect } from "../screenshot/geometry.js"
import type { UserAppKernelClient } from "../user-app-views/contract.js"

const composerWidth = 340, gap = 8

/** "Leave a note" button just above the current text selection. */
function NoteBubble({ controller, surface, onOpen }: { controller: NotesController; surface: NoteSurface | null; onOpen(anchor: Rect): void }) {
  const selection = controller.selection
  if (!selection || controller.composing || !surface) return null
  // A selection without usable geometry (a form field, a Room tab with its own browser bar) still gets the button, centred near the top.
  const box = selection.box_css && surface.rendered ? noteOverlayBox(selection.box_css, surface.page, surface.rendered) : null
  const width = 128, height = 30
  const left = box ? Math.max(gap, Math.min(innerWidth - width - gap, box.x)) : Math.max(gap, (innerWidth - width) / 2)
  const top = !box ? 72 : box.y - height - gap >= gap ? box.y - height - gap : Math.min(innerHeight - height - gap, box.y + box.height + gap)
  return <button type="button" className="notes-bubble" style={{ left, top }}
    // Keep the page selection: pressing a button must not collapse it first.
    onPointerDown={event => event.preventDefault()}
    onClick={event => onOpen(event.currentTarget.getBoundingClientRect())}>
    <IconMessagePlus aria-hidden="true" size={16} />Leave a note
  </button>
}

function NoteComposer({ request }: { request: NoteComposerRequest }) {
  // A press outside closes the field, and choosing who gets the note is such a press: the words stand here again when it is opened for the same mark.
  // A page may change its title by itself (a counter of messages), so the title is no part of the mark.
  const mark = JSON.stringify([request.quote, { ...request.source, title: undefined }, request.comment])
  const [comment, setComment] = useState(() => noteComposer.unsent.get(mark) ?? request.comment), [error, setError] = useState<string | null>(null), [busy, setBusy] = useState(false)
  const root = useRef<HTMLElement>(null), field = useRef<HTMLTextAreaElement>(null)
  const [position, setPosition] = useState<{ left: number; top: number }>(), [viewport, setViewport] = useState({ width: innerWidth, height: innerHeight })
  // Never wider than the viewport minus both margins (320 px phones, zoomed pages); follows resize and rotation.
  const width = Math.min(composerWidth, viewport.width - 2 * gap)
  useEffect(() => {
    const resized = () => setViewport({ width: innerWidth, height: innerHeight })
    addEventListener("resize", resized)
    return () => removeEventListener("resize", resized)
  }, [])
  useLayoutEffect(() => {
    setPosition(composerPosition(request.anchor, { width, height: root.current?.offsetHeight ?? 220 }, viewport))
  }, [request, width, viewport])
  // Only a visible field takes focus, so focus after the position has been applied.
  const placed = position !== undefined
  useLayoutEffect(() => {
    if (!placed) return
    field.current?.focus({ preventScroll: true })
    field.current?.setSelectionRange(field.current.value.length, field.current.value.length)
  }, [placed])
  useEffect(() => {
    const outside = (event: PointerEvent) => { if (!root.current?.contains(event.target as Node)) noteComposer.close() }
    document.addEventListener("pointerdown", outside, { capture: true, passive: true })
    return () => document.removeEventListener("pointerdown", outside, true)
  }, [])
  const recipient = request.recipient?.()
  const send = async () => {
    if (busy || !comment.trim()) return
    setBusy(true); setError(null)
    try { await request.submit(comment.trim()); noteComposer.unsent.delete(mark); noteComposer.finish() }
    catch (e) { setError(e instanceof Error ? e.message : "Note could not be attached"); setBusy(false) }
  }
  return <section ref={root} className="notes-composer" aria-label="Note" style={{ ...position, width, visibility: position ? "visible" : "hidden" }}
    onKeyDown={event => {
      event.stopPropagation()
      if (event.key === "Escape") { event.preventDefault(); noteComposer.unsent.delete(mark); noteComposer.close() }
      else if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) { event.preventDefault(); void send() }
    }}>
    <blockquote tabIndex={0} aria-label="Selected text">{request.quote}</blockquote>
    {recipient ? <p className="notes-recipient" data-note-recipient="">{recipient}</p> : null}
    <div className="notes-composer-field">
      <textarea ref={field} value={comment} rows={1} wrap="off" maxLength={16384} placeholder="Add a note for the agent" aria-label="Note" disabled={busy}
        onChange={event => { setComment(event.target.value); noteComposer.unsent.set(mark, event.target.value) }} />
      <ToolbarButton className="freeform-send-button notes-send" label="Attach note" title="Attach note (Enter)" disabled={busy || !comment.trim()} onClick={() => void send()}>
        <IconArrowUp aria-hidden="true" />
      </ToolbarButton>
    </div>
    {error ? <p className="notes-error" role="status">{error}</p> : null}
  </section>
}

export const NotesOverlay = memo(function NotesOverlay({ controller, surface, attach, recipient, nobody, binding, shownName, onTarget, report }: { controller: NotesController; surface: () => NoteSurface | null; attach(note: PromptNote): Promise<void>; recipient?(): string | null; nobody?(): boolean; binding?(): string; shownName?(): string | null; onTarget?(listener: () => void): () => void; report?(message: string): void }) {
  const [, refresh] = useReducer(n => n + 1, 0)
  useEffect(() => controller.subscribe(refresh), [controller])
  useEffect(() => noteComposer.subscribe(refresh), [])
  // Who gets the note can change while it is written (a Room is removed, a machine's assistants arrive late). The words belong to the
  // person: they stay until the person sends or closes them, and the line says who gets them now.
  useEffect(() => onTarget?.(refresh), [onTarget])
  const open = async (anchor: Rect) => {
    await controller.compose().catch(error => { const message = error instanceof Error ? error.message : "The selection could not be opened for a note"; console.debug("[chariox:notes] compose failed", message); report?.(message) })
    const frozen = controller.frozen()
    if (!frozen) return
    const openedFor = binding?.()
    const line = () => {
      const said = recipient?.() ?? null
      if (nobody?.()) return said ?? "Nobody can receive this note now. Your words are kept."
      if (said || binding?.() === openedFor) return said
      const name = shownName?.()
      return name ? `This note now goes to ${name}.` : "This note now goes to whoever the prompt shows."
    }
    const request: NoteComposerRequest = { quote: frozen.quote, comment: "", source: frozen.source, recipient: line, anchor,
      submit: async comment => { await attach({ quote: frozen.quote, comment, source: frozen.source }); controller.cancel() },
      cancel: () => controller.cancel() }
    noteComposer.open(request)
  }
  const request = noteComposer.current, target = controller.selection && !controller.composing && !request ? surface() : null
  return <>
    <NoteBubble controller={controller} surface={target} onOpen={anchor => void open(anchor)} />
    {request ? <NoteComposer key={request.quote + request.anchor.x + request.anchor.y + request.comment} request={request} /> : null}
  </>
})

export function mountNotesOverlay(deps: {
  client(): UserAppKernelClient | null; binding(): string
  scope?(): string
  report?(message: string): void
  sessionId?(): string | null
  focusAgent?(agentId: string): Promise<void>
  attach(note: PromptNote): Promise<void>
  preparing?(): boolean
  recipient?(): string | null
  nobody?(): boolean
  shownName?(): string | null
  /** Called whenever the target or its connection changes. */
  onTarget?(listener: () => void): () => void
  /** Where the overlay lives so the page's styling reaches it; the document body when absent. */
  container?(): HTMLElement | null
}): (() => void) | undefined {
  if (!multidomainEnabled()) return
  const element = document.createElement("div"); element.dataset.notesOverlay = "true"; element.className = "notes-overlay"; element.popover = "manual"
  excludeCaptureNode(element)
  let active = true, timer: ReturnType<typeof setTimeout> | undefined
  const selectionLayer = new NoteSelectionLayer({ ...deps, changed: invalidate => { if (!active) return; if (invalidate) controller.clearSelection(); else void controller.refresh() } })
  const surface = () => selectionLayer.surface()
  const controller = new NotesController({ ...deps, surface }), root = createRoot(element)
  const stopSelectionUpdates = subscribeNoteSelection(hasSelection => {
    if (hasSelection === true) {
      wake()
      void controller.refresh().then(ensurePoll)
      return
    }
    if (controller.hasLiveState()) flushSync(() => controller.syncSelection())
  })
  root.render(<NotesOverlay controller={controller} surface={surface} attach={deps.attach} recipient={deps.recipient} nobody={deps.nobody} binding={deps.binding} shownName={deps.shownName} onTarget={deps.onTarget} report={deps.report} />)
  const place = () => {
    const parent = overlayParent(document, deps.container?.() ?? null)
    if (parent instanceof HTMLDialogElement && parent.classList.contains("screenshot-editor")) {
      if (element.matches(":popover-open")) element.hidePopover()
      return
    }
    if (element.parentElement !== parent) parent.append(element)
    if (!element.matches(":popover-open")) element.showPopover()
  }
  // viewer idle: per-frame tracking runs only while a note bubble, composer, or live selection
  // state is active (input, resize, DOM changes, and 1 s after); idle scrolling draws no frames
  // and runs no elementFromPoint() hit-tests.
  let frame = 0, until = 0, framesDirty = true, placeDirty = false
  const hasOverlayWork = () => controller.hasLiveState() || noteComposer.current !== null
  const scheduleWatch = () => { if (active && !frame && !document.hidden) frame = requestAnimationFrame(watch) }
  const wake = () => { if (!hasOverlayWork()) return; until = performance.now() + 1000; scheduleWatch() }
  const wakeFrames = () => { framesDirty = true; scheduleWatch() }
  const onFrameLoad = (event: Event) => { if ((event.target as Element | null)?.localName === "iframe") wakeFrames() }
  const hasMatchingElement = (nodes: NodeList, tag: string): boolean => {
    for (let i = 0; i < nodes.length; i++) {
      const node = nodes[i]!
      if (node.nodeType === 1 && ((node as Element).localName === tag || (node as Element).getElementsByTagName(tag).length > 0)) return true
    }
    return false
  }
  const stopControllerWatch = controller.subscribe(() => { if (controller.hasLiveState()) wake() })
  const stopComposerWatch = noteComposer.subscribe(() => { if (noteComposer.current) wake() })
  // The 1 s refresh runs only while a page that takes notes, or note state of the person, exists.
  const needsTracking = () => hasNoteSurfaces() || hasOverlayWork() || selectionLayer.hasActiveSelection()
  // A new press (also inside the mirrored page) ends a cancelled selection's dismissal: selecting the same text again shows the bubble again.
  const frames = new Map<Document, MutationObserver>(), pressed = (event: Event) => { if (event.isTrusted) controller.forgetDismissal() }
  let frameSelectionTimer: ReturnType<typeof setTimeout> | undefined
  const clearFrameSelectionTimer = () => {
    if (frameSelectionTimer !== undefined) { clearTimeout(frameSelectionTimer); frameSelectionTimer = undefined }
  }
  const selectionCleared = (event: Event) => {
    const doc = event.currentTarget as Document, frame = doc.defaultView?.frameElement
    // An empty local range retires the affordance before the input's round trip; a non-collapsed range
    // (such as touch long-press or handle drags on phone) schedules a settled capture without waiting 1 s.
    // No selected text is read here, and hidden or retired pages cannot affect the visible page's bubble.
    if (!frame?.closest('.kernel-browser-layer:not([inert]):not([data-background])') || frame.closest('[aria-hidden="true"]')) return
    const sel = doc.getSelection()
    if (!sel || sel.isCollapsed) {
      clearFrameSelectionTimer()
      if (sel?.isCollapsed === true) flushSync(() => controller.clearLocalSelection())
      return
    }
    clearFrameSelectionTimer()
    frameSelectionTimer = setTimeout(() => {
      frameSelectionTimer = undefined
      if (!active || !frame.isConnected || !frame.closest('.kernel-browser-layer:not([inert]):not([data-background])') || frame.closest('[aria-hidden="true"]')) return
      const current = doc.getSelection()
      if (!current || current.isCollapsed) return
      controller.setSelecting(false, true)
      void controller.refresh(true).then(ensurePoll)
    }, 120)
  }
  const unhookFrame = (doc: Document) => {
    doc.removeEventListener("selectionchange", selectionCleared, true)
    doc.removeEventListener("pointerdown", pressed, true)
    doc.removeEventListener("pointerdown", pressStart, true)
    doc.removeEventListener("keydown", selectionKeyDown, true)
    for (const type of ["pointerup", "pointercancel", "keyup"]) doc.removeEventListener(type, settled, true)
    doc.removeEventListener("load", onFrameLoad, true)
    frames.get(doc)?.disconnect()
    frames.delete(doc)
  }
  const hookFrames = (root: Document, reachable: Set<Document>) => {
    const iframes = root.getElementsByTagName("iframe")
    for (let index = 0; index < iframes.length; index++) {
      const frame = iframes[index]!
      let doc: Document | null = null
      try { doc = frame.contentDocument } catch { /* cross-origin */ }
      if (!doc || reachable.has(doc)) continue
      reachable.add(doc)
      if (!frames.has(doc)) {
        doc.addEventListener("selectionchange", selectionCleared, true)
        doc.addEventListener("pointerdown", pressed, { capture: true, passive: true })
        doc.addEventListener("load", onFrameLoad, true)
        const watcher = new MutationObserver(records => {
          if (records.some(record => hasMatchingElement(record.addedNodes, "iframe") || (frames.size > 1 && hasMatchingElement(record.removedNodes, "iframe")))) wakeFrames()
          else if (hasOverlayWork()) wake()
        })
        watcher.observe(doc, { childList: true, subtree: true })
        frames.set(doc, watcher)
        // Selection gestures inside the mirrored page end in that document, not in this one.
        doc.addEventListener("pointerdown", pressStart, { capture: true, passive: true })
        doc.addEventListener("keydown", selectionKeyDown, { capture: true, passive: true })
        for (const type of ["pointerup", "pointercancel", "keyup"]) doc.addEventListener(type, settled, { capture: true, passive: true })
      }
      hookFrames(doc, reachable)
    }
  }
  window.addEventListener("pointerdown", pressed, { capture: true, passive: true })
  const watch = () => {
    frame = 0
    const live = hasOverlayWork()
    if (placeDirty || live) { placeDirty = false; place() }
    if (framesDirty) {
      framesDirty = false
      if (frames.size > 0 || document.getElementsByTagName("iframe").length > 0) {
        const reachable = new Set<Document>()
        hookFrames(document, reachable)
        for (const doc of frames.keys()) if (!reachable.has(doc)) unhookFrame(doc)
      }
    }
    if (live) {
      controller.syncTarget()
      if (active && performance.now() < until) frame = requestAnimationFrame(watch)
    }
  }
  const moves = ["resize", "pointermove", "pointerdown", "wheel", "keydown", "scroll"]
  for (const type of moves) window.addEventListener(type, wake, { capture: true, passive: true })
  // A finished drag or shift-arrow selection shows the bubble without waiting for the 1 s poll.
  // A selection gesture whose note cannot open (outdated kernel, lost selection) says why instead of showing nothing.
  let pressedAt: { x: number; y: number; target: EventTarget | null } | null = null, reported = { message: "", at: 0 }
  const settled = (event: Event) => {
    if (!event.isTrusted) return
    const press = pressedAt
    if (event.type === "pointerup" || event.type === "pointercancel") pressedAt = null
    if (isNoteBlockedGesture(event as unknown as GestureEvent, press)) {
      controller.setSelecting(false, false)
      return
    }
    // Events of a mirrored page's own document belong to another realm: test by shape, not instanceof.
    const gesture = isSelectionGesture(event as unknown as GestureEvent, press)
    controller.setSelecting(false, gesture)
    if (isNoteResizeGesture(event as unknown as GestureEvent, press)) return
    if (!gesture && !needsTracking()) return
    // This capture listener runs before the target's own handlers, such as the Room screen sending a drag on release: read after them.
    setTimeout(() => {
      if (!active) return
      void controller.refresh(gesture).then(() => {
        ensurePoll()
        const message = controller.error
        if (!gesture || !active || !message || (message === reported.message && Date.now() - reported.at < 10000)) return
        reported = { message, at: Date.now() }
        deps.report?.(message)
      })
    }, 0)
  }
  const pressStart = (event: PointerEvent) => {
    if (!event.isTrusted) return
    if ((event.target as Element | null)?.closest?.(privateOverlaySelector)) return
    pressedAt = { x: event.clientX, y: event.clientY, target: event.target }
    if (needsTracking() && !isNoteBlockedTarget(event.target)) controller.setSelecting(true)
  }
  const selectionKeyDown = (event: KeyboardEvent) => {
    if (!event.isTrusted || (event.target as Element | null)?.closest?.(privateOverlaySelector) || isNoteBlockedTarget(event.target, true)) return
    const extendsSelection = event.shiftKey && /^(?:Arrow|Home$|End$|Page)/.test(event.key)
    const selectsAll = (event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey && /^a$/i.test(event.key)
    if (extendsSelection || selectsAll) controller.forgetDismissal()
    if (extendsSelection) controller.setSelecting(true)
  }
  window.addEventListener("pointerdown", pressStart, { capture: true, passive: true })
  window.addEventListener("pointerup", settled, { capture: true, passive: true })
  window.addEventListener("pointercancel", settled, { capture: true, passive: true })
  window.addEventListener("keydown", selectionKeyDown, { capture: true, passive: true })
  window.addEventListener("keyup", settled, { capture: true, passive: true })
  place()
  document.addEventListener("load", onFrameLoad, true)
  const observer = new MutationObserver(records => {
    const parent = element.parentElement
    let needsFrames = false
    let needsPlace = !parent || !parent.isConnected || (parent.localName !== "dialog" && parent !== (deps.container?.() ?? document.body))
    for (const record of records) {
      if (record.type === "attributes") { needsPlace = true; continue }
      if (hasMatchingElement(record.addedNodes, "iframe") || hasMatchingElement(record.removedNodes, "iframe")) needsFrames = true
      if (hasMatchingElement(record.addedNodes, "dialog") || hasMatchingElement(record.removedNodes, "dialog")) needsPlace = true
    }
    if (needsFrames) framesDirty = true
    if (needsPlace) placeDirty = true
    if (hasOverlayWork()) wake()
    else if (needsFrames || needsPlace) scheduleWatch()
  })
  observer.observe(document.body, { subtree: true, childList: true, attributes: true, attributeFilter: ["open"] })
  const disposeSelection = selectionLayer.mount(() => controller.composing)
  const stopTargetUpdates = deps.onTarget?.(() => {
    if (!active || controller.composing) return
    selectionLayer.retarget()
    if (needsTracking()) void controller.refresh().then(ensurePoll)
  })
  let polling = false
  const ensurePoll = () => {
    if (!active || document.hidden || polling || timer !== undefined || !needsTracking()) return
    timer = setTimeout(() => void poll(), 1000)
  }
  const poll = async () => {
    timer = undefined
    if (!active || document.hidden || polling || !needsTracking()) return
    polling = true
    try { await controller.refresh() } finally { polling = false }
    ensurePoll()
  }
  const onVisibility = () => {
    if (document.hidden) {
      if (timer !== undefined) { clearTimeout(timer); timer = undefined }
      if (frame) { cancelAnimationFrame(frame); frame = 0 }
      return
    }
    placeDirty = true
    wakeFrames()
    wake()
    ensurePoll()
  }
  document.addEventListener("visibilitychange", onVisibility)
  const stopSurfaceUpdates = subscribeNoteSurfaces(() => { wakeFrames(); ensurePoll() })
  const stopControllerUpdates = controller.subscribe(ensurePoll)
  const stopComposerUpdates = noteComposer.subscribe(ensurePoll)
  if (document.getElementsByTagName("iframe").length > 0) wakeFrames()
  wake()
  void poll()
  return () => {
    active = false; clearFrameSelectionTimer(); cancelAnimationFrame(frame); if (timer) clearTimeout(timer); noteComposer.close(); noteComposer.unsent.clear(); controller.dispose(); observer.disconnect(); document.removeEventListener("load", onFrameLoad, true); document.removeEventListener("visibilitychange", onVisibility)
    for (const type of moves) window.removeEventListener(type, wake, { capture: true })
    window.removeEventListener("pointerdown", pressStart, { capture: true }); window.removeEventListener("pointerup", settled, { capture: true }); window.removeEventListener("pointercancel", settled, { capture: true }); window.removeEventListener("keyup", settled, { capture: true }); window.removeEventListener("keydown", selectionKeyDown, { capture: true })
    window.removeEventListener("pointerdown", pressed, true); for (const doc of frames.keys()) unhookFrame(doc)
    stopControllerWatch(); stopComposerWatch(); stopSurfaceUpdates(); stopControllerUpdates(); stopComposerUpdates(); stopSelectionUpdates(); stopTargetUpdates?.(); disposeSelection(); root.unmount(); element.remove()
  }
}
