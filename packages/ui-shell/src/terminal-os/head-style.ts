// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Installs a lazy surface's CSS into document.head once per document (never removed on unmount),
// so reopening a phone sheet, floating assistant, or Settings never re-parses stylesheets or forces a full-shell style recalc.
const installed = new WeakMap<Document, Set<string>>()

export function ensureHeadStyle(doc: Document | null | undefined, id: string, css: string): void {
  if (!doc?.head) return
  let seen = installed.get(doc)
  if (!seen) {
    seen = new Set()
    installed.set(doc, seen)
  }
  if (seen.has(id)) return
  seen.add(id)
  if (doc.head.querySelector(`style[data-chariox-sheet="${id}"]`)) return
  const sheet = doc.createElement("style")
  sheet.dataset.charioxSheet = id
  sheet.textContent = css
  doc.head.append(sheet)
}

export function warmHeadStyle(id: string, css: string): void {
  if (typeof document !== "undefined") ensureHeadStyle(document, id, css)
}
