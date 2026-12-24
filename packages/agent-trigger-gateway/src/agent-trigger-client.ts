import { randomUUID } from "node:crypto"
import type { KernelClient, VisitorPage } from "./types.js"
import { visitorConversation, type Conversation } from "./agent-trigger-conversation.js"
import { pictureOf, type PictureContent } from "./agent-trigger-picture.js"
import type { AgentHttpOptions, HttpBody, Invocation, TriggerReply } from "./agent-trigger-http.js"
export type { Invocation } from "./agent-trigger-http.js"
export { visitorConversation, type Conversation } from "./agent-trigger-conversation.js"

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
    const response = await this.kernel.send<{ WorkspaceFileContent?: { content?: PictureContent } }>({
      ReadAgentTriggerPicture: { ...this.trigger, visitor, prompt_id: promptId, image } })
    const picture = pictureOf(response.WorkspaceFileContent?.content)
    return picture && { mime: picture.mime, bytes: Buffer.from(picture.base64, "base64") }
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
