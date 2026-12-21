// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** The kind of item a tool title names, from its verb: "command", "read", "edit", "search", "list", "fetch", "plan", "task", "skill" or "tool". */
export function toolActivityKind(rawTitle: string): string {
  const title = rawTitle.replace(/^.* · /, "")
  const verb = title.split(" ")[0]?.toLowerCase() ?? ""
  if (verb === "ran" || verb === "running") return "command"
  if (verb === "read" || verb === "reading") return title.startsWith("Read plan") || title.startsWith("Reading plan") ? "plan" : "read"
  if (["edited", "editing", "wrote", "writing", "deleted", "deleting", "moved", "moving"].includes(verb)) return "edit"
  if (verb === "searched" || verb === "searching") return "search"
  if (verb === "listed" || verb === "listing") return "list"
  if (verb === "fetched" || verb === "fetching") return "fetch"
  if (verb === "updated" || verb === "updating") return "plan"
  if (verb === "delegated" || verb === "delegating") return "task"
  if (verb === "used" || verb === "using") return "skill"
  return "tool"
}

/** An edit title that names several files ("Edited 3 files") counts each of them. */
export function editedFilesInTitle(title: string): number {
  const match = title.match(/^(?:.* · )?Edit(?:ed|ing) (\d+) files\b/)
  return match ? Number.parseInt(match[1]!, 10) : 1
}

/** The settled label for counted item kinds, in the order the kinds first appeared: "Read 2 files · Ran 3 commands · Thought". */
export function activityCountsSummary(counts: ReadonlyMap<string, number>): string {
  return [...counts].map(([kind, count]) => activityKindPhrase(kind, count)).join(" · ")
}

function activityKindPhrase(kind: string, count: number): string {
  switch (kind) {
    case "thought": return count === 1 ? "Thought" : `Thought ×${count}`
    case "command": return `Ran ${countPhrase(count, "command")}`
    case "read": return `Read ${countPhrase(count, "file")}`
    case "edit": return `Edited ${countPhrase(count, "file")}`
    case "search": return `Searched ${count === 1 ? "once" : `${count} times`}`
    case "list": return `Listed ${countPhrase(count, "directory", "directories")}`
    case "fetch": return `Fetched ${countPhrase(count, "page")}`
    case "plan": return "Updated plan"
    case "task": return `Delegated to ${countPhrase(count, "sub-agent")}`
    case "skill": return `Used ${countPhrase(count, "skill")}`
    default: return `Called ${countPhrase(count, "tool")}`
  }
}

function countPhrase(count: number, singular: string, plural = `${singular}s`): string {
  return `${count} ${count === 1 ? singular : plural}`
}
