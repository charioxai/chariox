// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared App icon artwork: renders one-colour SVG icons inline with `currentColor`
// (and tints one-colour dark transparent PNG icons to the active theme's text colour)
// so single-colour icons stay legible in both light and dark themes while multi-colour
// icons keep their original artwork intact.
import { createElement, memo, useEffect, useRef, useState, type ReactNode } from "react"

type VectorTag = "svg" | "g" | "path" | "line" | "polyline" | "polygon" | "circle" | "ellipse" | "rect"

export type MonochromeSvgNode = {
  readonly tag: Exclude<VectorTag, "svg">
  readonly props: Readonly<Record<string, string>>
  readonly children: readonly MonochromeSvgNode[]
}

export type MonochromeSvg = {
  readonly viewBox: string
  readonly preserveAspectRatio?: string
  readonly rootProps: Readonly<Record<string, string>>
  readonly children: readonly MonochromeSvgNode[]
}

const MAX_SVG_CHARS = 65536
const MAX_CACHE_ENTRIES = 256

// Must remain a strict subset of `dom-vector-paint.ts` so region capture always admits rendered nodes.
const ALLOWED_TAGS = new Set<string>(["svg", "g", "path", "line", "polyline", "polygon", "circle", "ellipse", "rect"])
const SHAPE_TAGS = new Set<string>(["path", "line", "polyline", "polygon", "circle", "ellipse", "rect"])
const SHARED_ATTRS: Readonly<Record<string, string>> = {
  fill: "fill",
  "fill-rule": "fillRule",
  "fill-opacity": "fillOpacity",
  stroke: "stroke",
  "stroke-width": "strokeWidth",
  "stroke-linecap": "strokeLinecap",
  "stroke-linejoin": "strokeLinejoin",
  "stroke-miterlimit": "strokeMiterlimit",
  "stroke-dasharray": "strokeDasharray",
  "stroke-dashoffset": "strokeDashoffset",
  "stroke-opacity": "strokeOpacity",
  "vector-effect": "vectorEffect",
}
const CHILD_ATTRS: Readonly<Record<string, string>> = {
  ...SHARED_ATTRS,
  x: "x",
  y: "y",
  width: "width",
  height: "height",
  x1: "x1",
  x2: "x2",
  y1: "y1",
  y2: "y2",
  cx: "cx",
  cy: "cy",
  r: "r",
  rx: "rx",
  ry: "ry",
  d: "d",
  points: "points",
  transform: "transform",
}
const FORBIDDEN_MARKUP = /<!doctype|<!\[cdata\[|url\s*\(|javascript:/i
const UNSAFE_ATTR_VALUE = /url\s*\(|[<>]/i

const svgCache = new Map<string, MonochromeSvg | null>()

function cacheSvg(key: string, value: MonochromeSvg | null): MonochromeSvg | null {
  if (svgCache.size >= MAX_CACHE_ENTRIES) svgCache.clear()
  svgCache.set(key, value)
  return value
}

function decodeSvgDataUrl(src: string): string | null {
  if (!/^data:image\/svg\+xml\b/i.test(src)) return null
  const comma = src.indexOf(",")
  if (comma < 0) return null
  const header = src.slice(0, comma).toLowerCase()
  const body = src.slice(comma + 1)
  try {
    if (header.includes(";base64")) {
      const bin = atob(body.replace(/\s+/g, ""))
      if (bin.length > MAX_SVG_CHARS) return null
      const bytes = new Uint8Array(bin.length)
      for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i)
      return new TextDecoder("utf-8", { fatal: true }).decode(bytes)
    }
    const decoded = decodeURIComponent(body)
    return decoded.length <= MAX_SVG_CHARS ? decoded : null
  } catch {
    return null
  }
}

function unescapeXml(value: string): string {
  return value.replace(/&(#x[0-9a-f]+|#\d+|lt|gt|amp|quot|apos);/gi, (full, entity: string) => {
    const low = entity.toLowerCase()
    if (low === "lt") return "<"
    if (low === "gt") return ">"
    if (low === "amp") return "&"
    if (low === "quot") return "\""
    if (low === "apos") return "'"
    if (low.startsWith("#x")) {
      const code = Number.parseInt(low.slice(2), 16)
      return Number.isFinite(code) ? String.fromCodePoint(code) : full
    }
    if (low.startsWith("#")) {
      const code = Number.parseInt(low.slice(1), 10)
      return Number.isFinite(code) ? String.fromCodePoint(code) : full
    }
    return full
  })
}

function parseRgbChannel(token: string): number | null {
  const trimmed = token.trim()
  if (trimmed.endsWith("%")) {
    const pct = Number.parseFloat(trimmed.slice(0, -1))
    if (!Number.isFinite(pct) || pct < 0 || pct > 100) return null
    return Math.round((pct / 100) * 255)
  }
  const num = Number.parseFloat(trimmed)
  if (!Number.isFinite(num) || num < 0 || num > 255) return null
  return num
}

function isDarkAchromatic(r: number, g: number, b: number): boolean {
  const max = Math.max(r, g, b)
  const min = Math.min(r, g, b)
  return max - min <= 24 && max <= 96
}

/**
 * Classifies an SVG `fill` or `stroke` value.
 * - `"none"` / `"transparent"` stays `"none"` (or `"transparent"`).
 * - `"currentColor"`, `"black"`, and dark achromatic hex/rgb values normalize to `"currentColor"`.
 * - Light greys, white, chromatic colours, gradients, or unknown values return `null` so the icon
 *   keeps its original artwork untouched.
 */
function normalizeMonochromePaint(raw: string): string | null {
  const value = raw.trim().toLowerCase()
  if (value === "none" || value === "transparent") return value
  if (value === "currentcolor" || value === "black") return "currentColor"

  if (value.startsWith("#")) {
    const hex = value.slice(1)
    let r: number, g: number, b: number, a = 255
    if (/^[0-9a-f]{3}$/.test(hex) || /^[0-9a-f]{4}$/.test(hex)) {
      r = Number.parseInt(hex[0]! + hex[0]!, 16)
      g = Number.parseInt(hex[1]! + hex[1]!, 16)
      b = Number.parseInt(hex[2]! + hex[2]!, 16)
      if (hex.length === 4) a = Number.parseInt(hex[3]! + hex[3]!, 16)
    } else if (/^[0-9a-f]{6}$/.test(hex) || /^[0-9a-f]{8}$/.test(hex)) {
      r = Number.parseInt(hex.slice(0, 2), 16)
      g = Number.parseInt(hex.slice(2, 4), 16)
      b = Number.parseInt(hex.slice(4, 6), 16)
      if (hex.length === 8) a = Number.parseInt(hex.slice(6, 8), 16)
    } else {
      return null
    }
    if (a === 0) return "none"
    return isDarkAchromatic(r, g, b) ? "currentColor" : null
  }

  const rgbMatch = /^rgba?\(([^)]+)\)$/.exec(value)
  if (rgbMatch) {
    const parts = rgbMatch[1]!.replace("/", " ").split(/[\s,]+/).filter(Boolean)
    if (parts.length !== 3 && parts.length !== 4) return null
    const r = parseRgbChannel(parts[0]!)
    const g = parseRgbChannel(parts[1]!)
    const b = parseRgbChannel(parts[2]!)
    if (r === null || g === null || b === null) return null
    if (parts.length === 4) {
      const rawA = parts[3]!
      const alpha = rawA.endsWith("%") ? Number.parseFloat(rawA.slice(0, -1)) / 100 : Number.parseFloat(rawA)
      if (!Number.isFinite(alpha) || alpha < 0) return null
      if (alpha === 0) return "none"
    }
    return isDarkAchromatic(r, g, b) ? "currentColor" : null
  }

  return null
}

function parseNumericLength(raw: string | undefined): number | null {
  if (!raw) return null
  const match = /^\s*(\d+(?:\.\d+)?)(?:px)?\s*$/i.exec(raw)
  if (!match) return null
  const value = Number.parseFloat(match[1]!)
  return Number.isFinite(value) && value > 0 ? value : null
}

function parseInlineStyle(styleValue: string, target: Record<string, string>): boolean {
  for (const decl of styleValue.split(";")) {
    const trimmed = decl.trim()
    if (!trimmed) continue
    const colon = trimmed.indexOf(":")
    if (colon <= 0) return false
    const prop = trimmed.slice(0, colon).trim().toLowerCase()
    const val = trimmed.slice(colon + 1).trim()
    if (!SHARED_ATTRS[prop] || !val || UNSAFE_ATTR_VALUE.test(val)) return false
    target[prop] = val
  }
  return true
}

function parseAttributes(attrText: string): Record<string, string> | null {
  const attrs: Record<string, string> = Object.create(null)
  const re = /([a-zA-Z_:][\w:.-]*)\s*=\s*(?:"([^"]*)"|'([^']*)')/g
  let lastIndex = 0
  let match: RegExpExecArray | null
  while ((match = re.exec(attrText)) !== null) {
    if (attrText.slice(lastIndex, match.index).trim() !== "") return null
    lastIndex = re.lastIndex
    const key = match[1]!
    const value = unescapeXml(match[2] ?? match[3] ?? "")
    if (UNSAFE_ATTR_VALUE.test(value)) return null
    if (key === "style") {
      if (!parseInlineStyle(value, attrs)) return null
    } else {
      attrs[key] = value
    }
  }
  if (attrText.slice(lastIndex).trim() !== "") return null
  return attrs
}

/**
 * Parses a `data:image/svg+xml` icon URL into a static monochrome SVG tree if and only if
 * it uses safe vector primitives and only monochrome (`currentColor` / dark achromatic) paints.
 * Returns `null` for multi-colour icons, gradients, raster icons, or non-static SVG features.
 */
export function parseMonochromeSvg(src: string): MonochromeSvg | null {
  if (svgCache.has(src)) return svgCache.get(src) ?? null
  const raw = decodeSvgDataUrl(src)
  if (!raw) return cacheSvg(src, null)

  const cleaned = raw
    .replace(/^\uFEFF/, "")
    .replace(/<\?xml[\s\S]*?\?>/gi, "")
    .replace(/<!--[\s\S]*?-->/g, "")
    .trim()

  if (!cleaned || FORBIDDEN_MARKUP.test(cleaned)) return cacheSvg(src, null)

  type Frame = {
    readonly tag: VectorTag
    readonly props: Record<string, string>
    readonly children: MonochromeSvgNode[]
    readonly effectiveFill: string
    readonly effectiveStroke: string
  }

  const stack: Frame[] = []
  let root: { viewBox: string; preserveAspectRatio?: string; props: Record<string, string>; children: MonochromeSvgNode[] } | null = null
  let hasPaintedShape = false

  const tokenRe = /<(\/?)([a-zA-Z][\w:-]*)((?:\s+(?:[^"'<>/]|"[^"]*"|'[^']*')*)?)(\/?)>/g
  let pos = 0
  let match: RegExpExecArray | null

  while ((match = tokenRe.exec(cleaned)) !== null) {
    if (cleaned.slice(pos, match.index).trim() !== "") return cacheSvg(src, null)
    pos = tokenRe.lastIndex

    const isClose = match[1] === "/"
    const tag = match[2]!
    const attrText = match[3] ?? ""
    const selfClosing = match[4] === "/"

    if (!ALLOWED_TAGS.has(tag)) return cacheSvg(src, null)

    if (isClose) {
      if (selfClosing || attrText.trim() !== "") return cacheSvg(src, null)
      const finished = stack.pop()
      if (!finished || finished.tag !== tag) return cacheSvg(src, null)
      if (stack.length > 0) {
        if (finished.tag === "svg") return cacheSvg(src, null)
        stack[stack.length - 1]!.children.push({
          tag: finished.tag,
          props: finished.props,
          children: finished.children,
        })
      }
      continue
    }

    const rawAttrs = parseAttributes(attrText)
    if (!rawAttrs) return cacheSvg(src, null)

    const parent = stack[stack.length - 1]
    if (!parent) {
      if (root || tag !== "svg") return cacheSvg(src, null)
      const rootProps: Record<string, string> = {}
      let viewBox = ""
      let preserveAspectRatio: string | undefined
      let widthAttr: string | undefined
      let heightAttr: string | undefined

      for (const [key, value] of Object.entries(rawAttrs)) {
        if (key === "xmlns" || key === "xmlns:xlink" || key === "version" || key === "role" || key === "focusable" || key === "aria-hidden" || key === "class") {
          continue
        }
        if (key === "viewBox") {
          if (!/^\s*-?\d+(?:\.\d+)?(?:[\s,]+-?\d+(?:\.\d+)?){3}\s*$/.test(value)) return cacheSvg(src, null)
          viewBox = value.trim()
          continue
        }
        if (key === "preserveAspectRatio") {
          preserveAspectRatio = value.trim()
          continue
        }
        if (key === "width") { widthAttr = value; continue }
        if (key === "height") { heightAttr = value; continue }
        const reactKey = SHARED_ATTRS[key]
        if (!reactKey) return cacheSvg(src, null)
        if (key === "fill" || key === "stroke") {
          const normalized = normalizeMonochromePaint(value)
          if (!normalized) return cacheSvg(src, null)
          rootProps[reactKey] = normalized
        } else {
          rootProps[reactKey] = value
        }
      }

      if (!viewBox) {
        const w = parseNumericLength(widthAttr)
        const h = parseNumericLength(heightAttr)
        if (w === null || h === null) return cacheSvg(src, null)
        viewBox = `0 0 ${w} ${h}`
      }
      // SVG defaults root `fill` to black when unspecified; inherit `currentColor` instead.
      if (rootProps.fill === undefined) rootProps.fill = "currentColor"

      const effectiveFill = rootProps.fill
      const effectiveStroke = rootProps.stroke ?? "none"
      const children: MonochromeSvgNode[] = []
      root = { viewBox, ...(preserveAspectRatio ? { preserveAspectRatio } : {}), props: rootProps, children }
      if (!selfClosing) {
        stack.push({ tag: "svg", props: rootProps, children, effectiveFill, effectiveStroke })
      }
      continue
    }

    if (tag === "svg") return cacheSvg(src, null)
    const props: Record<string, string> = {}
    let effectiveFill = parent.effectiveFill
    let effectiveStroke = parent.effectiveStroke

    for (const [key, value] of Object.entries(rawAttrs)) {
      const reactKey = CHILD_ATTRS[key]
      if (!reactKey) return cacheSvg(src, null)
      if (key === "fill" || key === "stroke") {
        const normalized = normalizeMonochromePaint(value)
        if (!normalized) return cacheSvg(src, null)
        props[reactKey] = normalized
        if (key === "fill") effectiveFill = normalized
        else effectiveStroke = normalized
      } else {
        props[reactKey] = value
      }
    }

    if (SHAPE_TAGS.has(tag)) {
      if ((effectiveFill !== "none" && effectiveFill !== "transparent") || (effectiveStroke !== "none" && effectiveStroke !== "transparent")) {
        hasPaintedShape = true
      }
    }

    const node: MonochromeSvgNode = { tag: tag as Exclude<VectorTag, "svg">, props, children: [] }
    if (selfClosing) {
      parent.children.push(node)
    } else {
      stack.push({ tag: node.tag, props, children: node.children as MonochromeSvgNode[], effectiveFill, effectiveStroke })
    }
  }

  if (cleaned.slice(pos).trim() !== "" || stack.length !== 0 || !root || !hasPaintedShape) {
    return cacheSvg(src, null)
  }

  return cacheSvg(src, {
    viewBox: root.viewBox,
    ...(root.preserveAspectRatio ? { preserveAspectRatio: root.preserveAspectRatio } : {}),
    rootProps: root.props,
    children: root.children,
  })
}

function renderSvgNodes(nodes: readonly MonochromeSvgNode[]): ReactNode[] {
  return nodes.map((node, index) =>
    createElement(
      node.tag,
      { ...node.props, key: index },
      node.children.length > 0 ? renderSvgNodes(node.children) : undefined,
    ),
  )
}

type RasterProbe = { readonly monochrome: false } | { readonly monochrome: true; readonly canvas: HTMLCanvasElement }
const rasterProbeCache = new Map<string, RasterProbe>()
const rasterTintCache = new Map<string, string>()

function analyzeRasterBitmap(img: HTMLImageElement): RasterProbe {
  const width = Math.min(img.naturalWidth || 0, 128)
  const height = Math.min(img.naturalHeight || 0, 128)
  if (width === 0 || height === 0) return { monochrome: false }
  const canvas = document.createElement("canvas")
  canvas.width = width
  canvas.height = height
  const ctx = canvas.getContext("2d", { willReadFrequently: true })
  if (!ctx) return { monochrome: false }
  ctx.drawImage(img, 0, 0, width, height)
  const data = ctx.getImageData(0, 0, width, height).data
  let opaqueCount = 0
  let transparentCount = 0
  for (let i = 0; i < data.length; i += 4) {
    const a = data[i + 3]!
    if (a < 240) transparentCount++
    if (a <= 16) continue
    opaqueCount++
    if (!isDarkAchromatic(data[i]!, data[i + 1]!, data[i + 2]!)) {
      return { monochrome: false }
    }
  }
  if (opaqueCount === 0 || transparentCount === 0) return { monochrome: false }
  return { monochrome: true, canvas }
}

function tintRasterCanvas(source: HTMLCanvasElement, color: string): string {
  const out = document.createElement("canvas")
  out.width = source.width
  out.height = source.height
  const ctx = out.getContext("2d")
  if (!ctx) return ""
  ctx.drawImage(source, 0, 0)
  ctx.globalCompositeOperation = "source-in"
  ctx.fillStyle = color
  ctx.fillRect(0, 0, out.width, out.height)
  return out.toDataURL("image/png")
}

function useMonochromeRasterSrc(src: string, enabled: boolean): { readonly imgRef: React.RefObject<HTMLImageElement | null>; readonly resolvedSrc: string; readonly isMonochromeRaster: boolean } {
  const imgRef = useRef<HTMLImageElement | null>(null)
  const [resolvedSrc, setResolvedSrc] = useState(src)
  const [isMonochromeRaster, setIsMonochromeRaster] = useState(false)

  useEffect(() => {
    setResolvedSrc(src)
    setIsMonochromeRaster(false)
    if (!enabled || typeof document === "undefined" || typeof Image === "undefined" || typeof MutationObserver === "undefined" || !/^data:image\/png\b/i.test(src)) return

    let cancelled = false

    const applyTint = (probe: RasterProbe) => {
      if (cancelled || !probe.monochrome) return
      const el = imgRef.current
      if (!el) return
      const color = getComputedStyle(el).color
      if (!color) return
      const cacheKey = `${src}\0${color}`
      let tinted = rasterTintCache.get(cacheKey)
      if (!tinted) {
        tinted = tintRasterCanvas(probe.canvas, color)
        if (!tinted) return
        if (rasterTintCache.size >= MAX_CACHE_ENTRIES) rasterTintCache.clear()
        rasterTintCache.set(cacheKey, tinted)
      }
      setIsMonochromeRaster(true)
      setResolvedSrc(tinted)
    }

    const existing = rasterProbeCache.get(src)
    let probe: RasterProbe | null = existing ?? null
    if (probe) {
      applyTint(probe)
    } else {
      const loader = new Image()
      loader.onload = () => {
        if (cancelled) return
        const result = analyzeRasterBitmap(loader)
        if (rasterProbeCache.size >= MAX_CACHE_ENTRIES) rasterProbeCache.clear()
        rasterProbeCache.set(src, result)
        probe = result
        applyTint(result)
      }
      loader.src = src
    }

    const observer = new MutationObserver(() => {
      if (probe) applyTint(probe)
    })
    observer.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme", "style"] })
    const host = imgRef.current?.closest(".terminal-os")
    if (host) observer.observe(host, { attributes: true, attributeFilter: ["style", "data-look"] })

    return () => {
      cancelled = true
      observer.disconnect()
    }
  }, [src, enabled])

  return { imgRef, resolvedSrc, isMonochromeRaster }
}

/**
 * Renders an installed or Store App's signed icon.
 * One-colour SVG icons render as sanitized inline `<svg>` elements inheriting CSS `currentColor`
 * so they match light and dark themes automatically; one-colour dark transparent PNGs tint to
 * the container's computed `color`; multi-colour artwork renders untouched via `<img>`.
 */
export const AppIconArtwork = memo(function AppIconArtwork({
  src,
  className = "",
}: {
  readonly src: string
  readonly className?: string
}) {
  const monochromeSvg = parseMonochromeSvg(src)
  const { imgRef, resolvedSrc, isMonochromeRaster } = useMonochromeRasterSrc(src, monochromeSvg === null)

  if (monochromeSvg) {
    const classes = className ? `app-icon-monochrome ${className}` : "app-icon-monochrome"
    return (
      <svg
        className={classes}
        viewBox={monochromeSvg.viewBox}
        preserveAspectRatio={monochromeSvg.preserveAspectRatio}
        aria-hidden="true"
        {...monochromeSvg.rootProps}
      >
        {renderSvgNodes(monochromeSvg.children)}
      </svg>
    )
  }

  const imgClass = isMonochromeRaster
    ? (className ? `app-icon-monochrome-raster ${className}` : "app-icon-monochrome-raster")
    : (className || undefined)
  return <img ref={imgRef} className={imgClass} src={resolvedSrc} alt="" draggable={false} />
})
