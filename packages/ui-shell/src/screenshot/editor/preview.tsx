// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useEffect, useRef } from "react"
import { editorRectangle, type Point } from "./raster.js"
import { paintAnnotation, shapeBounds, type Annotation } from "./shapes.js"

export type EditorPreview = { tool: string; start: Point; end: Point; shape?: Annotation }
export function paintEditorPreview(context: CanvasRenderingContext2D, preview: EditorPreview, width: number, height: number) {
  context.clearRect(0, 0, width, height)
  if (preview.shape && preview.tool !== "blur" && preview.tool !== "redact") {
    paintAnnotation(context, preview.shape)
    if (preview.shape.tool === "text") {
      const rect = shapeBounds(preview.shape)
      context.save();context.strokeStyle = "#2563eb";context.lineWidth = 2;context.setLineDash([6, 4])
      context.strokeRect(rect.x, rect.y, rect.width, rect.height);context.restore()
    }
    return
  }
  const rect = editorRectangle(preview.start, preview.end, width, height)
  if (!rect) return
  context.save()
  context.strokeStyle = "#2563eb"; context.lineWidth = 2
  context.fillStyle = preview.tool === "redact" ? "#000000" : "rgba(37,99,235,.15)"
  context.fillRect(rect.x, rect.y, rect.width, rect.height)
  context.setLineDash([6, 4]); context.strokeRect(rect.x, rect.y, rect.width, rect.height)
  context.restore()
}
export const ScreenshotGesturePreview = memo(function ScreenshotGesturePreview({ preview, width, height }: { preview: EditorPreview | null; width: number; height: number }) {
  const canvas = useRef<HTMLCanvasElement>(null)
  useEffect(() => {
    const element = canvas.current!, context = element.getContext("2d")!
    if (preview) paintEditorPreview(context, preview, width, height)
    else context.clearRect(0, 0, width, height)
    return () => { context.clearRect(0, 0, width, height) }
  }, [preview, width, height])
  return <canvas ref={canvas} width={width} height={height} className="screenshot-editor-preview" aria-hidden="true" data-preview-tool={preview?.tool} />
})
