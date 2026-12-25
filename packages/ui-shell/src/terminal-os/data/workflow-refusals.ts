// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

/** The kernel's refusals a person can do something about, as sentences for them. */
const known: readonly (readonly [RegExp, string])[] = [
  [/workflow prompt queue has queued prompts/i, "Prompts are waiting in it. Clear them first."],
  [/workflow prompt queue alias already exists/i, "Another queue has this name."],
  [/default workflow prompt queue cannot be removed/i, "Every workflow keeps its default queue."],
  [/workflow alias `[^`]*` is already in use/i, "Another workflow has this name."],
  [/workflow endpoint alias `[^`]*` is already in use/i, "Another entry point has this name."],
  [/workflow edge `[^`]*` -> `[^`]*` already exists/i, "These steps are already connected."],
  [/already has a node for agent/i, "This agent is already in the workflow."],
  [/workflow (?:\w+ )?`[^`]*` was not found/i, "It no longer exists."],
  [/cannot perform `resume workflow run` while Paused/i, "It has no step left to resume."],
]

/**
 * The kernel names the workflow, the Room and the run by their ids before it says why it refuses, and a sentence with ids is never
 * shown. This is the same refusal with the reason alone; any other error stays as it is.
 */
export function workflowRefusal(error: unknown): unknown {
  const text = error instanceof Error ? error.message : "", state = /cannot perform `[^`]*workflow run` while ([A-Z][a-z]+)/.exec(text)?.[1]
  const why = known.find(([refusal]) => refusal.test(text))?.[1]
    ?? (state ? `The run is already ${state.toLowerCase()}.` : /workflow [^:]*`[^`]*`(?: is invalid)?: ([^`]+?)(?: \(code=[^)]*\))?$/i.exec(text)?.[1]?.replace(/^./, first => first.toUpperCase()))
  return why ? new Error(why, { cause: error }) : error
}
