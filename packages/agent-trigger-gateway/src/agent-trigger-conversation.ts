import type { TerminalOutputEntry, TerminalTurnState } from "@chariox/transcript-view"
import { answeredElsewhere } from "./agent-trigger-words.js"
import { requestText } from "@chariox/kernel-client/trigger-request"
import type { Unconfirmed } from "./agent-trigger-unconfirmed.js"
import type { VisitorPage, VisitorTurn } from "./types.js"

/** What the page of one visitor shows: their own requests and the answers to them. */
export type Conversation = { alias: string; online: boolean; enabled: boolean; takesVisitors: boolean; activity: "idle" | "waiting" | "working"
  entries: TerminalOutputEntry[]; turns: TerminalTurnState[]; nextBefore: number | null; unconfirmed: Unconfirmed[]
  /** Pictures the answers name, and where the page reads them. */
  pictures: Array<{ reference: string; prompt_id: string; image: number }> }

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
