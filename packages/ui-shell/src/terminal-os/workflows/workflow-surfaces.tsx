// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ServiceSection } from "../service-section.js"
import { formatLocaleDateTime } from "../locale-format.js"
import { memo, useEffect, useRef, useState } from "react"
import { reportBackgroundReadError, reportUiError } from "../ui-error.js"
import { ActionControl } from "../action-control.js"
import type { RuntimeSessionSummary, RuntimeWorkflowSummary } from "@chariox/kernel-transport/runtime-types"
import { formatWorkflowConsolePayload } from "@chariox/terminal-domain/workflows"
import { PublicationCard } from "./publication-controls.js"
import type { WorkflowSession } from "../data/workflow-session.js"
import { workflowOperations } from "../data/workflow-operations.js"

const WORKFLOW_CODE_CPU_LIMIT_CODE = "workflow_code_cpu_limit_exceeded"
const WORKFLOW_CODE_CPU_LIMIT_REASON = "the workflow script used up its CPU time"
/** The kernel's message with this code is one plain sentence with the next step. */
const WORKFLOW_CODE_COMPILER_STOPPED_CODE = "workflow_code_compiler_stopped"

export function workflowCodeRebuildReason(error: unknown): string | null {
  if (typeof error === "object" && error !== null && "code" in error && (error as { code?: unknown }).code === WORKFLOW_CODE_CPU_LIMIT_CODE) {
    return WORKFLOW_CODE_CPU_LIMIT_REASON
  }
  if (error instanceof Error && "code" in error && error.code === WORKFLOW_CODE_COMPILER_STOPPED_CODE) return error.message
  return null
}

type WorkflowRun = NonNullable<RuntimeSessionSummary["workflow_runs"]>[number]

const endedWithRoom = (failure: unknown): boolean => (failure as { readonly cause?: unknown } | null)?.cause === "room_ended"

const isProofCheckFailure = (failure: unknown): boolean => (failure as { readonly kind?: unknown } | null)?.kind === "proof_check_failed"

/** Render backtick-wrapped spans as inline code without literal backticks. */
const renderInlineCodeText = (text: string) =>
  text.split(/(`[^`\n]+`)/).map((part, index) => /^`[^`\n]+`$/.test(part) ? <code key={index} className="inline">{part.slice(1, -1)}</code> : part)

/** Whether the run still carries all it was started with. A run that passed an entry gate keeps only the gate's text for its steps, and one from a public link had more than a prompt: started again from here, both would run without their input. */
const carriesItsInput = (run: WorkflowRun): boolean => run.publication_invocation == null
  && (Boolean(run.invocation_prompt?.trim()) || (run.messages != null && !run.messages.some(message => message.message_type === "invocation")))

/** What became of a press on Run again, by stopped run; kept while the workflow is open, also when its Runs are left and opened again. */
type Again = { readonly state: "starting" | "waiting" | "started"; readonly queued?: string | null }
const askedAgain = new WeakMap<WorkflowSession, Map<string, Again>>()

/** A run that stopped because its Room was ended says so, and starts again with the same input: a new run, the stopped one stays in the list (row 2135). */
const RoomEndedRun = memo(function RoomEndedRun({ stopped, runs, roomId, controller, run }: { readonly stopped: WorkflowRun; readonly runs: RuntimeSessionSummary["workflow_runs"]; readonly roomId: string; readonly controller: WorkflowSession; readonly run: (action: () => Promise<unknown>) => void }) {
  const [asked, setAsked] = useState<Again | null>(() => askedAgain.get(controller)?.get(stopped.id) ?? null)
  if (stopped.status?.toLowerCase() !== "stopped" || !stopped.failure_events?.some(endedWithRoom)) return null
  const keep = (next: Again | null) => {
    const kept = askedAgain.get(controller) ?? new Map<string, Again>()
    askedAgain.set(controller, kept)
    if (next) kept.set(stopped.id, next)
    else kept.delete(stopped.id)
    setAsked(next)
  }
  const { workflow_id: workflowId, endpoint_id: endpointId } = stopped
  const again = workflowId && endpointId && carriesItsInput(stopped) ? () => {
    keep({ state: "starting" })
    run(() => workflowOperations(controller, roomId).invokeEndpoint(workflowId, endpointId, stopped.invocation_prompt, stopped.queue_ref)
      // Only a new run is a start; a queued prompt or an accepted entry still waits, and may never become one.
      .then(answer => { keep("WorkflowRunInvoked" in answer ? { state: "started" } : { state: "waiting", queued: (answer.WorkflowPromptEnqueued as { readonly queued_prompt?: { readonly id?: string } } | undefined)?.queued_prompt?.id }) }, error => { keep(null); throw error }))
  } : null
  const started = asked?.state === "started" || (asked?.queued != null && runs?.some(other => other.queue_item_id === asked.queued))
  const notStarted = Boolean(stopped.queue_item_id) && !stopped.started_at_ms && !(stopped.node_runs?.length)
  return <div className="workflow-trigger-row" data-room-ended-run><span role="status">{started ? "Started again." : asked?.state === "waiting" ? "Waiting to start." : notStarted ? "Not started: the Room was ended." : "Stopped because the Room was ended."}</span>
    {again && (!asked || asked.state === "starting") ? <span><ActionControl action="workflow.run"><button type="button" className="button-secondary button-compact" data-action="run-again" disabled={asked != null} onClick={again}>Run again</button></ActionControl></span> : null}</div>
})

/** The run a stripe opened is brought into view once, when its card first appears. */
const showMarked = (card: HTMLElement | null) => {
  if (!card) return
  if (card.ownerDocument.visibilityState === "hidden" || card.closest("[hidden], [aria-hidden='true'], [data-phone-off-desk='true'], [data-phone-retained-hidden='true']")) return
  card.scrollIntoView?.({ block: "nearest" })
}

/** The Code surface's Download: the workflow's source as `<alias>.js`, handed to the browser through a Blob link. Returns the file's name. */
export function downloadWorkflowCode(workflow: Pick<RuntimeWorkflowSummary, "alias" | "id">, source: string): string {
  const filename = `${workflow.alias || workflow.id}.js`
  const url = URL.createObjectURL(new Blob([source], { type: "text/javascript" }))
  const anchor = document.createElement("a")
  anchor.href = url
  anchor.download = filename
  anchor.click()
  setTimeout(() => URL.revokeObjectURL(url), 0)
  return filename
}

/** Shorten an opaque runtime instance id (e.g. `workflow-instance-80ae4086...`) to 8 distinguishing characters. */
const shortRuntimeInstance = (id: string | null | undefined): string => {
  if (!id) return ""
  const unique = id.replace(/^(?:workflow-instance-|instance-|inst-)/, "")
  return unique.length <= 8 ? unique : unique.slice(0, 8)
}

/** Resolve a run's queue reference to the queue's alias when present, stripping a redundant `<workflowId>:` prefix otherwise. */
const queueDisplayName = (
  queues: RuntimeSessionSummary["workflow_prompt_queues"],
  workflowId: string,
  queueRef: string | null | undefined,
): string => {
  if (!queueRef) return ""
  const match = queues?.find(queue => queue.workflow_id === workflowId && (queue.id === queueRef || queue.alias === queueRef))
  if (match?.alias?.trim()) return match.alias.trim()
  const prefix = `${workflowId}:`
  if (queueRef.startsWith(prefix) && queueRef.length > prefix.length) return queueRef.slice(prefix.length)
  return queueRef
}

export const WorkflowSurface = memo(function WorkflowSurface({ markedRun = null, surface, session, workflow, controller, roomId, run }: { readonly markedRun?: string | null; readonly surface: string; readonly session: RuntimeSessionSummary; readonly workflow: RuntimeWorkflowSummary; readonly controller: WorkflowSession; readonly roomId: string; readonly run: (action: () => Promise<unknown>) => void }) {
  const start = run
  return <div className={`workflow-surface-page${surface === "code" ? " workflow-code-page" : ""}`}><header><small>{surface === "runs" ? "Execution history" : surface === "live" ? "Triggers and public views" : "Workflow as code"}</small><h3>{surface === "runs" ? "Runs" : surface === "live" ? "Live" : "Code"}</h3></header>
    {surface === "runs" ? <div className="workflow-run-list">{[...(session.workflow_runs ?? [])].filter(run => run.workflow_id === workflow.id).sort((a, b) => (b.created_at_ms ?? 0) - (a.created_at_ms ?? 0)).map(run => <ServiceSection key={run.id} initiallyOpen={run.id === markedRun} label={`${run.status ?? "Run"} · ${run.invocation_prompt || run.id}`}><article key={run.id} className={`workflow-run-card${run.id === markedRun ? " marked" : ""}`} data-workflow-run={run.id} ref={run.id === markedRun ? showMarked : undefined}><header><span><strong>{run.status}</strong><small>{run.invocation_source}</small></span><time>{run.created_at_ms ? formatLocaleDateTime(run.created_at_ms) : ""}</time></header><p>{run.invocation_prompt}</p><RoomEndedRun stopped={run} runs={session.workflow_runs} roomId={roomId} controller={controller} run={start} /><dl><div><dt>Entry point</dt><dd>{workflow.endpoints?.find(endpoint => endpoint.id === run.endpoint_id)?.alias || run.endpoint_id}</dd></div>{run.registry_source ? <div><dt>Catalog</dt><dd>{`${run.registry_source.entry_name}@${run.registry_source.version.slice(0, 12)}`}</dd></div> : null}<div><dt>Instance</dt><dd title={run.runtime_instance_id || undefined}>{shortRuntimeInstance(run.runtime_instance_id)}</dd></div><div><dt>Queue</dt><dd>{queueDisplayName(session.workflow_prompt_queues, workflow.id, run.queue_ref)}</dd></div><div><dt>Revision</dt><dd>{run.workflow_revision}</dd></div></dl>{run.node_runs?.map(nodeRun => <div key={nodeRun.id} className="workflow-run-node-entry">
          {nodeRun.proof_check_state ? <section className="workflow-run-proof-status" data-proof-passed={nodeRun.proof_check_state.passed ? "true" : "false"} aria-label="Step proof checks">
            <strong>{nodeRun.proof_check_state.passed
              ? "Proof checks passed"
              : nodeRun.status?.toLowerCase() === "failed" || run.status?.toLowerCase() === "failed"
                ? "Proof checks failed"
                : `Holding for missing proof (reminder ${nodeRun.proof_check_state.reminder_count ?? 1})`}</strong>
            <ul>
              {(nodeRun.proof_check_state.outcomes ?? []).map((outcome, idx) => <li key={idx} data-outcome-passed={outcome.passed ? "true" : "false"}>
                <span>{outcome.passed ? "Passed" : "Failed"}: {renderInlineCodeText(outcome.label)}</span>
                {outcome.reason ? <small> — {renderInlineCodeText(outcome.reason)}</small> : null}
              </li>)}
            </ul>
          </section> : null}
          {nodeRun.completion?.output != null || nodeRun.summary ? <pre>{typeof nodeRun.completion?.output?.message === "string" ? nodeRun.completion.output.message : nodeRun.completion?.output != null ? formatWorkflowConsolePayload(nodeRun.completion.output) : nodeRun.summary}</pre> : null}
        </div>)}{run.final_output != null ? <pre>{formatWorkflowConsolePayload(run.final_output)}</pre> : null}{run.failure_events?.filter(failure => !endedWithRoom(failure)).map((failure, index) => {
          const hasProofSummary = Boolean(run.node_runs?.some(nodeRun => nodeRun.proof_check_state != null))
          return hasProofSummary && isProofCheckFailure(failure)
            ? <details key={index} className="workflow-run-failure-details"><summary>Details</summary><pre>{formatWorkflowConsolePayload(failure)}</pre></details>
            : <pre key={index}>{formatWorkflowConsolePayload(failure)}</pre>
        })}</article></ServiceSection>)}</div> : null}
    {surface === "live" ? <>
      {session.workflow_schedules?.filter(schedule => schedule.workflow_id === workflow.id).map(schedule => <ServiceSection key={schedule.id} label={schedule.id}><article key={schedule.id} className="workflow-live-card"><header><span><strong>{schedule.id}</strong><small>{schedule.enabled ? "Active" : "Paused"}</small></span></header><p>{schedule.invocation_prompt}</p><div className="workflow-trigger-row"><span><strong>{schedule.trigger ? JSON.stringify(schedule.trigger) : ""}</strong><small>{schedule.next_run_at_ms ? formatLocaleDateTime(schedule.next_run_at_ms) : schedule.last_status}</small></span><span><ActionControl action="workflow.schedule"><button type="button" className="button-secondary button-compact" onClick={() => run(() => workflowOperations(controller, roomId).setScheduleEnabled(schedule.id, !schedule.enabled))}>{schedule.enabled ? "Pause" : "Resume"}</button></ActionControl><ActionControl action="workflow.schedule"><button type="button" className="button-danger button-compact" onClick={() => run(() => workflowOperations(controller, roomId).removeSchedule(schedule.id))}>Remove</button></ActionControl></span></div></article></ServiceSection>)}
      {session.workflow_publications?.filter(publication => publication.workflow_id === workflow.id).map(publication => <ServiceSection key={publication.id} label={publication.alias || publication.id}><PublicationCard key={publication.id} publication={publication} roomId={roomId} controller={controller} run={run} /></ServiceSection>)}
    </> : null}
    {surface === "code" ? <WorkflowCode key={workflow.id} workflow={workflow} controller={controller} roomId={roomId} run={run} /> : null}
  </div>
})

const WorkflowCode = memo(function WorkflowCode({ workflow, controller, roomId, run }: { readonly workflow: RuntimeWorkflowSummary; readonly controller: WorkflowSession; readonly roomId: string; readonly run: (action: () => Promise<unknown>) => void }) {
  const [source, setSource] = useState("")
  const [notice, setNotice] = useState<string | null>(null)
  const mounted = useRef(true)
  useEffect(() => {
    mounted.current = true
    return () => { mounted.current = false }
  }, [])
  useEffect(() => {
    let current = true
    setNotice(null)
    void controller.code(workflow.id).then(source => { if (current) setSource(source) }).catch(error => { if (current) reportBackgroundReadError("workflow.code", error) })
    return () => { current = false }
  }, [controller, workflow.id, workflow.revision])
  const rebuild = () => {
    setNotice(null)
    void workflowOperations(controller, roomId).rebuildCodeSource(workflow.id, workflow.revision ?? 0).catch(error => {
      if (!mounted.current) return
      const reason = workflowCodeRebuildReason(error)
      if (reason) setNotice(reason)
      else reportUiError("workflow.edit", error)
    })
  }
  const code = workflow.code_source
  return <>
    <dl className="workflow-code-facts"><div><dt>Source</dt><dd>{code?.artifact_name || "Generated from workflow"}</dd></div><div><dt>Source revision</dt><dd>{code?.workflow_revision ?? workflow.revision}</dd></div><div><dt>Workflow revision</dt><dd>{workflow.revision}</dd></div><div><dt>Status</dt><dd>{code && code.workflow_revision !== workflow.revision ? "Changed since source update" : "Generated from workflow"}</dd></div></dl>
    <pre>{source}</pre>
    <p className="workflow-settings-notice" role="status" hidden={!notice}>{notice}</p>
    <footer><ActionControl action="workflow.code"><button type="button" className="button-secondary button-compact" disabled={!code} onClick={rebuild}>Rebuild from source</button></ActionControl><ActionControl action="workflow.code"><button type="button" className="button-secondary button-compact" disabled={!code} onClick={() => run(() => workflowOperations(controller, roomId).updateCodeSourceFromWorkflow(workflow.id, workflow.revision ?? 0))}>Update code from workflow</button></ActionControl><ActionControl action="workflow.code"><button type="button" className="button-secondary button-compact" disabled={!source} onClick={() => run(() => globalThis.navigator.clipboard.writeText(source))}>Copy</button></ActionControl><ActionControl action="workflow.code"><button type="button" className="button-secondary button-compact" disabled={!source} onClick={() => { downloadWorkflowCode(workflow, source) }}>Download</button></ActionControl></footer>
  </>
})
