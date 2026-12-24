// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Restart a kernel (row 551): the button and its confirmation, shared by every Machines list (Cloud inventory and the self-hosted paired rows).
import { memo, useState } from "react"
import { kernelSupportsKernelRestart, type KernelId, type OutlineKernel } from "@chariox/terminal-domain"
import { ActionControl } from "./action-control.js"
import { useKernelRestart } from "./data/use-kernel-restart.js"
import { Overlay } from "./overlay.js"
import { useCompact } from "./use-compact.js"

export const KernelRestartButton = memo(function KernelRestartButton({ kernel, restart, settleMs, label = "Restart", className = "button-secondary" }: { readonly kernel: Pick<OutlineKernel, "id" | "name" | "connectivity">; readonly restart: (id: KernelId) => Promise<void>; readonly settleMs?: number; readonly label?: string; readonly className?: string }) {
  const compact = useCompact()
  const state = useKernelRestart([kernel], restart, settleMs)
  const [asking, setAsking] = useState(false)
  const busy = state.restarting.has(kernel.id)
  const notRestarted = state.refused.has(kernel.id) && !busy
  if (!busy && !kernelSupportsKernelRestart(kernel)) return null
  return <>
    <ActionControl action="kernel.restart"><button type="button" className={className} data-action="restart-kernel" data-restart={busy ? "restarting" : "idle"} disabled={busy} aria-label={label === "Restart" ? `Restart ${kernel.name}` : `${label} on ${kernel.name}`} onClick={() => setAsking(true)}>{busy ? "Restarting…" : label}</button></ActionControl>
    {notRestarted ? <small data-restart-outcome="not-restarted">Not restarted. It keeps running.</small> : null}
    {asking ? <Overlay label="Confirm restart" className="app-popup" layer="app-popup-layer" deferFocus={compact ? "after-transition" : false} onClose={() => setAsking(false)}>
      <div className="app-popup-body">
        <p>Restart {kernel.name}? Its terminals and running agents carry on and its Vault keeps its unlock; open views reconnect.</p>
        <div className="dialog-actions">
          <ActionControl action="kernel.restart"><button type="button" className="button-secondary" data-action="cancel-restart-kernel" onClick={() => setAsking(false)}>Cancel</button></ActionControl>
          <ActionControl action="kernel.restart"><button type="button" className="button-inverted" data-action="confirm-restart-kernel" onClick={() => { setAsking(false); void state.restart(kernel.id) }}>Restart</button></ActionControl>
        </div>
      </div>
    </Overlay> : null}
  </>
})
