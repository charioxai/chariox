// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The machine selector of Files and of a new notification source: the kernel chooser, as the Vault's.
import { useState } from "react"
import type { KernelId, OutlineKernel } from "@chariox/terminal-domain"

import { Icon } from "../../icon.js"
import { KernelChooser } from "../../kernel-choices.js"
import { KernelStatus } from "../../kernel-status.js"

export function FilesKernelPicker({ kernels, selected, choose, label = `Files of ${selected.name}` }: { readonly kernels: readonly OutlineKernel[]; readonly selected: OutlineKernel; readonly choose: (id: KernelId) => void; readonly label?: string }) {
  const [anchor, setAnchor] = useState<HTMLElement | null>(null)
  return <>
    <button type="button" className="sidebar-kernel-chooser prompt-setting files-kernel-picker" data-files-kernel-picker aria-label={label} aria-haspopup="menu" aria-expanded={anchor !== null} onClick={event => setAnchor(anchor ? null : event.currentTarget)}>
      <KernelStatus connectivity={selected.connectivity} name={selected.name} /><span>{selected.name}</span><Icon name="chevron" />
    </button>
    {anchor ? <KernelChooser anchor={anchor} kernels={kernels} selected={selected.id} choose={id => { setAnchor(null); choose(id as KernelId) }} close={() => setAnchor(null)} /> : null}
  </>
}
