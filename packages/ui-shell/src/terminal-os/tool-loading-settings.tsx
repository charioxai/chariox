// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Per-machine Settings rows for how Assistant and Room agent runs load their Chariox tools: ready upfront or loaded as needed.
import { kernelCanReadToolLoading, type KernelId, type KernelToolLoading, type OutlineKernel, type ToolLoadingMode } from "@chariox/terminal-domain"
import { useApplyToAllMachines } from "./apply-to-all-machines.js"
import { ChoiceRow } from "./choice-row.js"
import { useToolLoading } from "./data/use-tool-loading.js"
import { useSelectedMachine } from "./selected-machine.js"
import { ServiceSection } from "./service-section.js"

const assistantChoices: readonly { readonly value: ToolLoadingMode; readonly label: string }[] = [
  { value: "upfront", label: "Ready upfront" },
  { value: "on_demand", label: "Load as needed" },
]

const roomAgentChoices: readonly { readonly value: ToolLoadingMode; readonly label: string }[] = [
  { value: "on_demand", label: "Load as needed" },
  { value: "upfront", label: "Ready upfront" },
]

export function ToolLoadingSettings({ service, kernels }: { readonly service: KernelToolLoading; readonly kernels: readonly OutlineKernel[] }) {
  const selected = useSelectedMachine().kernel
  const kernel = selected ? kernels.find(entry => entry.id === selected.id) ?? null : null
  if (!kernel) return null
  return <KernelToolLoadingRows key={kernel.id} service={service} kernel={kernel} kernels={kernels} />
}

function KernelToolLoadingRows({ service, kernel, kernels }: { readonly service: KernelToolLoading; readonly kernel: OutlineKernel; readonly kernels: readonly OutlineKernel[] }) {
  const setting = useToolLoading(service, kernel)
  const appliesOn = (id: KernelId) => {
    const other = kernels.find(entry => entry.id === id)
    return other !== undefined && kernelCanReadToolLoading(other)
  }
  const hasOtherMachine = kernels.some(entry => entry.id !== kernel.id && appliesOn(entry.id))
  const allAssistant = useApplyToAllMachines({
    setting: "Assistant tools",
    kernels,
    appliesOn,
    apply: async id => { if (setting.value) await setting.writeOn(id, "assistant", setting.value.assistant) },
  })
  const allRoomAgent = useApplyToAllMachines({
    setting: "Room agent tools",
    kernels,
    appliesOn,
    apply: async id => { if (setting.value) await setting.writeOn(id, "roomAgent", setting.value.roomAgent) },
  })
  if (setting.value === null && !setting.pending) return null
  const loading = setting.value === null
  return (
    <ServiceSection label="Agent tools">
      <div className="machine-settings-rows" data-tool-loading-settings>
        <div className="settings-window-section">Agent tools</div>
        <ChoiceRow
          label="Assistant tools"
          value={setting.value?.assistant ?? "__loading__"}
          placeholder=""
          disabled={loading}
          options={assistantChoices}
          change={value => {
            const choice = assistantChoices.find(option => option.value === value)
            if (choice) void setting.setAssistant(choice.value).then(saved => { if (saved && hasOtherMachine) allAssistant.offer() })
          }}
        />
        {allAssistant.control}
        <ChoiceRow
          label="Room agent tools"
          value={setting.value?.roomAgent ?? "__loading__"}
          placeholder=""
          disabled={loading}
          options={roomAgentChoices}
          change={value => {
            const choice = roomAgentChoices.find(option => option.value === value)
            if (choice) void setting.setRoomAgent(choice.value).then(saved => { if (saved && hasOtherMachine) allRoomAgent.offer() })
          }}
        />
        {allRoomAgent.control}
      </div>
    </ServiceSection>
  )
}
