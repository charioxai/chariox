/** What OpenCode's own window asks of the server of its agent. Provisional protocol number. */
export const nativeProviderServerMinimumProtocolVersion = 1069

export type NativeServerOperation =
  /** One request below `/api/`; what belongs to the kernel (prompts, stops, the model, permission answers) is refused. */
  | { readonly operation: "request"; readonly method: string; readonly path: string; readonly body?: unknown }
  | { readonly operation: "open_events" }
  /** The events after the first `after` ones; waits up to `wait_ms` for one. */
  | { readonly operation: "read_events"; readonly stream_id: string; readonly after: number; readonly wait_ms: number }
  | { readonly operation: "close_events"; readonly stream_id: string }

export type NativeServerResult =
  | { readonly result: "response"; readonly status: number; readonly body: string }
  | { readonly result: "events_opened"; readonly stream_id: string }
  /** Once `ended`, open a new stream and read the conversation again: events may be missing in between. */
  | { readonly result: "events"; readonly events: readonly string[]; readonly next: number; readonly ended: boolean }
  | { readonly result: "events_closed" }

export type NativeProviderServerResponse = { readonly NativeProviderServer: { readonly result: NativeServerResult } }

/** The kernel that runs the server puts the operation to it. Its password never leaves that kernel. */
export function nativeProviderServerRequest(sessionId: string, agentId: string, providerRunId: string, operation: NativeServerOperation) {
  return { NativeProviderServer: { session_id: sessionId, agent_id: agentId, provider_run_id: providerRunId, operation } }
}
