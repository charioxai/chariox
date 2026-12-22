// SPDX-License-Identifier: AGPL-3.0-only
// The Environment window of a Project: what its processes need on one machine, and the button that sets that machine up.
// The kernel is the authority; the window shows the record of the selected machine and saves every change to it at once.
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react"
import { useHeadStyle, warmHeadStyle } from "./head-style.js"

import {
  offloadPolicyLabel,
  type EnvironmentChange, type EnvironmentEntryRef, type EnvironmentExtensionRow, type EnvironmentProposalField, type KernelId, type MachineEnvironment, type Navigator, type OffloadPolicy, type OutlineKernel, type ProjectEnvironmentModel, type ProviderAccountsRegistry,
} from "@chariox/terminal-domain"
import {
  environmentKernels, fileSizeText, importFailureText, importRowText, importSourceFor, missingEntries, secretPresenceText, setupStateText, updateSource, updatingText,
} from "@chariox/terminal-domain/environment"

import { AddFileRow, AddSecretRow, EnvironmentEmpty, EnvironmentRow, EnvironmentSection, ProposalRow, useSavedText, type EditedText } from "./environment-parts.js"
import { environmentStyles } from "./environment-styles.js"
import { LoadingMark } from "./loading-mark.js"
import { vaultStyles } from "./programs/vault-styles.js"

const environmentWindowStyles = vaultStyles + "\n" + environmentStyles
warmHeadStyle("environment-window", environmentWindowStyles)
import { ChoiceRow } from "./choice-row.js"
import { useRemoteJobPolicy } from "./data/use-remote-jobs.js"
import { reportUiError } from "./ui-error.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import { useMachineEnvironments } from "./use-machine-environments.js"
import { useStore } from "./use-store.js"
import { cachedViewMarks } from "../platform/os-view-cache-window.js"
import { useKernelVaultUnlock } from "./use-kernel-vault-unlock.js"

export type EnvironmentTextDrafts = readonly [ReadonlyMap<string, EditedText>, React.Dispatch<React.SetStateAction<ReadonlyMap<string, EditedText>>>]

export const EnvironmentWindow = memo(function EnvironmentWindow({ navigator, models, vaults, kernels, machine: selected, kernelId, projectId, title, drafts }: {
  readonly navigator: Navigator
  readonly models: ReadonlyMap<KernelId, ProjectEnvironmentModel>
  readonly vaults: ProviderAccountsRegistry
  readonly kernels: readonly OutlineKernel[]
  /** The selected machine: the one this window shows, whichever machine the Project opened on. */
  readonly machine: OutlineKernel | null
  /** The machine the Project opened on: where an entry is imported from when several machines have it. */
  readonly kernelId: KernelId
  readonly projectId: string
  readonly title: string
  readonly drafts?: EnvironmentTextDrafts
}) {
  const connected = useMemo(() => environmentKernels(kernels, projectId), [kernels, projectId])
  const machines = kernels.filter(kernel => models.has(kernel.id))
  const machine = machines.find(kernel => kernel.id === selected?.id)
  // Text typed in a field stays until its machine's record holds it, whichever machine the window shows meanwhile.
  const localDrafts = useState<ReadonlyMap<string, EditedText>>(new Map())
  const [typed, setTyped] = drafts ?? localDrafts
  const model = machine ? models.get(machine.id) : undefined
  const environments = useMachineEnvironments(models)
  const peers = environments.filter(peer => connected.some(kernel => kernel.id === peer.id))
  const loaded = environments.some(peer => peer.id === machine?.id && peer.environment !== null)
  const compact = useCompact()
  const rootRef = useRef<HTMLDivElement>(null)
  useFastTouchTap(rootRef, compact && Boolean(machine && model), ".env-toolbar button, .env-section-head button", ".vault-credentials-page")
  useHeadStyle("environment-window", environmentWindowStyles)
  const projectName = machines[0]?.projects.find(project => project.id === projectId)?.name ?? title
  return <div ref={rootRef} className="vault-design env-design" data-environment-window {...cachedViewMarks("environment", loaded)} aria-label={title}>
    {machine && model ? <EnvironmentPage key={machine.id} navigator={navigator} typed={typed} setTyped={setTyped} machine={machine} machines={machines} model={model} vaults={vaults} peers={peers} preferred={kernelId} projectId={projectId} projectName={projectName} /> : selected ? <div className="placeholder-view" data-environment-absent><strong>{`${projectName} is not on this machine`}</strong></div> : <LoadingMark />}
  </div>
})

const EnvironmentPage = memo(function EnvironmentPage({ navigator, typed, setTyped, machine, machines, model, vaults, peers, preferred, projectId, projectName }: {
  readonly navigator: Navigator
  /** Typed text not yet in the record, by machine and field. */
  readonly typed: ReadonlyMap<string, EditedText>
  readonly setTyped: React.Dispatch<React.SetStateAction<ReadonlyMap<string, EditedText>>>
  readonly machine: OutlineKernel
  readonly machines: readonly OutlineKernel[]
  readonly model: ProjectEnvironmentModel
  readonly vaults: ProviderAccountsRegistry
  /** What every connected machine last answered, so a missing entry can be brought from one that has it. */
  readonly peers: readonly MachineEnvironment[]
  /** The machine the window opened on: where an entry is imported from when several machines have it. */
  readonly preferred: KernelId
  readonly projectId: string
  readonly projectName: string
}) {
  const { environment, operation, transfer, draft, starting } = useStore(model.state)
  // Windows of one kernel share the Vault model: only the window that asked draws the passphrase popup.
  const { ask: askVault, popup: vaultPopup } = useKernelVaultUnlock(vaults, machine, "vault_window", () => { void model.refresh().catch(error => reportUiError("environment.read", error)) }, machines)
  const [adding, setAdding] = useState<"secret" | "file" | null>(null)
  const settle = (what: string) => (outcome: EnvironmentChange): EnvironmentChange => {
    if (!outcome.ok) reportUiError(`environment.${what}`, outcome.message)
    return outcome
  }
  const draftOf = (field: "script" | "variables") => {
    const key = `${machine.id}:${field}`
    return [typed.get(key) ?? null, (update: (current: EditedText | null) => EditedText | null) => setTyped(held => {
      const edited = update(held.get(key) ?? null)
      if (edited === (held.get(key) ?? null)) return held
      const next = new Map(held)
      if (edited === null) next.delete(key); else next.set(key, edited)
      return next
    })] as const
  }
  const setup = useSavedText(environment?.setup.script ?? "", text => model.saveText({ script: text }).then(settle("setup")), ...draftOf("script"))
  const variables = useSavedText(environment?.variables ?? "", text => model.saveText({ variables: text }).then(settle("variables")), ...draftOf("variables"))
  // A start queued behind a Save, here or in the window this one was popped out of, is busy like a running operation; Stop waits for its view.
  const startPending = (slot: "operation" | "transfer" | "draft") => starting.includes(slot)
  const updating = transfer?.state === "running" || startPending("transfer")
  const running = environment?.setupState.state === "running" || operation?.state === "running" || startPending("operation")
  const stoppable = transfer?.state === "running" || draft?.state === "running" || operation?.state === "running" || environment?.setupState.state === "running"
  const sourceOf = (entry: EnvironmentEntryRef) => updating || machine.connectivity.state !== "connected" ? null : importSourceFor(peers, machine.id, entry, preferred)
  const updateCandidate = updateSource(peers, machine.id, preferred)
  const updateFrom = updating || machine.connectivity.state !== "connected" ? null : updateCandidate
  const [sourceName, setSourceName] = useState<string | null>(null)
  const importFrom = (source: KernelId, entries?: readonly EnvironmentEntryRef[]) => {
    setSourceName(machines.find(candidate => candidate.id === source)?.name ?? null)
    void model.importEntries(source, entries).then(settle("import"))
  }
  const noEnvironmentAnywhere = environment !== null && !environment.exists && peers.length > 0 && peers.every(peer => peer.environment !== null && !peer.environment.exists)
  const drafting = draft?.state === "running" || startPending("draft")
  const [draftNote, setDraftNote] = useState<string | null>(null)
  const startDraft = () => {
    setDraftNote(null)
    void model.draftWithAgent().then(outcome => { if (!outcome.ok) setDraftNote(outcome.message) })
  }
  const proposalRows = (field: EnvironmentProposalField) => environment?.proposals.filter(proposal => proposal.field === field).map(proposal =>
    <ProposalRow disabled={!ready} key={proposal.id} proposal={proposal} accept={() => void model.resolveProposal(proposal.id, true).then(settle("proposal"))} dismiss={() => void model.resolveProposal(proposal.id, false).then(settle("proposal"))} />)
  const startCheck = () => void model.checkWithAgent().then(settle("check"))
  const checkAction = drafting
    ? <span className="env-state">Checking with agent</span>
    : <>{draft?.kind === "check" && draft.state === "failed" ? <span className="env-state" role="status">Check not completed</span> : null}<button type="button" className="button-secondary button-compact" disabled={environment === null || machine.connectivity.state !== "connected"} onClick={startCheck}>Check if up to date with agent</button></>
  const draftNoteText = draftNote ?? (draft?.state === "failed" ? draft.reason : null)
  const output = useRef<HTMLPreElement>(null)
  useEffect(() => { if (output.current) output.current.scrollTop = output.current.scrollHeight }, [operation?.outputTail])
  const ready = environment !== null && machine.connectivity.state === "connected"
  // The kernel keeps the project-wide choice and finds the project from one of its Rooms; a project without a Room has no jobs to place.
  const projectRoom = machine.projects.find(project => project.id === projectId)?.rooms[0]?.room.id
  const addSecret = async (name: string, value: string) => {
    const outcome = settle("secret")(await model.addSecret(name, value))
    if (!outcome.ok) {
      // A Vault that is locked refuses the value; the row stays open for another try once it is unlocked.
      askVault()
    }
    return outcome.ok
  }
  const addSecretFromVault = async (name: string, vaultEntryId: string) => {
    const outcome = settle("secret")(await model.addSecretFromVault(name, vaultEntryId))
    if (!outcome.ok) askVault()
    return outcome.ok
  }
  const vaultEntriesFor = useCallback((name: string) => model.vaultEntriesFor(name), [model])
  const addFile = async (path: string) => settle("file")(await model.addFile(path)).ok
  const secretAdd = <button type="button" className="button-secondary button-compact" disabled={!ready} onClick={() => setAdding("secret")}>Add secret</button>
  const fileAdd = <button type="button" className="button-secondary button-compact" disabled={!ready} onClick={() => setAdding("file")}>Add file</button>
  const incomingSecrets = environment?.exists === false
    ? peers.find(peer => peer.id === updateCandidate)?.environment?.secrets
    : undefined
  const secretRows = incomingSecrets ? incomingSecrets.map(secret => {
    const entry: EnvironmentEntryRef = { kind: "secret", name: secret.name }
    const imported = importRowText(transfer, entry, sourceName)
    const source = secret.presence === "present" ? updateFrom : null
    return <EnvironmentRow key={secret.name} name={secret.name} status={imported?.text ?? "Not imported yet"} missing={imported?.problem ?? true} importHere={source ? () => importFrom(source, [entry]) : undefined} />
  }) : environment?.secrets.map(secret => {
    const entry: EnvironmentEntryRef = { kind: "secret", name: secret.name }
    const imported = importRowText(transfer, entry, sourceName), source = secret.presence === "missing" ? sourceOf(entry) : null
    return <EnvironmentRow disabled={!ready} key={secret.name} name={secret.name} status={imported?.text ?? secretPresenceText[secret.presence]} missing={imported ? imported.problem : secret.presence === "missing"} importHere={source ? () => importFrom(source, [entry]) : undefined} remove={() => void model.removeSecret(secret.name).then(settle("secret"))} />
  })
  const fileRows = environment?.files.map(file => {
    const entry: EnvironmentEntryRef = { kind: "file", name: file.path }
    const imported = importRowText(transfer, entry, sourceName), source = file.presence === "missing" ? sourceOf(entry) : null
    return <EnvironmentRow disabled={!ready} key={file.path} name={file.path} size={file.sizeBytes === null ? undefined : fileSizeText(file.sizeBytes)} status={imported?.text ?? (file.presence === "present" ? "Present" : "Missing here")} missing={imported ? imported.problem : file.presence === "missing"} importHere={source ? () => importFrom(source, [entry]) : undefined} remove={() => void model.removeFile(file.path).then(settle("file"))} />
  })
  const extensionRows = (kind: "mcp" | "skill", entries: readonly EnvironmentExtensionRow[], remove: (name: string) => void) => entries.map(entry => {
    const ref: EnvironmentEntryRef = { kind, name: entry.name }
    const imported = importRowText(transfer, ref, sourceName), source = entry.source.kind === "registration" && entry.presence === "missing" ? sourceOf(ref) : null
    const status = entry.presence === "present" ? (entry.source.kind === "file" ? "In project files" : "Registered") : "Missing here"
    return <EnvironmentRow disabled={!ready} key={entry.name} name={entry.name} status={imported?.text ?? status} missing={imported ? imported.problem : entry.presence === "missing"} importHere={source ? () => importFrom(source, [ref]) : undefined} remove={() => remove(entry.name)} />
  })
  /** MCPs and Skills have a section only when the Environment lists some or a check proposed one. */
  const extensionSection = (label: string, field: "mcp" | "skill", entries: readonly EnvironmentExtensionRow[], remove: (name: string) => void) =>
    entries.length > 0 || environment?.proposals.some(proposal => proposal.field === field)
      ? <EnvironmentSection label={label}><div className="env-rows" role="list" aria-label={label}>{extensionRows(field, entries, remove)}{proposalRows(field)}</div></EnvironmentSection>
      : null
  return <>
    {noEnvironmentAnywhere ? <EnvironmentEmpty disabled={!ready || drafting && !stoppable} project={projectName} drafting={drafting} note={draftNoteText} draft={startDraft} stop={() => void model.stop().then(settle("stop"))} /> : <section className="vault-credentials-page" aria-label="Environment">
      <MachineToolbar connected={machine.connectivity.state === "connected"} stateText={updatingText(transfer, sourceName) ?? importFailureText(transfer) ?? (environment ? setupStateText(environment.setupState, Date.now()) : "")} running={running} updating={updating || (drafting && !noEnvironmentAnywhere)} stoppable={stoppable} updatable={machines.length > 1 ? updateFrom !== null : null} update={() => updateFrom && importFrom(updateFrom)} runnable={ready && !updating && (setup.value.trim() !== "")} run={() => void model.runSetup({ script: setup.value, variables: variables.value }).then(settle("run"))} stop={() => void model.stop().then(settle("stop"))} />
      <EnvironmentSection label="Setup" action={checkAction}>
        <textarea className="env-script" aria-label="Setup script" rows={3} spellCheck={false} disabled={environment === null} {...setup} />
        {environment?.proposals.some(proposal => proposal.field === "setup") ? <div className="env-rows env-proposals" role="list" aria-label="Proposed setup">{proposalRows("setup")}</div> : null}
        {operation ? <pre ref={output} className="env-output" aria-label="Setup output">{operation.outputTail}</pre> : null}
      </EnvironmentSection>
      <EnvironmentSection label="Variables">
        <textarea className="env-script" aria-label="Environment variables" rows={2} spellCheck={false} disabled={environment === null} {...variables} />
        {environment?.proposals.some(proposal => proposal.field === "variables") ? <div className="env-rows env-proposals" role="list" aria-label="Proposed variables">{proposalRows("variables")}</div> : null}
      </EnvironmentSection>
      <EnvironmentSection label="Secrets" action={secretAdd}>
        <div className="env-rows" role="list" aria-label="Secrets">
          {adding === "secret" ? <AddSecretRow disabled={!ready} add={addSecret} addFromVault={addSecretFromVault} entriesFor={vaultEntriesFor} cancel={() => setAdding(null)} /> : null}
          {secretRows}{proposalRows("secret")}
        </div>
      </EnvironmentSection>
      <EnvironmentSection label="Files outside Git" action={fileAdd}>
        <div className="env-rows" role="list" aria-label="Files outside Git">
          {adding === "file" ? <AddFileRow disabled={!ready} add={addFile} cancel={() => setAdding(null)} /> : null}
          {fileRows}{proposalRows("file")}
        </div>
      </EnvironmentSection>
      {extensionSection("MCPs", "mcp", environment?.mcps ?? [], name => void model.removeMcp(name).then(settle("mcp")))}
      {extensionSection("Skills", "skill", environment?.skills ?? [], name => void model.removeSkill(name).then(settle("skill")))}
      {projectRoom ? <ProjectRemoteJobPolicy navigator={navigator} kernelId={machine.id} roomId={projectRoom} /> : null}
    </section>}
    {vaultPopup}
  </>
})

const projectChoices = (["off", "when_busy", "always_heavy"] as const).map(value => ({ value, label: offloadPolicyLabel(value) }))

const ProjectRemoteJobPolicy = memo(function ProjectRemoteJobPolicy({ navigator, kernelId, roomId }: { readonly navigator: Navigator; readonly kernelId: KernelId; readonly roomId: string }) {
  const setting = useRemoteJobPolicy(navigator, kernelId, { sessionId: roomId, project: true })
  if (!setting.available || !setting.value) return null
  return <EnvironmentSection label="Remote jobs"><ChoiceRow label="For every Room in this project" value={setting.value.effective_policy} options={projectChoices} disabled={false} change={next => { void setting.run(next as OffloadPolicy) }} /></EnvironmentSection>
})

const MachineToolbar = memo(function MachineToolbar({ connected, stateText, running, updating, stoppable, updatable, update, runnable, run, stop }: {
  readonly connected: boolean
  readonly stateText: string
  readonly running: boolean
  /** An Import is running: Stop ends it and Run setup waits. */
  readonly updating: boolean
  /** The kernel shows an operation to end: a start still queued cannot be stopped yet. */
  readonly stoppable: boolean
  /** Null when this is the only machine (no Update); false when no other machine has anything to give. */
  readonly updatable: boolean | null
  readonly update: () => void
  readonly runnable: boolean
  readonly run: () => void
  readonly stop: () => void
}) {
  return <div className="env-toolbar" role="toolbar" aria-label="Environment">
    <div className="env-toolbar-left"><span className="env-state">{stateText}</span></div>
    <div className="env-toolbar-right">
      {updatable !== null && !running && !updating ? <button type="button" className="button-secondary" disabled={!updatable} onClick={update}>Update</button> : null}
      {running || updating ? <button type="button" className="button-secondary" disabled={!connected || !stoppable} onClick={stop}>Stop</button> : null}
      {running ? null : <button type="button" className="button-inverted" disabled={!runnable} onClick={run}>Run setup</button>}
    </div>
  </div>
})
