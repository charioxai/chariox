// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { NavRowButton } from "../../design-system/NavRowButton.js"
import { memo, useMemo, useRef, useState, useSyncExternalStore } from "react"
import { roomsOf, type KernelId, type KernelsState, type Navigator, type ResponsibleTarget, type RoomsState, type WorkflowResponsible } from "@chariox/terminal-domain"
import { readWorkflowResponsible, responsibleRow, responsibleTargetOf } from "@chariox/terminal-domain/workflows"
import type { RuntimeWorkflowSummary } from "@chariox/kernel-transport/runtime-types"
import { ActionControl } from "../action-control.js"
import { Icon } from "../icon.js"
import { useOptimisticAction } from "../data/use-action.js"
import { WorkflowResponsiblePicker, type ResponsiblePick } from "./workflow-responsible-picker.js"
import type { WorkflowSession } from "../data/workflow-session.js"

const emptyKernels: KernelsState = { byId: {}, order: [] }
const emptyRooms: RoomsState = {}

/** Who the workflow's runs need, in the workflow panel: the person or one agent, changed in the picker beside it. */
export const ResponsibleSection = memo(function ResponsibleSection({ navigator, controller, workflow, kernelId, roomId }: { readonly navigator: Navigator; readonly controller: WorkflowSession; readonly workflow: RuntimeWorkflowSummary; readonly kernelId: KernelId; readonly roomId: string }) {
  const [anchor, setAnchor] = useState<HTMLElement | null>(null)
  // The pick shows at once and stands until the machine confirms; a refusal puts the machine's value back and shows why.
  const [asked, setAsked] = useState<WorkflowResponsible | null>(null)
  const confirmed = readWorkflowResponsible(workflow.responsible)
  const confirmedKernel = confirmed.kind === "agent" ? confirmed.kernel_id as KernelId : null
  const askedKernel = asked?.kind === "agent" ? asked.kernel_id as KernelId : null
  const machineName = useSyncExternalStore(navigator.kernels.subscribe, () => navigator.kernels.get().byId[kernelId]?.name)
  const confirmedKernelItem = useSyncExternalStore(navigator.kernels.subscribe, () => confirmedKernel ? navigator.kernels.get().byId[confirmedKernel] : undefined)
  const confirmedKernelRooms = useSyncExternalStore(navigator.rooms.subscribe, () => confirmedKernel ? roomsOf(navigator.rooms.get(), confirmedKernel) : null)
  const askedKernelItem = useSyncExternalStore(navigator.kernels.subscribe, () => askedKernel ? navigator.kernels.get().byId[askedKernel] : undefined)
  const askedKernelRooms = useSyncExternalStore(navigator.rooms.subscribe, () => askedKernel ? roomsOf(navigator.rooms.get(), askedKernel) : null)
  const confirmedRow = useMemo(
    () => responsibleRow(
      confirmed,
      confirmedKernel && confirmedKernelItem ? { byId: { [confirmedKernel]: confirmedKernelItem }, order: [confirmedKernel] } : emptyKernels,
      confirmedKernel && confirmedKernelRooms ? { [confirmedKernel]: confirmedKernelRooms } : emptyRooms,
    ),
    [confirmed, confirmedKernel, confirmedKernelItem, confirmedKernelRooms],
  )
  const confirmedNameRef = useRef(confirmedRow.name)
  confirmedNameRef.current = confirmedRow.name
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
  const { name, place } = useMemo(
    () => (asked
      ? responsibleRow(
          asked,
          askedKernel && askedKernelItem ? { byId: { [askedKernel]: askedKernelItem }, order: [askedKernel] } : emptyKernels,
          askedKernel && askedKernelRooms ? { [askedKernel]: askedKernelRooms } : emptyRooms,
        )
      : confirmedRow),
    [asked, askedKernel, askedKernelItem, askedKernelRooms, confirmedRow],
  )
  return <section className="workflow-settings-section workflow-responsible" aria-label="Responsible"><header><span>Responsible</span></header>
    <ActionControl action="workflow.responsible"><NavRowButton className="nav-row-primary workflow-responsible-row" aria-haspopup="menu" aria-expanded={anchor !== null} data-workflow-responsible={responsible.kind} onClick={event => setAnchor(current => current ? null : event.currentTarget)}>
      <span>{name}</span>{place ? <small data-tooltip={place} data-tooltip-overflow>{place}</small> : null}<Icon name="chevron" />
    </NavRowButton></ActionControl>
    {anchor ? <WorkflowResponsiblePicker anchor={anchor} navigator={navigator} home={kernelId} current={responsibleTargetOf(responsible)} pick={({ target, name: picked }: ResponsiblePick) => { void change.run(target, picked) }} close={() => setAnchor(null)} /> : null}
  </section>
})
