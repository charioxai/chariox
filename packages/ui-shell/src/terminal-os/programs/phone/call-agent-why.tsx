// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1801: stands where a call takes the words for the call agent when the agent cannot take the call; the button
// for the agent stays in its place, greyed out, so nothing moves. One plain sentence from the machine; when a
// settings page helps, the whole row opens it.
import { memo, useContext } from "react"
import type { CallAgentUnavailable, KernelId } from "@chariox/terminal-domain"
import { Icon } from "../../icon.js"
import { LocalWifiButton } from "../../local-wifi.js"
import { OpenCallAgentRemedyContext } from "../../pane-turn-info.js"
import { KioskWifiContext } from "../../shell-link.js"

export const callAgentWhyStyles = `
.terminal-os .call-agent-why { box-sizing: border-box; display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); width: 100%; min-width: 0; min-height: var(--density-row-compact); margin: 0; padding: calc(var(--density-pad-block) * 1.25) var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: transparent; color: var(--muted); font: inherit; line-height: 1.35; text-align: start; }
.terminal-os button.call-agent-why { background: var(--panel); color: var(--ink); cursor: var(--cursor-pointer); }
.terminal-os button.call-agent-why:hover { background: var(--surface-hover); }
.terminal-os button.call-agent-why:focus-visible { outline: calc(var(--px) * 2) solid var(--pane-focus-border); outline-offset: var(--px); }
.terminal-os .call-agent-why > .icon { flex: 0 0 auto; width: calc(var(--px) * 16); height: calc(var(--px) * 16); }
.terminal-os [data-hand-over-instruction] { box-sizing: border-box; display: block; width: 100%; height: var(--density-row-compact); padding: 0 var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); font: inherit; }
.terminal-os [data-hand-over-instruction]::placeholder { color: var(--muted); opacity: 1; }
.terminal-os [data-hand-over-instruction]:focus-visible { outline: calc(var(--px) * 2) solid var(--pane-focus-border); outline-offset: var(--px); }
/* As high as the line for the agent in the ringing screen: the buttons stay where they are when one replaces the other. */
.terminal-os :is(.incoming-call-screen, .phone-incall) .call-agent-why, .terminal-os .phone-incall > div.phone-hand-over, .terminal-os .phone-incall .phone-hand-over > input[data-hand-over-instruction][data-hand-over-instruction] { height: auto; min-height: calc(var(--px) * 58); }
`

export const CallAgentConnecting = memo(function CallAgentConnecting() {
  return <p className="call-agent-why" role="status" data-call-agent-connecting>Connecting your agent. You are still talking.</p>
})

export const CallAgentWhy = memo(function CallAgentWhy({ unavailable, kernelId, onLeave }: {
  readonly unavailable: CallAgentUnavailable
  readonly kernelId: KernelId
  /** Makes room for the settings page: a full-screen call becomes a banner. */
  readonly onLeave?: (() => void) | undefined
}) {
  const openRemedy = useContext(OpenCallAgentRemedyContext)
  const kioskWifi = useContext(KioskWifiContext)
  const { reason, remedy } = unavailable
  // The phone draws its own Wi-Fi panel over the call.
  if (remedy === "wifi" && kioskWifi === kernelId) {
    return <LocalWifiButton quick className="call-agent-why" label={reason}><span data-call-agent-why>{reason}</span><Icon name="chevron" /></LocalWifiButton>
  }
  if (!remedy || !openRemedy) return <p className="call-agent-why" role="status" data-call-agent-why>{reason}</p>
  return (
    <button type="button" className="call-agent-why" data-call-agent-why data-action="open-call-agent-remedy" data-remedy={remedy}
      onClick={() => { onLeave?.(); openRemedy(kernelId, remedy) }}>
      <span>{reason}</span>
      <Icon name="chevron" />
    </button>
  )
})
