// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { activityCountsSummary, editedFilesInTitle, toolActivityKind } from "@chariox/terminal-domain/dist/transcript/activity-label.js"

/** `stopped`: the person stopped the call, or its turn ended while it ran; neither is a failure. */
export type ActivityStatus = "running" | "failed" | "stopped" | "done"
/** One tool call or thought in a run; `kind` is what it did ("command", "read", "edit", "thought" …) and `files` counts what an edit changed. */
export type ActivityMember = { readonly kind: string; readonly files: number; readonly status: ActivityStatus }

export type FlowPart<T> = { readonly kind: "run"; readonly items: readonly T[] } | { readonly kind: "single"; readonly item: T }

/** Consecutive activity items form one run; anything else stays where it is. */
export function partitionActivity<T>(flow: readonly T[], isActivity: (item: T) => boolean): FlowPart<T>[] {
  const parts: FlowPart<T>[] = []
  let run: T[] = []
  const close = () => { if (run.length) parts.push({ kind: "run", items: run }); run = [] }
  for (const item of flow) {
    if (isActivity(item)) run.push(item)
    else { close(); parts.push({ kind: "single", item }) }
  }
  close()
  return parts
}

export const thoughtMember = (status: ActivityStatus): ActivityMember => ({ kind: "thought", files: 1, status })
/** `title` is the tool display's own title: its verb names the kind, even where the row shows a description instead. */
export const toolMember = (title: string, status: ActivityStatus): ActivityMember => ({ kind: toolActivityKind(title), files: editedFilesInTitle(title), status })

/** Consecutive calls described in words, as the terminal does: "Ran 3 commands · Read 2 files". */
export function activityRunLabel(members: readonly ActivityMember[]): string {
  const counts = new Map<string, number>()
  for (const member of members) counts.set(member.kind, (counts.get(member.kind) ?? 0) + (member.kind === "edit" ? member.files : 1))
  return activityCountsSummary(counts)
}
