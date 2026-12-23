// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { type Point } from "./raster.js"
import type { Rect } from "../geometry.js"
import { paintBlur } from "./blur.js"
import { editorRectangle } from "./raster.js"
export type ShapeTool = "arrow" | "line" | "ellipse" | "box" | "text" | "pen" | "highlighter" | "blur" | "redact"
export type AnnotationStyle = { color: string; width: number }
export type Annotation = AnnotationStyle & { id: string; tool: ShapeTool; start: Point; end: Point; text: string; points?: Point[] }
export const isStroke = (shape: Pick<Annotation, "tool">) => shape.tool === "pen" || shape.tool === "highlighter"
const maxStrokePoints = 4096
export const annotationColors = ["#d1495b", "#ffffff", "#000000", "#2563eb", "#16a34a", "#facc15", "#f97316", "#9333ea", "#ec4899", "#06b6d4"] as const
export const annotationColorNames = ["red", "white", "black", "blue", "green", "yellow", "orange", "purple", "pink", "cyan"] as const
export const annotationWidths = [2, 4, 8] as const
export function shapeBounds(shape: Annotation): Rect {
  const pts = shape.points
  if (pts && pts.length > 0) {
    let minX = pts[0]!.x
    let maxX = minX
    let minY = pts[0]!.y
    let maxY = minY
    for (let i = 1; i < pts.length; i++) {
      const p = pts[i]!
      if (p.x < minX) minX = p.x
      if (p.x > maxX) maxX = p.x
      if (p.y < minY) minY = p.y
      if (p.y > maxY) maxY = p.y
    }
    return { x: minX, y: minY, width: maxX - minX, height: maxY - minY }
  }
  return { x: Math.min(shape.start.x, shape.end.x), y: Math.min(shape.start.y, shape.end.y),
    width: Math.abs(shape.end.x - shape.start.x), height: Math.abs(shape.end.y - shape.start.y) }
}
export function ellipseGeometry(start: Point, end: Point) {
  return { x: (start.x + end.x) / 2, y: (start.y + end.y) / 2,
    radiusX: Math.abs(end.x - start.x) / 2, radiusY: Math.abs(end.y - start.y) / 2 }
}
export function createAnnotation(id: string, tool: ShapeTool, start: Point, end: Point, style: AnnotationStyle, text: string): Annotation | null {
  if (!Number.isFinite(start.x) || !Number.isFinite(start.y) || !Number.isFinite(end.x) || !Number.isFinite(end.y)) return null
  if (!annotationColors.includes(style.color as typeof annotationColors[number]) || !annotationWidths.includes(style.width as typeof annotationWidths[number])) return null
  if (tool === "text" && Math.hypot(end.x - start.x, end.y - start.y) < 2) end = { x: start.x + 180, y: start.y + 64 }
  if (Math.hypot(end.x - start.x, end.y - start.y) < 2) return null
  if (tool !== "arrow" && tool !== "line" && (!Math.abs(end.x - start.x) || !Math.abs(end.y - start.y))) return null
  return { id, tool, start: { ...start }, end: { ...end }, ...style, text: text.slice(0, 1024) }
}
/** Freehand pen/highlighter: points are decimated to a bounded polyline. */
export function createStroke(id: string, tool: "pen" | "highlighter", points: Point[], style: AnnotationStyle): Annotation | null {
  if (!points.length) return null
  if (!annotationColors.includes(style.color as typeof annotationColors[number]) || !annotationWidths.includes(style.width as typeof annotationWidths[number])) return null
  const step = Math.ceil(points.length / maxStrokePoints)
  const last = points.length - 1
  const kept: Point[] = []
  for (let i = 0; i < points.length; i++) {
    const p = points[i]!
    if (!Number.isFinite(p.x) || !Number.isFinite(p.y)) return null
    if (i % step === 0 || i === last) kept.push({ x: p.x, y: p.y })
  }
  if (kept.length === 1) kept.push({ x: kept[0]!.x + 0.01, y: kept[0]!.y })
  const first = kept[0]!
  const tail = kept[kept.length - 1]!
  return { id, tool, start: { x: first.x, y: first.y }, end: { x: tail.x, y: tail.y }, ...style, text: "", points: kept }
}
export function moveAnnotation(shape: Annotation, delta: Point): Annotation {
  let movedPoints: Point[] | undefined
  if (shape.points) {
    movedPoints = new Array<Point>(shape.points.length)
    for (let i = 0; i < shape.points.length; i++) {
      const p = shape.points[i]!
      movedPoints[i] = { x: p.x + delta.x, y: p.y + delta.y }
    }
  }
  return { ...shape, ...(movedPoints ? { points: movedPoints } : {}), start: { x: shape.start.x + delta.x, y: shape.start.y + delta.y }, end: { x: shape.end.x + delta.x, y: shape.end.y + delta.y } }
}
export function resizeAnnotation(shape: Annotation, point: Point): Annotation {
  const bounds = shapeBounds(shape), width = Math.max(8, point.x - bounds.x), height = Math.max(8, point.y - bounds.y)
  const project = (p: Point, end: boolean) => ({ x: bounds.x + (bounds.width ? (p.x - bounds.x) / bounds.width : end ? 1 : 0) * width,
    y: bounds.y + (bounds.height ? (p.y - bounds.y) / bounds.height : end ? 1 : 0) * height })
  let resizedPoints: Point[] | undefined
  if (shape.points) {
    resizedPoints = new Array<Point>(shape.points.length)
    for (let i = 0; i < shape.points.length; i++) resizedPoints[i] = project(shape.points[i]!, false)
  }
  return { ...shape, ...(resizedPoints ? { points: resizedPoints } : {}), start: project(shape.start, false), end: project(shape.end, true) }
}
export function hitAnnotation(shape: Annotation, point: Point, tolerance = 8): boolean {
  const bounds = shapeBounds(shape)
  if (shape.points) {
    const reach = tolerance + shape.width * (shape.tool === "highlighter" ? 2 : 0.5), pts = shape.points
    if (point.x < bounds.x - reach || point.x > bounds.x + bounds.width + reach || point.y < bounds.y - reach || point.y > bounds.y + bounds.height + reach) return false
    for (let i = 0; i < pts.length; i++) {
      const p = pts[i]!
      if (segmentDistance(point, i ? pts[i - 1]! : p, p) <= reach) return true
    }
    return false
  }
  if ((shape.tool === "arrow" || shape.tool === "line")) {
    const dx = shape.end.x - shape.start.x, dy = shape.end.y - shape.start.y, length = dx * dx + dy * dy
    const t = length ? Math.max(0, Math.min(1, ((point.x - shape.start.x) * dx + (point.y - shape.start.y) * dy) / length)) : 0
    return Math.hypot(point.x - shape.start.x - t * dx, point.y - shape.start.y - t * dy) <= tolerance + shape.width / 2
  }
  if (shape.tool === "ellipse") {
    const e = ellipseGeometry(shape.start, shape.end)
    return ((point.x - e.x) / (e.radiusX + tolerance)) ** 2 + ((point.y - e.y) / (e.radiusY + tolerance)) ** 2 <= 1
  }
  return point.x >= bounds.x - tolerance && point.x <= bounds.x + bounds.width + tolerance
    && point.y >= bounds.y - tolerance && point.y <= bounds.y + bounds.height + tolerance
}
function segmentDistance(point: Point, a: Point, b: Point): number {
  const dx = b.x - a.x, dy = b.y - a.y, length = dx * dx + dy * dy
  const t = length ? Math.max(0, Math.min(1, ((point.x - a.x) * dx + (point.y - a.y) * dy) / length)) : 0
  return Math.hypot(point.x - a.x - t * dx, point.y - a.y - t * dy)
}
export function wrapAnnotationText(context: Pick<CanvasRenderingContext2D, "measureText">, text: string, width: number): string[] {
  const lines: string[] = []
  for (const paragraph of text.slice(0, 1024).split("\n")) {
    let line = ""
    for (const char of paragraph) {
      if (line && context.measureText(line + char).width > width) { lines.push(line); line = "" }
      line += char
    }
    lines.push(line)
  }
  return lines
}
export function paintAnnotation(context: CanvasRenderingContext2D, shape: Annotation) {
  context.save()
  try {
    context.globalAlpha = 1; context.globalCompositeOperation = "source-over"; context.filter = "none"
    context.strokeStyle = shape.color; context.fillStyle = shape.color; context.lineWidth = shape.width; context.lineCap = "round"
    const bounds = shapeBounds(shape)
    if (shape.tool === "blur" || shape.tool === "redact") {
      const rect = editorRectangle(shape.start, shape.end, context.canvas.width, context.canvas.height)
      if (!rect) return
      if (shape.tool === "blur") paintBlur(context, rect)
      else { context.fillStyle = "#000000"; context.fillRect(rect.x, rect.y, rect.width, rect.height) }
    } else if (shape.points) {
      const highlight = shape.tool === "highlighter"
      context.globalAlpha = highlight ? 0.4 : 1; context.lineWidth = shape.width * (highlight ? 4 : 1); context.lineJoin = "round"
      if (highlight) context.lineCap = "butt"
      context.beginPath(); shape.points.forEach((p, i) => i ? context.lineTo(p.x, p.y) : context.moveTo(p.x, p.y)); context.stroke()
    } else if (shape.tool === "box") context.strokeRect(bounds.x, bounds.y, bounds.width, bounds.height)
    else if (shape.tool === "ellipse") {
      const e = ellipseGeometry(shape.start, shape.end)
      context.beginPath(); context.ellipse(e.x, e.y, e.radiusX, e.radiusY, 0, 0, Math.PI * 2); context.stroke()
    } else if (shape.tool === "text") {
      context.beginPath(); context.rect(bounds.x, bounds.y, bounds.width, bounds.height); context.clip()
      context.font = "24px sans-serif"; context.textBaseline = "top"
      wrapAnnotationText(context, shape.text, bounds.width).forEach((line, index) => context.fillText(line, bounds.x, bounds.y + index * 28))
    } else {
      const { start, end } = shape, length = Math.hypot(end.x - start.x, end.y - start.y)
      const angle = Math.atan2(end.y - start.y, end.x - start.x), head = Math.min(14 + shape.width, length / 2)
      context.beginPath(); context.moveTo(start.x, start.y); context.lineTo(end.x, end.y); context.stroke()
      if (shape.tool === "line") return
      context.beginPath(); context.moveTo(end.x, end.y)
      context.lineTo(end.x - head * Math.cos(angle - Math.PI / 6), end.y - head * Math.sin(angle - Math.PI / 6))
      context.lineTo(end.x - head * Math.cos(angle + Math.PI / 6), end.y - head * Math.sin(angle + Math.PI / 6)); context.closePath(); context.fill()
    }
  } finally { context.restore() }
}
export function paintSelection(context: CanvasRenderingContext2D, shape: Annotation, scale: number) {
  const b = shapeBounds(shape)
  context.save(); context.strokeStyle = "#2563eb"; context.fillStyle = "#2563eb"; context.lineWidth = scale
  context.setLineDash([4 * scale, 3 * scale]); context.strokeRect(b.x, b.y, b.width, b.height); context.setLineDash([])
  context.fillRect(b.x + b.width - 4 * scale, b.y + b.height - 4 * scale, 8 * scale, 8 * scale); context.restore()
}
