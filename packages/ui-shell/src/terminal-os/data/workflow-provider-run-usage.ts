// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { refusedByKernel, type KernelLink } from "@chariox/terminal-domain"
import { reportUiError } from "../ui-error.js"
import { setTerminalProviderRunState } from "@chariox/terminal-domain/workflows"

const record = (value: unknown): Record<string, unknown> | undefined => value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : undefined

/** Usage belongs to the agent, independently of the Room's currently focused provider run. */
export function workflowProviderRunUsage(link: KernelLink, roomId: string, changed: (runs: ReadonlyMap<string, Record<string, unknown>>) => void) {
  const usage = { providerRun: null as Record<string, unknown> | null, providerRunUsageByAgentId: new Map<string, Record<string, unknown>>() }
  const seen = new Set<string>(), pending = new Map<string, Promise<void>>()
  let closed = false
  const publish = () => { if (!closed) changed(new Map(usage.providerRunUsageByAgentId)) }
  const remember = (run: Record<string, unknown>) => { setTerminalProviderRunState(usage, run); publish() }
  const read = (id: string, agentId: string, force = false) => {
    if (closed || pending.has(id) || !force && seen.has(id)) return
    seen.add(id)
    const request = (async () => {
      try {
        const reply = await link.send<Record<string, unknown>>({ GetProviderRun: { provider_run_id: id } }, { timeoutMs: 3_000 })
        if (closed) return
        const run = record(record(reply.ProviderRun)?.provider_run)
        if (!run || run.id !== id || run.session_id !== roomId || (run.agent_instance_id ?? run.agent_id) !== agentId) throw new Error("The machine did not return this node agent's provider run.")
        remember(run)
      } catch (error) { if (!closed && !refusedByKernel(error)) reportUiError("workflow.provider-run-usage", error) }
    })().finally(() => pending.delete(id))
    pending.set(id, request)
  }
  return {
    snapshot(value: unknown) {
      for (const [agentId, entry] of Object.entries(record(record(value)?.agent_activity) ?? {})) {
        const activity = record(entry), turn = record(activity?.active_turn) ?? record(activity?.last_completed_turn)
        if (typeof turn?.provider_run_id === "string") read(turn.provider_run_id, agentId)
      }
    },
    event(value: unknown) {
      const event = record(value)
      if (event?.session_id !== roomId) return
      const run = record(event.provider_run)
      if (run && (run.session_id === undefined || run.session_id === roomId)) { remember(run); return }
      if (typeof event.provider_run_id === "string" && typeof event.agent_id === "string") read(event.provider_run_id, event.agent_id, true)
    },
    async close() { closed = true; await Promise.allSettled([...pending.values()]) },
  }
}
