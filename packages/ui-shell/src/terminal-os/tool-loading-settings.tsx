// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Per-machine Settings rows for how Assistant and Room agent runs load their Chariox tools: ready upfront or loaded as needed.
import { kernelCanReadToolLoading, type KernelId, type KernelToolLoading, type OutlineKernel, type ToolLoadingMode } from "@chariox/terminal-domain"
import { ActionButton } from "../design-system/ActionButton.js"
import { useApplyToAllMachines } from "./apply-to-all-machines.js"
import { ChoiceRow } from "./choice-row.js"
import { useToolLoading } from "./data/use-tool-loading.js"
import { useHeadStyle, warmHeadStyle } from "./head-style.js"
import "./press-styles.js"
import { useDelayedReveal } from "./programs/files/delayed-loading-mark.js"
import { useSelectedMachine } from "./selected-machine.js"
import { ServiceSection } from "./service-section.js"

const toolLoadingStyles = `
.terminal-os[data-look] .shell .settings-shell [data-tool-loading-settings] button[data-value="__loading__"]:disabled,
.terminal-os .settings-shell [data-tool-loading-settings] button[data-value="__loading__"]:disabled { opacity: 1; background: transparent; color: var(--ink); border-color: transparent; cursor: var(--cursor-default); }
`
warmHeadStyle("tool-loading-settings", toolLoadingStyles)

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
  useHeadStyle("tool-loading-settings", toolLoadingStyles)
  const setting = useToolLoading(service, kernel)
  const slow = useDelayedReveal(setting.pending)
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
  if (setting.value === null && !setting.pending && !setting.error) return null
  if (setting.error) {
    return (
      <ServiceSection label="Agent tools">
        <div className="machine-settings-rows" data-tool-loading-settings>
          <div className="settings-window-section">Agent tools</div>
          <div className="status-row settings-kernel settings-kernel-management-row" role="alert" data-tool-loading-error>
            <span className="settings-kernel-name">Could not load agent tool settings.</span>
            <ActionButton kind="secondary" data-action="retry-tool-loading" onClick={setting.retry}>Try again</ActionButton>
          </div>
        </div>
      </ServiceSection>
    )
  }
  const loading = setting.value === null
  const pendingPlaceholder = slow ? "Loading…" : ""
  return (
    <ServiceSection label="Agent tools">
      <div className="machine-settings-rows" data-tool-loading-settings>
        <div className="settings-window-section">Agent tools</div>
        <ChoiceRow
          label="Assistant tools"
          value={setting.value?.assistant ?? "__loading__"}
          placeholder={pendingPlaceholder}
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
          placeholder={pendingPlaceholder}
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
