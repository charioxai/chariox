import type { CommandCenterItem } from "./command-center-types.js"
import type { CommandNode } from "./command-center-tree-projection.js"
import { parseSlashCommand } from "./commands.js"
import { formatPromptAgentAliasAddress } from "@chariox/kernel-client/prompt-submission"

export function commandCenterCompletionText(item: CommandCenterItem): string {
  if (item.kind === "agent") {
    return `${formatPromptAgentAliasAddress(item.value)} `
  }
  if (item.kind === "provider") {
    return `/provider ${item.value}`
  }
  if (item.kind === "account") {
    return `/account ${item.value}`
  }
  if (item.kind === "model") {
    return `/model ${item.value}`
  }
  if (item.kind === "variant") {
    return `/variant ${item.value}`
  }
  return item.value
}

export function commandCenterExecutionCommand(item: CommandCenterItem): string | null {
  if (item.kind === "agent") {
    return null
  }
  if (item.kind === "command") {
    return item.value
  }
  if (item.kind === "group") {
    return item.value.endsWith(" ") ? null : item.value
  }
  return commandCenterCompletionText(item)
}

/**
 * The prompt is the item's command followed by arguments, e.g. "/app dev ./my-app"
 * for "/app dev ". Enter then submits the prompt as typed: running the item would
 * drop the arguments. The palette can still list such a command when its
 * description mentions the typed words.
 */
export function promptAddsArgumentsToCommandCenterItem(item: CommandCenterItem, prompt: string): boolean {
  if (item.kind !== "command" && item.kind !== "group") {
    return false
  }
  const command = item.value.endsWith(" ") ? item.value : `${item.value} `
  return prompt.startsWith(command) && prompt.slice(command.length).trim() !== ""
}

/**
 * The line starts with a command the catalog knows and adds arguments, while the
 * highlighted item belongs to another command because the whole line fuzzy-matched
 * its words (e.g. "/trigger list" matching the "/workflow" group). The typed line
 * wins over that highlight unless the person moved to it.
 */
export function typedCommandOutranksCommandCenterItem(
  item: CommandCenterItem,
  prompt: string,
  commandTree: readonly CommandNode[],
): boolean {
  const [firstWord = "", ...rest] = prompt.trimStart().split(/\s+/)
  if (!firstWord.startsWith("/") || rest.every((word) => word === "")) {
    return false
  }
  if (!commandTree.some((node) => node.value.trim() === firstWord)) {
    return false
  }
  const target = commandCenterCompletionText(item)
  return target !== firstWord && !target.startsWith(`${firstWord} `)
}

export function shouldSubmitExactCommandCenterMatch(item: CommandCenterItem, currentPrompt: string) {
  if (promptAddsArgumentsToCommandCenterItem(item, currentPrompt)) {
    return true
  }
  if (item.kind !== "command") {
    return false
  }
  if (!item.value.endsWith(" ")) {
    return currentPrompt.trim() === item.value
  }
  return currentPrompt.startsWith(item.value) || currentPrompt === item.value.trim()
}

export function nextCommandCenterIndex(
  currentIndex: number,
  items: readonly CommandCenterItem[],
  input: string,
  previousInput?: string,
) {
  if (items.length === 0) {
    return 0
  }

  if (previousInput !== input) {
    const normalized = input.trim()
    if (normalized === "/" || input.startsWith("@")) {
      return 0
    }
    // A group named exactly as typed keeps Tab expansion (e.g. "/workflow");
    // a typed command with its arguments wins over stale highlights (#888).
    const exactGroupIndex = items.findIndex((item) => (
      item.kind === "group"
      && (normalized === item.value.trim() || input === item.value)
    ))
    if (exactGroupIndex >= 0) {
      return exactGroupIndex
    }
    const exactCommandIndex = items.findIndex((item) => (
      item.kind === "command" && shouldSubmitExactCommandCenterMatch(item, input)
    ))
    if (exactCommandIndex >= 0) {
      return exactCommandIndex
    }
  }

  const safeIndex = typeof currentIndex === "number" && Number.isFinite(currentIndex)
    ? Math.trunc(currentIndex)
    : 0
  return Math.max(0, Math.min(safeIndex, items.length - 1))
}

export function shouldBypassCommandCenterSubmitSelection(prompt: string): boolean {
  const command = parseSlashCommand(prompt)
  // Continue addresses the failed turn, even when wait-command aliases match.
  if (command?.kind === "continue") {
    return true
  }
  // Browser access has a different authority from the fuzzy kernel-access
  // catalog match. Preserve the typed command for its normal protocol gate.
  if (command?.kind === "access") {
    return true
  }
  if (command?.kind === "agent") {
    return command.args.length >= 3
      && ["provider", "account", "model", "variant"].includes(command.args[0] ?? "")
  }
  if (!command || command.kind !== "session" || command.action === null) {
    return false
  }
  const action = command.action.toLowerCase()
  return action !== "new" &&
    action !== "create" &&
    action !== "attach" &&
    action !== "list" &&
    action !== "ls" &&
    action !== "delete"
}
