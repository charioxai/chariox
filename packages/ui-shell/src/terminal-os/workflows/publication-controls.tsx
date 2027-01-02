// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../../design-system/ActionButton.js"
import { memo, useEffect, useState } from "react"
import { ActionControl } from "../action-control.js"
import { reportUiError } from "../ui-error.js"
import { plainPublicationRuntimeError, publicationOpenUrl, publicationRuntimeError, publicationStatus } from "@chariox/terminal-domain/workflows"
import type { RuntimeWorkflowPublicationSummary } from "@chariox/kernel-transport/runtime-types"
import type { WorkflowSession } from "../data/workflow-session.js"
import { workflowOperations } from "../data/workflow-operations.js"

type Props = { readonly publication: RuntimeWorkflowPublicationSummary; readonly roomId: string; readonly controller: WorkflowSession; readonly run: (action: () => Promise<unknown>) => void }

// What the kernel reports about a published trigger: whether it is running, where it listens, and the controls to change that.
// The state label and address already say what a start did; only a refusal gets its own line.
export const PublicationCard = memo(function PublicationCard({ publication, roomId, controller, run }: Props) {
  return <article className="workflow-live-card" data-publication={publication.id}><header><span><strong>{publication.alias || publication.id}</strong><small>{publication.route || publication.kind}</small></span></header><PublicationControls publication={publication} roomId={roomId} controller={controller} run={run} /></article>
})

const PublicationControls = memo(function PublicationControls({ publication, roomId, controller, run }: Props) {
  const [controlling, setControlling] = useState(false)
  const [startError, setStartError] = useState("")
  const status = publicationStatus(publication), address = publicationOpenUrl(publication), error = publicationRuntimeError(publication)
  const disabled = publication.enabled === false, appEvents = publication.kind === "event_based"
  const running = ["running", "ready", "starting"].includes(status.label)
  const shownError = running || disabled ? "" : plainPublicationRuntimeError(startError || error)
  useEffect(() => { if (running) setStartError("") }, [running])
  useEffect(() => { if (error) reportUiError("workflow.trigger-runtime", error) }, [error])
  const control = (action: "start" | "stop") => run(async () => {
    setControlling(true)
    setStartError("")
    try { await controller.publicationRuntime(publication.id, action) }
    catch (cause) {
      reportUiError("workflow.trigger-control", cause)
      if (action === "start") setStartError(plainPublicationRuntimeError(cause) || "The trigger could not start on this machine.")
    }
    finally { setControlling(false) }
  })
  return <div className="workflow-trigger-row" data-publication-controls={publication.id}>
    <span>
      <strong>{status.label}</strong>
      {shownError
        ? <small role="alert" data-publication-error>{shownError}</small>
        : <small>{address ?? (disabled ? "Disabled" : appEvents ? "Delivers App events" : "No address yet. Start the trigger to get one.")}</small>}
    </span>
    <span>
      {disabled || appEvents ? null : <ActionControl action="workflow.publication"><ActionButton kind={running ? "secondary" : "inverted"} compact disabled={controlling} onClick={() => control(running ? "stop" : "start")}>{running ? "Stop" : "Start"}</ActionButton></ActionControl>}
      {disabled ? null : <ActionControl action="workflow.publication"><ActionButton kind="secondary" compact onClick={() => run(() => workflowOperations(controller, roomId).disablePublication(publication.id))}>Disable</ActionButton></ActionControl>}
    </span>
  </div>
})
