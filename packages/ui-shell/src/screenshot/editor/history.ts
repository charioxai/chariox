// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { Annotation } from "./shapes.js"
import type { Rect } from "../geometry.js"

export type EditorState = { base: HTMLCanvasElement; annotations: Annotation[]; crop?: Rect }
const maxStates = 100
const release = (canvas: HTMLCanvasElement) => { canvas.width = 0; canvas.height = 0 }

/** Undo/redo states of one screenshot. It outlives the dialog, so reopening the
 * attachment chip keeps the whole edit history. Base canvases are never mutated. */
export class EditorHistory {
  private states: EditorState[] = []
  private position = -1
  constructor(private known = new Set<HTMLCanvasElement>()) {}
  get loaded() { return this.states.length > 0 }
  get current() { return this.states[this.position]! }
  get canUndo() { return this.position > 0 }
  get canRedo() { return this.position < this.states.length - 1 }
  /** True when the current state differs from the captured original. */
  get dirty() { return this.position > 0 && (this.current.base !== this.states[0]!.base || this.current.annotations.length > 0 || this.current.crop !== undefined) }
  private releaseUnused(candidates: readonly EditorState[]) {
    if (candidates.length === 0) return
    for (let i = 0; i < candidates.length; i++) {
      const base = candidates[i]!.base
      if (this.known.has(base)) continue
      let retained = false
      for (let j = 0; j < this.states.length; j++) {
        if (this.states[j]!.base === base) { retained = true; break }
      }
      if (!retained) release(base)
    }
  }
  start(base: HTMLCanvasElement) {
    const dropped = this.states
    this.states = [{ base, annotations: [] }]
    this.position = 0
    this.releaseUnused(dropped)
  }
  push(state: EditorState) {
    const dropped = this.states.slice(this.position + 1)
    this.states = [...this.states.slice(0, this.position + 1), state]
    if (this.states.length > maxStates) dropped.push(...this.states.splice(1, 1))
    this.position = this.states.length - 1
    this.releaseUnused(dropped)
  }
  undo() { if (this.canUndo) --this.position }
  redo() { if (this.canRedo) ++this.position }
  revert() { if (this.dirty) this.push({ base: this.states[0]!.base, annotations: [] }) }
  /** An editing session works on a fork, so Cancel leaves the attached edit untouched. */
  fork(): EditorHistory {
    const known = new Set<HTMLCanvasElement>()
    for (let i = 0; i < this.states.length; i++) known.add(this.states[i]!.base)
    const next = new EditorHistory(known)
    next.states = this.states.slice(); next.position = this.position
    return next
  }
  /** Cancel: free only what this fork created. */
  discardFork() {
    for (let i = 0; i < this.states.length; i++) {
      const base = this.states[i]!.base
      if (!this.known.has(base)) release(base)
    }
  }
  /** The attachment is gone: free everything. */
  dispose() {
    for (let i = 0; i < this.states.length; i++) release(this.states[i]!.base)
    this.states = []; this.position = -1
  }
}
