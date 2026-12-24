// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ScreenshotRaster, editorRectangle, type Point } from "./raster.js"
import { afterLeaving } from "../../terminal-os/phone-leave.js"
import { EditorHistory } from "./history.js"
import { moveAnnotation, paintAnnotation, paintSelection, type Annotation } from "./shapes.js"
export class ScreenshotEditorModel {
  private disposed = false
  constructor(readonly canvas: HTMLCanvasElement, readonly history: EditorHistory) {}
  get shapes() {
    if (!this.history.loaded) return []
    const { annotations, crop } = this.history.current
    if (!crop) return annotations
    const offset = { x: -crop.x, y: -crop.y }
    const projected: Annotation[] = new Array(annotations.length)
    for (let i = 0; i < annotations.length; i++) projected[i] = moveAnnotation(annotations[i]!, offset)
    return projected
  }
  async load(file: Blob, check: () => void) {
    if (this.history.loaded) { this.render(); return }
    // Decode separately: a failed load cannot alter the displayed image.
    const base = document.createElement("canvas")
    try {
      await new ScreenshotRaster(base).load(file, () => {
        check()
        if (this.disposed) throw new Error("Editor closed")
      })
      check()
      if (this.disposed) throw new Error("Editor closed")
      this.history.start(base); this.render()
    } catch (error) { base.width = 0; base.height = 0; throw error }
  }
  private toBase(shape: Annotation) {
    const { crop } = this.history.current
    return crop ? moveAnnotation(shape, crop) : shape
  }
  private commit(annotations: Annotation[]) { this.history.push({ ...this.history.current, annotations }); this.render() }
  add(shape: Annotation) { this.commit([...this.history.current.annotations, this.toBase(shape)]) }
  update(shape: Annotation) {
    const current = this.history.current.annotations
    const next: Annotation[] = new Array(current.length)
    const mapped = this.toBase(shape)
    for (let i = 0; i < current.length; i++) {
      const value = current[i]!
      next[i] = value.id === shape.id ? mapped : value
    }
    this.commit(next)
  }
  remove(...ids: string[]) {
    const current = this.history.current.annotations
    const next: Annotation[] = []
    for (let i = 0; i < current.length; i++) {
      const value = current[i]!
      let drop = false
      for (let j = 0; j < ids.length; j++) {
        if (ids[j] === value.id) { drop = true; break }
      }
      if (!drop) next.push(value)
    }
    this.commit(next)
  }
  crop(start: Point, end: Point) {
    const state = this.history.current, view = state.crop ?? { x: 0, y: 0, width: state.base.width, height: state.base.height }
    const rect = editorRectangle(start, end, view.width, view.height)
    if (!rect) throw new Error("Select an area to crop")
    // Crop the composed scene's view, retaining the blur's full sampling area
    // and effect geometry. Editing coordinates are projected at the boundary.
    this.history.push({ ...state, crop: { ...rect, x: view.x + rect.x, y: view.y + rect.y } }); this.render()
  }
  undo() { this.history.undo(); this.render() }
  redo() { this.history.redo(); this.render() }
  revert() { this.history.revert(); this.render() }
  render(selected?: string, preview?: Annotation[], scale = 1) {
    if (this.disposed || !this.history.loaded) return
    const { base, crop } = this.history.current, width = crop?.width ?? base.width, height = crop?.height ?? base.height
    if (this.canvas.width !== width) this.canvas.width = width
    if (this.canvas.height !== height) this.canvas.height = height
    const context = this.canvas.getContext("2d")!
    const shapes = preview ?? this.shapes
    context.clearRect(0, 0, width, height)
    if (crop) {
      let basePreview: Annotation[] | undefined
      if (preview) {
        basePreview = new Array(preview.length)
        for (let i = 0; i < preview.length; i++) basePreview[i] = this.toBase(preview[i]!)
      }
      const flat = this.flat(basePreview)
      try { context.drawImage(flat, 0, 0) } finally { flat.width = 0; flat.height = 0 }
    } else {
      context.drawImage(base, 0, 0)
      for (let i = 0; i < shapes.length; i++) paintAnnotation(context, shapes[i]!)
    }
    if (selected !== undefined) {
      for (let i = 0; i < shapes.length; i++) {
        const value = shapes[i]!
        if (value.id === selected) {
          paintSelection(context, value, scale)
          break
        }
      }
    }
  }
  private flat(annotations = this.history.current.annotations) {
    // Committed pixels only: drag previews and selection handles never enter the result.
    const { base, crop } = this.history.current, flat = document.createElement("canvas")
    flat.width = base.width; flat.height = base.height
    const context = flat.getContext("2d")!
    context.drawImage(base, 0, 0)
    for (let i = 0; i < annotations.length; i++) paintAnnotation(context, annotations[i]!)
    if (!crop) return flat
    const view = document.createElement("canvas"); view.width = crop.width; view.height = crop.height
    view.getContext("2d")!.drawImage(flat, crop.x, crop.y, crop.width, crop.height, 0, 0, crop.width, crop.height)
    flat.width = 0; flat.height = 0
    return view
  }
  async flatten(check: () => void) {
    check()
    if (this.disposed) throw new Error("Editor closed")
    const flat = this.flat()
    try { return await new ScreenshotRaster(flat).flatten(() => { check(); if (this.disposed) throw new Error("Editor closed") }) }
    finally { flat.width = 0; flat.height = 0 }
  }
  /** The picture stays on the canvas while the closed editor moves out. */
  dispose() { this.disposed = true; afterLeaving(this.canvas.ownerDocument, () => { this.canvas.width = 0; this.canvas.height = 0 }) }
}
