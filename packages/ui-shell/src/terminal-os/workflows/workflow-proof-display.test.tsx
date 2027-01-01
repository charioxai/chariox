// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { SessionHistoryOutlineTurn } from "@chariox/terminal-domain"
import { WorkflowSurface } from "./workflow-surfaces.js"
import { RoomTranscript } from "../room-transcript.js"

test("row 3019: proof check failure hides raw JSON behind closed Details, avoids doubled missing, and renders inline paths without backticks", async t => {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  const proofRun = {
    id: "run-proof",
    workflow_id: "w1",
    endpoint_id: "e1",
    queue_ref: "q1",
    status: "Failed",
    invocation_prompt: "Verify QA report and pictures",
    invocation_source: "manual",
    node_runs: [{
      id: "nr1",
      node_id: "n1",
      status: "Failed",
      proof_check_state: {
        passed: false,
        reminder_count: 3,
        evaluated_at_ms: 1000,
        outcomes: [
          { label: "QA report and pictures", passed: false, reason: "File `qa-runs/report.md` is missing." },
          { label: "All three tasks named", passed: false, reason: "File `qa-runs/report.md` is missing." },
        ],
      },
    }],
    failure_events: [
      {
        kind: "proof_check_failed",
        source_node_run_id: "nr1",
        edge_ids: [],
        message: "Required proof is missing or wrong:\n- QA report and pictures: File `qa-runs/report.md` is missing.",
        timestamp_ms: 1001,
      },
    ],
  }
  const otherRun = {
    id: "run-other",
    workflow_id: "w1",
    endpoint_id: "e1",
    queue_ref: "q1",
    status: "Failed",
    invocation_prompt: "Other run",
    invocation_source: "manual",
    node_runs: [],
    failure_events: [
      { kind: "run_stopped", source_node_run_id: "nr2", edge_ids: [], message: "other failure", timestamp_ms: 1002 },
    ],
  }

  await act(async () => root.render(
    <WorkflowSurface
      surface="runs"
      markedRun="run-proof"
      session={{ workflow_runs: [proofRun, otherRun] } as never}
      workflow={{ id: "w1", endpoints: [] } as never}
      controller={{ request: async () => ({}) } as never}
      roomId="room"
      run={() => {}}
    />,
  ))

  const proofCard = host.querySelector("[data-workflow-run='run-proof']")!
  const statusBox = proofCard.querySelector(".workflow-run-proof-status")!
  assert.ok(statusBox, "proof check summary renders")
  assert.doesNotMatch(statusBox.textContent ?? "", /Missing:.*is missing/, "must not double the word missing")
  assert.doesNotMatch(statusBox.textContent ?? "", /`/, "no literal backticks in rendered proof outcomes")
  const inlineCodes = [...statusBox.querySelectorAll("code.inline")].map(el => el.textContent)
  assert.deepEqual(inlineCodes, ["qa-runs/report.md", "qa-runs/report.md"])

  const details = proofCard.querySelector<HTMLDetailsElement>("details.workflow-run-failure-details")
  assert.ok(details, "proof_check_failed raw JSON sits inside a disclosure")
  assert.equal(details.open, false, "raw JSON disclosure is closed by default")
  assert.equal(details.querySelector("summary")?.textContent, "Details")
  assert.match(details.querySelector("pre")?.textContent ?? "", /"kind": "proof_check_failed"/)
  assert.equal(proofCard.querySelectorAll(":scope > pre").length, 0, "raw proof_check_failed JSON is not shown uncollapsed")

  const otherCard = host.querySelector("[data-workflow-run='run-other']")!
  assert.equal(otherCard.querySelector("details.workflow-run-failure-details"), null, "other failure kinds stay unwrapped")
  assert.match(otherCard.querySelector(":scope > pre")?.textContent ?? "", /other failure/)
})

test("row 3019: conversation error notice renders multi-line missing proofs as separate list items without literal backticks", async t => {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  const now = Date.now()
  const turn = {
    turn_id: "t-proof",
    prompt_id: "p-proof",
    started_at_ms: now,
    completed_at_ms: now + 1000,
    lifecycle: "completed",
    user_prompt: { entry_index: 1, entry: { kind: "user_prompt", text: "Verify QA report and pictures" } },
    entries: [
      {
        entry_index: 2,
        entry: {
          kind: "notice",
          notice_kind: "error",
          timestamp_ms: now + 900,
          text: "The workflow stopped: Required proof is missing or wrong:\n- QA report and pictures: File `qa-runs/report.md` is missing.\n- All three tasks named: File `qa-runs/report.md` is missing.",
        },
      },
    ],
  } as unknown as SessionHistoryOutlineTurn

  const session = {
    kernelId: "k1",
    roomId: "r1",
    loadBlob: async () => {},
  } as never

  await act(async () => root.render(
    <RoomTranscript
      agentId="a1"
      transcript={{ turns: [turn], blobs: {}, blobErrors: {}, live: {} } as never}
      session={session}
      progressive={false}
    />,
  ))

  const card = host.querySelector(".ap-error-final")!
  assert.ok(card, "error notice card renders")
  assert.doesNotMatch(card.textContent ?? "", /`/, "no literal backticks on the conversation card")
  const items = [...card.querySelectorAll("ul.ap-error-list > li")]
  assert.equal(items.length, 2, "each missing proof item renders on its own line")
  assert.equal(items[0]!.textContent, "QA report and pictures: File qa-runs/report.md is missing.")
  assert.equal(items[1]!.textContent, "All three tasks named: File qa-runs/report.md is missing.")
  const codes = [...card.querySelectorAll("code.inline")].map(el => el.textContent)
  assert.deepEqual(codes, ["qa-runs/report.md", "qa-runs/report.md"])
})
