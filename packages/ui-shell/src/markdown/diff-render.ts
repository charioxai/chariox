// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { diffView, parseUnifiedDiff, type DiffFileView, type DiffRow } from "./diff-view.js"

// (PANE-09, R16): Codex-style diff HTML for ```diff fences and
// tool patches: "Edited path (+N −M)", per-file rows for multi-file changes,
// one line-number gutter, tinted added/removed lines and ⋮ between hunks.

export type PatchFileInput = {
  readonly kind: DiffFileView["change"]
  readonly filePath: string
  readonly title?: string
  readonly diff: string | null
}

const COMMON_TITLE_VERBS = ["Patched ", "Created ", "Deleted ", "Edited ", "Wrote "] as const
const MAX_INLINE_DIFF_ROWS = 400
const HTML_ESCAPE_PATTERN = /[&<>"']/
const HTML_ESCAPE_GLOBAL = /[&<>"']/g

function isCommonPatchTitle(title: string, filePath: string): boolean {
  for (let i = 0; i < COMMON_TITLE_VERBS.length; i++) {
    const prefix = COMMON_TITLE_VERBS[i]!
    if (title.length === prefix.length + filePath.length && title.startsWith(prefix) && title.endsWith(filePath)) return true
  }
  return false
}

export function renderUnifiedDiffHtml(text: string): string {
  return renderDiffHtml(parseUnifiedDiff(text))
}

export function renderPatchFilesDiffHtml(files: readonly PatchFileInput[]): string {
  const views = new Array<DiffFileView>(files.length)
  for (let i = 0; i < files.length; i++) {
    const file = files[i]!
    const parsed = file.diff === null ? null : parseUnifiedDiff(file.diff)
    const rows: DiffRow[] = []
    if (file.title && !isCommonPatchTitle(file.title, file.filePath)) {
      rows.push({ kind: "meta", text: file.title })
    }
    let additions = 0
    let deletions = 0
    if (parsed !== null) {
      for (let j = 0; j < parsed.length; j++) {
        const part = parsed[j]!
        additions += part.additions
        deletions += part.deletions
        for (let k = 0; k < part.rows.length; k++) rows.push(part.rows[k]!)
      }
    }
    views[i] = {
      path: file.filePath,
      previousPath: parsed?.[0]?.previousPath ?? null,
      change: file.kind,
      additions,
      deletions,
      rows,
    }
  }
  return renderDiffHtml(views)
}

export function renderDiffHtml(files: readonly DiffFileView[]): string {
  const view = diffView(files)
  const header = `<div class="freeform-diff-header"><span class="freeform-diff-verb">${escapeHtml(view.verb)}</span>${view.target ? ` <span class="freeform-diff-target">${escapeHtml(view.target)}</span>` : ""} ${stat(view.additions, view.deletions)}</div>`
  const multiple = files.length > 1
  let body = ""
  for (let i = 0; i < files.length; i++) {
    const file = files[i]!
    const fileRow = multiple
      ? `<div class="freeform-diff-file"><span class="freeform-diff-path">${escapeHtml(file.path ?? "diff")}</span> ${stat(file.additions, file.deletions)}</div>`
      : ""
    let rowsHtml: string
    if (file.rows.length > 0) {
      const shown = file.rows.length < MAX_INLINE_DIFF_ROWS ? file.rows.length : MAX_INLINE_DIFF_ROWS
      rowsHtml = ""
      for (let j = 0; j < shown; j++) rowsHtml += renderRow(file.rows[j]!)
    } else {
      rowsHtml = `<div class="freeform-diff-meta">${file.change === "delete" ? "file deleted" : "no textual changes"}</div>`
    }
    const overflow = file.rows.length > MAX_INLINE_DIFF_ROWS ? renderRemainingRows(file.rows, MAX_INLINE_DIFF_ROWS) : ""
    body += `${fileRow}<div class="freeform-diff-lines" tabindex="0">${rowsHtml}</div>${overflow}`
  }
  return `<div class="freeform-diff" data-diff-additions="${view.additions}" data-diff-deletions="${view.deletions}">${header}${body}</div>`
}

function renderRow(row: DiffRow): string {
  if (row.kind === "gap") return `<div class="freeform-diff-gap" aria-label="unchanged lines">⋮</div>`
  if (row.kind === "meta") return `<div class="freeform-diff-meta">${escapeHtml(row.text)}</div>`
  const sign = row.line === "added" ? "+" : row.line === "removed" ? "-" : ""
  return `<div class="freeform-diff-row" data-kind="${row.line}"><span class="freeform-diff-ln">${row.number ?? ""}</span><span class="freeform-diff-sign">${sign}</span><span class="freeform-diff-code">${escapeHtml(row.text)}</span></div>`
}

function stat(additions: number, deletions: number): string {
  return `<span class="freeform-diff-stat">(<span class="freeform-diff-add">+${additions}</span> <span class="freeform-diff-del">−${deletions}</span>)</span>`
}

function escapeHtml(value: string): string {
  if (!HTML_ESCAPE_PATTERN.test(value)) return value
  return value.replace(HTML_ESCAPE_GLOBAL, (match) => `&#${match.charCodeAt(0)};`)
}

function renderRemainingRows(rows: readonly DiffRow[], start: number): string {
  const remaining = rows.length - start
  if (remaining <= 0) return ""
  const lines = new Array<string>(remaining)
  for (let i = start; i < rows.length; i++) {
    const row = rows[i]!
    lines[i - start] = row.kind === "gap" ? "⋮" : row.kind === "meta" ? row.text : `${row.number ?? ""} ${row.line === "added" ? "+" : row.line === "removed" ? "-" : " "} ${row.text}`
  }
  return `<details class="freeform-diff-overflow"><summary>Show ${remaining} remaining lines</summary><pre tabindex="0">${escapeHtml(lines.join("\n"))}</pre></details>`
}
