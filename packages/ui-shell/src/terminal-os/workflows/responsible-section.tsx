// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useRef, useState } from "react"
import { readWorkflowResponsible, responsibleRow, responsibleTargetOf, type KernelId, type Navigator, type ResponsibleTarget, type WorkflowResponsible } from "@chariox/terminal-domain"
import type { RuntimeWorkflowSummary } from "@chariox/kernel-transport/runtime-types"
import { ActionControl } from "../action-control.js"
import { Icon } from "../icon.js"
import { useOptimisticAction } from "../data/use-action.js"
import { useStore } from "../use-store.js"
import { WorkflowResponsiblePicker, type ResponsiblePick } from "./workflow-responsible-picker.js"
import type { WorkflowSession } from "./workflow-session.js"

/** Who the workflow's runs need, in the workflow panel: the person or one agent, changed in the picker beside it. */
export function ResponsibleSection({ navigator, controller, workflow, kernelId, roomId }: { readonly navigator: Navigator; readonly controller: WorkflowSession; readonly workflow: RuntimeWorkflowSummary; readonly kernelId: KernelId; readonly roomId: string }) {
  const kernels = useStore(navigator.kernels), rooms = useStore(navigator.rooms)
  const [anchor, setAnchor] = useState<HTMLElement | null>(null)
  // The pick shows at once and stands until the machine confirms; a refusal puts the machine's value back and shows why.
  const [asked, setAsked] = useState<WorkflowResponsible | null>(null)
  const confirmed = readWorkflowResponsible(workflow.responsible)
  const confirmedRow = responsibleRow(confirmed, kernels, rooms)
  const confirmedNameRef = useRef(confirmedRow.name)
  confirmedNameRef.current = confirmedRow.name
  const machineName = kernels.byId[kernelId]?.name
  const change = useOptimisticAction<[ResponsibleTarget, string]>("workflow.responsible", {
    apply: (target, name) => {
      setAsked(target.kind === "person" ? target : { ...target, label: name })
      return () => setAsked(null)
    },
    send: async target => {
      await navigator.workflows.setResponsible({ kernelId, sessionId: roomId }, workflow.id, target)
      await controller.refresh()
    },
    onConfirmed: () => setAsked(null),
    failureMessage: "Couldn’t update responsible",
    failureDetails: () => ({ machineName, revertedTo: confirmedNameRef.current }),
  })
  const responsible = asked ?? confirmed
  const { name, place } = asked ? responsibleRow(responsible, kernels, rooms) : confirmedRow
  return <section className="workflow-settings-section workflow-responsible" aria-label="Responsible"><header><span>Responsible</span></header>
    <ActionControl action="workflow.responsible"><button type="button" className="nav-row nav-row-primary workflow-responsible-row" aria-haspopup="menu" aria-expanded={anchor !== null} data-workflow-responsible={responsible.kind} onClick={event => setAnchor(current => current ? null : event.currentTarget)}>
      <span>{name}</span>{place ? <small data-tooltip={place} data-tooltip-overflow>{place}</small> : null}<Icon name="chevron" />
    </button></ActionControl>
    {anchor ? <WorkflowResponsiblePicker anchor={anchor} navigator={navigator} home={kernelId} current={responsibleTargetOf(responsible)} pick={({ target, name: picked }: ResponsiblePick) => { void change.run(target, picked) }} close={() => setAnchor(null)} /> : null}
  </section>
}
