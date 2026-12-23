export const hiddenInstructionsStart = "<<<CHARIOX_NATIVE_TUI_HIDDEN_INSTRUCTIONS>>>"
export const hiddenInstructionsEnd = "<<<END_CHARIOX_NATIVE_TUI_HIDDEN_INSTRUCTIONS>>>"

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")
}

const hiddenInstructionBlockPattern = new RegExp(
  `${escapeRegExp(hiddenInstructionsStart)}[\\s\\S]*?${escapeRegExp(hiddenInstructionsEnd)}(?:\\r?\\n\\r?\\n|\\\\n\\\\n)?`,
  "g",
)

const workflowInstructionBlockPattern = /(?:\r?\n|\n)?(?:<workflow-level-prompt>|<node-level-prompt>|<workflow-runtime-instructions>|<system-node-level-prompt>|Workflow-level prompt:\n)[\s\S]*$/g

export function redactHiddenInstructions(value: string): string {
  return value
    .replace(hiddenInstructionBlockPattern, "")
    .replace(workflowInstructionBlockPattern, "")
}

const MAX_REDACT_DEPTH = 64

export function redactHiddenInstructionsFromJson(
  value: unknown,
  ancestors: WeakSet<object> = new WeakSet(),
  depth = 0,
): unknown {
  if (typeof value === "string") return redactHiddenInstructions(value)
  if (!value || typeof value !== "object") return value
  if (ancestors.has(value)) return "[Circular]"
  if (depth >= MAX_REDACT_DEPTH) return "[MaxDepth]"
  ancestors.add(value)
  try {
    if (Array.isArray(value)) {
      return value.map((entry) => redactHiddenInstructionsFromJson(entry, ancestors, depth + 1))
    }
    const result: Record<string, unknown> = {}
    for (const [key, entry] of Object.entries(value)) {
      result[key] = redactHiddenInstructionsFromJson(entry, ancestors, depth + 1)
    }
    return result
  } finally {
    ancestors.delete(value)
  }
}
