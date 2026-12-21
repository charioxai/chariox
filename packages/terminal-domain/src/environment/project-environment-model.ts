// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// One kernel's Project Environment as one window shows it: the last record the kernel answered, the setup operation being watched, and every change as a Save against the revision the kernel last reported.
import { refusedByKernel, type KernelLink, type KernelRequest } from "../platform/kernel-link.js"
import { createStore } from "../store.js"
import { listCredentialsRequest } from "@chariox/kernel-transport/extension-requests"
import { vaultEntries, type VaultEntry } from "../vault/entries.js"
import type { RememberedEnvironment } from "./remembered-environment.js"
import { draftOf, type EnvironmentEntryRef, type EnvironmentExtensionSource, type EnvironmentOperationView, type ProjectEnvironmentDraft, type ProjectEnvironmentView } from "./project-environment.js"
import {
  cancelEnvironmentOperationRequest, checkProjectEnvironmentRequest, draftProjectEnvironmentRequest, environmentOperationAnswer, getEnvironmentOperationRequest, getProjectEnvironmentRequest, importProjectEnvironmentEntriesRequest,
  projectEnvironmentRead, projectEnvironmentSaveAnswer, resolveEnvironmentProposalRequest, runProjectEnvironmentSetupRequest, saveProjectEnvironmentRequest, setProjectEnvironmentSecretFromVaultRequest, setProjectEnvironmentSecretRequest,
} from "./project-environment-requests.js"

export interface EnvironmentModelState {
  /** `failed` keeps the last record: a read that does not answer changes nothing the person sees. */
  readonly read: "loading" | "ready" | "failed"
  readonly environment: ProjectEnvironmentView | null
  /** The setup run this window started or found running, with its output; it stays after the run ends. */
  readonly operation: EnvironmentOperationView | null
  /** The last Import (Import here or Update) this window started: its entries say where each row stands. */
  readonly transfer: EnvironmentOperationView | null
  /** The last Draft with agent this window started. */
  readonly draft: EnvironmentOperationView | null
  /** Slots whose start is queued here or handed over by another window and not yet a view of the kernel: no second start may begin there. */
  readonly starting: readonly OperationSlot[]
}

export type OperationSlot = "operation" | "transfer" | "draft"
/** An operation's identity with the slot it occupies, as one window hands it to another; `pending` says the sending window still owns its start (queued behind a Save, or sent without a reply yet). */
export interface EnvironmentOperationHandle { readonly id: string; readonly slot: OperationSlot; readonly pending?: true }
const slotOf = (operation: EnvironmentOperationView): OperationSlot => operation.kind === "import" ? "transfer" : operation.kind === "draft" || operation.kind === "check" ? "draft" : "operation"

export type EnvironmentChange = { readonly ok: true } | { readonly ok: false; readonly message: string }

export interface EnvironmentModelDeps {
  readonly newOperationId: () => string
  readonly setTimer: (callback: () => void, milliseconds: number) => unknown
  readonly clearTimer: (timer: unknown) => void
  /** A failed background read is for the log, not for the person. */
  readonly report: (scope: string, error: unknown) => void
  /** What the client remembers of this Environment: drawn before the kernel's first answer, and replaced by every answer. */
  readonly remembered?: RememberedEnvironment
}

/** The record is read again this often while idle. A running operation is not polled: the kernel holds each read until the operation changes. */
export const environmentReadMs = 5_000
/** The kernel answers a held read after 20 s at the latest. */
const heldReadTimeoutMs = 30_000

/** A start its sender still owns is held while the sender reports it. A sender that stops reporting (closed, reloaded away or crashed) releases it after this many refused reads: the read at its last report, then idle reads spanning longer than the 600 s request timeout of the Save the start waits for. */
const silentSenderReads = 600_000 / environmentReadMs + 2

/** A Save that meets a newer revision is applied once more on top of it; a second conflict is left to the next change. */
const saveAttempts = 2

const secretName = /^[A-Za-z_][A-Za-z0-9_]*$/
export const isEnvironmentSecretName = (name: string): boolean => secretName.test(name)
/** A path under the checkout: the kernel resolves it against each checkout and refuses one that leaves it. */
export const isEnvironmentFilePath = (path: string): boolean => path !== "" && !path.startsWith("/") && !path.split("/").includes("..")

const canonicalSlots: readonly OperationSlot[] = ["draft", "operation", "transfer"]

const sameSlots = (left: readonly OperationSlot[], right: readonly OperationSlot[]): boolean =>
  left.length === right.length && left.every((slot, index) => slot === right[index])

const sameExtensionSource = (left: EnvironmentExtensionSource, right: EnvironmentExtensionSource): boolean =>
  left.kind === right.kind && (left.kind === "registration" || (right.kind === "file" && left.path === right.path))

const sameExtensions = (left: ProjectEnvironmentDraft["mcps"], right: ProjectEnvironmentDraft["mcps"]): boolean =>
  left.length === right.length && left.every((entry, index) => entry.name === right[index]!.name && sameExtensionSource(entry.source, right[index]!.source))

const sameDraft = (left: ProjectEnvironmentDraft, right: ProjectEnvironmentDraft): boolean =>
  left.setup.script === right.setup.script && left.variables === right.variables
  && left.secrets.length === right.secrets.length && left.secrets.every((secret, index) => secret.name === right.secrets[index]!.name)
  && left.files.length === right.files.length && left.files.every((file, index) => file.path === right.files[index]!.path)
  && sameExtensions(left.mcps, right.mcps) && sameExtensions(left.skills, right.skills)

const failure = (error: unknown): EnvironmentChange => ({ ok: false, message: error instanceof Error ? error.message : String(error) })

export class ProjectEnvironmentModel {
  readonly state = createStore<EnvironmentModelState>({ read: "loading", environment: null, operation: null, transfer: null, draft: null, starting: [] })
  private queue: Promise<unknown> = Promise.resolve()
  private timer: unknown = null
  /** The operation whose held reads are in flight, so one is followed once. */
  private following: string | null = null
  private readonly requestedOperations = new Map<string, OperationSlot>()
  /** Starts another window handed over reserve their slot here until the kernel shows the operation, or the kernel refuses it while its sender no longer owns it; `refused` counts the refused reads since the sender last reported it pending. */
  private readonly transferredOperations = new Map<string, { readonly slot: OperationSlot; readonly sender: string; readonly pending: boolean; readonly refused: number }>()
  /** Handed-over identities already settled (shown or abandoned): a window that hands them over again does not reserve their slot again. */
  private readonly settledHandovers = new Set<string>()
  private finishedRead: string | null = null
  private started = false
  private closed = false
  private readonly pendingOperations = new Map<OperationSlot, Promise<EnvironmentChange>>()
  /** A start whose reply never arrived may have begun on the kernel: its ID stays until the kernel says what became of it. */
  private readonly uncertainOperations = new Map<OperationSlot, string>()
  /** A click's identity is allocated when it is queued behind a Save, so every window knows the operation from the click; the queued start sends this ID. */
  private readonly queuedOperations = new Map<OperationSlot, string>()
  /** Stop requests in flight by operation, so a repeated click joins the first instead of cancelling twice. */
  private readonly stopping = new Map<string, Promise<EnvironmentChange>>()

  constructor(private readonly link: Pick<KernelLink, "send">, readonly projectId: string, private readonly deps: EnvironmentModelDeps) {
    // The remembered record is on screen until the kernel's first answer replaces it; the read stays loading until then.
    const remembered = deps.remembered?.environment
    if (remembered?.projectId === projectId) this.state.update(state => ({ ...state, environment: remembered }))
  }

  private send(request: KernelRequest, options?: { readonly timeoutMs?: number }): Promise<unknown> { return this.link.send<unknown>(request, options) }

  /** Changes and reads of one model run one after another, so every Save carries the revision the previous one produced. */
  private enqueue<T>(task: () => Promise<T>): Promise<T> {
    const result = this.queue.then(task)
    this.queue = result.catch(() => undefined)
    return result
  }

  /** Includes queued starts and prerequisite Saves, before the kernel can return an operation view. */
  hasUnfinishedOperations(): boolean {
    return this.pendingOperations.size > 0 || this.uncertainOperations.size > 0 || this.transferredOperations.size > 0 || this.runningOperationId() !== null
  }

  private hasTransferredSlot(slot: OperationSlot): boolean {
    for (const reserved of this.transferredOperations.values()) {
      if (reserved.slot === slot) return true
    }
    return false
  }

  private enqueueOperation(slot: OperationSlot, task: (id: string) => Promise<EnvironmentChange>): Promise<EnvironmentChange> {
    const existing = this.pendingOperations.get(slot)
    if (existing) return existing
    const state = this.state.get()
    if (state[slot]?.state === "running" || slot === "operation" && state.environment?.setupState.state === "running") return Promise.resolve({ ok: true })
    // A start another window queued is this slot's operation: a second one would run beside it.
    if (this.hasTransferredSlot(slot)) return Promise.resolve({ ok: true })
    const id = this.uncertainOperations.get(slot) ?? this.deps.newOperationId()
    this.queuedOperations.set(slot, id)
    const pending = this.enqueue(() => task(id)).finally(() => {
      this.pendingOperations.delete(slot)
      // A start that did not go out (its Save failed) leaves no identity behind.
      this.queuedOperations.delete(slot)
      this.publish()
    })
    this.pendingOperations.set(slot, pending)
    this.publish()
    return pending
  }

  /** Tells every subscriber the unfinished starts changed; the slots are derived from what is queued here and handed over. */
  private publish(): void {
    if (this.closed) return
    const starting: OperationSlot[] = []
    for (const slot of canonicalSlots) {
      if (this.pendingOperations.has(slot) || this.hasTransferredSlot(slot)) starting.push(slot)
    }
    this.state.update(state => (sameSlots(state.starting, starting) ? state : { ...state, starting }))
  }

  private setEnvironment(environment: ProjectEnvironmentView): void {
    if (this.closed) return
    this.state.update(state => ({ ...state, read: "ready", environment }))
    this.deps.remembered?.save(environment)
  }

  private async readEnvironment(): Promise<void> {
    let environment: ProjectEnvironmentView
    try { environment = projectEnvironmentRead(await this.send(getProjectEnvironmentRequest(this.projectId))) }
    catch (error) {
      if (!this.closed) this.state.update(state => ({ ...state, read: "failed" }))
      throw error
    }
    this.setEnvironment(environment)
    await this.readFinishedOperation(environment)
    await this.readUncertainOperations()
    await this.readTransferredOperations()
  }

  /** The output of the last finished run is read once, so it shows after a reopen; a finished run is never polled. */
  private async readFinishedOperation({ setupState }: ProjectEnvironmentView): Promise<void> {
    if (setupState.state === "notRun" || setupState.state === "running") return
    const { operationId } = setupState
    if (this.state.get().operation?.operationId === operationId || this.finishedRead === operationId) return
    this.finishedRead = operationId
    try {
      const operation = environmentOperationAnswer(await this.send(getEnvironmentOperationRequest(operationId)))
      if (!this.closed) this.state.update(state => ({ ...state, operation }))
    } catch (error) { this.deps.report("environment.operation", error) }
  }

  refresh(): Promise<void> { return this.enqueue(() => this.readEnvironment()) }

  /** Reads the record, then keeps it and a running setup up to date until `close`. */
  start(): void {
    this.started = true
    void this.refresh().catch(error => this.deps.report("environment.read", error)).finally(() => this.schedule())
  }

  pause(): void {
    this.started = false
    if (this.timer !== null) this.deps.clearTimer(this.timer)
    this.timer = null
  }

  close(): void {
    this.pause()
    this.closed = true
  }

  /** The operation to watch: an Import or a Draft this window started, else the Setup run. */
  private runningOperationId(): string | null {
    const { environment, operation, transfer, draft } = this.state.get()
    for (const started of [transfer, draft]) if (started?.state === "running") return started.operationId
    if (environment?.setupState.state === "running") return environment.setupState.operationId
    return operation?.state === "running" ? operation.operationId : null
  }

  private setOperation(operation: EnvironmentOperationView): void {
    if (!this.closed) this.state.update(state => {
      const slot = slotOf(operation), current = state[slot]
      if (current && (current.startedAtMs > operation.startedAtMs || current.operationId === operation.operationId && current.updates > operation.updates)) return state
      return { ...state, [slot]: operation }
    })
  }

  private schedule(): void {
    if (!this.started || this.closed) return
    if (this.timer !== null) this.deps.clearTimer(this.timer)
    this.timer = null
    const running = this.runningOperationId()
    if (running !== null) {
      if (this.following === null) {
        this.following = running
        void this.follow(running)
      }
      return
    }
    this.timer = this.deps.setTimer(() => {
      void this.refresh().catch(error => this.deps.report("environment.poll", error)).finally(() => this.schedule())
    }, environmentReadMs)
  }

  /** Reads a running operation again each time it changes; the first read is held only for an operation this window already has the state of. */
  private async follow(operationId: string): Promise<void> {
    // An operation this window started is already known, so the first read can wait for its next change.
    const known = [this.state.get().operation, this.state.get().transfer, this.state.get().draft].find(operation => operation?.operationId === operationId)
    let seen: number | undefined = known?.updates
    try {
      for (;;) {
        const operation = environmentOperationAnswer(await this.send(getEnvironmentOperationRequest(operationId, seen), { timeoutMs: heldReadTimeoutMs }))
        if (this.closed) return
        this.setOperation(operation)
        seen = operation.updates
        // The record says "running" until the kernel is read again.
        if (operation.state !== "running") { await this.refresh(); break }
      }
    } catch (error) {
      this.deps.report("environment.operation", error)
      // A dropped connection ends the held read; the next try waits like an idle read.
      if (!this.closed) this.timer = this.deps.setTimer(() => { this.timer = null; this.following = null; this.schedule() }, environmentReadMs)
      return
    }
    this.following = null
    // An operation that ended but still reads as running here would be followed again at once; wait like an idle read instead.
    if (this.runningOperationId() === operationId) this.timer = this.deps.setTimer(() => { this.timer = null; this.schedule() }, environmentReadMs)
    else this.schedule()
  }

  /** Includes requests still awaiting their first reply, so returning a browser never abandons their identity; each carries its slot so the receiving window can reserve it. */
  operationHandles(): readonly EnvironmentOperationHandle[] {
    const { operation, transfer, draft } = this.state.get()
    const handles = new Map<string, OperationSlot>()
    for (const view of [operation, transfer, draft]) if (view) handles.set(view.operationId, slotOf(view))
    for (const [id, { slot }] of this.transferredOperations) handles.set(id, slot)
    const owned = this.ownedStarts()
    for (const [id, slot] of owned) handles.set(id, slot)
    return [...handles].map(([id, slot]) => owned.has(id) ? { id, slot, pending: true } : { id, slot })
  }

  /** Starts this window sent or queued whose outcome it has not learned yet. */
  private ownedStarts(): ReadonlyMap<string, OperationSlot> {
    return new Map([...[...this.uncertainOperations].map(([slot, id]) => [id, slot] as const), ...[...this.queuedOperations].map(([slot, id]) => [id, slot] as const), ...this.requestedOperations])
  }

  /** A repeated start of an uncertain slot sends the same ID, which the kernel answers with the operation it already has. */
  private async requestOperation(slot: OperationSlot, id: string, request: (id: string) => KernelRequest): Promise<void> {
    this.requestedOperations.set(id, slot)
    try {
      this.setOperation(environmentOperationAnswer(await this.send(request(id))))
      this.uncertainOperations.delete(slot)
    } catch (error) {
      if (refusedByKernel(error)) this.uncertainOperations.delete(slot)
      else {
        this.uncertainOperations.set(slot, id)
        void this.enqueue(() => this.readUncertainOperations()).then(() => this.schedule(), error => this.deps.report("environment.reconcile", error))
      }
      throw error
    } finally { this.requestedOperations.delete(id) }
  }

  /** Each uncertain start is read until the kernel answers with its view or says it never began. */
  private async readUncertainOperations(): Promise<void> {
    for (const [slot, id] of this.uncertainOperations) {
      try {
        const operation = environmentOperationAnswer(await this.send(getEnvironmentOperationRequest(id)))
        this.uncertainOperations.delete(slot)
        this.setOperation(operation)
      } catch (error) {
        if (refusedByKernel(error)) this.uncertainOperations.delete(slot)
        this.deps.report("environment.reconcile", error)
      }
    }
    this.publish()
  }

  /**
   * The window `sender` reports every identity it holds; the kernel supplies their current state and authority. Until it does, each reserves its slot here.
   * A start the sender reported pending stays reserved while the sender keeps reporting it; one it no longer reports pending has an outcome the kernel knows.
   */
  resumeOperations(sender: string, handles: readonly EnvironmentOperationHandle[]): Promise<void> {
    const owned = this.ownedStarts()
    // A repeated report only confirms the sender is there; a new or ended start is read at once.
    let changed = false
    for (const [id, reserved] of this.transferredOperations) {
      if (reserved.sender !== sender || !reserved.pending || handles.some(handle => handle.id === id && handle.pending)) continue
      this.transferredOperations.set(id, { ...reserved, pending: false, refused: 0 })
      changed = true
    }
    for (const { id, slot, pending } of handles) {
      if (owned.has(id) || this.settledHandovers.has(id)) continue
      const reserved = this.transferredOperations.get(id)
      if (!reserved) { this.transferredOperations.set(id, { slot, sender, pending: pending === true, refused: 0 }); changed = true }
      else if (pending) this.transferredOperations.set(id, { ...reserved, sender, pending: true, refused: 0 })
    }
    if (!changed) return Promise.resolve()
    this.publish()
    return this.enqueue(async () => { await this.readTransferredOperations(); this.schedule() })
  }

  private settle(id: string): void {
    this.transferredOperations.delete(id)
    this.settledHandovers.add(id)
  }

  private async readTransferredOperations(): Promise<void> {
    for (const [id] of this.transferredOperations) {
      const known = [this.state.get().operation, this.state.get().transfer, this.state.get().draft]
      if (known.some(operation => operation?.operationId === id)) { this.settle(id); continue }
      try {
        const operation = environmentOperationAnswer(await this.send(getEnvironmentOperationRequest(id)))
        this.settle(id)
        if (operation.projectId !== this.projectId) throw Error("The operation belongs to another Project")
        this.setOperation(operation)
      } catch (error) {
        // A queued start is unknown to the kernel until its Save is done: a refusal releases an identity no sender owns, or one whose sender has been silent too long.
        // A report that arrived during the read is the current one.
        const current = this.transferredOperations.get(id)
        if (current && refusedByKernel(error)) {
          if (!current.pending || current.refused + 1 >= silentSenderReads) this.settle(id)
          else this.transferredOperations.set(id, { ...current, refused: current.refused + 1 })
        }
        this.deps.report("environment.resume", error)
      }
    }
    this.publish()
  }

  /** Applies `change` to the latest record and saves it; nothing is sent when it changes nothing. */
  edit(change: (draft: ProjectEnvironmentDraft) => ProjectEnvironmentDraft): Promise<EnvironmentChange> {
    return this.enqueue(() => this.saveChange(change))
  }

  private async saveChange(change: (draft: ProjectEnvironmentDraft) => ProjectEnvironmentDraft): Promise<EnvironmentChange> {
    try {
      for (let attempt = 0; attempt < saveAttempts; attempt++) {
        const current = this.state.get().environment
        if (!current) return { ok: false, message: "The Environment has not been read yet." }
        const before = draftOf(current), after = change(before)
        if (sameDraft(before, after)) return { ok: true }
        const answer = projectEnvironmentSaveAnswer(await this.send(saveProjectEnvironmentRequest(this.projectId, current.revision, after)))
        this.setEnvironment(answer.environment)
        if (answer.kind === "saved") return { ok: true }
      }
      return { ok: false, message: "The Environment changed on the machine; try again." }
    } catch (error) { return failure(error) }
  }

  saveText(fields: { readonly script?: string; readonly variables?: string }): Promise<EnvironmentChange> {
    return this.edit(draft => ({ ...draft, setup: { script: fields.script ?? draft.setup.script }, variables: fields.variables ?? draft.variables }))
  }

  /** The name becomes a Secret row; a value, when given, goes into this kernel's Vault. */
  addSecret(name: string, value: string): Promise<EnvironmentChange> {
    return this.nameSecret(name, value === "" ? null : setProjectEnvironmentSecretRequest(this.projectId, name, value))
  }

  /** The name becomes a Secret row and takes its value from an entry of this kernel's Vault, which moves it inside the kernel. */
  addSecretFromVault(name: string, vaultEntryId: string): Promise<EnvironmentChange> {
    return this.nameSecret(name, setProjectEnvironmentSecretFromVaultRequest(this.projectId, name, vaultEntryId))
  }

  /** The entries of this kernel's Vault a Secret of that name can take its value from: made for that environment variable. A list that does not answer is no choice. */
  async vaultEntriesFor(name: string): Promise<readonly VaultEntry[]> {
    try {
      return vaultEntries(await this.send(listCredentialsRequest()) as Record<string, unknown>).filter(entry => entry.commandVariable === name)
    } catch (error) {
      this.deps.report("environment vault entries", error)
      return []
    }
  }

  private async nameSecret(name: string, value: ReturnType<typeof setProjectEnvironmentSecretRequest> | ReturnType<typeof setProjectEnvironmentSecretFromVaultRequest> | null): Promise<EnvironmentChange> {
    if (!isEnvironmentSecretName(name)) return { ok: false, message: "A secret name is letters, digits and underscores." }
    const named = await this.edit(draft => draft.secrets.some(secret => secret.name === name) ? draft : { ...draft, secrets: [...draft.secrets, { name }] })
    if (!named.ok || value === null) return named
    return this.enqueue(async () => {
      try {
        const answer = projectEnvironmentSaveAnswer(await this.send(value))
        this.setEnvironment(answer.environment)
        return { ok: true }
      } catch (error) { return failure(error) }
    })
  }

  removeSecret(name: string): Promise<EnvironmentChange> {
    return this.edit(draft => ({ ...draft, secrets: draft.secrets.filter(secret => secret.name !== name) }))
  }

  addFile(path: string): Promise<EnvironmentChange> {
    if (!isEnvironmentFilePath(path)) return Promise.resolve({ ok: false, message: "A file is a path inside the project." })
    return this.edit(draft => draft.files.some(file => file.path === path) ? draft : { ...draft, files: [...draft.files, { path }] })
  }

  removeFile(path: string): Promise<EnvironmentChange> {
    return this.edit(draft => ({ ...draft, files: draft.files.filter(file => file.path !== path) }))
  }

  removeMcp(name: string): Promise<EnvironmentChange> {
    return this.edit(draft => ({ ...draft, mcps: draft.mcps.filter(entry => entry.name !== name) }))
  }

  removeSkill(name: string): Promise<EnvironmentChange> {
    return this.edit(draft => ({ ...draft, skills: draft.skills.filter(entry => entry.name !== name) }))
  }

  /** Confirms the displayed text and runs it in the same queue entry; a refused Save never runs the previous script. */
  runSetup(text: { readonly script: string; readonly variables: string }): Promise<EnvironmentChange> {
    return this.enqueueOperation("operation", async id => {
      const saved = await this.saveChange(draft => ({ ...draft, setup: { script: text.script }, variables: text.variables }))
      if (!saved.ok) return saved
      try {
        await this.requestOperation("operation", id, id => runProjectEnvironmentSetupRequest(this.projectId, id))
        await this.readEnvironment()
        this.schedule()
        return { ok: true }
      } catch (error) { return failure(error) }
    })
  }

  /** Brings entries this machine lacks from another machine of the same user; no `entries` brings every missing one (Update). */
  importEntries(sourceKernelId: string, entries?: readonly EnvironmentEntryRef[]): Promise<EnvironmentChange> {
    return this.enqueueOperation("transfer", async id => {
      try {
        await this.requestOperation("transfer", id, id => importProjectEnvironmentEntriesRequest(this.projectId, id, sourceKernelId, entries))
        this.schedule()
        return { ok: true }
      } catch (error) { return failure(error) }
    })
  }

  /** An idle agent of the Project on this machine reads its files and writes the fields of a Project that has no Environment yet. */
  draftWithAgent(): Promise<EnvironmentChange> {
    return this.enqueueOperation("draft", async id => {
      try {
        await this.requestOperation("draft", id, id => draftProjectEnvironmentRequest(this.projectId, id))
        this.schedule()
        return { ok: true }
      } catch (error) { return failure(error) }
    })
  }

  /** An idle agent compares the Project's files with the saved Environment; its proposals arrive with the next read. */
  checkWithAgent(): Promise<EnvironmentChange> {
    return this.enqueueOperation("draft", async id => {
      try {
        await this.requestOperation("draft", id, id => checkProjectEnvironmentRequest(this.projectId, id, true))
        this.schedule()
        return { ok: true }
      } catch (error) { return failure(error) }
    })
  }

  /** Accept saves the proposal into the Environment; dismiss drops it for good. */
  resolveProposal(proposalId: string, accept: boolean): Promise<EnvironmentChange> {
    return this.enqueue(async () => {
      try {
        this.setEnvironment(projectEnvironmentSaveAnswer(await this.send(resolveEnvironmentProposalRequest(this.projectId, proposalId, accept))).environment)
        return { ok: true }
      } catch (error) { return failure(error) }
    })
  }

  /** Cancels the running operation this window knows at once: a Save or read that is still waiting for its reply must not hold Stop back. Only the reconciliation afterwards joins the queue. */
  stop(): Promise<EnvironmentChange> {
    // An uncertain start may be running on the kernel; Stop ends that same ID.
    const uncertain = [...this.uncertainOperations].at(0)
    const operationId = this.runningOperationId() ?? uncertain?.[1]
    if (!operationId) return Promise.resolve({ ok: true })
    const stopping = this.stopping.get(operationId)
    if (stopping) return stopping
    const cancel = this.cancelOperation(operationId, uncertain).finally(() => this.stopping.delete(operationId))
    this.stopping.set(operationId, cancel)
    return cancel
  }

  private async cancelOperation(operationId: string, uncertain: readonly [OperationSlot, string] | undefined): Promise<EnvironmentChange> {
    try {
      let answer: unknown
      try { answer = await this.send(cancelEnvironmentOperationRequest(operationId)) }
      catch (error) {
        if (uncertain?.[1] !== operationId || !refusedByKernel(error)) throw error
        // The kernel does not know it: the start never began.
        this.uncertainOperations.delete(uncertain[0])
        await this.refresh()
        return { ok: true }
      }
      if (uncertain?.[1] === operationId) this.uncertainOperations.delete(uncertain[0])
      this.setOperation(environmentOperationAnswer(answer))
      await this.enqueue(async () => { await this.readEnvironment(); this.schedule() })
      return { ok: true }
    } catch (error) { return failure(error) }
  }
}
