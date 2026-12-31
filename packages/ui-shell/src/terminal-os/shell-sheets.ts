// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { PressPieces } from "./press-rules.js"
import { terminalOsStylesAfterWorkflows, terminalOsStylesBeforeWorkflows } from "./styles.js"

// Rules that load with their code: the agent presence layer's (ui-actions/agent-presence-styles.ts), the Workflows window's
// (workflows/workflow-workbench-styles.ts), the agents panel's own (agents-panel/agents-panel-more-styles.ts) and the Browser's
// (kernel-browser/browser-styles.ts; first, because they stood in the page's sheet, before every rule of the shell). Each shell keeps a
// slot for them where they stood when all were one sheet, so the cascade is the same: the agent presence layer's and the Workflows
// window's between the workflow rules other windows share and the shell's own rules, the agents panel's after the shell's own.
// The rules of the surfaces only a press opens are different: they stay where they were inside the two base sheets (press-styles.ts).
type LateSheet = "browser" | "agent-presence" | "project-flyout" | "workflow" | "overviews" | "carry" | "floating-prompt" | "settings" | "tab-arrangement" | "interaction-cards" | "notification-menus" | "agents-panel"
const slots: Record<LateSheet, Set<HTMLStyleElement>> = { browser: new Set(), "agent-presence": new Set(), "project-flyout": new Set(), workflow: new Set(), overviews: new Set(), carry: new Set(), "floating-prompt": new Set(), settings: new Set(), "tab-arrangement": new Set(), "interaction-cards": new Set(), "notification-menus": new Set(), "agents-panel": new Set() }
const installed: Record<LateSheet, string> = { browser: "", "agent-presence": "", "project-flyout": "", workflow: "", overviews: "", carry: "", "floating-prompt": "", settings: "", "tab-arrangement": "", "interaction-cards": "", "notification-menus": "", "agents-panel": "" }

// The two base sheets as they read now: a built shell starts them without the press-opened surfaces' rules.
const base: [string, string] = [terminalOsStylesBeforeWorkflows, terminalOsStylesAfterWorkflows]
// The font rules that start the first of them have a sheet of their own: a browser that gets a sheet with font rules anew loads the
// fonts anew, and the text would flash.
const fonts = /^(?:\s*@font-face\s*\{[^}]*\})*/.exec(terminalOsStylesBeforeWorkflows)![0]
const shown = (index: 0 | 1): string => index === 0 ? base[0].slice(fonts.length) : base[1]
const baseSheets: readonly [Set<HTMLStyleElement>, Set<HTMLStyleElement>] = [new Set(), new Set()]

/** Puts the shell's sheets into the document's head; the returned function takes them out. */
export function mountShellSheets(document: Document): () => void {
  const parts: readonly ({ readonly styles: string } | { readonly base: 0 | 1 } | { readonly late: LateSheet })[] = [{ late: "browser" }, { styles: fonts }, { base: 0 }, { late: "agent-presence" }, { late: "project-flyout" }, { late: "workflow" }, { late: "overviews" }, { late: "carry" }, { base: 1 }, { late: "floating-prompt" }, { late: "settings" }, { late: "tab-arrangement" }, { late: "interaction-cards" }, { late: "notification-menus" }, { late: "agents-panel" }]
  const sheets = parts.map(part => {
    const sheet = document.createElement("style")
    if ("late" in part) { sheet.textContent = installed[part.late]; slots[part.late].add(sheet) }
    else if ("styles" in part) sheet.textContent = part.styles
    else { sheet.textContent = shown(part.base); baseSheets[part.base].add(sheet) }
    return sheet
  })
  // Keep base shell stylesheets strictly before any deferred surface sheet pre-warmed during startup
  // (e.g., phone-shell / phone-prompt preloaded on narrow viewports) so cascade order never depends on load path.
  const firstDeferred = document.head.querySelector("style[data-chariox-sheet]")
  if (firstDeferred) firstDeferred.before(...sheets)
  else document.head.append(...sheets)
  return () => {
    for (const sheet of sheets) {
      for (const slot of [...Object.values(slots), ...baseSheets]) slot.delete(sheet)
      sheet.remove()
    }
  }
}

/** Fills a late slot of every mounted shell, and of shells mounted later. */
function install(late: LateSheet, styles: string): void {
  installed[late] = styles
  for (const slot of slots[late]) slot.textContent = styles
}

let pressInstalled = false
export const pressStylesInstalled = (): boolean => pressInstalled

/** Puts the rules cut out of the base sheets back, each where it stood, in every mounted shell and in shells mounted later. */
export function installPressStyles(pieces: readonly [before: PressPieces, after: PressPieces]): void {
  // Once only: the places are counted in the sheets without these rules.
  if (pressInstalled) return
  pressInstalled = true
  for (const index of [0, 1] as const) {
    if (!pieces[index].length) continue
    let whole = "", at = 0
    for (const [place, rules] of pieces[index]) { whole += base[index].slice(at, place) + rules; at = place }
    base[index] = whole + base[index].slice(at)
    for (const sheet of baseSheets[index]) sheet.textContent = shown(index)
  }
}

/** The shell's base rules as they read now, for a copy that changes them. In a built shell those of the press-opened surfaces may not be in yet. */
export const shellStylesNow = (): string => base[0] + base[1]

export const installBrowserStyles = (styles: string): void => install("browser", styles)
export const installAgentPresenceStyles = (styles: string): void => install("agent-presence", styles)
export const installProjectFlyoutStyles = (styles: string): void => install("project-flyout", styles)
export const installWorkflowWorkbenchStyles = (styles: string): void => install("workflow", styles)
export const installOverviewStyles = (styles: string): void => install("overviews", styles)
export const installCarryStyles = (styles: string): void => install("carry", styles)
export const installFloatingPromptStyles = (styles: string): void => install("floating-prompt", styles)
export const installSettingsWindowStyles = (styles: string): void => install("settings", styles)
export const installTabArrangementStyles = (styles: string): void => install("tab-arrangement", styles)
export const installInteractionCardStyles = (styles: string): void => install("interaction-cards", styles)
export const installNotificationMenuStyles = (styles: string): void => install("notification-menus", styles)
export const installAgentsPanelStyles = (styles: string): void => install("agents-panel", styles)
