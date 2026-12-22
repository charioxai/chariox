export type CodexJsonRpcMessage = {
  id?: unknown
  method?: string
  params?: Record<string, unknown>
  result?: Record<string, unknown>
  error?: unknown
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value)
}

export function parseCodexJsonRpcMessage(raw: { toString(): string }): CodexJsonRpcMessage | null {
  try {
    const parsed: unknown = JSON.parse(raw.toString())
    return isRecord(parsed) ? (parsed as CodexJsonRpcMessage) : null
  } catch {
    return null
  }
}

export function isCodexKernelInitialize(message: CodexJsonRpcMessage): boolean {
  if (!isRecord(message) || !isRecord(message.params)) return false
  const clientInfo = message.params.clientInfo
  if (!isRecord(clientInfo)) return false
  const name = clientInfo.name
  return typeof name === "string" && name.includes("chariox")
}

export function extractCodexThreadId(message: CodexJsonRpcMessage): string | null {
  if (!isRecord(message) || !isRecord(message.result)) return null
  const thread = message.result.thread
  if (isRecord(thread) && Object.hasOwn(thread, "id") && typeof thread.id === "string") {
    return thread.id
  }
  return Object.hasOwn(message.result, "id") && typeof message.result.id === "string"
    ? message.result.id
    : null
}
