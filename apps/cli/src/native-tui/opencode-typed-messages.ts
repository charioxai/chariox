import type { AgentPromptState } from "../cli-types.js"

const REMEMBERED_MESSAGES = 50

type InboxEvent = {
  type?: unknown
  created?: unknown
  data?: { sessionID?: unknown; inboxID?: unknown; item?: { type?: unknown; payload?: { text?: unknown } } }
}

/**
 * OpenCode's client shows a typed message at once under an id of its own and
 * keeps it until that id is delivered or cancelled. The kernel sends the message
 * on under another id, so the client would show it twice. When the kernel's
 * message arrives, the client's own copy is cancelled. A message that waits for
 * the agent's turn can be removed or changed in Chariox; its copy goes then.
 */
export class TypedMessages {
  private readonly messages: { id: string; text: string; arrivedAs: string | null; queuedAs: string | null }[] = []

  add(id: string, text: string): void {
    this.messages.push({ id, text: text.trim(), arrivedAs: null, queuedAs: null })
    if (this.messages.length > REMEMBERED_MESSAGES) this.messages.shift()
  }

  remove(id: string): void {
    const index = this.messages.findIndex((message) => message.id === id)
    if (index >= 0) this.messages.splice(index, 1)
  }

  /** The kernel keeps the message until the agent is free. */
  queued(id: string, promptId: string): void {
    const typed = this.messages.find((message) => message.id === id)
    if (typed) typed.queuedAs = promptId
  }

  /** The ids of the messages that wait. Ask before the queue is read: an older answer does not know a later message. */
  get waiting(): string[] {
    return this.messages.filter(isQueued).map(({ id }) => id)
  }

  /** The events that remove the copies of those `waiting` messages that were removed or changed in the queue. */
  cancelCopiesNotIn(prompts: AgentPromptState, waiting: string[], sessionId: string | null): string[] {
    const gone = this.messages.filter((message) => isQueued(message) && waiting.includes(message.id)).filter(({ queuedAs, text }) => {
      if (prompts.active_prompt?.id === queuedAs) return false
      return prompts.queued_prompts.find(({ id }) => id === queuedAs)?.prompt.trim() !== text
    })
    for (const { id } of gone) this.remove(id)
    return gone.map(({ id }) => cancelled(id, sessionId, Date.now()))
  }

  /** The event that removes the client's copy, if this frame announces the kernel's message for it. */
  cancelCopyBefore(frame: string, sessionId: string | null): string | null {
    if (!frame.includes('"session.inbox.enqueued"')) return null
    const event = parseFrame(frame)
    const { sessionID, inboxID, item } = event?.data ?? {}
    const text = item?.payload?.text
    if (event?.type !== "session.inbox.enqueued" || sessionID !== sessionId || item?.type !== "user"
      || typeof inboxID !== "string" || typeof text !== "string") return null
    // A client may read the events more than once; every reader gets the same answer.
    const typed = this.messages.find((message) => message.arrivedAs === inboxID)
      ?? this.messages.find((message) => message.arrivedAs === null && message.text === text.trim())
    if (!typed || typed.id === inboxID) return null
    typed.arrivedAs = inboxID
    return cancelled(typed.id, sessionId, event.created)
  }
}

function isQueued({ arrivedAs, queuedAs }: { arrivedAs: string | null; queuedAs: string | null }): boolean {
  return arrivedAs === null && queuedAs !== null
}

function cancelled(inboxID: string, sessionID: string | null, created: unknown): string {
  return `data: ${JSON.stringify({
    id: `evt_${inboxID.replace(/^msg_/, "")}`,
    created,
    type: "session.inbox.cancelled",
    data: { sessionID, inboxID },
  })}`
}

function parseFrame(frame: string): InboxEvent | null {
  const data = frame.split(/\r?\n/).filter((line) => line.startsWith("data:")).map((line) => line.slice(5)).join("\n")
  try {
    return JSON.parse(data) as InboxEvent
  } catch {
    return null
  }
}
