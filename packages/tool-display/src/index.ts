// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import {
  parseEmbeddedFileBlock,
  renderLabeledCodeBlock,
  renderPathCodeBlock,
} from "./code-blocks.js"
import { formatGrepTranscriptUpdate } from "./grep-display.js"
import { guessPathFenceLanguage } from "./language.js"
import {
  buildApplyPatchNewPreview,
  formatApplyPatchTranscriptUpdate,
  readApplyPatchFiles,
} from "./patch-display.js"
import { readNamedEditFile } from "./edit-tool-diff.js"
import {
  formatReadTranscriptUpdate,
  formatReadWindow,
  readReadInput,
  readToolDisplayReadBlock,
} from "./read-display.js"
import { formatToolStatusBadge } from "./status.js"
import {
  nonEmpty,
  isObjectValue,
  normalizeJsonLike,
  renderDetail,
  trimTrailingNewlines,
} from "./strings.js"
import { isNativeReadTool } from "./tool-names.js"
import { searchResultBlocks, toolInputBlocks, toolOutputLabel } from "./tool-content.js"
import { toolDisplayIcon, toolDisplayTitle } from "./tool-title.js"
import type {
  ApplyPatchFile,
  ToolDisplay,
  ToolDisplayBlock,
  ToolTranscriptUpdate,
} from "./types.js"

export {
  guessPathFenceLanguage,
} from "./language.js"
export {
  buildApplyPatchNewPreview,
  readApplyPatchFiles,
} from "./patch-display.js"
export {
  diffStat,
  diffView,
  parseUnifiedDiff,
  type DiffFileView,
  type DiffRow,
  type DiffView,
} from "./diff-view.js"
export { patchFileView } from "./patch-file-view.js"
export {
  ACTIVE_STATUS_FALLBACK,
  getProviderActivityLabel,
  isProviderIdleStatus,
  normalizeProviderActivityLabel,
  shouldRenderProviderStatus,
  toProviderPresentParticiplePhrase,
} from "./status.js"
export type {
  ApplyPatchFile,
  InlineCodeSpan,
  ToolDisplay,
  ToolDisplayBlock,
  ToolDisplayPatchFile,
  ToolDisplayPatchLine,
  ToolDisplayIcon,
  ToolDisplayStatus,
  ToolTranscriptUpdate,
} from "./types.js"
export { TOOL_DISPLAY_ICON_GLYPHS, toolDisplayIcon, toolDisplayTitle } from "./tool-title.js"
export {
  mergeToolTranscriptUpdate,
  parseToolTranscriptUpdate,
  splitInlineCodeSpans,
} from "./transcript-update.js"

export function formatToolTranscriptUpdate(update: ToolTranscriptUpdate) {
  for (const formatter of [
    formatApplyPatchTranscriptUpdate,
    formatTodoTranscriptUpdate,
    formatReadTranscriptUpdate,
    formatGrepTranscriptUpdate,
  ]) {
    const formatted = formatter(update)
    if (formatted) {
      return formatted
    }
  }

  const sections: string[] = []
  const status = nonEmpty(update.status)
  sections.push(`**${toolDisplayTitle(update)}**${formatToolPlacementBadge(update.placement)}${formatToolStatusBadge(status)}`)

  const title = nonEmpty(update.title)
  const description = nonEmpty(update.description)
  const text = nonEmpty(update.text)
  const output = nonEmpty(trimTrailingNewlines(stripToolImageSourceLines(renderDetail(unwrapMcpResult(update.output)))))
  const error = nonEmpty(update.error)
  const raw = nonEmpty(renderDetail(update.raw))

  if (title && title !== description) {
    sections.push(title)
  }
  if (description) {
    sections.push(description)
  }

  const command = readCommand(update.input)
  if (command) {
    sections.push(`**Command**\n\`\`\`bash\n$ ${command}\n\`\`\``)
  } else {
    const renderedInput = renderInput(update.input)
    if (renderedInput) {
      sections.push(renderToolBlock(update, "Input", renderedInput))
    }
  }

  if (text && !sections.includes(text)) {
    sections.push(text)
  }
  if (output && !sections.includes(output)) {
    sections.push(renderToolBlock(update, "Output", output))
  }
  if (error && error !== output && !sections.includes(error)) {
    sections.push(renderLabeledCodeBlock("Error", error, "text"))
  }
  if (raw && !sections.includes(raw) && raw !== output && raw !== text) {
    sections.push(renderToolBlock(update, "Details", raw))
  }

  return sections.join("\n\n")
}

export function formatToolDisplay(update: ToolTranscriptUpdate): ToolDisplay {
  const tool = nonEmpty(update.tool) ?? "tool"
  const status = nonEmpty(update.status) ?? undefined
  const markdown = formatToolTranscriptUpdate(update)
  const patchFiles = readApplyPatchFiles(update)
  const readBlock = readToolDisplayReadBlock(update)
  const blocks: ToolDisplayBlock[] = []

  if (patchFiles.length > 0) {
    blocks.push({
      kind: "patch",
      files: patchFiles.map((file) => ({
        ...file,
        previewLines: buildApplyPatchNewPreview(file),
      })),
    })
  } else if (readBlock) {
    blocks.push(readBlock)
  } else {
    const command = readCommand(update.input)
    const output = nonEmpty(trimTrailingNewlines(stripToolImageSourceLines(renderDetail(unwrapMcpResult(update.output)))))
    const text = nonEmpty(update.text)
    const error = nonEmpty(update.error)
    const named = readNamedEditFile(update)
    if (command) {
      blocks.push({ kind: "code", language: "bash", text: `$ ${command}` })
    }
    // What the call was asked, then what came back; a file write the call says nothing more of opens to the file it names.
    const input = command || (named && !output && !text && !error) ? { blocks: [], labelled: false } : toolInputBlocks(update, Boolean(output || text || error))
    blocks.push(...input.blocks)
    if (text) {
      blocks.push({ kind: "text", text })
    }
    if (output) {
      if (input.labelled) {
        blocks.push(toolOutputLabel())
      }
      blocks.push(...searchResultBlocks(update, output) ?? [{
        kind: "code",
        language: guessToolBlockLanguage(update, "Output", output),
        text: output,
      }])
    }
    if (error && trimTrailingNewlines(error) !== output) {
      const sentence = mcpFailureSentence(error)
      blocks.push(sentence ? { kind: "text", text: sentence } : { kind: "code", language: "text", text: error })
    }
    if (blocks.length === 0 && named) {
      blocks.push({ kind: "patch", files: [{ ...named, previewLines: buildApplyPatchNewPreview(named) }] })
    }
    // A call that says nothing else still shows what it holds; one with nothing to show has no content and no chevron.
    const raw = nonEmpty(renderDetail(update.raw))
    if (blocks.length === 0 && raw) {
      blocks.push({ kind: "code", language: guessCodeFenceLanguage(raw), text: raw })
    }
  }

  for (const src of readToolImages(update)) {
    blocks.push({ kind: "image", src })
  }
  const omitted = readOmittedToolImages(update)
  if (omitted > 0) {
    blocks.push({ kind: "text", text: omitted === 1 ? "Image omitted (too large)" : `${omitted} images omitted (too large)` })
  }

  const summary = summarizeToolDisplay(update, patchFiles, markdown)
  const title = toolDisplayTitleWithPlacement(toolDisplayTitle(update, patchFiles), update.placement)
  return {
    version: 1,
    tool,
    ...(status ? { status } : {}),
    icon: toolDisplayIcon(update, patchFiles),
    title,
    summary,
    collapsed: {
      title: `${title}${formatToolStatusBadge(status)}`,
      summary,
    },
    blocks,
  }
}

// A tool result arrives as [{"type":"text","text":...}] or {"content":[...],"_meta":...}; a person reads only the text.
function unwrapMcpResult(output: unknown): unknown {
  const value = normalizeJsonLike(output)
  const parts = Array.isArray(value) ? value : isObjectValue(value) ? value.content : null
  if (!Array.isArray(parts) || parts.length === 0 || !parts.every(isObjectValue)) return output
  const texts = parts.flatMap((part) => {
    if (part.type === "text" && typeof part.text === "string" && part.text.trim()) return [part.text]
    // An embedded resource is part of the answer: its address and, when it carries text, that text.
    const resource = part.type === "resource" && isObjectValue(part.resource) ? part.resource : null
    if (!resource) return []
    const lines = [resource.uri, resource.text].filter((line): line is string => typeof line === "string" && line.trim().length > 0)
    return lines.length > 0 ? [lines.join("\n")] : []
  })
  return texts.length > 0 ? texts.join("\n\n") : output
}

// Claude Code prepends synthetic "[Image: source: <local path>]" lines to tool result text alongside image blocks.
function stripToolImageSourceLines(value: string): string {
  if (!value.includes("[Image:")) return value
  return value
    .split(/\r?\n/)
    .filter((line) => !/^\[Image:\s*source:\s*(?:\/|[A-Za-z]:\\|~\/)[^\]]+\]$/.test(line.trim()))
    .join("\n")
    .trim()
}

// A transport failure ("Mcp error: -32000: local transport ... failed: ...") is the runtime's wording, not the person's.
function mcpFailureSentence(error: string): string | null {
  if (!/^Mcp error\b/i.test(error.trim())) return null
  return /invalid tool arguments/i.test(error) ? "The tool could not run: its arguments were not valid." : "The tool call failed."
}

function readToolImages(update: ToolTranscriptUpdate): string[] {
  const images = update.images
  if (!Array.isArray(images)) {
    return []
  }
  return images.filter((image): image is string => typeof image === "string" && /^data:image\/(?:png|jpe?g|gif|webp);base64,/i.test(image)).slice(0, 4)
}

// The kernel counts the images of a result it could not carry whole.
function readOmittedToolImages(update: ToolTranscriptUpdate): number {
  const omitted = update.images_omitted
  return typeof omitted === "number" && Number.isSafeInteger(omitted) && omitted > 0 ? omitted : 0
}

function toolDisplayTitleWithPlacement(title: string, placement: unknown) {
  const label = toolPlacementLabel(placement)
  return label ? `${label} · ${title}` : title
}

function formatToolPlacementBadge(placement: unknown) {
  const label = toolPlacementLabel(placement)
  return label ? ` · ${label.toUpperCase()}` : ""
}

function toolPlacementLabel(placement: unknown) {
  if (placement === "home-proxy" || placement === "worker-local" || placement === "skill snapshot") {
    return placement
  }
  return null
}

function summarizeToolDisplay(update: ToolTranscriptUpdate, patchFiles: ApplyPatchFile[], markdown: string) {
  if (patchFiles.length > 0) {
    if (patchFiles.length === 1) {
      return patchFiles[0]!.title
    }
    return `${patchFiles.length} files`
  }
  const command = readCommand(update.input)
  if (command) {
    return `$ ${command}`
  }
  const readInput = readReadInput(update.input)
  if (isNativeReadTool(update.tool) && readInput?.filePath) {
    return `${readInput.filePath}${formatReadWindow(readInput)}`
  }
  return nonEmpty(update.description)
    ?? summaryProviderTitle(update)
    ?? firstLine(update.text)
    ?? plainMarkdownLine(firstLine(markdown))
    ?? firstLine(update.output)
    ?? firstLine(update.error)
    ?? ""
}

// OpenCode titles a file tool with the path relative to its workspace
// ("../../tmp/a.txt"); the row title already names that file.
function summaryProviderTitle(update: ToolTranscriptUpdate) {
  const title = nonEmpty(update.title)
  const input = update.input && typeof update.input === "object" ? update.input as Record<string, unknown> : null
  const path = [input?.filePath, input?.file_path, input?.path].find((value): value is string => typeof value === "string" && value.trim() !== "")
  const base = (value: string) => value.trim().split(/[\\/]/).pop()
  return title && path && base(title) === base(path) ? null : title
}

function firstLine(value: unknown) {
  if (typeof value !== "string") {
    return null
  }
  return nonEmpty(value.split(/\r?\n/)[0])
}

function plainMarkdownLine(value: string | null) {
  return value?.replace(/\*\*/g, "").replace(/`/g, "")
}

function readCommand(input: unknown) {
  if (!input || typeof input !== "object") {
    return null
  }
  // Codex's own `exec_command` takes `cmd`; an imported history has no other command field.
  const { command, cmd } = input as { command?: unknown; cmd?: unknown }
  const text = command ?? cmd
  if (Array.isArray(text)) {
    const parts = text.filter((part): part is string => typeof part === "string")
    return parts.length > 0 ? parts.join(" ") : null
  }
  return typeof text === "string" && text.trim() ? text : null
}

function renderInput(input: unknown) {
  if (input == null) {
    return null
  }
  if (typeof input === "string") {
    return input.trim() ? input : null
  }
  if (typeof input !== "object") {
    return String(input)
  }
  if (Array.isArray(input) && input.length === 0) {
    return null
  }
  if (!Array.isArray(input) && Object.keys(input).length === 0) {
    return null
  }
  try {
    return JSON.stringify(input, null, 2)
  } catch {
    return String(input)
  }
}

type TodoItem = {
  content?: unknown
  status?: unknown
}

type WebFetchInput = {
  format?: unknown
}

function formatTodoTranscriptUpdate(update: ToolTranscriptUpdate) {
  if (update.tool !== "todowrite") {
    return null
  }

  const todos = readTodos(update.input) ?? readTodos(update.output) ?? readTodos(update.raw)
  if (!todos) {
    return null
  }

  const remaining = todos.filter((todo) => todo.status !== "completed" && todo.status !== "cancelled").length
  const lines = [`**Todo list**${formatToolStatusBadge(nonEmpty(update.status))}`, `Remaining: ${remaining} ${remaining === 1 ? "todo" : "todos"}`]

  for (const todo of todos) {
    const content = typeof todo.content === "string" ? todo.content.trim() : ""
    if (!content) {
      continue
    }
    lines.push(`${todo.status === "completed" ? "- [x]" : todo.status === "cancelled" ? "- [-]" : "- [ ]"} ${content}`)
  }

  return lines.join("\n")
}

function readTodos(value: unknown, allowJsonString = true): TodoItem[] | null {
  if (value == null) {
    return null
  }
  if (typeof value === "string") {
    if (!allowJsonString) {
      return null
    }
    try {
      return readTodos(JSON.parse(value), false)
    } catch {
      return null
    }
  }
  if (Array.isArray(value)) {
    return value.filter(isTodoItem)
  }
  if (typeof value !== "object") {
    return null
  }
  if (!("todos" in value)) {
    return null
  }
  const todos = (value as { todos?: unknown }).todos
  return Array.isArray(todos) ? todos.filter(isTodoItem) : null
}

function isTodoItem(value: unknown): value is TodoItem {
  return Boolean(value) && typeof value === "object"
}

function renderToolBlock(update: ToolTranscriptUpdate, label: string, content: string) {
  const embedded = parseEmbeddedFileBlock(content)
  if (embedded) {
    return [`**${label}**`, renderPathCodeBlock(embedded.filePath, embedded.content, embedded.rootPath)].join("\n")
  }

  const filePath = inferToolFilePath(update, label)
  if (filePath) {
    return [`**${label}**`, renderPathCodeBlock(filePath, content)].join("\n")
  }

  return renderLabeledCodeBlock(label, content, guessToolBlockLanguage(update, label, content))
}

function guessCodeFenceLanguage(value: string) {
  const trimmed = value.trim()
  if (!trimmed) {
    return "text"
  }
  if ((trimmed.startsWith("{") && trimmed.endsWith("}")) || (trimmed.startsWith("[") && trimmed.endsWith("]"))) {
    return "json"
  }
  if (trimmed.includes("</") || trimmed.includes("<content>")) {
    return "xml"
  }
  if (trimmed.includes("diff --git") || /^@@ /m.test(trimmed)) {
    return "diff"
  }
  if (/^\s*(SELECT|INSERT|UPDATE|DELETE)\b/i.test(trimmed)) {
    return "sql"
  }
  return "text"
}

function guessToolBlockLanguage(update: ToolTranscriptUpdate, label: string, content: string) {
  const embedded = parseEmbeddedFileBlock(content)
  if (embedded) {
    return guessPathFenceLanguage(embedded.filePath)
  }
  const filePath = inferToolFilePath(update, label)
  if (filePath && label !== "Input") {
    return guessPathFenceLanguage(filePath)
  }
  if (label === "Input") {
    return guessInputFenceLanguage(update.input, content)
  }
  if (update.tool === "webfetch") {
    const format = readWebFetchFormat(update.input)
    if (format === "markdown") {
      return "markdown"
    }
    if (format === "html") {
      return "html"
    }
  }
  return guessCodeFenceLanguage(content)
}

function guessInputFenceLanguage(input: unknown, content: string) {
  if (typeof input === "string" && input.trim()) {
    return guessCodeFenceLanguage(content)
  }
  if (!input || typeof input !== "object") {
    return guessCodeFenceLanguage(content)
  }
  return "json"
}

function readWebFetchFormat(input: unknown) {
  if (!input || typeof input !== "object") {
    return null
  }
  const format = (input as WebFetchInput).format
  if (format === "markdown" || format === "html" || format === "text") {
    return format
  }
  return null
}

function inferToolFilePath(update: ToolTranscriptUpdate, label: string) {
  if (update.tool === "webfetch" || label === "Input") {
    return null
  }
  return readToolFilePath(update.input) ?? readToolFilePath(update.raw)
}

function readToolFilePath(value: unknown): string | null {
  if (!value) {
    return null
  }
  if (typeof value === "string") {
    return parseEmbeddedFileBlock(value)?.filePath ?? null
  }
  if (typeof value !== "object") {
    return null
  }

  const record = value as Record<string, unknown>
  for (const key of ["filePath", "filepath", "filename", "file", "target", "destination", "source"]) {
    const candidate = record[key]
    if (typeof candidate === "string" && looksLikeFilePath(candidate)) {
      return candidate.trim()
    }
  }

  const path = record.path
  if (typeof path === "string" && looksLikeFilePath(path)) {
    return path.trim()
  }

  return null
}

function looksLikeFilePath(value: string) {
  const trimmed = value.trim()
  if (!trimmed || trimmed.endsWith("/")) {
    return false
  }
  if (guessPathFenceLanguage(trimmed) !== "text") {
    return true
  }
  return trimmed.includes("/") && /\.[a-z0-9]+$/i.test(trimmed)
}
