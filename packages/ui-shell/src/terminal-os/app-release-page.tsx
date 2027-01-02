// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useMemo, useState } from "react"
import type { KernelId, Navigator, SessionHistoryOutlineTurn } from "@chariox/terminal-domain"
import { PaneButton } from "../design-system/PaneButton.js"
import { ActionControl } from "./action-control.js"
import { useAction } from "./data/use-action.js"

function record(value: unknown): Record<string, unknown> | undefined {
  return value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : undefined
}

function toolName(value: unknown) {
  return typeof value === "string" ? value.replace(/^mcp__chariox__/, "").replace(/^chariox[._]/, "").replaceAll(".", "_") : ""
}

// The outline carries tool inputs even when the full output is folded away.
// Never take a prompt, a target or a path from tool output or App content.
function preparedProject(turn: SessionHistoryOutlineTurn): string | null {
  if (turn.lifecycle !== "completed" || turn.system_prompt || turn.prompt_origin === "external") return null
  const calls = new Map<string, string>()
  function inspect(text: string): boolean {
    if (!text.includes("app_create") && !text.includes("app_build")) return true
    let row
    try { row = record(JSON.parse(text)) } catch { return false }
    if (!row) return false
    const input = record(row.input)
    const name = toolName(row.tool ?? row.name)
    const call = name === "tools_find" ? record(input?.call) : undefined
    const operation = call ? toolName(call.name) : name
    // app_build already performs the release, including a pending Vault unlock.
    if (operation === "app_build") return false
    if (operation !== "app_create") return true
    const args = call ? record(call.arguments) : input
    if (row.status !== "completed" || row.error || typeof args?.name !== "string" || typeof row.id !== "string") return false
    calls.set(row.id, args.name.trim())
    return calls.size === 1
  }
  for (const item of turn.entries ?? []) {
    const entry = record(record(item)?.entry)
    if (entry?.kind === "provider_tool" && typeof entry.text === "string" && !inspect(entry.text)) return null
  }
  for (const blob of turn.blobs ?? []) if (blob.kind === "provider_tool" && blob.preview && !inspect(blob.preview)) return null
  return calls.values().next().value || null
}

export const AppReleasePage = memo(function AppReleasePage({ navigator, kernelId, sessionId, agentId, turn }: {
  readonly navigator: Navigator
  readonly kernelId: KernelId
  readonly sessionId: string
  readonly agentId: string
  readonly turn: SessionHistoryOutlineTurn
}) {
  const name = useMemo(() => preparedProject(turn), [turn])
  const [sent, setSent] = useState(false)
  const release = useAction("app.release", async () => {
    await navigator.prompts.submit(
      { kind: "agent", source: "explicit", agent: { kernelId, sessionId, agentId } },
      "Release the App you just prepared on this computer. Keep my saved entries.",
      [],
    )
    setSent(true)
  }, { failureMessage: "Couldn’t send the release request. Try again." })
  if (!name || sent) return null
  return <section className="ap-plan ap-release" aria-label="Release App">
    <div><strong>{name}</strong><div>Only on this computer</div></div>
    <ActionControl action="agent.continue">
      <PaneButton className="primary" data-release-app disabled={release.busy} onClick={() => void release.run()}>
        {release.busy ? "Sending…" : "Release"}
      </PaneButton>
    </ActionControl>
  </section>
})
