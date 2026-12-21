// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What the Cloud machine launch popup shows of a Project's Environment, in the shape that popup takes: the rows under its Environment picker
// and what its buttons do. The launch itself brings the Environment to the new machine (Update, then Setup); this only describes it.
import type { EnvironmentEntryRef, ProjectEnvironmentView } from "./project-environment.js"

export interface LaunchEnvironmentRow {
  readonly key: "files" | "variables" | "secrets" | "setup"
  readonly label: string
  readonly summary: string
  /** Something the Project needs that the user's current machine does not have yet. */
  readonly missing: boolean
  /** Brings what is missing in from another of the user's machines; absent when nothing can be imported. */
  readonly importHere?: () => void
}

export interface LaunchEnvironment {
  readonly project: string
  /** Null while the Project has no Environment. */
  readonly name: string | null
  /** The revision of the Environment the launch brings; null while the Project has no Environment. */
  readonly revision: number | null
  readonly rows: readonly LaunchEnvironmentRow[]
  /** Runs the agent on the user's current machine to Draft the Environment. */
  readonly runAgent: () => void
}

const variableAssignment = /^\s*[A-Za-z_][A-Za-z0-9_]*\s*=/

/** Lines of Variables that assign a name; comments and blank lines do not count. */
function variablesSet(text: string): number {
  let count = 0
  let start = 0
  while (start <= text.length) {
    const nl = text.indexOf("\n", start)
    const end = nl === -1 ? text.length : nl
    if (end > start && variableAssignment.test(text.slice(start, end))) count++
    if (nl === -1) break
    start = nl + 1
  }
  return count
}

export function launchEnvironment(input: {
  readonly project: string
  /** The Environment the user's current machine answered, null while it has not. */
  readonly view: ProjectEnvironmentView | null
  /** Imports these entries from another machine; null when no other machine holds any of them. */
  readonly importFor: (entries: readonly EnvironmentEntryRef[]) => (() => void) | null
  readonly runAgent: () => void
}): LaunchEnvironment {
  const { view, project } = input
  if (!view || !view.exists) return { project, name: null, revision: null, rows: [], runAgent: input.runAgent }
  let presentFiles = 0
  const filesMissing: EnvironmentEntryRef[] = []
  for (let i = 0; i < view.files.length; i++) {
    const file = view.files[i]!
    if (file.presence === "present") presentFiles++
    else if (file.presence === "missing") filesMissing.push({ kind: "file", name: file.path })
  }
  const secretsMissing: EnvironmentEntryRef[] = []
  let secretNames = ""
  for (let i = 0; i < view.secrets.length; i++) {
    const secret = view.secrets[i]!
    if (secret.presence === "missing") {
      secretsMissing.push({ kind: "secret", name: secret.name })
      secretNames = secretNames === "" ? secret.name : `${secretNames}, ${secret.name}`
    }
  }
  const filesImport = filesMissing.length > 0 ? input.importFor(filesMissing) : null
  const secretsImport = secretsMissing.length > 0 ? input.importFor(secretsMissing) : null
  const filesRow: LaunchEnvironmentRow = filesImport
    ? { key: "files", label: "Files", summary: `${presentFiles} to bring`, missing: filesMissing.length > 0, importHere: filesImport }
    : { key: "files", label: "Files", summary: `${presentFiles} to bring`, missing: filesMissing.length > 0 }
  const secretsRow: LaunchEnvironmentRow = secretsImport
    ? { key: "secrets", label: "Secrets", summary: secretsMissing.length > 0 ? secretNames : `${view.secrets.length} in Vault`, missing: secretsMissing.length > 0, importHere: secretsImport }
    : { key: "secrets", label: "Secrets", summary: secretsMissing.length > 0 ? secretNames : `${view.secrets.length} in Vault`, missing: secretsMissing.length > 0 }
  return {
    project,
    name: project,
    revision: view.revision,
    runAgent: input.runAgent,
    rows: [
      filesRow,
      { key: "variables", label: "Variables", summary: `${variablesSet(view.variables)} set`, missing: false },
      secretsRow,
      { key: "setup", label: "Setup", summary: view.setup.script.trim() === "" ? "No setup" : "Apply saved setup", missing: false },
    ],
  }
}
