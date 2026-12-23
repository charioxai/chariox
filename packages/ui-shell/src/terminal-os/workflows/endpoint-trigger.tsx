// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useEffect, useMemo, useState, type ReactNode } from "react"
import { createWorkflowPublicationRequest, defaultPublicationName, parsePublicationAdvanced, publicationOptions, createWorkflowScheduleRequest, previewWorkflowScheduleRequest, removeWorkflowScheduleRequest, setWorkflowScheduleEnabledRequest, workflowScheduleTriggerFromBuilder, parseOptionalPositiveInteger, workflowSchedulesForSession, readRecordField, type HttpTriggerChoice, type NotificationSource, type WorkflowScheduleBuilderMode, type WorkflowScheduleIntervalUnit, type WorkflowScheduleOverlapPolicy, type WorkflowScheduleTrigger } from "@chariox/terminal-domain"
import type { RuntimeSessionSummary, RuntimeWorkflowEndpointSummary, RuntimeWorkflowSummary } from "@chariox/kernel-transport/runtime-types"
import { ActionControl } from "../action-control.js"
import { EndpointMenu } from "./endpoint-menu.js"
import { EndpointNotifications } from "./endpoint-notifications.js"
import { PublicationCard } from "./publication-controls.js"
import type { WorkflowSession } from "../data/workflow-session.js"

let dateTimeFormatter: Intl.DateTimeFormat | null = null
export function formatEndpointDateTime(ms: number): string {
  dateTimeFormatter ??= new Intl.DateTimeFormat(undefined, { year: "numeric", month: "numeric", day: "numeric", hour: "numeric", minute: "2-digit", second: "2-digit" })
  return dateTimeFormatter.format(ms)
}

const triggerTypes = [["schedule", "Schedule"], ["http", "HTTP"], ["notifications", "Notifications"]] as const
const httpMethods = [["GET", "GET"], ["POST", "POST"], ["GET_POST", "GET and POST"]] as const
const httpParsers = [["path_template", "Path prompt"], ["json", "JSON body"], ["query_params", "Query params"], ["webhook", "Webhook envelope"]] as const
const httpModes = [["async", "Async"], ["sync", "Sync"]] as const
const intervalUnits = [["minutes", "Minutes"], ["hours", "Hours"]] as const
const overlapOptions = [["skip", "Skip when running"], ["queue", "Queue one pending run"]] as const
const monthDays = Array.from({ length: 31 }, (_, i) => [String(i + 1), String(i + 1)] as const)
const featuredTimezones = ["UTC", "America/New_York", "America/Chicago", "America/Denver", "America/Los_Angeles", "Europe/London", "Europe/Berlin"] as const

let cachedTimezones: { readonly set: ReadonlySet<string>; readonly options: readonly (readonly [string, string])[] } | null = null
function baseTimezoneOptions() {
  if (!cachedTimezones) {
    const set = new Set<string>([...featuredTimezones, ...Intl.supportedValuesOf("timeZone")])
    cachedTimezones = { set, options: [...set].map(zone => [zone, zone] as const) }
  }
  return cachedTimezones
}

type Props = { readonly session: RuntimeSessionSummary; readonly workflow: RuntimeWorkflowSummary; readonly endpoint: RuntimeWorkflowEndpointSummary; readonly sourceLocation?: (source: NotificationSource) => string; readonly queueRef: string | null; readonly controller: WorkflowSession; readonly run: (action: () => Promise<unknown>) => void }

export const EndpointTrigger = memo(function EndpointTrigger(props: Props) {
  const initial = () => props.session.workflow_publications?.some(row => row.workflow_id === props.workflow.id && row.endpoint_id === props.endpoint.id && row.kind === "event_based") ? "notifications" : props.session.workflow_publications?.some(row => row.workflow_id === props.workflow.id && row.endpoint_id === props.endpoint.id && row.kind === "ingress") ? "http" : "schedule"
  const [type, setType] = useState(initial)
  useEffect(() => { setType(initial()) }, [props.endpoint.id])
  return <section className="workflow-settings-section" aria-label="Trigger"><header>Trigger</header>
    <EndpointMenu label="Type" value={type} options={triggerTypes} choose={setType} />
    {type === "notifications" ? <EndpointNotifications {...props} /> : type === "http" ? <EndpointHttpTrigger {...props} /> : <EndpointScheduleTrigger {...props} />}
  </section>
})

const EndpointHttpTrigger = memo(function EndpointHttpTrigger({ session, workflow, endpoint, queueRef, controller, run }: Props) {
  const published = session.workflow_publications?.filter(row => row.workflow_id === workflow.id && row.endpoint_id === endpoint.id && row.kind === "ingress") ?? []
  return <HttpTriggerFields run={run} disabled={!queueRef} records={published.map(publication => <PublicationCard key={publication.id} publication={publication} roomId={session.id} controller={controller} run={run} />)}
    publication={{ defaultName: defaultPublicationName(workflow, endpoint, queueRef ?? "", "human_http") }}
    add={(choice, publication) => controller.request(createWorkflowPublicationRequest(session.id, workflow.id, endpoint.id, { ...publicationOptions({ type: "human_http", queueRef: queueRef!, alias: publication!.name, route: choice.route, humanMethod: choice.method, humanParser: choice.parser, humanMode: choice.mode, inputSchema: choice.inputSchema, traceExposure: publication!.traceExposure, syncTimeoutMs: choice.syncTimeoutMs, pollMs: choice.pollMs }), expectedWorkflowRevision: workflow.revision ?? 0, operationKey: crypto.randomUUID() }))} />
})

const EndpointScheduleTrigger = memo(function EndpointScheduleTrigger({ session, workflow, endpoint, queueRef, controller, run }: Props) {
  const schedules = workflowSchedulesForSession(session).filter(schedule => schedule.workflow_id === workflow.id && schedule.endpoint_id === endpoint.id)
  const label = (schedule: typeof schedules[number]) => schedule.trigger?.kind === "interval" ? `Every ${schedule.trigger.every_seconds}s` : schedule.trigger?.kind === "cron" ? `${schedule.trigger.expression} · ${schedule.trigger.timezone}` : schedule.id
  return <ScheduleTriggerFields run={run} disabled={!queueRef} preview={value => controller.request(value)}
    records={schedules.map(schedule => <article key={schedule.id} className="workflow-endpoint-record"><span>{label(schedule)}</span><p className="workflow-settings-muted">{schedule.enabled ? "Enabled" : "Disabled"}</p><div className="workflow-node-field-actions"><ActionControl action="workflow.schedule"><button type="button" className="button-secondary button-compact" onClick={() => run(() => controller.request(setWorkflowScheduleEnabledRequest(session.id, schedule.id, !schedule.enabled)))}>{schedule.enabled ? "Disable" : "Enable"}</button></ActionControl><ActionControl action="workflow.schedule"><button type="button" className="button-danger button-compact" onClick={() => run(() => controller.request(removeWorkflowScheduleRequest(session.id, schedule.id)))}>Delete</button></ActionControl></div></article>)}
    add={(trigger, prompt, overlap, maxRuns) => controller.request(createWorkflowScheduleRequest(session.id, workflow.id, endpoint.id, trigger, prompt, overlap, maxRuns, queueRef))} />
})

/** The HTTP trigger fields of a workflow entry point and of an agent; only a publication has a name and a trace exposure. */
export const HttpTriggerFields = memo(function HttpTriggerFields({ records, publication, add, disabled = false, run }: {
  readonly records?: ReactNode
  readonly publication?: { readonly defaultName: string }
  readonly add: (choice: HttpTriggerChoice, publication: { readonly name: string; readonly traceExposure: unknown | null } | null) => Promise<unknown>
  readonly disabled?: boolean
  readonly run: (action: () => Promise<unknown>) => void
}) {
  const [name, setName] = useState(() => publication?.defaultName ?? "")
  const [route, setRoute] = useState("/"), [method, setMethod] = useState<HttpTriggerChoice["method"]>("GET_POST"), [parser, setParser] = useState<HttpTriggerChoice["parser"]>("query_params")
  const [mode, setMode] = useState<HttpTriggerChoice["mode"]>("async")
  const [inputSchema, setInputSchema] = useState(""), [traceExposure, setTraceExposure] = useState("")
  const [timeout, setTimeoutValue] = useState("30000"), [poll, setPoll] = useState("250")
  const field = (label: string, value: string, change: (value: string) => void) => <label className="workflow-inspector-text"><span>{label}</span><input className="ui-input" value={value} onChange={event => change(event.target.value)} /></label>
  const text = (label: string, value: string, change: (value: string) => void) => <label className="workflow-inspector-text"><span>{label}</span><textarea className="ui-textarea" rows={3} value={value} onChange={event => change(event.target.value)} /></label>
  return <>{records}
    {publication ? field("Name", name, setName) : null}{field("Route", route, setRoute)}
    <details className="workflow-endpoint-advanced"><summary>Advanced</summary>
      <EndpointMenu label="Method" value={method} options={httpMethods} choose={value => setMethod(value as typeof method)} />
      <EndpointMenu label="Parser" value={parser} options={httpParsers} choose={value => setParser(value as typeof parser)} />
      <EndpointMenu label="Response" value={mode} options={httpModes} choose={value => setMode(value as typeof mode)} />
      {text("Input schema", inputSchema, setInputSchema)}{publication ? text("Trace exposure", traceExposure, setTraceExposure) : null}
      <div className="workflow-endpoint-inline">{field("Timeout ms", timeout, setTimeoutValue)}{field("Poll ms", poll, setPoll)}</div>
    </details>
    <div className="workflow-node-field-actions"><ActionControl action="workflow.publication"><button type="button" className="button-inverted" disabled={disabled || (publication !== undefined && !name.trim()) || !route.trim()} onClick={() => run(async () => {
      const parsed = parsePublicationAdvanced({ inputSchemaText: inputSchema, traceExposureText: publication ? traceExposure : "", syncTimeoutMs: timeout, pollMs: poll })
      if (!parsed.ok) throw new Error(parsed.message)
      await add({ route: route.trim(), method, parser, mode, inputSchema: parsed.inputSchema, syncTimeoutMs: parsed.syncTimeoutMs, pollMs: parsed.pollMs }, publication ? { name: name.trim(), traceExposure: parsed.traceExposure } : null)
    })}>Add HTTP trigger</button></ActionControl></div>
  </>
})

const modes = [["every-minute", "Every minute"], ["every-5-minutes", "Every 5 minutes"], ["every-hour", "Every hour"], ["daily", "Daily"], ["weekdays", "Weekdays"], ["weekly", "Weekly"], ["monthly", "Monthly"], ["custom-interval", "Custom interval"], ["advanced-cron", "Advanced cron"]] as const
const days = [["1", "Mon"], ["2", "Tue"], ["3", "Wed"], ["4", "Thu"], ["5", "Fri"], ["6", "Sat"], ["0", "Sun"]] as const

/** The schedule fields of a workflow entry point and of an agent. */
export const ScheduleTriggerFields = memo(function ScheduleTriggerFields({ label = "Workflow schedule", records, preview: previewRuns, add, disabled = false, run }: {
  readonly label?: string
  readonly records?: ReactNode
  /** Sends the kernel's schedule preview request; the panel and the agent menu both preview with it. */
  readonly preview: (request: Record<string, unknown>) => Promise<unknown>
  readonly add: (trigger: WorkflowScheduleTrigger, prompt: string, overlap: WorkflowScheduleOverlapPolicy, maxRuns: number | null | undefined) => Promise<unknown>
  readonly disabled?: boolean
  readonly run: (action: () => Promise<unknown>) => void
}) {
  const [mode, setMode] = useState<WorkflowScheduleBuilderMode>("daily")
  const [cron, setCron] = useState("0 * * * * *"), [timezone, setTimezone] = useState(() => Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC")
  const [time, setTime] = useState("09:00:00"), [weekdays, setWeekdays] = useState<readonly string[]>(["1"]), [monthDay, setMonthDay] = useState("1")
  const [intervalValue, setIntervalValue] = useState("15"), [intervalUnit, setIntervalUnit] = useState<WorkflowScheduleIntervalUnit>("minutes")
  const [overlap, setOverlap] = useState<WorkflowScheduleOverlapPolicy>("skip"), [maxRuns, setMaxRuns] = useState(""), [prompt, setPrompt] = useState("")
  const [preview, setPreview] = useState("")
  const timezoneOptions = useMemo(() => {
    const base = baseTimezoneOptions()
    if (base.options[0]?.[0] === timezone) return base.options
    return base.set.has(timezone)
      ? [[timezone, timezone] as const, ...base.options.filter(([zone]) => zone !== timezone)]
      : [[timezone, timezone] as const, ...base.options]
  }, [timezone])
  const trigger = () => { const value = workflowScheduleTriggerFromBuilder({ mode, cron, timezone, time, weekdays, monthDay, intervalValue, intervalUnit }); if (!value.trigger) throw new Error(value.error); return value.trigger }
  const field = (label: string, value: string, change: (value: string) => void, type = "text", placeholder?: string) => <label className="workflow-inspector-text"><span>{label}</span><input className="ui-input" type={type} step={type === "time" ? "1" : undefined} value={value} placeholder={placeholder} onChange={event => { change(event.target.value); setPreview("") }} /></label>
  return <section className="workflow-settings-section" aria-label={label}>
    {records}
    <EndpointMenu label="Run" value={mode} options={modes} choose={value => { setMode(value as WorkflowScheduleBuilderMode); setPreview("") }} />
    {mode === "custom-interval" ? <div className="workflow-endpoint-inline">{field("Every", intervalValue, setIntervalValue, "number")}<EndpointMenu label="Unit" value={intervalUnit} options={intervalUnits} choose={value => { setIntervalUnit(value as WorkflowScheduleIntervalUnit); setPreview("") }} /></div> : null}
    {["daily", "weekdays", "weekly", "monthly"].includes(mode) ? field("Time", time, setTime, "time") : null}
    {mode === "weekly" ? <div className="workflow-endpoint-weekdays" aria-label="Days of week">{days.map(([id, name]) => <ActionControl key={id} action="workflow.schedule"><button type="button" className="button-secondary button-compact" aria-pressed={weekdays.includes(id)} onClick={() => { setWeekdays(weekdays.includes(id) ? weekdays.filter(day => day !== id) : [...weekdays, id]); setPreview("") }}>{name}</button></ActionControl>)}</div> : null}
    {mode === "monthly" ? <EndpointMenu label="Day" value={monthDay} options={monthDays} choose={value => { setMonthDay(value); setPreview("") }} /> : null}
    {mode === "advanced-cron" ? field("Cron", cron, setCron, "text", "0 */5 * * * *") : null}
    <EndpointMenu label="Timezone" value={timezone} options={timezoneOptions} choose={value => { setTimezone(value); setPreview("") }} />
    <EndpointMenu label="Overlap" value={overlap} options={overlapOptions} choose={value => setOverlap(value as WorkflowScheduleOverlapPolicy)} />
    {field("Max runs", maxRuns, setMaxRuns, "text", "Default, number, or null")}
    <label className="workflow-inspector-text"><span>Scheduled prompt</span><textarea className="ui-textarea" rows={3} value={prompt} placeholder="Prompt passed when this schedule fires" onChange={event => setPrompt(event.target.value)} /></label>
    {preview ? <p className="workflow-settings-muted" data-endpoint-schedule-preview>{preview}</p> : null}
    <div className="workflow-node-field-actions">
      <ActionControl action="workflow.schedule"><button type="button" className="button-secondary" onClick={() => run(async () => { const response = await previewRuns(previewWorkflowScheduleRequest(trigger(), null, 3)); const data = readRecordField(readRecordField(response, "WorkflowSchedulePreviewed"), "preview"); if (!Array.isArray(data?.next_run_at_ms)) throw new Error("The machine did not return a schedule preview."); setPreview(data.next_run_at_ms.map(formatEndpointDateTime).join(" · ")) })}>Preview</button></ActionControl>
      <ActionControl action="workflow.schedule"><button type="button" className="button-inverted" disabled={disabled} onClick={() => run(async () => { const limit = parseOptionalPositiveInteger(maxRuns); if (maxRuns.trim() && limit === undefined) throw new Error("Max runs must be a positive integer or null."); await add(trigger(), prompt.trim(), overlap, limit) })}>Add schedule</button></ActionControl>
    </div>
  </section>
})
