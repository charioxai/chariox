// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { RoomSession, RoomTranscript as Transcript } from "@chariox/terminal-domain"
import { RoomTranscript } from "./room-transcript.js"

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

test("row3127: failed outline part renders explicit error and Try again button instead of Start of conversation", async t => {
  const refreshed: (readonly string[] | undefined)[] = []
  const pagedOlder: string[] = []
  const session = {
    kernelId: "k1",
    roomId: "r1",
    readImage: async () => { throw new Error("unused") },
    readVisual: async () => { throw new Error("unused") },
    loadBlob: async () => {},
    pageOlder: async (agentId: string) => { pagedOlder.push(agentId) },
    refreshHistory: async (agentIds?: readonly string[]) => { refreshed.push(agentIds) },
  } as unknown as RoomSession

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  const failedTranscript: Transcript = {
    turns: [],
    cursor: null,
    paging: false,
    revision: "",
    blobs: {},
    blobErrors: {},
    loadingBlobs: [],
    error: "Could not load this agent's history: storage busy",
    partial: true,
  }
  await act(async () => {
    root.render(<RoomTranscript agentId="a2" transcript={failedTranscript} session={session} />)
  })

  assert.equal(host.querySelector(".ap-start"), null, "failed pane must not claim Start of conversation")
  const errorBox = host.querySelector("[data-transcript-error]")
  assert.ok(errorBox, "failed pane renders transcript error box")
  assert.match(errorBox.textContent ?? "", /storage busy/)
  const button = errorBox.querySelector("button")
  assert.equal(button?.textContent, "Try again")
  await act(async () => { button!.click() })
  assert.deepEqual(refreshed, [["a2"]], "Try again retries only the failed agent")
  assert.deepEqual(pagedOlder, [])
})
