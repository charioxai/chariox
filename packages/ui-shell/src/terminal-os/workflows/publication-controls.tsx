// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useEffect, useState } from "react"
import { SteadyLabel } from "../../design-system/SteadyLabel.js"
import { ActionControl } from "../action-control.js"
import { reportUiError } from "../ui-error.js"
import { disableWorkflowPublicationRequest, publicationOpenUrl, publicationRuntimeError, publicationStatus } from "@chariox/terminal-domain"
import type { RuntimeWorkflowPublicationSummary } from "@chariox/kernel-transport/runtime-types"
import type { WorkflowSession } from "./workflow-session.js"

type Props = { readonly publication: RuntimeWorkflowPublicationSummary; readonly roomId: string; readonly controller: WorkflowSession; readonly run: (action: () => Promise<unknown>) => void }

// What the kernel reports about a published trigger: whether it is running, where it listens, and the controls to change that.
// The state label and address already say what a start did; only a refusal gets its own line.
export const PublicationCard = memo(function PublicationCard({ publication, roomId, controller, run }: Props) {
  return <article className="workflow-live-card" data-publication={publication.id}><header><span><strong>{publication.alias || publication.id}</strong><small>{publication.route || publication.kind}</small></span></header><PublicationControls publication={publication} roomId={roomId} controller={controller} run={run} /></article>
})

const startStopLabels = ["Start", "Stop"] as const

const PublicationControls = memo(function PublicationControls({ publication, roomId, controller, run }: Props) {
  const [controlling, setControlling] = useState(false)
  const status = publicationStatus(publication), address = publicationOpenUrl(publication), error = publicationRuntimeError(publication)
  const disabled = publication.enabled === false, appEvents = publication.kind === "event_based"
  const running = ["running", "ready", "starting"].includes(status.label)
  useEffect(() => { if (error) reportUiError("workflow.trigger-runtime", error) }, [error])
  const control = (action: "start" | "stop") => run(async () => {
    setControlling(true)
    try { await controller.publicationRuntime(publication.id, action) }
    catch (cause) { reportUiError("workflow.trigger-control", cause) }
    finally { setControlling(false) }
  })
  return <div className="workflow-trigger-row" data-publication-controls={publication.id}>
    <span><strong>{status.label}</strong><small>{address ?? (disabled ? "Disabled" : appEvents ? "Delivers App events" : "No address yet. Start the trigger to get one.")}</small></span>
    <span>
      {disabled || appEvents ? null : <ActionControl action="workflow.publication"><button type="button" className={running ? "button-secondary button-compact" : "button-inverted button-compact"} disabled={controlling} onClick={() => control(running ? "stop" : "start")}><SteadyLabel label={running ? "Stop" : "Start"} states={startStopLabels} /></button></ActionControl>}
      {disabled ? null : <ActionControl action="workflow.publication"><button type="button" className="button-secondary button-compact" onClick={() => run(() => controller.request(disableWorkflowPublicationRequest(roomId, publication.id)))}>Disable</button></ActionControl>}
    </span>
  </div>
})
