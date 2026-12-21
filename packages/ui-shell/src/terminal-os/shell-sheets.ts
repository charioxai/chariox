// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { terminalOsStylesAfterWorkflows, terminalOsStylesBeforeWorkflows } from "./styles.js"

// Rules that load with their code: the agent presence layer's (ui-actions/agent-presence-styles.ts), the Workflows window's
// (workflows/workflow-workbench-styles.ts) and the agents panel's own (agents-panel/agents-panel-more-styles.ts). Each shell keeps a
// slot for them where they stood when all were one sheet, so the cascade is the same: the agent presence layer's and the Workflows
// window's between the workflow rules other windows share and the shell's own rules, the agents panel's after the shell's own.
type LateSheet = "agent-presence" | "workflow" | "agents-panel"
const slots: Record<LateSheet, Set<HTMLStyleElement>> = { "agent-presence": new Set(), workflow: new Set(), "agents-panel": new Set() }
const installed: Record<LateSheet, string> = { "agent-presence": "", workflow: "", "agents-panel": "" }

/** Puts the shell's sheets into the document's head; the returned function takes them out. */
export function mountShellSheets(document: Document): () => void {
  const parts: readonly ({ readonly styles: string } | { readonly late: LateSheet })[] = [{ styles: terminalOsStylesBeforeWorkflows }, { late: "agent-presence" }, { late: "workflow" }, { styles: terminalOsStylesAfterWorkflows }, { late: "agents-panel" }]
  const sheets = parts.map(part => {
    const sheet = document.createElement("style")
    if ("late" in part) { sheet.textContent = installed[part.late]; slots[part.late].add(sheet) }
    else sheet.textContent = part.styles
    return sheet
  })
  document.head.append(...sheets)
  return () => {
    for (const sheet of sheets) {
      for (const slot of Object.values(slots)) slot.delete(sheet)
      sheet.remove()
    }
  }
}

/** Fills a late slot of every mounted shell, and of shells mounted later. */
function install(late: LateSheet, styles: string): void {
  installed[late] = styles
  for (const slot of slots[late]) slot.textContent = styles
}

export const installAgentPresenceStyles = (styles: string): void => install("agent-presence", styles)
export const installWorkflowWorkbenchStyles = (styles: string): void => install("workflow", styles)
export const installAgentsPanelStyles = (styles: string): void => install("agents-panel", styles)
