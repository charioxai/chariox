// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { NoteAnchor, NoteBox, NoteWindow } from "@chariox/kernel-client/notes"
import { privateOverlaySelector } from "../screenshot/protection.js"
import { hasOpenNoteBlockingModal, readDomNoteTarget, type DomNoteTarget } from "./dom-selection.js"
import { hasNoteSurfaces, visibleNoteSurfaces, type NativeSelection, type NoteSurface } from "./registry.js"

function sameNoteWindow(a: NoteWindow | undefined, b: NoteWindow | undefined): boolean {
  if (a === b) return true
  if (!a || !b || a.kind !== b.kind) return false
  switch (a.kind) {
    case "kernel_browser":
      return b.kind === "kernel_browser" && a.tab_id === b.tab_id && a.generation === b.generation
    case "room_browser":
      return b.kind === "room_browser" && a.session_id === b.session_id && a.tab_id === b.tab_id
    case "panel":
      return b.kind === "panel" && a.window_id === b.window_id
    case "terminal":
      return b.kind === "terminal" && a.session_id === b.session_id && a.window_id === b.window_id
  }
}

function sameNoteBox(a: NoteBox | null | undefined, b: NoteBox | null | undefined): boolean {
  if (a === b) return true
  if (!a || !b) return false
  return a.x === b.x && a.y === b.y && a.width === b.width && a.height === b.height
}

function sameNoteAnchor(a: NoteAnchor | null | undefined, b: NoteAnchor | null | undefined): boolean {
  if (a === b) return true
  if (!a || !b) return false
  return a.url === b.url && a.document_id === b.document_id && a.hint === b.hint
    && a.quote.exact === b.quote.exact && a.quote.prefix === b.quote.prefix && a.quote.suffix === b.quote.suffix
    && sameNoteWindow(a.window, b.window)
}

function sameNativeSelection(a: NativeSelection, b: NativeSelection): boolean {
  return sameNoteAnchor(a.anchor, b.anchor) && sameNoteBox(a.box_css, b.box_css)
}

/** A target's connection that arrives later is still the same target; another connection is not (row 3404). */
const sameClient = (before: unknown, now: unknown) => before === now || before === null

/** Parent document selections and isolated stream selections share one target.
 * Focus must settle before a DOM receipt or draft can use the selected pane. */
export class NoteSelectionLayer {
  private native: { target: DomNoteTarget; binding: string; client: unknown; scope: string | undefined; session: string | null | undefined } | null = null
  private preferred: Element | null = null
  private epoch = 0
  private pending: { readonly anchor: NoteAnchor; readonly binding: string } | null = null
  private focusFlight: {agentId:string;client:unknown;scope:string|undefined;session:string|null|undefined;promise:Promise<void>} | null = null
  /** Whose input made the marked text. The press itself may bring another window, Room or machine in front, so only the person counts. */
  private interaction: {scope: string | undefined} | null = null
  constructor(private readonly deps: {
    binding(): string; scope?(): string; client?(): unknown; sessionId?(): string | null
    focusAgent?(agentId: string): Promise<void>
    changed(invalidateSelection?: boolean): void
    report?(message: string): void
  }) {}
  hasActiveSelection(): boolean {
    return this.native !== null || this.pending !== null
  }
  surface(): NoteSurface | null {
    if (hasOpenNoteBlockingModal()) { this.native = null; return null }
    const targets = hasNoteSurfaces() ? visibleNoteSurfaces() : [], active = document.activeElement
    // Frame gestures stay inside their document. Parent selectionchange cannot
    // retire a parent target when the user moves into a streamed page.
    const focused = active?.tagName === "IFRAME" ? targets.find(t => t.element.contains(active)) : undefined
    if(focused) {this.native=null;this.preferred=focused.element}
    if (this.pending) return null
    if (this.native && (this.native.binding !== this.deps.binding() || !sameClient(this.native.client, this.deps.client?.())
      || this.native.scope !== this.deps.scope?.() || this.native.session !== this.deps.sessionId?.())) this.native = null
    if (this.native) {
      const element = this.native.target.element
      // A warm Browser keeps its bars mounted while another main view is shown.
      if (!element.isConnected || !element.getClientRects().length || element.closest('[aria-hidden="true"], [inert]')
        || getComputedStyle(element).visibility === "hidden") this.native = null
    }
    if (this.native) return this.native.target.surface
    return (targets.find(t => t.element === this.preferred) ?? targets.at(-1))?.surface ?? null
  }
  private async select() {
    if (!this.interaction || this.interaction.scope !== this.deps.scope?.()) return
    const target = readDomNoteTarget(this.deps.sessionId?.() ?? null)
    if (!target) {
      if (this.native || this.pending) {
        ++this.epoch
        this.native = null
        this.pending = null
        this.deps.changed(true)
      }
      return
    }
    this.surface() // Fence a previously admitted native target before deduplication.
    if (this.native?.target.element === target.element && sameNativeSelection(this.native.target.native, target.native)) return
    const binding = this.deps.binding()
    if (this.pending && this.pending.binding === binding && sameNoteAnchor(this.pending.anchor, target.native.anchor)) return
    const client = this.deps.client?.(), scope = this.deps.scope?.(), sessionId = this.deps.sessionId?.()
    const epoch = ++this.epoch
    this.pending = { anchor: target.native.anchor, binding }
    this.native = null
    this.deps.changed(true)
    try {
      if (target.agentId) {
        let focus = this.focusFlight
        if (!focus || focus.agentId !== target.agentId || focus.client !== client || focus.scope !== scope || focus.session !== sessionId) {
          const promise = this.deps.focusAgent?.(target.agentId) ?? Promise.resolve()
          focus = {agentId:target.agentId,client,scope,session:sessionId,promise}
          this.focusFlight = focus
        }
        try { await focus.promise }
        finally { if (this.focusFlight === focus) this.focusFlight = null }
      }
      if (epoch !== this.epoch || !sameClient(client, this.deps.client?.()) || scope !== this.deps.scope?.()
        || sessionId !== this.deps.sessionId?.()) return
      const current = readDomNoteTarget(this.deps.sessionId?.() ?? null)
      if (!current || !sameNoteAnchor(current.native.anchor, target.native.anchor)) return
      this.native = { target: current, binding: this.deps.binding(), client: this.deps.client?.(), scope, session: sessionId }
      this.preferred = null
    } finally {
      if (epoch === this.epoch) { this.pending = null; this.deps.changed() }
    }
  }
  /** The prompt's target or its connection changed: text that is still marked belongs to the new target. */
  retarget() {
    void this.select().catch(error => this.deps.report?.(error instanceof Error ? error.message : "Note focus failed"))
  }
  mount(composing: () => boolean): () => void {
    const bindInteraction = () => { this.interaction = {scope:this.deps.scope?.()} }
    bindInteraction()
    const gesture = (event: PointerEvent | KeyboardEvent) => {
      if (event.isTrusted && !(event.target as Element)?.closest(privateOverlaySelector)) bindInteraction()
    }
    const select = () => {
      if (!composing()) {
        void this.select().catch(error => this.deps.report?.(error instanceof Error ? error.message : "Note focus failed"))
      }
    }
    const pointer = (event: PointerEvent) => {
      if (!event.isTrusted || (event.target as Element)?.closest(privateOverlaySelector)) return
      const stream = hasNoteSurfaces() ? visibleNoteSurfaces().find(t => t.element.contains(event.target as Node)) : undefined
      if (stream) { ++this.epoch; this.pending = null; this.native = null; this.preferred = stream.element; this.deps.changed() }
      else select()
    }
    document.addEventListener("pointerdown", gesture, { capture: true, passive: true })
    document.addEventListener("keydown", gesture, { capture: true, passive: true })
    document.addEventListener("pointerup", pointer, { capture: true, passive: true })
    document.addEventListener("selectionchange", select)
    return () => {
      ++this.epoch; this.native = null; this.pending = null
      this.interaction = null
      document.removeEventListener("pointerdown", gesture, true)
      document.removeEventListener("keydown", gesture, true)
      document.removeEventListener("pointerup", pointer, true)
      document.removeEventListener("selectionchange", select)
    }
  }
}
