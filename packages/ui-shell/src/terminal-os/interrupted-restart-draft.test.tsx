// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2159: a message that may have partly run after the worker machine restarted
// stands as a draft in that agent's Prompt bar with the explanation sentence; Chariox
// never sends it a second time by itself, one press sends it, and text the person has
// already begun in the Prompt bar stays untouched.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { promptDraftId, savePromptDraft } from "@chariox/terminal-domain"
import { FakeKernel, id, mount } from "./shell-test-support.js"

const INTERRUPTED_REASON =
  "Worker kernel worker-1 restarted while starting this turn, so it may have partly run."

async function until(what: string, holds: () => boolean) {
  for (let i = 0; i < 100; i += 1) {
    if (holds()) return
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  }
  assert.fail(`not reached: ${what}`)
}

function outlineWithTurn(turn: Record<string, unknown>, agentId = "agent-1") {
  return {
    SessionHistoryOutline: {
      agents: [{ agent_id: agentId, turns: [turn], next_cursor: undefined }],
    },
  }
}

async function openRoomWithTurn(
  t: Parameters<typeof mount>[0],
  turn: Record<string, unknown>,
  options: {
    readonly initialDraft?: string
    readonly storage?: Parameters<typeof mount>[1] extends infer O ? O extends { storage?: infer S } ? S : never : never
    readonly onBlobRequest?: (blobId: string) => Promise<{ readonly blob_id: string; readonly entries: readonly unknown[] }>
  } = {},
) {
  const page = await mount(t, {
    localKernelId: id("k1"),
    ...(options.storage ? { storage: options.storage } : {}),
    beforeStart: ({ kernel }: { readonly kernel: FakeKernel }) => {
      const answer = kernel.send.bind(kernel)
      kernel.send = async <T,>(request: Parameters<typeof answer>[0]): Promise<T> => {
        if ("GetSessionHistoryOutline" in request) {
          return outlineWithTurn(turn) as T
        }
        if ("GetSessionHistoryBlobContent" in request && options.onBlobRequest) {
          const blobId = (request as { GetSessionHistoryBlobContent: { blob_id: string } }).GetSessionHistoryBlobContent.blob_id
          return { SessionHistoryBlobContent: await options.onBlobRequest(blobId) } as T
        }
        if ("AttachSessionView" in request) {
          const base = await answer<Record<string, unknown>>(request)
          const view = (base as { SessionViewAttached?: Record<string, unknown> }).SessionViewAttached
          if (view) {
            return {
              SessionViewAttached: {
                ...view,
                history: outlineWithTurn(turn),
              },
            } as T
          }
          return base as T
        }
        return answer<T>(request)
      }
    },
  })
  if (options.initialDraft !== undefined) {
    const key = promptDraftId({
      kind: "agent",
      agent: { kernelId: id("k1"), sessionId: "room-1", agentId: "agent-1" },
      source: "explicit",
    })
    savePromptDraft(page.storage, "person-1", key, { text: options.initialDraft, attachments: [] })
  }
  await act(async () => { page.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await page.openRoom()
  await until("the Room's prompt bar shows", () => page.doc.querySelector("[data-prompt-input]") !== null)
  const input = () => page.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const submitted = () => page.kernel.requests.filter(request => "SubmitPrompt" in request)
  return { ...page, input, submitted }
}

const interruptedTurn = (overrides: Record<string, unknown> = {}) => ({
  turn_id: "turn-interrupted-1",
  started_at_ms: 10,
  completed_at_ms: 12,
  lifecycle: "failed",
  user_prompt: {
    entry_index: 1,
    entry: {
      kind: "user_prompt",
      text: "Deploy the release tag now",
      agent_id: "agent-1",
    },
  },
  outcome: {
    kind: "interrupted_by_restart",
    retryable: false,
    reason: INTERRUPTED_REASON,
  },
  blobs: [],
  ...overrides,
})

test("row 2159: interrupted non-retryable turn stands as a draft with its sentence and sends on one press", async t => {
  const page = await openRoomWithTurn(t, interruptedTurn())
  page.kernel.startedPromptId = "prompt-resent"
  await until("the interrupted prompt appears in the Prompt bar", () => page.input().value === "Deploy the release tag now")
  const note = page.doc.querySelector<HTMLElement>("[data-interrupted-draft-note]")
  assert.ok(note, "the Prompt bar must show the interrupted-by-restart sentence")
  assert.match(note.textContent ?? "", /restarted while starting this turn, so it may have partly run/)
  assert.equal(page.submitted().length, 0, "Chariox must never auto-resend a turn that may have partly run")

  await page.press({ key: "Enter" }, "[data-prompt-input]")
  await until("one press sends the draft", () => page.submitted().length === 1)
  await until("draft clears once admitted", () => page.input().value === "")
  assert.ok(page.doc.querySelector("[data-interrupted-draft-note]") === null, "note clears once sent")
})

test("row 2159: begun text in the Prompt bar stays untouched when an interrupted turn arrives, and Edit and resend still works", async t => {
  const page = await openRoomWithTurn(t, interruptedTurn(), { initialDraft: "already typing something else" })
  await until("the turn renders", () => page.doc.querySelector("[data-turn-id='turn-interrupted-1']") !== null)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.equal(page.input().value, "already typing something else", "existing draft text must stay untouched")
  assert.ok(page.doc.querySelector("[data-interrupted-draft-note]") === null, "must not attach interrupted note to unrelated draft")
  assert.equal(page.submitted().length, 0, "must never auto-resend")

  const editButton = page.doc.querySelector<HTMLButtonElement>("[data-action='edit-prompt']")
  assert.ok(editButton, "row 1763: Edit and resend button must stay available on the failed turn")
  await page.click("[data-action='edit-prompt']")
  await until("Edit and resend appends the recalled prompt after existing text", () =>
    page.input().value === "already typing something else\n\nDeploy the release tag now",
  )
})

test("row 2159: a retryable restart turn keeps Continue and does not populate the Prompt bar", async t => {
  const page = await openRoomWithTurn(t, interruptedTurn({
    turn_id: "turn-retryable-1",
    outcome: {
      kind: "interrupted_by_restart",
      retryable: true,
      reason: "Chariox restarted during this turn.",
    },
  }))
  await until("the turn renders", () => page.doc.querySelector("[data-turn-id='turn-retryable-1']") !== null)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.equal(page.input().value, "", "retryable turns use Continue rather than auto-populating the draft")
  assert.ok(page.doc.querySelector("[data-interrupted-draft-note]") === null)
})

test("row 2159: interrupted draft and note survive reload before sending, and are not re-inserted after sending", async t => {
  const first = await openRoomWithTurn(t, interruptedTurn())
  await until("the interrupted prompt appears in the Prompt bar", () => first.input().value === "Deploy the release tag now")
  assert.ok(first.doc.querySelector("[data-interrupted-draft-note]"))
  const sharedStorage = first.storage
  await first.dispose()

  const reloaded = await openRoomWithTurn(t, interruptedTurn(), { storage: sharedStorage })
  reloaded.kernel.startedPromptId = "prompt-resent-after-reload"
  await until("the draft and note survive reload before sending", () =>
    reloaded.input().value === "Deploy the release tag now" && reloaded.doc.querySelector("[data-interrupted-draft-note]") !== null,
  )
  await reloaded.press({ key: "Enter" }, "[data-prompt-input]")
  await until("one press sends after reload", () => reloaded.submitted().length === 1)
  await until("draft clears after send", () => reloaded.input().value === "")
  await reloaded.dispose()

  const afterSend = await openRoomWithTurn(t, interruptedTurn(), { storage: sharedStorage })
  await until("the turn renders after send", () => afterSend.doc.querySelector("[data-turn-id='turn-interrupted-1']") !== null)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.equal(afterSend.input().value, "", "an already-sent interrupted turn must not be re-inserted as a draft")
  assert.ok(afterSend.doc.querySelector("[data-interrupted-draft-note]") === null)
})

test("row 2159: long interrupted prompt (>16 Ki chars) waits for delayed text blob before offering draft", async t => {
  const prefix = "START-LONG-PROMPT " + "x".repeat(16_384)
  const suffix = " TAIL-MUST-NOT-BE-TRUNCATED-END"
  const fullPrompt = prefix + suffix
  const truncatedText = fullPrompt.slice(0, 16_384)
  let releaseBlob: (() => void) | null = null
  const blobGate = new Promise<void>(resolve => { releaseBlob = resolve })
  let blobRequested = false

  const longTurn = interruptedTurn({
    turn_id: "turn-interrupted-long-1",
    user_prompt: {
      entry_index: 1,
      fragment_start: 0,
      fragment_end: truncatedText.length,
      total_chars: fullPrompt.length,
      entry: {
        kind: "user_prompt",
        text: truncatedText,
        agent_id: "agent-1",
      },
    },
    blobs: [
      {
        blob_id: "blob-user-prompt-long-1",
        kind: "user_prompt",
        title: "Prompt",
        summary: truncatedText.slice(0, 80),
        sequence_start: 1,
        sequence_end: 1,
        entry_count: 1,
        total_chars: fullPrompt.length,
        timestamp_ms: 10,
      },
    ],
  })

  const page = await openRoomWithTurn(t, longTurn, {
    onBlobRequest: async blobId => {
      assert.equal(blobId, "blob-user-prompt-long-1")
      blobRequested = true
      await blobGate
      return {
        blob_id: blobId,
        entries: [
          {
            entry_index: 1,
            fragment_start: 0,
            fragment_end: fullPrompt.length,
            total_chars: fullPrompt.length,
            entry: {
              kind: "user_prompt",
              text: fullPrompt,
              agent_id: "agent-1",
            },
          },
        ],
      }
    },
  })
  page.kernel.startedPromptId = "prompt-resent-long"

  await until("the truncated turn renders and requests the prompt blob", () =>
    page.doc.querySelector("[data-turn-id='turn-interrupted-long-1']") !== null && blobRequested,
  )
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.equal(page.input().value, "", "must not offer truncated prompt text while its blob is still loading")
  assert.ok(page.doc.querySelector("[data-interrupted-draft-note]") === null)

  releaseBlob!()
  await until("the complete >16 Ki-char prompt populates the Prompt bar once the blob loads", () =>
    page.input().value === fullPrompt,
  )
  assert.ok(page.input().value.endsWith(suffix), "recovered draft must include the complete tail beyond 16,384 chars")
  assert.ok(page.doc.querySelector("[data-interrupted-draft-note]"))

  await page.press({ key: "Enter" }, "[data-prompt-input]")
  await until("one press submits the complete prompt", () => page.submitted().length === 1)
  const submittedPrompt = (page.submitted()[0] as { SubmitPrompt?: { prompt?: string } }).SubmitPrompt?.prompt
  assert.equal(submittedPrompt, fullPrompt, "submitted text must contain the entire >16 Ki-char request")
})
