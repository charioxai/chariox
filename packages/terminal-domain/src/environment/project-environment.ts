// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Project Environment as the kernel answers it (local daemon protocol 1014). A client never receives a value: variables travel in the record, Secret values stay in the kernel's Vault.

/** The first protocol with the Environment requests of this file; kernels below it are not offered in the Environment window. */
export const projectEnvironmentMinimumProtocolVersion = 1014

export type EnvironmentSecretPresence = "present" | "missing" | "locked"

export type SetupState =
  | { readonly state: "notRun" }
  | { readonly state: "ok"; readonly operationId: string; readonly endedAtMs: number }
  | { readonly state: "failed"; readonly operationId: string; readonly endedAtMs: number; readonly exitCode: number | null; readonly reason: string | null }
  | { readonly state: "cancelled"; readonly operationId: string; readonly endedAtMs: number }
  | { readonly state: "running"; readonly operationId: string; readonly startedAtMs: number }

export type EnvironmentProposalField = "setup" | "variables" | "secret" | "file" | "mcp" | "skill"

/** Where an MCP server or skill comes from: a file of the Project, which Git carries, or a Chariox registration a kernel holds. */
export type EnvironmentExtensionSource = { readonly kind: "file"; readonly path: string } | { readonly kind: "registration" }

/** An MCP server or skill of the Project; `presence` says whether its file still declares it, or this machine holds the registration. */
export interface EnvironmentExtensionRow {
  readonly name: string
  readonly source: EnvironmentExtensionSource
  readonly presence: "present" | "missing"
}

/** One change an agent proposed: a line of Setup or Variables, a Secret name or a File path, with the line that shows why. */
export interface EnvironmentProposal {
  readonly id: string
  readonly field: EnvironmentProposalField
  readonly change: "add" | "remove"
  readonly text: string
  readonly evidence: { readonly path: string; readonly excerpt: string }
}

export interface ProjectEnvironmentView {
  readonly projectId: string
  readonly exists: boolean
  readonly revision: number
  readonly setup: { readonly script: string }
  readonly variables: string
  readonly secrets: readonly { readonly name: string; readonly presence: EnvironmentSecretPresence }[]
  readonly files: readonly { readonly path: string; readonly presence: "present" | "missing"; readonly sizeBytes: number | null }[]
  readonly mcps: readonly EnvironmentExtensionRow[]
  readonly skills: readonly EnvironmentExtensionRow[]
  readonly changedAtMs: number
  readonly machineLabel: string
  readonly checkoutPath: string
  readonly setupState: SetupState
  /** Changes an agent proposed that nobody has accepted or dismissed yet. */
  readonly proposals: readonly EnvironmentProposal[]
}

export type EnvironmentEntryKind = "secret" | "file" | "mcp" | "skill"

/** One Secret or registered MCP or skill (by name) or File (by relative path). */
export interface EnvironmentEntryRef {
  readonly kind: EnvironmentEntryKind
  readonly name: string
}

/** One entry of an Import: where it stands and, when it failed, why. */
export interface EnvironmentOperationEntry extends EnvironmentEntryRef {
  readonly state: "pending" | "importing" | "imported" | "failed"
  readonly reason: string | null
}

export interface EnvironmentOperationView {
  readonly operationId: string
  readonly projectId: string
  readonly checkoutPath: string
  readonly kind: "setup" | "import" | "draft" | "check"
  readonly state: "running" | "succeeded" | "failed" | "cancelled"
  readonly startedAtMs: number
  readonly endedAtMs: number | null
  readonly exitCode: number | null
  readonly reason: string | null
  /** Counts every change of the operation, so a reader can wait for the next one. */
  readonly updates: number
  readonly outputTail: string
  /** Import only: the entries in order, with their results. */
  readonly entries: readonly EnvironmentOperationEntry[]
  /** Import only: the display name of the kernel the entries come from. */
  readonly sourceLabel: string | null
}

/** What a Save writes: the whole record except the fields the kernel owns. */
export interface ProjectEnvironmentDraft {
  readonly setup: { readonly script: string }
  readonly variables: string
  readonly secrets: readonly { readonly name: string }[]
  readonly files: readonly { readonly path: string }[]
  readonly mcps: readonly { readonly name: string; readonly source: EnvironmentExtensionSource }[]
  readonly skills: readonly { readonly name: string; readonly source: EnvironmentExtensionSource }[]
}

export const draftOf = (view: ProjectEnvironmentView): ProjectEnvironmentDraft => ({
  setup: view.setup,
  variables: view.variables,
  secrets: view.secrets.map(({ name }) => ({ name })),
  files: view.files.map(({ path }) => ({ path })),
  mcps: view.mcps.map(({ name, source }) => ({ name, source })),
  skills: view.skills.map(({ name, source }) => ({ name, source })),
})

const object = (value: unknown, what: string): Record<string, unknown> => {
  if (value === null || typeof value !== "object" || Array.isArray(value)) throw Error(`The machine's ${what} is not an object`)
  return value as Record<string, unknown>
}
const text = (value: unknown, what: string): string => { if (typeof value !== "string") throw Error(`The machine's ${what} is not text`); return value }
const count = (value: unknown, what: string): number => { if (typeof value !== "number" || !Number.isFinite(value)) throw Error(`The machine's ${what} is not a number`); return value }
const nullableCount = (value: unknown, what: string): number | null => value === null || value === undefined ? null : count(value, what)
const nullableText = (value: unknown, what: string): string | null => value === null || value === undefined ? null : text(value, what)
const list = (value: unknown, what: string): readonly unknown[] => { if (!Array.isArray(value)) throw Error(`The machine's ${what} is not a list`); return value }

function setupStateOf(value: unknown): SetupState {
  const state = object(value, "setup state")
  switch (state.state) {
    case "notRun": return { state: "notRun" }
    case "ok": return { state: "ok", operationId: text(state.operationId, "setup operation id"), endedAtMs: count(state.endedAtMs, "setup end time") }
    case "failed": return { state: "failed", operationId: text(state.operationId, "setup operation id"), endedAtMs: count(state.endedAtMs, "setup end time"), exitCode: nullableCount(state.exitCode, "setup exit code"), reason: nullableText(state.reason, "setup failure reason") }
    case "cancelled": return { state: "cancelled", operationId: text(state.operationId, "setup operation id"), endedAtMs: count(state.endedAtMs, "setup end time") }
    case "running": return { state: "running", operationId: text(state.operationId, "setup operation id"), startedAtMs: count(state.startedAtMs, "setup start time") }
    default: throw Error("The machine reports a setup state this client does not know")
  }
}

function extensionRowOf(value: unknown): EnvironmentExtensionRow {
  const row = object(value, "MCP or skill")
  if (row.presence !== "present" && row.presence !== "missing") throw Error("The machine reports an MCP or skill state this client does not know")
  const source = object(row.source, "MCP or skill source")
  if (source.kind !== "file" && source.kind !== "registration") throw Error("The machine reports an MCP or skill source this client does not know")
  return {
    name: text(row.name, "MCP or skill name"),
    source: source.kind === "file" ? { kind: "file", path: text(source.path, "MCP or skill source file") } : { kind: "registration" },
    presence: row.presence,
  }
}

export function projectEnvironmentView(value: unknown): ProjectEnvironmentView {
  const view = object(value, "Environment")
  return {
    projectId: text(view.projectId, "Environment project"),
    exists: view.exists === true,
    revision: count(view.revision, "Environment revision"),
    setup: { script: text(object(view.setup, "setup").script, "setup script") },
    variables: text(view.variables, "variables"),
    secrets: list(view.secrets, "secrets").map(entry => {
      const secret = object(entry, "secret")
      const presence = secret.presence
      if (presence !== "present" && presence !== "missing" && presence !== "locked") throw Error("The machine reports a secret state this client does not know")
      return { name: text(secret.name, "secret name"), presence }
    }),
    files: list(view.files, "files").map(entry => {
      const file = object(entry, "file")
      if (file.presence !== "present" && file.presence !== "missing") throw Error("The machine reports a file state this client does not know")
      return { path: text(file.path, "file path"), presence: file.presence, sizeBytes: nullableCount(file.sizeBytes, "file size") }
    }),
    mcps: list(view.mcps, "MCPs").map(extensionRowOf),
    skills: list(view.skills, "skills").map(extensionRowOf),
    changedAtMs: count(view.changedAtMs, "Environment change time"),
    machineLabel: text(view.machineLabel, "machine label"),
    checkoutPath: text(view.checkoutPath, "checkout path"),
    setupState: setupStateOf(view.setupState),
    proposals: list(view.proposals, "proposals").map(proposalOf),
  }
}

function proposalOf(value: unknown): EnvironmentProposal {
  const proposal = object(value, "proposal")
  const { field, change } = proposal
  if (field !== "setup" && field !== "variables" && field !== "secret" && field !== "file" && field !== "mcp" && field !== "skill") throw Error("The machine reports a proposal field this client does not know")
  if (change !== "add" && change !== "remove") throw Error("The machine reports a proposal change this client does not know")
  const evidence = object(proposal.evidence, "proposal evidence")
  return { id: text(proposal.id, "proposal id"), field, change, text: text(proposal.text, "proposal text"), evidence: { path: text(evidence.path, "evidence path"), excerpt: text(evidence.excerpt, "evidence excerpt") } }
}

export function environmentOperationView(value: unknown): EnvironmentOperationView {
  const operation = object(value, "operation")
  const state = operation.state
  if (state !== "running" && state !== "succeeded" && state !== "failed" && state !== "cancelled") throw Error("The machine reports an operation state this client does not know")
  return {
    operationId: text(operation.operationId, "operation id"),
    projectId: text(operation.projectId, "operation project"),
    checkoutPath: text(operation.checkoutPath, "operation checkout"),
    kind: operationKind(operation.kind),
    state,
    startedAtMs: count(operation.startedAtMs, "operation start time"),
    endedAtMs: nullableCount(operation.endedAtMs, "operation end time"),
    exitCode: nullableCount(operation.exitCode, "operation exit code"),
    reason: nullableText(operation.reason, "operation reason"),
    updates: count(operation.updates, "operation updates"),
    outputTail: text(operation.outputTail, "operation output"),
    entries: list(operation.entries, "operation entries").map(entryOf),
    sourceLabel: nullableText(operation.sourceLabel, "operation source"),
  }
}

function operationKind(value: unknown): EnvironmentOperationView["kind"] {
  if (value !== "setup" && value !== "import" && value !== "draft" && value !== "check") throw Error("The machine reports an operation kind this client does not know")
  return value
}

function entryOf(value: unknown): EnvironmentOperationEntry {
  const entry = object(value, "operation entry")
  if (entry.kind !== "secret" && entry.kind !== "file" && entry.kind !== "mcp" && entry.kind !== "skill") throw Error("The machine reports an entry kind this client does not know")
  const state = entry.state
  if (state !== "pending" && state !== "importing" && state !== "imported" && state !== "failed") throw Error("The machine reports an entry state this client does not know")
  return { kind: entry.kind, name: text(entry.name, "entry name"), state, reason: nullableText(entry.reason, "entry reason") }
}
