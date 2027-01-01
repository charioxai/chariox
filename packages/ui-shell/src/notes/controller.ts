// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { busyRendererFailure } from "../kernel-browser/diagnostics.js"
import { multidomainMinimumProtocol } from "@chariox/kernel-transport/multidomain-protocol"
import { notesRequest, type NoteAnchor, type NoteBox, type NoteResult, type NoteSelection, type NoteWindow } from "@chariox/kernel-client/notes"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import type { NoteSource } from "@chariox/terminal-domain"
import type { NoteSurface } from "./registry.js"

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

export class NotesController {
  selection: NoteSelection | null = null
  error: string | null = null
  composing = false
  private epoch = 0
  private hasBound = false
  private boundBinding = ""
  private boundWindow: NoteWindow | undefined = undefined
  private boundClient: UserAppKernelClient | null = null
  private disposed = false
  private refreshId = 0
  private selectionFlight: Promise<NoteResult> | null = null
  private composePending = false
  private selecting = false
  private locallyCleared = false
  /** A cancelled or sent selection stays hidden until the selection changes. */
  private dismissed: NoteAnchor | null = null
  private listeners = new Set<() => void>()

  constructor(private readonly deps: {
    client(): UserAppKernelClient | null
    /** True while the connection of the prompt's target is still being opened: a page's selection waits for it. */
    preparing?(): boolean
    /** True while nobody can receive a note: no button, and no error either, for somebody may still come (row 3404). */
    nobody?(): boolean
    binding(): string
    surface(): NoteSurface | null
  }) {}

  subscribe(fn: () => void) {
    this.listeners.add(fn)
    return () => { this.listeners.delete(fn) }
  }
  private changed() { for (const fn of this.listeners) fn() }
  /** madeSelection: the finished gesture selected text (a drag, a double click, Shift+arrow), so the old range its press collapsed was not a clear. */
  setSelecting(selecting: boolean, madeSelection = false) {
    if (selecting || madeSelection) this.locallyCleared = false
    if (this.selecting === selecting) return
    this.selecting = selecting
    if (selecting && !this.composing && !this.composePending) {
      ++this.refreshId
      this.selection = null
      this.changed()
    }
  }
  private context() {
    const destinationClient = this.deps.client(), surface = this.deps.surface()
    const client = surface?.client ?? destinationClient
    const binding = this.deps.binding()
    const window = surface?.window
    // Text of this page is read here, not by a machine: a target without a connection (yet) does not take the button away,
    // and the connection arriving later is not another target (row 3404).
    const local = Boolean(surface?.selection)
    if (local && this.hasBound && this.boundClient === null) this.boundClient = client
    if (!this.hasBound || binding !== this.boundBinding || !sameNoteWindow(window, this.boundWindow) || client !== this.boundClient) {
      ++this.epoch
      ++this.refreshId
      this.selectionFlight = null
      this.hasBound = true
      this.boundBinding = binding
      this.boundWindow = window ? { ...window } : undefined
      this.boundClient = client
      this.locallyCleared = false
      this.selection = null
      this.composing = false
      this.composePending = false
      this.dismissed = null
      this.changed()
    }
    if (this.disposed || !surface || (!client && !local)) throw new Error("Select a connected note window")
    const epoch = this.epoch
    const snapshotWindow = this.boundWindow
    return { client, surface, check: () => {
      const latestSurface = this.deps.surface()
      const arrived = local && client === null
      if (this.disposed || epoch !== this.epoch || (!arrived && (destinationClient !== this.deps.client() || client !== (latestSurface?.client ?? this.deps.client())))
        || binding !== this.deps.binding() || !sameNoteWindow(snapshotWindow, latestSurface?.window)) {
        throw new Error("Note target changed")
      }
    } }
  }
  private async send(command: Parameters<typeof notesRequest>[0], context = this.context()): Promise<NoteResult> {
    if (!context.client) throw new Error("Select a connected note window")
    const version=context.client.localDaemonProtocolVersion ?? 0
    if(version<multidomainMinimumProtocol)throw new Error("Update the connected machine for private notes (protocol 443)")
    const request = notesRequest(command, version)
    const response = await context.client.send<{ Notes?: { result: NoteResult } }>(request, { beforeSend: context.check, retryOnTimeout: false })
    context.check()
    if (!response.Notes) throw new Error("Machine notes unavailable")
    return response.Notes.result
  }
  /** Reads the current selection from the visible surface, if one exists. */
  async refresh(afterGesture = false): Promise<void> {
    // A read already in flight predates the gesture's final input, so a finished gesture reads again once it lands instead of waiting for the next poll.
    if (afterGesture && this.selectionFlight && !this.composePending && !this.composing) {
      await this.selectionFlight.then(() => undefined, () => undefined)
      return this.refresh(true)
    }
    let id = this.refreshId
    let c: ReturnType<NotesController["context"]> | undefined
    try {
      c = this.context()
      id = this.refreshId
      if (c.surface.selection && this.deps.nobody?.()) {
        if (this.composing || this.composePending) return
        ++this.refreshId
        this.error = null
        if (this.selection) { this.selection = null; this.changed() }
        return
      }
      // A note lands on the draft of an agent's Room: with no target there is nowhere to put it.
      if (!this.deps.client() && !c.surface.selection) {
        if (this.deps.preparing?.()) return
        throw new Error("Select a Room to leave a note")
      }
      // The applied mirror is authoritative about an empty selection during idle polling,
      // not right after a local selection gesture whose mirror input may still be in flight (row 2925).
      if (!afterGesture && !this.composing && !this.composePending && c.surface.hasSelection === false) {
        this.locallyCleared = false
        ++this.refreshId
        if (this.selection) { this.selection = null; this.changed() }
        return
      }
      // One kernel selection mutation at a time; composition owns the frozen selection.
      if (this.locallyCleared || this.selecting || this.composePending || this.composing || this.selectionFlight) return
      id = ++this.refreshId
      let result: NoteResult
      if (c.surface.selection) {
        const selection = await c.surface.selection()
        c.check()
        if (id !== this.refreshId || this.composing || this.composePending) return
        result = selection && c.client ? await this.capture({ op: "report_selection", ...selection }, c) : { event: "selection_changed", selection }
      } else if (!afterGesture && c.surface.hasSelection === false) result = { event: "selection_changed", selection: null }
      else {
        // The gesture's own input may still be on its way to the page: read after it landed.
        if (afterGesture && c.surface.settleSelection) {
          await c.surface.settleSelection()
          c.check()
          if (id !== this.refreshId || this.composing || this.composePending) return
          const landing = this.readInFlight()
          if (landing) { await landing.then(() => undefined, () => undefined); return this.refresh(true) }
        }
        result = await this.capture({ op: "capture_selection", window: c.surface.window }, c)
      }
      if (result.event !== "selection_changed") throw new Error("Invalid selection response")
      if (id !== this.refreshId || this.composing) return
      const changed = !sameNoteAnchor(result.selection?.anchor, this.selection?.anchor) || !sameNoteBox(result.selection?.box_css, this.selection?.box_css)
      if (!result.selection || !sameNoteAnchor(result.selection.anchor, this.dismissed)) this.dismissed = null
      this.selection = this.dismissed ? null : result.selection
      this.error = null
      if (changed) this.changed()
    } catch (error) {
      try { c?.check() } catch { return }
      if (this.disposed || id !== this.refreshId) return
      if (busyRendererFailure(error)) return // The next poll retries; the last answer stays visible.
      if (!this.composing) this.selection = null
      this.error = error instanceof Error ? error.message : "Notes disconnected"
      this.changed()
    }
  }
  /** Only the empty-range signal is read locally; the kernel still owns every note's content. */
  clearLocalSelection() {
    if (this.composing || this.composePending) return
    try { this.locallyCleared = this.context().surface.hasSelection === true } catch { return }
    ++this.refreshId
    if (this.selection) { this.selection = null; this.changed() }
  }
  /** True while the overlay owns a bubble, composer, in-flight read, dismissal, or local clear that target/selection changes must retire. */
  hasLiveState(): boolean {
    return Boolean(this.selection || this.composing || this.composePending || this.selectionFlight || this.dismissed || this.locallyCleared)
  }
  /** Mirror packets clear an existing bubble without waiting for the capture poll. */
  syncSelection() {
    if (!this.hasLiveState()) return
    try {
      if (this.context().surface.hasSelection === false && !this.composing && !this.composePending) {
        this.locallyCleared = false
        ++this.refreshId
        if (this.selection) { this.selection = null; this.changed() }
      }
    } catch { /* Target changes are retired by context(). */ }
  }
  /** The kernel selection read in flight, if any (read fresh: other reads start while this one waits). */
  private readInFlight() { return this.selectionFlight }
  syncTarget() {
    if (!this.hasLiveState()) return
    try { this.context() } catch { /* Context clears private state before rejecting. */ }
  }
  private async capture(command: Parameters<typeof notesRequest>[0], c: ReturnType<NotesController["context"]>) {
    const flight = this.send(command, c)
    this.selectionFlight = flight
    try { return await flight }
    finally { if (this.selectionFlight === flight) this.selectionFlight = null }
  }
  async compose() {
    const c = this.context()
    if (this.composePending || !this.selection) return
    const id = ++this.refreshId
    this.composePending = true
    try {
      // A dispatched native report/streamed capture can retire the old receipt.
      // Open only after it settles, with the resulting quote visibly displayed.
      const flight = this.selectionFlight
      if (flight) {
        const result = await flight
        c.check()
        if (id !== this.refreshId) return
        if (result.event !== "selection_changed") throw new Error("Invalid selection response")
        this.selection = result.selection
      }
      if (c.surface.settleSelection) {
        // polling may have captured an intermediate drag.
        // Keep native/panel frozen receipts unchanged; a browser orders its final
        // input before asking the same kernel capture path for a fresh receipt.
        await c.surface.settleSelection()
        c.check()
        if (id !== this.refreshId) return
        const result = await this.capture({ op: "capture_selection", window: c.surface.window }, c)
        c.check()
        if (id !== this.refreshId) return
        if (result.event !== "selection_changed") throw new Error("Invalid selection response")
        this.selection = result.selection
      }
      c.check()
      if (id !== this.refreshId) return
      this.composing = this.selection !== null
      this.changed()
    } catch (error) {
      if (id === this.refreshId) { this.selection = null; this.changed() }
      throw error
    } finally { if (id === this.refreshId) this.composePending = false }
  }
  forgetDismissal() { this.dismissed = null }
  /** Retires an active selection when the DOM range clears or moves outside windows, without dismissing that anchor for future re-selection (row 2925). */
  clearSelection() {
    this.composePending = false; ++this.refreshId; this.composing = false
    this.dismissed = null
    if (this.selection) { this.selection = null; this.changed() }
  }
  cancel() {
    this.composePending = false; ++this.refreshId; this.composing = false
    // A send closes the composer, which cancels once more with the selection already gone: keep the dismissal.
    if (this.selection) this.dismissed = this.selection.anchor
    this.selection = null; this.changed()
  }
  /** The frozen selection a composer is quoting, with the surface it came from. */
  frozen(): { quote: string; source: NoteSource; box: NoteBox | null } | null {
    const selection = this.selection, surface = this.deps.surface()
    if (!this.composing || !selection) return null
    const source: NoteSource = surface?.source ?? { kind: "panel" }
    const { anchor } = selection, onPage = anchor.window.kind === "kernel_browser" || anchor.window.kind === "room_browser"
    // The kernel's own read of the page is the authority for where the text lives.
    const page = onPage ? { url: anchor.url ?? source.url, document_id: anchor.document_id ?? undefined, prefix: anchor.quote.prefix || undefined, suffix: anchor.quote.suffix || undefined } : {}
    return { quote: anchor.quote.exact, source: { ...source, ...page }, box: selection.box_css }
  }
  dispose() { this.composePending = false; this.disposed = true; ++this.epoch; this.selection = null; this.listeners.clear() }
}
