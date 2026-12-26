import type { VisitorAddress } from "@chariox/kernel-client/agent-trigger-visitor-client"
import { visitorConversation, type Conversation } from "./agent-trigger-conversation.js"
import { pictureOf, type PictureContent } from "./agent-trigger-picture.js"
import type { TriggerPageSource } from "./agent-trigger-view.js"
import { refusals } from "./agent-trigger-words.js"
import type { VisitorPage } from "./types.js"

type Request = (address: VisitorAddress) => Record<string, unknown>
/** The visitor's connection to the machine; a read may be asked twice, a message goes out once. */
export type VisitorConnection = { read<T>(request: Request): Promise<T>; send<T>(request: Request): Promise<T> }
/** Where the browser keeps the value by which the machine knows it again. */
export type VisitorMemory = { get(): string | null; set(value: string): void }

type Invocation = { status: "accepted"; outcome: string } | { status: keyof typeof refusals } | { status: "invalid_input"; message: string }
const sentence = (words: string) => `${words[0]!.toUpperCase()}${words.slice(1)}.`

/** What a public page asks the machine for, always as this one visitor. */
export class VisitorPages implements TriggerPageSource {
  readonly stranger = true
  private visitor: string | null = null
  constructor(private readonly connection: VisitorConnection, private readonly memory: VisitorMemory) {}

  /** The newest requests and answers of this visitor. */
  async newest(): Promise<Conversation> { return this.page(null) }
  earlier(before: number): Promise<Conversation> { return this.page(before) }

  async picture(promptId: string, image: number): Promise<Blob | null> {
    const visitor = await this.known()
    const answer = await this.connection.read<{ WorkspaceFileContent?: { content?: PictureContent } }>(address => ({ ReadAgentTriggerPicture: { ...address, visitor, prompt_id: promptId, image } }))
    const picture = pictureOf(answer.WorkspaceFileContent?.content)
    return picture && new Blob([Uint8Array.from(atob(picture.base64), char => char.charCodeAt(0))], { type: picture.mime })
  }

  private checkInvocation(invocation: Invocation): string {
    if (invocation.status === "accepted") return invocation.outcome
    throw Error(sentence(invocation.status === "invalid_input" ? invocation.message : refusals[invocation.status][1]))
  }

  async send(prompt: string): Promise<string> {
    const visitor = await this.known()
    const answer = await this.connection.send<{ AgentTriggerInvoked: { invocation: Invocation } }>(address => ({ InvokeAgentTrigger: { ...address, input: { prompt }, visitor } }))
    return this.checkInvocation(answer.AgentTriggerInvoked.invocation)
  }

  async resend(promptId: string): Promise<void> {
    const visitor = await this.known()
    const answer = await this.connection.send<{ AgentTriggerInvoked?: { invocation: Invocation } }>(({ session_id }) => ({ ResendTriggerDelivery: { session_id, prompt_id: promptId, visitor } }))
    if (answer?.AgentTriggerInvoked) this.checkInvocation(answer.AgentTriggerInvoked.invocation)
  }

  private async page(before: number | null): Promise<Conversation> {
    const visitor = await this.known()
    const answer = await this.connection.read<{ AgentTriggerTranscript: { page: VisitorPage } }>(address => ({ ReadAgentTriggerTranscript: { ...address, visitor, ...(before === null ? {} : { before }) } }))
    return visitorConversation(answer.AgentTriggerTranscript.page)
  }

  /** The machine says once per page load who this browser is: it keeps a value it knows and gives a new one for any other. */
  private async known(): Promise<string> {
    if (this.visitor) return this.visitor
    const kept = this.memory.get()
    const answer = await this.connection.read<{ AgentTriggerVisitorOpened: { visitor: string } }>(address => ({ OpenAgentTriggerVisitor: { ...address, ...(kept ? { visitor: kept } : {}) } }))
    this.visitor = answer.AgentTriggerVisitorOpened.visitor
    this.memory.set(this.visitor)
    return this.visitor
  }
}

/** When the page reads again: nobody is told of an answer here, because a stranger listens to nothing on the machine. */
export function readAgainMs(activity: Conversation["activity"] | "unreachable"): number {
  return activity === "unreachable" ? 15_000 : activity === "idle" ? 10_000 : 1_000
}
