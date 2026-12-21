// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { type Rect } from "../geometry.js"
import { editableImageBytes, ImageEditingLimitError, imageEditingLimitReason } from "./limits.js"
export type EditorTool = "crop" | "arrow" | "box" | "text" | "blur" | "redact"
export type Point = { x: number; y: number }
export function editorPoint(point: Point, display: Rect, width: number, height: number): Point | null {
  if (![point.x, point.y, display.x, display.y, display.width, display.height, width, height].every(Number.isFinite)
    || display.width <= 0 || display.height <= 0 || width <= 0 || height <= 0) return null
  return { x: Math.max(0, Math.min(width, (point.x - display.x) * width / display.width)),
    y: Math.max(0, Math.min(height, (point.y - display.y) * height / display.height)) }
}
export function editorRectangle(start: Point, end: Point, width: number, height: number): Rect | null {
  if (![start.x, start.y, end.x, end.y, width, height].every(Number.isFinite) || width <= 0 || height <= 0) return null
  const x=Math.max(0,Math.floor(Math.min(start.x,end.x))), y=Math.max(0,Math.floor(Math.min(start.y,end.y)))
  const right=Math.min(width,Math.ceil(Math.max(start.x,end.x))), bottom=Math.min(height,Math.ceil(Math.max(start.y,end.y)))
  return right>x&&bottom>y ? {x,y,width:right-x,height:bottom-y} : null
}
export class ScreenshotRaster {
  private disposed = false
  constructor(readonly canvas: HTMLCanvasElement) {}
  async load(file: Blob, check: () => void) {
    const byteLimit = imageEditingLimitReason(file.size, 0, file.type)
    if (byteLimit) throw new ImageEditingLimitError(byteLimit)
    let bitmap: ImageBitmap
    try { bitmap = await createImageBitmap(file) }
    catch (error) {
      if (file.type !== "image/svg+xml") throw error
      const url = URL.createObjectURL(file), image = new Image()
      try { image.src = url; await image.decode(); check(); bitmap = await createImageBitmap(image) }
      finally { image.src = ""; URL.revokeObjectURL(url) }
    }
    try {
      check()
      if (this.disposed) throw new Error("Editor closed")
      if (!bitmap.width || !bitmap.height) throw new Error("Invalid image dimensions")
      const pixelLimit = imageEditingLimitReason(file.size, bitmap.width * bitmap.height)
      if (pixelLimit) throw new ImageEditingLimitError(pixelLimit)
      const ctx = this.canvas.getContext("2d")
      if (!ctx) throw new Error("Canvas 2D context unavailable")
      this.canvas.width = bitmap.width; this.canvas.height = bitmap.height
      try {
        ctx.drawImage(bitmap, 0, 0)
      } catch (error) {
        this.canvas.width = 0; this.canvas.height = 0
        throw error
      }
    } finally { bitmap.close() }
  }
  async flatten(check: () => void): Promise<Blob> {
    check()
    if (this.disposed) throw new Error("Editor closed")
    const blob = await new Promise<Blob>((resolve, reject) => this.canvas.toBlob(value => value ? resolve(value) : reject(new Error("Image encoding failed")), "image/png"))
    check()
    if (this.disposed) throw new Error("Editor closed")
    if (blob.size > editableImageBytes) throw new Error("Edited image exceeds attachment limit")
    return blob
  }
  dispose() { this.disposed = true; this.canvas.width = 0; this.canvas.height = 0 }
}
