// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { openedSurface } from "./lazy-surfaces.js"

// Codex's visualize skill ends a reply with `visualize{"path":"/abs/chart.html"}` (optionally "mode":"wide") for its app to draw
// the page inline; any agent may use the same line. Only a whole line outside code is one.
const visualizeLine = /^\s{0,3}visualize(\{.*\})\s*$/

// Codex's own directives (its visualize line among them) come wrapped in private-use marks: U+E200 opens, U+E202 separates the
// name from its arguments, U+E201 closes. Its app hides them; here they would show as boxes or nothing, and keep the line from
// being read, so no text is drawn with them.
const directiveMarks = /[\uE200-\uE2FF]/g
/** The text without Codex's private-use directive marks. */
export function withoutDirectiveMarks(text: string): string {
  return text.replace(directiveMarks, "")
}

// A call to the Chariox tool `chariox.visual.show` keeps the page for the reader; the kernel names the copy it kept in the call's
// result, which each provider returns in its own wrapping (the MCP result as text, as content blocks, or as the object itself).
const showTool = /^(?:chariox[._])*visual[._]show$/i
const visualHint = /visual/i
const keptDepth = 6
function keptPage(value: unknown, depth = 0): { readonly path: string; readonly wide: boolean } | null {
  if (depth > keptDepth) return null
  if (typeof value === "string") {
    const text = value.trim()
    if (!text.startsWith("{") && !text.startsWith("[")) return null
    try { return keptPage(JSON.parse(text), depth + 1) } catch { return null }
  }
  if (!value || typeof value !== "object") return null
  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i++) {
      const page = keptPage(value[i], depth + 1)
      if (page) return page
    }
    return null
  }
  const object = value as Record<string, unknown>
  if (typeof object.visual_id === "string" && typeof object.path === "string" && object.path.trim()) return { path: object.path.trim(), wide: object.wide === true }
  for (const key in object) {
    if (!Object.prototype.hasOwnProperty.call(object, key)) continue
    const page = keptPage(object[key], depth + 1)
    if (page) return page
  }
  return null
}

function isVisualShowToolName(tool: unknown): boolean {
  return typeof tool === "string" && showTool.test(tool.trim().replace(/^mcp__.+?__/, ""))
}

/** Whether a tool snapshot is a call to `chariox.visual.show`, whatever its result. */
export function isVisualShow(text: string): boolean {
  if (!visualHint.test(text)) return false
  try {
    return isVisualShowToolName((JSON.parse(text) as { tool?: unknown }).tool)
  } catch { return false }
}

/** The page a completed `chariox.visual.show` call kept for the reader, or null for any other call and for one that kept none. */
export function shownVisual(text: string): { readonly path: string; readonly wide: boolean } | null {
  if (!visualHint.test(text)) return null
  let raw: { tool?: unknown; status?: unknown; output?: unknown; result?: unknown }
  try {
    raw = JSON.parse(text) as { tool?: unknown; status?: unknown; output?: unknown; result?: unknown }
  } catch { return null }
  if (!isVisualShowToolName(raw.tool)) return null
  return raw.status === "completed" ? keptPage(raw.output ?? raw.result) : null
}

/** The page a visualize line names, or null when the line is not one. */
export function visualizeTarget(line: string): { readonly path: string; readonly wide: boolean } | null {
  const json = visualizeLine.exec(line)?.[1]
  if (!json) return null
  try {
    const value = JSON.parse(json) as { path?: unknown; mode?: unknown }
    return typeof value.path === "string" && value.path.trim() ? { path: value.path.trim(), wide: value.mode === "wide" } : null
  } catch { return null }
}

/** The page a closed `chariox-visual` fence names, or null when its text is not one: an agent can write such a fence itself. */
export function visualFenceTarget(content: string): { readonly path: string; readonly wide: boolean } | null {
  try {
    const value: unknown = JSON.parse(content)
    if (!value || typeof value !== "object" || Array.isArray(value)) return null
    const { path, wide } = value as { path?: unknown; wide?: unknown }
    return typeof path === "string" && path.trim() ? { path: path.trim(), wide: wide === true } : null
  } catch { return null }
}

const fenceMark = /^\s{0,3}(```|~~~)/
const visualFence = (target: { readonly path: string; readonly wide: boolean }) => ["```chariox-visual", JSON.stringify(target), "```"].join("\n")
/** The fence of a visualize line that names no page: the pane says the visual is unavailable instead of showing the line. */
export const unavailableVisual = "unavailable"

// A visualize line becomes a fence the pane draws as the page: on its own line, quoted, after text on its line, or alone in a fence
// (the agent fencing the line, not showing code). Its raw text is never shown: a line that names no page says the visual is
// unavailable, and while the reply streams a line not yet complete is an open fence, so it waits as a drawing to come.
const EMPTY_SPANS: ReadonlyArray<readonly [number, number]> = []

export function fenceVisualizeLines(text: string, streaming = false): string {
  if (!text.includes("visualize{")) return text
  const lines = text.split("\n"), out: string[] = []
  const spans = text.includes("`") ? codeSpanRanges(lines) : null
  let fence: string[] | null = null
  for (let index = 0; index < lines.length; index++) {
    const line = lines[index]!
    if (fence) {
      fence.push(line)
      if (fenceMark.test(line)) { out.push(...fencedVisuals(fence)); fence = null }
      continue
    }
    if (fenceMark.test(line)) fence = [line]
    else out.push(visualizeOutsideCode(line, streaming && index === lines.length - 1, spans ? spans[index]! : EMPTY_SPANS))
  }
  if (fence) for (let i = 0; i < fence.length; i++) out.push(fence[i]!)
  return out.join("\n")
}

function isEscaped(text: string, index: number): boolean {
  let slashes = 0
  while (text[index - 1 - slashes] === "\\") slashes += 1
  return slashes % 2 === 1
}

/** Per line, the character ranges inside an inline code span: backtick runs of equal length, never one the text escapes (\`). A span may run over several lines of a paragraph. */
function codeSpanRanges(lines: readonly string[]): Array<Array<readonly [number, number]>> {
  const ranges = new Array<Array<readonly [number, number]>>(lines.length)
  for (let i = 0; i < lines.length; i++) ranges[i] = []
  for (let first = 0; first < lines.length;) {
    if (lines[first]!.trim() === "" || fenceMark.test(lines[first]!)) { first += 1; continue }
    let end = first
    let hasBacktick = false
    while (end < lines.length && lines[end]!.trim() !== "" && !fenceMark.test(lines[end]!)) {
      if (!hasBacktick && lines[end]!.includes("`")) hasBacktick = true
      end += 1
    }
    if (!hasBacktick) { first = end; continue }
    const count = end - first
    const starts = new Array<number>(count)
    let paragraph = ""
    let offset = 0
    for (let i = 0; i < count; i++) {
      const line = lines[first + i]!
      starts[i] = offset
      if (i > 0) paragraph += "\n"
      paragraph += line
      offset += line.length + 1
    }
    for (let index = 0; index < paragraph.length;) {
      if (paragraph[index] !== "`" || isEscaped(paragraph, index)) { index += 1; continue }
      let runEnd = index
      while (paragraph[runEnd] === "`") runEnd += 1
      const run = paragraph.slice(index, runEnd)
      let close = runEnd
      for (;;) {
        close = paragraph.indexOf(run, close)
        if (close < 0 || (paragraph[close - 1] !== "`" && paragraph[close + run.length] !== "`")) break
        close += 1
      }
      if (close < 0) { index = runEnd; continue }
      const spanEnd = close + run.length
      for (let i = 0; i < count; i++) {
        const start = starts[i]!
        const lineEnd = start + lines[first + i]!.length
        if (index < lineEnd && spanEnd > start) ranges[first + i]!.push([Math.max(index, start) - start, Math.min(spanEnd, lineEnd) - start])
      }
      index = spanEnd
    }
    first = end
  }
  return ranges
}

function visualizeOutsideCode(line: string, writing: boolean, spans: ReadonlyArray<readonly [number, number]>): string {
  const unquoted = line.replace(/^\s{0,3}(?:>\s?)+/, "")
  const prefix = line.length - unquoted.length
  const inline = /^(.*?\s)?visualize(\{.*\})\s*$/.exec(unquoted)
  // A directive that starts inside an inline code span is code the reply quotes.
  const inCode = (offset: number): boolean => {
    for (let i = 0; i < spans.length; i++) {
      const [from, to] = spans[i]!
      if (offset >= from && offset < to) return true
    }
    return false
  }
  const target = inline && !inCode(prefix + (inline[1]?.length ?? 0)) ? visualizeTarget(`visualize${inline[2]}`) : null
  if (target) return `${inline![1]?.trim() ? `${inline![1].trimEnd()}\n\n` : ""}${visualFence(target)}`
  if (!/^\s{0,3}visualize\{/.test(unquoted) || inCode(prefix + unquoted.search(/\S/))) return line
  return writing ? "```chariox-visual" : `\`\`\`chariox-visual ${unavailableVisual}\n\`\`\``
}

function fencedVisuals(fence: readonly string[]): readonly string[] {
  const inner = fence.slice(1, -1).filter(line => line.trim())
  const targets = inner.map(visualizeTarget)
  return inner.length && targets.every(target => target !== null) ? targets.map(target => visualFence(target!)) : fence
}

const htmlVisualSurface = openedSurface("pane-visual.load", () => import("./pane-visual-frame.js"), (module, props: { readonly path: string; readonly caption: string; readonly wide?: boolean }) => <module.HtmlVisualFrame {...props} />, () => null)

/** An HTML page the agent wrote, drawn where its reply names it; one that cannot be read says so without the reason. */
export const HtmlVisual = htmlVisualSurface.Surface
