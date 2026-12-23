import type {
  RecallEvent,
  SemanticRecallMatch,
} from "./kernel-types.js"
import {
  searchRecallRequest,
  semanticSearchRecallRequest,
} from "./ipc-requests.js"
import type { ParsedShellCommand, ShellCommandResult, ShellContext } from "./shell-core.js"
import {
  formatRecallEvents,
  formatSemanticRecallMatches,
} from "./shell-recall-format.js"

type ShellRecallCommandDeps = {
  client: {
    send: (request: Record<string, unknown>) => Promise<Record<string, unknown>>
  }
}

export async function executeRecallCommand(
  parsed: ParsedShellCommand,
  context: ShellContext,
  deps: ShellRecallCommandDeps,
): Promise<ShellCommandResult> {
  const [action, ...rest] = parsed.args
  if (action !== "search" && action !== "semantic-search") {
    return { ok: false, message: "usage: recall search <query> | recall semantic-search [--agent] <query>" }
  }
  const semanticMode = action === "semantic-search" && rest[0] === "--agent" ? "agent" : "knn"
  const queryArgs = semanticMode === "agent" ? rest.slice(1) : rest
  const query = queryArgs.join(" ").trim()
  if (!query) {
    return { ok: false, message: `usage: recall ${action} <query>` }
  }
  const filters = {
    session_id: context.sessionId ?? null,
    limit: action === "semantic-search" ? 20 : 50,
  }
  if (action === "semantic-search") {
    const response = await deps.client.send(semanticSearchRecallRequest(query, { ...filters, mode: semanticMode }))
    const payload = expectVariant<{
      results?: unknown
      unavailable_reason?: unknown
      answer?: unknown
    }>(response, "SemanticRecallEvents")
    const unavailable = typeof payload.unavailable_reason === "string" ? payload.unavailable_reason.trim() : ""
    if (unavailable) {
      return { ok: false, message: unavailable }
    }
    const answer = typeof payload.answer === "string" ? payload.answer.trim() : ""
    const results = Array.isArray(payload.results) ? payload.results as SemanticRecallMatch[] : []
    return {
      ok: true,
      message: [answer, formatSemanticRecallMatches(results)].filter(Boolean).join("\n\n"),
      format: "text",
    }
  }
  const response = await deps.client.send(searchRecallRequest(query, filters))
  const payload = expectVariant<{ events?: unknown }>(response, "RecallEvents")
  const events = Array.isArray(payload.events) ? payload.events as RecallEvent[] : []
  return {
    ok: true,
    message: formatRecallEvents(events),
    format: "text",
  }
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function expectVariant<T>(response: Record<string, unknown>, variant: string): T {
  if (!isPlainRecord(response) || !Object.hasOwn(response, variant) || !isPlainRecord(response[variant])) {
    throw new Error(`unexpected response variant: expected ${variant}`)
  }
  return response[variant] as T
}
