// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { RuntimeSessionSummary } from "@chariox/kernel-transport/runtime-types"

type Request = Readonly<Record<string, unknown>>
type Payload = Readonly<Record<string, unknown>>
type Apply = (session: RuntimeSessionSummary, payload: Payload) => RuntimeSessionSummary

const withRun = (status: string): Apply => (session, { workflow_run_ref: id }) =>
  ({ ...session, workflow_runs: (session.workflow_runs ?? []).map(run => run.id === id ? { ...run, status } : run) })

/** What each change does to the Room's workflows once the machine accepted it. A change that is not here shows with the machine's answer. */
const effects: Readonly<Record<string, Apply>> = {
  PauseWorkflowRun: withRun("Paused"),
  ResumeWorkflowRun: withRun("Running"),
  CancelWorkflowRun: withRun("Cancelled"),
  SetWorkflowScheduleEnabled: (session, { schedule_ref: id, enabled }) =>
    ({ ...session, workflow_schedules: (session.workflow_schedules ?? []).map(schedule => schedule.id === id ? { ...schedule, enabled: enabled === true } : schedule) }),
  RemoveWorkflowSchedule: (session, { schedule_ref: id }) =>
    ({ ...session, workflow_schedules: (session.workflow_schedules ?? []).filter(schedule => schedule.id !== id) }),
  DisableWorkflowPublication: (session, { publication_ref: id }) =>
    ({ ...session, workflow_publications: (session.workflow_publications ?? []).map(publication => publication.id === id ? { ...publication, enabled: false } : publication) }),
}

const entry = (request: Request) => { const [name, payload] = Object.entries(request)[0] ?? []; return { name: name ?? "", payload: (payload ?? {}) as Payload } }

/** The Room's workflows as they are once the changes still on their way took effect. */
export function workflowsAfter(session: RuntimeSessionSummary, changes: Iterable<Request>): RuntimeSessionSummary {
  let after = session
  for (const change of changes) { const { name, payload } = entry(change); after = effects[name]?.(after, payload) ?? after }
  return after
}

/** The workflows a person or an agent started and the machine has not answered for yet. */
export function startingWorkflows(changes: Iterable<Request>): ReadonlySet<string> {
  const starting = new Set<string>()
  for (const change of changes) { const { name, payload } = entry(change); if (name === "InvokeWorkflowEndpoint") starting.add(String(payload.workflow_ref)) }
  return starting
}
