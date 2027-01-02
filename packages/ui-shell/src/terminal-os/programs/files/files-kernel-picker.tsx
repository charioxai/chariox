// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The machine selector of Files and of a new notification source: the kernel chooser, as the Vault's.
import { useRef, useState, memo } from "react"
import { ToolbarButton } from "../../../design-system/ToolbarButton.js"
import type { KernelId, OutlineKernel } from "@chariox/terminal-domain"

import { ActionControl } from "../../action-control.js"
import { Icon } from "../../icon.js"
import { KernelChooser } from "../../kernel-choices.js"
import { KernelStatus } from "../../kernel-status.js"
import { useFilesEnvCommands } from "../../ui-actions/files-env-commands.js"

export const FilesKernelPicker = memo(function FilesKernelPicker({ kernels, selected, choose, label = `Files of ${selected.name}` }: { readonly kernels: readonly OutlineKernel[]; readonly selected: OutlineKernel; readonly choose: (id: KernelId) => void; readonly label?: string }) {
  const [anchor, setAnchor] = useState<HTMLElement | null>(null)
  const trigger = useRef<HTMLButtonElement>(null)
  useFilesEnvCommands(trigger, "[data-files-window]", envelope => {
    if (envelope.command.kind !== "filesMachine") return
    const { kernelId } = envelope.command
    envelope.handled = true
    const target = kernels.find(candidate => candidate.id === kernelId)
    if (!target) {
      envelope.code = "machine_not_found"
      envelope.message = "That machine is not listed in the Files window."
      return
    }
    setAnchor(null)
    choose(target.id)
    envelope.detail = { machine: target.name, kernelId: target.id }
  })
  return <>
    <ActionControl action="files.machine"><ToolbarButton ref={trigger} className="sidebar-kernel-chooser prompt-setting files-kernel-picker" data-files-kernel-picker label={label} aria-haspopup="menu" aria-expanded={anchor !== null} onClick={event => setAnchor(anchor ? null : event.currentTarget)}>
      <KernelStatus connectivity={selected.connectivity} name={selected.name} kernelId={selected.id} /><span>{selected.name}</span><Icon name="chevron" />
    </ToolbarButton></ActionControl>
    {anchor ? <KernelChooser anchor={anchor} kernels={kernels} selected={selected.id} choose={id => { setAnchor(null); choose(id as KernelId) }} close={() => setAnchor(null)} /> : null}
  </>
})
