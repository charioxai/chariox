// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Terminal program: one window that shows the terminals of the selected machine.
import { WindowTabButton } from "../../design-system/WindowTabButton.js"
import { ToolbarButton } from "../../design-system/ToolbarButton.js"
import { memo, useEffect, useState, useSyncExternalStore } from "react"
import { kernelTerminalsResource, type DictationRecorder, type KernelId, type KernelLinkStatus, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"

import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { ChunkLoadFailed } from "../chunk-load-failed.js"
import { useDeferredChunk } from "../deferred-chunk.js"
import { Icon } from "../icon.js"
import { LoadingMark } from "../loading-mark.js"
import { roomTerminalChunk } from "../room-terminal-chunk.js"
import { useCompact } from "../use-compact.js"
import "../../kernel-browser/browser-styles.js"
import { PlaceholderView } from "./program-window.js"

/** The kernel's own terminals arrive with local protocol 1012 (OSS docs/PROTOCOL.md, "Kernel terminals"). An older kernel is refused here, not given a window that cannot work. */
export const terminalMinimumKernelProtocol = 1012

/** True once the kernel has said its protocol and it is older than the Terminal needs. A link that has not connected yet is not a reason to refuse. */
export const terminalNeedsKernelUpdate = (link: KernelLinkStatus | null | undefined) => link?.state === "ready" && typeof link.protocol === "number" && link.protocol < terminalMinimumKernelProtocol

/** Frame-0 shell drawn from remembered `kernel.terminals` while the terminal emulator chunk loads, avoiding an empty loading flash on reload. */
export const RememberedTerminalShell = memo(function RememberedTerminalShell({ navigator, kernel }: { readonly navigator: Navigator; readonly kernel: OutlineKernel | null }) {
  const phone = useCompact()
  const [, bump] = useState(0)
  useEffect(() => navigator.data?.subscribe(() => bump(v => v + 1)), [navigator.data])
  const view = kernel ? navigator.data?.view(kernelTerminalsResource, kernel.id, undefined) : undefined
  const entries = kernel && view?.state === "data" ? view.data.map(terminal => ({ key: `${kernel.id}:${terminal.terminal_id}`, kernel, terminal })) : []
  if (phone || entries.length === 0) return <LoadingMark />
  const active = entries.find(entry => entry.terminal.status.state === "running") ?? entries[0]
  return <section className="workspace-surface workspace-terminal" data-room-terminal aria-label="Terminal">
    <header className="workspace-related-header room-view-header">
      <div className="room-view-tabs" role="tablist" aria-label="Terminals">
        {entries.map(entry => <div key={entry.key} className={`window-tab${entry.key === active?.key ? " active" : ""}`} role="presentation">
          <WindowTabButton role="tab" aria-selected={entry.key === active?.key} data-terminal-tab={entry.terminal.terminal_id} data-terminal-kernel={entry.kernel.id}>
            <Icon name="code" /><span className="kernel-browser-tab-title">{entry.terminal.title}</span>
          </WindowTabButton>
        </div>)}
      </div>
      <span className="room-view-header-actions">
        <ToolbarButton className="pane-action" data-terminal-new label="New terminal" disabled><Icon name="plus" /></ToolbarButton>
      </span>
    </header>
    <div className="room-terminal-screens" />
  </section>
})

/** Row 1026: one Terminal window that follows the machine chosen in the top bar; `kernels` are the machines whose terminals it keeps listed for a quick switch back. */
export const TerminalWindow = memo(function TerminalWindow({ navigator, host, kernel, kernels, title, deskActive, dictationRecorder, openDictationSettings }: { readonly navigator: Navigator; readonly host: RoomBrowserHost | undefined; readonly kernel: OutlineKernel | null; readonly kernels: readonly OutlineKernel[]; readonly title: string; readonly deskActive: boolean; readonly dictationRecorder?: DictationRecorder | undefined; readonly openDictationSettings?: ((kernelId: KernelId | null) => void) | undefined }) {
  const chunk = useDeferredChunk(roomTerminalChunk)
  const needsUpdate = useSyncExternalStore(
    navigator.kernels.subscribe,
    () => Boolean(kernel && terminalNeedsKernelUpdate(navigator.kernels.get().byId[kernel.id]?.link)),
  )
  if (!host) return <PlaceholderView icon="code" title={title} line="" data-terminal-window />
  if (needsUpdate) {
    return <PlaceholderView icon="code" title={title} line="Update Chariox on this machine to use its terminals." data-terminal-window />
  }
  return <section className="workspace-surface workspace-terminal-window" data-terminal-window>
    {chunk === "loading" ? <RememberedTerminalShell navigator={navigator} kernel={kernel} /> : chunk === "failed" ? <ChunkLoadFailed message="Terminal did not load." /> : <chunk.MachineTerminal navigator={navigator} host={host} selected={kernel} kernels={kernels} visible={deskActive} dictationRecorder={dictationRecorder} openDictationSettings={openDictationSettings} />}
  </section>
})
