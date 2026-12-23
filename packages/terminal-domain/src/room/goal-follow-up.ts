// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { RoomTranscript } from "./room-session.js"

/** The kernel's own turns that go on with a task: the goal's next step, the owner's Resume, its correction. Their ids hold the id of the prompt that began the task. */
const FOLLOW_UP = /^(?:goal-continue|task-resume|task-correction)-(.+)-\d+$/

/** The person's prompt that the running turn `promptId` goes on with, when it is such a turn. */
export const followedUpPrompt = (promptId: string): string | undefined => FOLLOW_UP.exec(promptId)?.[1]

/**
 * The transcript while the agent goes on with the task that `promptId` began (a paused goal was resumed): the work shows under that
 * prompt, so its turn is running again, whatever it had ended as. The kernel's history says how it ended once the work is over.
 */
export function withRunningTurn(transcript: RoomTranscript, promptId: string | undefined): RoomTranscript {
  const turn = promptId === undefined ? undefined : transcript.turns.find(turn => (turn.prompt_id ?? turn.turn_id) === promptId)
  if (!turn || turn.lifecycle === "open") return transcript
  const { completed_at_ms: _completed, outcome: _outcome, ...rest } = turn
  return { ...transcript, turns: transcript.turns.map(item => item === turn ? { ...rest, lifecycle: "open" } : item) }
}
