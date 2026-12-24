import { randomUUID } from "node:crypto"
import { requestText } from "@chariox/kernel-client/trigger-request"
import type { KernelClient, VisitorPage, VisitorTurn } from "./types.js"
import type { Unconfirmed } from "./agent-trigger-unconfirmed.js"
import type { TerminalOutputEntry, TerminalTurnState } from "@chariox/transcript-view"
import { answeredElsewhere, type AgentHttpOptions, type HttpBody, type Invocation, type TriggerReply } from "./agent-trigger-http.js"
export type { Invocation } from "./agent-trigger-http.js"

/** What the page of one visitor shows: their own requests and the answers to them. */
export type Conversation = { alias: string; online: boolean; enabled: boolean; takesVisitors: boolean; activity: "idle" | "waiting" | "working"
  entries: TerminalOutputEntry[]; turns: TerminalTurnState[]; nextBefore: number | null; unconfirmed: Unconfirmed[]
  /** Pictures the answers name, and where the page reads them. */
  pictures: Array<{ reference: string; prompt_id: string; image: number }> }

const maxWorkspaceImageBytes = 8 * 1024 * 1024
const imageMime = (bytes: Buffer): string | null =>
  bytes.subarray(0, 8).equals(Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])) ? "image/png"
    : bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff ? "image/jpeg"
    : bytes.subarray(0, 6).toString("latin1").match(/^GIF8[79]a$/) ? "image/gif"
    : bytes.subarray(0, 4).toString("latin1") === "RIFF" && bytes.subarray(8, 12).toString("latin1") === "WEBP" ? "image/webp"
    : null

/**
 * The page server's own kernel attachment, never a provider connection. Whatever it reads for a visitor, the kernel has
 * already limited to that visitor; output of the Room only tells it that a page may have changed.
 */
export class AgentTriggerClient {
  readonly kernel: KernelClient
  private readonly clientId = `agent-http:${randomUUID()}`
  private attachmentId: string | null = null
  /** Whose output may change a page: every visitor has an agent of their own. */
  private readonly agentIds = new Set<string>()
  constructor(readonly sessionId: string, readonly triggerId: string, kernel: KernelClient) { this.kernel = kernel }
  private get trigger() { return { session_id: this.sessionId, trigger_id: this.triggerId } }
  private async page(visitor: string | undefined, before: number | null): Promise<VisitorPage> {
    const response = await this.kernel.send<{ AgentTriggerTranscript?: { page: VisitorPage } }>({ ReadAgentTriggerTranscript: { ...this.trigger,
      ...(visitor === undefined ? {} : { visitor }), ...(before === null ? {} : { before }) } })
    if (!response.AgentTriggerTranscript) throw Error("HTTP trigger was not found")
    this.agentIds.add(response.AgentTriggerTranscript.page.agent_id)
    return response.AgentTriggerTranscript.page
  }
  /** The name in the trigger's address. */
  async ingress(): Promise<string> { return (await this.page(undefined, null)).ingress_id }
  async subscribe(): Promise<void> {
    const response = await this.kernel.send<{ SessionAttached: { attachment: { id: string } } }>({ AttachToSession: {
      session_id: this.sessionId, client_id: this.clientId, capability_level: "InteractiveStructured",
    } })
    this.attachmentId = response.SessionAttached.attachment.id
    await this.kernel.subscribeToKernelEvents(this.sessionId, this.attachmentId)
  }
  /** The value a visitor's browser keeps: the one it has, or a new one when the kernel does not know it. */
  async open(visitor: string | undefined): Promise<string> {
    const response = await this.kernel.send<{ AgentTriggerVisitorOpened: { visitor: string } }>({ OpenAgentTriggerVisitor: { ...this.trigger, ...(visitor === undefined ? {} : { visitor }) } })
    return response.AgentTriggerVisitorOpened.visitor
  }
  async invoke(input: unknown, http: HttpBody | null, visitor?: string): Promise<Invocation> {
    const response = await this.kernel.send<{ AgentTriggerInvoked: { invocation: Invocation } }>({ InvokeAgentTrigger: { ...this.trigger, input, ...(http ? { http } : {}), ...(visitor === undefined ? {} : { visitor }) } })
    return response.AgentTriggerInvoked.invocation
  }
  async options(): Promise<{ enabled: boolean; options: AgentHttpOptions }> {
    const response = await this.kernel.send<{ AgentTriggerHttpOptionsRead: { enabled: boolean; options: AgentHttpOptions } }>({ ReadAgentTriggerHttpOptions: this.trigger })
    return response.AgentTriggerHttpOptionsRead
  }
  async reply(promptId: string, visitor: string): Promise<TriggerReply> {
    const response = await this.kernel.send<{ AgentTriggerReplyRead: { reply: TriggerReply } }>({ ReadAgentTriggerReply: { ...this.trigger, prompt_id: promptId, visitor } })
    return response.AgentTriggerReplyRead.reply
  }
  /** Sends a request the provider did not confirm once more; the kernel allows it once, and only to whoever sent it. */
  async resend(promptId: string, visitor: string): Promise<void> {
    await this.kernel.send({ ResendTriggerDelivery: { session_id: this.sessionId, prompt_id: promptId, visitor } })
  }
  async conversation(visitor: string | undefined, before: number | null = null): Promise<Conversation> {
    return visitorConversation(await this.page(visitor, before))
  }
  /** A picture an answer to this visitor names, by its place in that answer's list. Null when it is missing, too large or not a PNG, JPEG, GIF or WebP image. */
  async picture(promptId: string, image: number, visitor: string): Promise<{ mime: string; bytes: Buffer } | null> {
    const response = await this.kernel.send<{ WorkspaceFileContent?: { content?: { content_base64?: string | null; truncated?: boolean; size_bytes?: number } } }>({
      ReadAgentTriggerPicture: { ...this.trigger, visitor, prompt_id: promptId, image } })
    const content = response.WorkspaceFileContent?.content
    if (!content?.content_base64 || content.truncated || (content.size_bytes ?? 0) > maxWorkspaceImageBytes) return null
    const bytes = Buffer.from(content.content_base64, "base64"), mime = imageMime(bytes)
    return mime ? { mime, bytes } : null
  }
  /** Tells that a page may have changed. `output` is true for a piece of a running answer; what it says is not passed on. */
  onChange(callback: (output: boolean) => void): () => void {
    return this.kernel.onKernelEvent(event => {
      if (event.event === "terminal_output") { if (event.records?.some(record => this.agentIds.has(String(record.agent_id)))) callback(true) }
      else if (event.event === "session_snapshot" || event.event === "assistant_message_completed" || event.event === "runtime_notices") callback(false)
    })
  }
  async close(): Promise<void> {
    if (this.attachmentId) await this.kernel.send({ DetachFromSession: { attachment_id: this.attachmentId } }).catch(() => {})
    await this.kernel.close()
  }
}

/** The visitor's earlier agent is gone, after a long pause or because its owner removed it. */
const startsOver = "A new conversation starts here. The agent does not know the messages above."

export function visitorConversation(page: VisitorPage): Conversation {
  const { turns } = page
  const text = (turn: VisitorTurn) => requestText(turn.input).trim() || "Empty request"
  return { alias: page.agent_alias, online: page.online, enabled: page.enabled, takesVisitors: page.takes_visitors,
    activity: turns.some(turn => turn.state === "working") ? "working" : turns.some(turn => turn.state === "waiting") ? "waiting" : "idle",
    entries: turns.flatMap(turn => [
      ...(turn.new_conversation ? [{ key: `${turn.position}:-1`, role: "assistant" as const, agentId: page.agent_id, turnTracking: "none" as const, createdAtMs: turn.sent_at_ms, text: startsOver }] : []),
      { key: `${turn.position}:0`, role: "user" as const, agentId: page.agent_id, turnId: turn.prompt_id, promptId: turn.prompt_id, createdAtMs: turn.sent_at_ms, text: text(turn) },
      ...answerTexts(turn).map((answer, index) => ({ key: `${turn.position}:${index + 1}`, role: "assistant" as const, agentId: page.agent_id, turnId: turn.prompt_id, promptId: turn.prompt_id,
        createdAtMs: answer.at_ms, text: answer.text })),
    ]),
    // A waiting request, and one answered in another conversation, has no working time of its own to tell.
    turns: turns.filter(turn => turn.state === "working" || turn.state === "stopped" || turn.finished_at_ms !== null).map(turn => {
      const settled = turn.state === "done" || turn.state === "stopped", finished = turn.finished_at_ms ?? turn.sent_at_ms
      return { id: turn.prompt_id, agentId: page.agent_id, kernelPromptId: turn.prompt_id, startedAtMs: turn.sent_at_ms, lastEntryAtMs: turn.answers.at(-1)?.at_ms ?? turn.sent_at_ms,
        kernelObservedActive: !settled, historyObserved: true, expanded: false,
        ...(settled ? { completedAtMs: finished, kernelSettled: true, kernelSettlementStatus: turn.state === "done" ? "completed" as const : "cancelled" as const } : {}) }
    }),
    nextBefore: page.next_before,
    unconfirmed: turns.filter(turn => turn.not_confirmed).map(turn => ({ prompt_id: turn.prompt_id, prompt: text(turn) })),
    pictures: turns.flatMap(turn => turn.images.map((reference, image) => ({ reference, prompt_id: turn.prompt_id, image }))) }
}

/** The line stays with the last text before it: a finished turn shows its last answer and folds the others. */
function answerTexts(turn: VisitorTurn): VisitorTurn["answers"] {
  if (!turn.answered_elsewhere) return turn.answers
  const last = turn.answers.at(-1)
  return [...turn.answers.slice(0, -1), { text: answeredElsewhere(last?.text ?? ""), at_ms: last?.at_ms ?? turn.sent_at_ms }]
}
