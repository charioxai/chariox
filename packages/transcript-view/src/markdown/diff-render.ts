import { patchFileView } from "@chariox/tool-display"
import { diffStat, diffView, parseUnifiedDiff, type DiffFileView, type DiffRow } from "./diff-view.js"

// MP-08 / MP-10 (PANE-09, R16): Codex-style diff HTML for ```diff fences and
// tool patches: "Edited path (+N −M)", per-file rows for multi-file changes,
// one line-number gutter, tinted added/removed lines and ⋮ between hunks.

export type PatchFileInput = {
  readonly kind: DiffFileView["change"]
  readonly filePath: string
  readonly title?: string
  readonly diff: string | null
  /** What a change without a diff is (a binary file's size, a move's target). */
  readonly note?: string | undefined
}

export function renderUnifiedDiffHtml(text: string): string {
  return renderDiffHtml(parseUnifiedDiff(typeof text === "string" ? text : ""))
}

export function renderPatchFilesDiffHtml(files: readonly PatchFileInput[]): string {
  return renderDiffHtml(Array.isArray(files) ? files.map(patchFileView) : [])
}

function nonNegativeCount(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) && value > 0 ? Math.trunc(value) : 0
}

export function renderDiffHtml(files: readonly DiffFileView[]): string {
  const safeFiles = Array.isArray(files) ? files : []
  const view = diffView(safeFiles)
  const additions = nonNegativeCount(view.additions)
  const deletions = nonNegativeCount(view.deletions)
  const header = `<div class="freeform-diff-header"><span class="freeform-diff-verb">${escapeHtml(view.verb)}</span>${view.target ? ` <span class="freeform-diff-target">${escapeHtml(view.target)}</span>` : ""} ${stat(additions, deletions)}</div>`
  const body = safeFiles.map((file) => {
    const fileRows = Array.isArray(file.rows) ? file.rows : []
    const fileRow = safeFiles.length > 1
      ? `<div class="freeform-diff-file"><span class="freeform-diff-path">${escapeHtml(file.path ?? "diff")}</span> ${stat(nonNegativeCount(file.additions), nonNegativeCount(file.deletions))}</div>`
      : ""
    const rows = fileRows.length > 0
      ? fileRows.slice(0, 400).map(renderRow).join("")
      : `<div class="freeform-diff-meta">${file.change === "delete" ? "file deleted" : "no textual changes"}</div>`
    return `${fileRow}<div class="freeform-diff-lines" tabindex="0">${rows}</div>${renderRemainingRows(fileRows.slice(400))}`
  }).join("")
  return `<div class="freeform-diff" data-diff-additions="${additions}" data-diff-deletions="${deletions}">${header}${body}</div>`
}

function renderRow(row: DiffRow): string {
  if (row.kind === "gap") return `<div class="freeform-diff-gap" aria-label="unchanged lines">⋮</div>`
  if (row.kind === "meta") return `<div class="freeform-diff-meta">${escapeHtml(row.text)}</div>`
  const sign = row.line === "added" ? "+" : row.line === "removed" ? "-" : ""
  const lineNumber = typeof row.number === "number" && Number.isFinite(row.number) ? row.number : ""
  return `<div class="freeform-diff-row" data-kind="${escapeHtml(row.line)}"><span class="freeform-diff-ln">${lineNumber}</span><span class="freeform-diff-sign">${sign}</span><span class="freeform-diff-code">${escapeHtml(row.text)}</span></div>`
}

function stat(additions: number, deletions: number): string {
  const [plus = "+0", minus = "−0"] = diffStat(nonNegativeCount(additions), nonNegativeCount(deletions)).slice(1, -1).split(" ")
  return `<span class="freeform-diff-stat">(<span class="freeform-diff-add">${escapeHtml(plus)}</span> <span class="freeform-diff-del">${escapeHtml(minus)}</span>)</span>`
}

function escapeHtml(value: string): string {
  if (typeof value !== "string") return ""
  return value.replace(/[&<>"']/g, (match) => `&#${match.charCodeAt(0)};`)
}

function renderRemainingRows(rows: readonly DiffRow[]): string {
  if (rows.length === 0) return ""
  const text = rows.map(row => row.kind === "gap" ? "⋮" : row.kind === "meta" ? row.text : `${row.number ?? ""} ${row.line === "added" ? "+" : row.line === "removed" ? "-" : " "} ${row.text}`).join("\n")
  return `<details class="freeform-diff-overflow"><summary>Show ${rows.length} remaining lines</summary><pre tabindex="0">${escapeHtml(text)}</pre></details>`
}
