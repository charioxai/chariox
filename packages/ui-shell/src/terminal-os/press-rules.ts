// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

// Which of the shell's rules wait for a surface that only a press opens. A rule waits when every one of its selectors needs one of these
// classes or data attributes: it can match nothing before such a surface is on screen. A built shell leaves those rules out of the first
// package (build.mjs) and they come with the first module that needs them (press-styles.ts). press-styles.test.ts keeps the list true:
// every module that writes one of these names imports press-styles.js, and no rule for a name only those modules write stays behind.
export const pressClasses: ReadonlySet<string> = new Set(`
  account-menu-layer agent-details-actions agent-details-option-list agent-option-after-turn agent-option-choice-label agent-option-value
  agent-usage-alert agent-usage-alert-btn agent-usage-alert-error agent-usage-alert-input agent-usage-alert-row agent-usage-alert-unit
  apply-to-all-machines-row apps-launcher-grid apps-launcher-sheet arrangement-column arrangement-glyph arrangement-preset arrangement-window
  calendar-agenda-row calendar-agenda-time calendar-agenda-title calendar-day-cell calendar-day-dot calendar-day-num calendar-grid
  calendar-heading-button calendar-new-entry calendar-popover-actions calendar-popover-header calendar-week-num calendar-weekday
  command-search create-room-button custom-grid-stepper data-customize-tree data-empty-apps data-kernel-needs-update data-new-room
  data-new-workflow-room data-room-invite data-row data-settings-installed-app desk-audio-button desk-card desk-card-actions desk-card-preview
  desk-preview-surface desk-preview-window desktop-add-icon device-setting-row device-settings-note device-settings-row-actions device-settings-section
  device-slider device-slider-head device-slider-row device-slider-value device-switch device-switch-row dock-tile-menu machine-settings-rows machine-setup-error mini-avatar
  model-chooser-empty model-chooser-input model-chooser-list model-chooser-menu model-chooser-mode-bar model-chooser-mode-btn model-chooser-mode-choices
  model-chooser-mode-label model-chooser-search model-chooser-section model-chooser-service new-room-actions new-room-retry new-room-scroll
  new-room-status new-workflow-surface pane-find-count project-room-grid project-room-tile project-view prompt-file-capturing
  prompt-file-capturing-frame prompt-file-edit prompt-file-glyph prompt-file-name prompt-file-remove prompt-file-tile prompt-setting-machine
  provider-account provider-account-copy provider-account-list provider-account-name provider-account-usage provider-usage-track room-collaborators-actions room-collaborators-empty room-history-card room-history-list room-history-view room-invite-access
  room-settings-section room-setup-label room-setup-list room-setup-row room-window-settings-menu secret-key-field secret-key-icon-btn
  secret-key-paste settings-account-body settings-accounts-kernel settings-add-kernel settings-app-auto-update-failure
  settings-app-auto-update-note settings-app-more settings-app-row-main settings-app-uninstall-menu
  settings-inline-add settings-kernel settings-kernel-management-row settings-kernel-offline settings-kernel-program settings-kernels
  settings-machine-update-actions settings-machine-update-copy settings-machine-update-guide shortcut-list shortcut-row shortcut-sheet
  status-row-actions store-card-icon store-filter-chip store-verified-check variant-chooser-section variant-chooser-section-divided
  window-menu-copy window-menu-reference window-menu-reveal window-reference-menu
  workflow-extension-copy workflow-extension-toggle workflow-extensions-loading workflow-extensions-section workflow-extensions-settings
  workflow-inspector workflow-inspector-body workflow-inspector-head
`.trim().split(/\s+/))

/** Rules cut out of a sheet, each with the place in what is left where it stood, in order. */
export type PressPieces = readonly (readonly [at: number, rules: string])[]

/** The names a selector needs: those inside :is(), :not(), :where() and :has() are not needed for it to match. */
function neededNames(selector: string): string[] {
  let outer = "", depth = 0
  for (let i = 0; i < selector.length; i++) {
    const group = depth === 0 ? /^:(?:is|not|where|has)\(/.exec(selector.slice(i)) : null
    if (group) { depth = 1; i += group[0].length - 1; continue }
    if (depth === 0) outer += selector[i]
    else if (selector[i] === "(") depth++
    else if (selector[i] === ")") depth--
  }
  return [...outer.matchAll(/\.(-?[A-Za-z_][\w-]*)|\[(data-[\w-]+)/g)].map(match => match[1] ?? match[2]!)
}

/** Where the quoted text or comment that starts at `i` ends, or `i` when neither does. */
function skipped(css: string, i: number): number {
  const first = css[i]
  if (first === "/" && css[i + 1] === "*") { const end = css.indexOf("*/", i + 2); return end < 0 ? css.length : end + 2 }
  if (first !== "\"" && first !== "'") return i
  let end = i + 1
  while (end < css.length && css[end] !== first) end += css[end] === "\\" ? 2 : 1
  return end + 1
}

/** The selectors of a rule's head, split at the commas of the list itself. */
function selectorList(head: string): string[] {
  const list: string[] = []
  let depth = 0, from = 0
  for (let i = 0; i < head.length; i++) {
    const past = skipped(head, i)
    if (past !== i) { i = past - 1; continue }
    if (head[i] === "(" || head[i] === "[") depth++
    else if (head[i] === ")" || head[i] === "]") depth--
    else if (head[i] === "," && depth === 0) { list.push(head.slice(from, i)); from = i + 1 }
  }
  list.push(head.slice(from))
  return list
}

/** Where the block opened at `open` ends, just past its closing brace. */
function blockEnd(css: string, open: number): number {
  let depth = 0
  for (let i = open; i < css.length; i++) {
    const past = skipped(css, i)
    if (past !== i) { i = past - 1; continue }
    if (css[i] === "{") depth++
    else if (css[i] === "}" && --depth === 0) return i + 1
  }
  return css.length
}

/** Takes the waiting rules out of a sheet. Putting each piece back at its place gives the sheet again, character for character. */
export function splitPressRules(css: string, names: ReadonlySet<string> = pressClasses): { readonly kept: string; readonly pieces: PressPieces } {
  const cuts: [number, number][] = []
  const walk = (from: number, to: number): void => {
    let start = from, parens = 0
    for (let i = from; i < to; i++) {
      const past = skipped(css, i)
      if (past !== i) { if (css[i] === "/" && !css.slice(start, i).trim()) start = past; i = past - 1; continue }
      const char = css[i]
      if (char === "(") parens++
      else if (char === ")") parens--
      else if (char === ";" && parens === 0) start = i + 1
      else if (char === "{") {
        const head = css.slice(start, i), end = blockEnd(css, i), name = head.trimStart()
        if (/^@(?:media|container|supports|layer)\b/.test(name)) walk(i + 1, end - 1)
        else if (!name.startsWith("@") && selectorList(head).every(selector => neededNames(selector).some(needed => names.has(needed)))) {
          const last = cuts[cuts.length - 1]
          if (last && last[1] === start) last[1] = end
          else cuts.push([start, end])
        }
        start = end
        i = end - 1
      }
    }
  }
  walk(0, css.length)
  let kept = "", at = 0
  const pieces: [number, string][] = []
  for (const [from, to] of cuts) {
    kept += css.slice(at, from)
    pieces.push([kept.length, css.slice(from, to)])
    at = to
  }
  return { kept: kept + css.slice(at), pieces }
}
