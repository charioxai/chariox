// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1801 & row 2241: quiet one-line reason revealed ONLY when the person presses "Let agent take over"
// or "Let agent answer" while the call agent cannot take the call; when unlocked and a settings page
// helps, the line opens it. Reserved slots keep the call buttons from shifting.
import { memo, useContext } from "react"
import { OpenArea } from "../../../design-system/OpenArea.js"
import { runtimeCardCopy } from "@chariox/kernel-client/runtime-card-copy"
import type { CallAgentUnavailable, KernelId } from "@chariox/terminal-domain"
import { Icon } from "../../icon.js"
import { LocalWifiButton } from "../../local-wifi.js"
import { OpenCallAgentRemedyContext } from "../../pane-turn-info.js"
import { KioskWifiContext } from "../../shell-link.js"

/** Keeps the call-screen reason to one short line from the registered card copy (row 2241). */
export function shortCallAgentReason(
  unavailable: CallAgentUnavailable,
  kind: "ringing" | "active" = "active",
): string {
  const copy = runtimeCardCopy.incoming_call
  if (unavailable.reason === copy.agent_no_data || unavailable.reason === copy.agent_no_data_in_call) {
    return kind === "ringing" ? copy.agent_no_data_short : copy.agent_no_data_in_call_short
  }
  return unavailable.reason
}

export const callAgentWhyStyles = `
.terminal-os .call-agent-why { box-sizing: border-box; display: flex; align-items: center; justify-content: center; gap: calc(var(--density-gap) * 0.5); width: 100%; min-width: 0; min-height: var(--density-row-compact); margin: 0; padding: calc(var(--density-pad-block) * 0.75) var(--density-pad-inline); border: 0; border-radius: var(--density-radius); background: transparent; color: var(--muted); font: inherit; line-height: 1.35; text-align: center; }
.terminal-os button.call-agent-why { color: var(--ink); cursor: var(--cursor-pointer); min-height: var(--touch-target, calc(var(--px) * 44)); }
.terminal-os button.call-agent-why:hover { background: var(--surface-hover); }
.terminal-os button.call-agent-why:focus-visible { outline: calc(var(--px) * 2) solid var(--pane-focus-border); outline-offset: var(--px); }
.terminal-os .call-agent-why > .icon { flex: 0 0 auto; width: calc(var(--px) * 16); height: calc(var(--px) * 16); }
.terminal-os [data-hand-over-instruction] { box-sizing: border-box; display: block; width: 100%; height: var(--density-row-compact); padding: 0 var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); font: inherit; }
.terminal-os [data-hand-over-instruction]::placeholder { color: var(--muted); opacity: 1; }
.terminal-os [data-hand-over-instruction]:focus-visible { outline: calc(var(--px) * 2) solid var(--pane-focus-border); outline-offset: var(--px); }
/* As high as the line for the agent: the buttons stay where they are when the quiet slot shows a reason or clears. */
.terminal-os :is(.incoming-call-screen, .phone-incall) .call-agent-why,
.terminal-os .incoming-call-screen .incoming-call-why-slot,
.terminal-os .phone-incall > div.phone-hand-over,
.terminal-os .phone-incall .phone-hand-over > input[data-hand-over-instruction][data-hand-over-instruction] { height: auto; min-height: calc(var(--px) * 58); }
.terminal-os .phone-call-notice-slot { width: 100%; max-width: calc(var(--px) * 360); min-height: calc(var(--px) * 24); margin-inline: auto; display: flex; align-items: center; justify-content: center; }
.terminal-os .phone-call-notice { margin: 0; color: var(--danger); line-height: 1.35; text-align: center; }
`

export const CallAgentConnecting = memo(function CallAgentConnecting() {
  return <p className="call-agent-why" role="status" data-call-agent-connecting>Connecting your agent. You are still talking.</p>
})

export const CallAgentWhy = memo(function CallAgentWhy({ unavailable, kind = "active", kernelId, onLeave }: {
  readonly unavailable: CallAgentUnavailable
  readonly kind?: "ringing" | "active" | undefined
  readonly kernelId: KernelId
  /** Makes room for the settings page: a full-screen call becomes a banner. */
  readonly onLeave?: (() => void) | undefined
}) {
  const openRemedy = useContext(OpenCallAgentRemedyContext)
  const kioskWifi = useContext(KioskWifiContext)
  const reason = shortCallAgentReason(unavailable, kind)
  const { remedy } = unavailable
  // The phone draws its own Wi-Fi panel over the call.
  if (remedy === "wifi" && kioskWifi === kernelId) {
    return <LocalWifiButton quick className="call-agent-why" label={reason}><span data-call-agent-why>{reason}</span><Icon name="chevron" /></LocalWifiButton>
  }
  if (!remedy || !openRemedy) return <p className="call-agent-why" role="status" data-call-agent-why>{reason}</p>
  return (
    <OpenArea className="call-agent-why" data-call-agent-why data-action="open-call-agent-remedy" data-remedy={remedy}
      onClick={() => { onLeave?.(); openRemedy(kernelId, remedy) }}>
      <span>{reason}</span>
      <Icon name="chevron" />
    </OpenArea>
  )
})
