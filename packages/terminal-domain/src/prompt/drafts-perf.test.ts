// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { ClientStorage, ClientStorageKey } from "../platform/client-storage.js"
import type { PromptAttachment } from "./prompt-service.js"
import { holdUnsentPrompt, recoverUnsentPrompts } from "./drafts.js"

function objectStorage(): ClientStorage {
  const values = new Map<string, unknown>()
  return {
    read: <T,>(key: ClientStorageKey<T>) => values.get(key.name) as T | undefined,
    write: (key, value) => { values.set(key.name, value); return { saved: true } },
  }
}

function countedAttachment(index: number, onRead: () => void): PromptAttachment {
  const payload = "AAAA".repeat(10)
  const attachment = { url: `blob:${index}`, mime: "image/png", filename: `a-${index}.png` }
  Object.defineProperty(attachment, "contents_base64", {
    enumerable: true,
    get() { onRead(); return payload },
  })
  return attachment as unknown as PromptAttachment
}

test("holdUnsentPrompt splits attachments in O(A) and recoverUnsentPrompts merges parts in O(P + A)", () => {
  const storage = objectStorage()
  let splitReads = 0
  const attachments = Array.from({ length: 80 }, (_, i) => countedAttachment(i, () => { splitReads += 1 }))
  const held = holdUnsentPrompt(storage, "user-1", {
    sendId: "s-big",
    draftId: "d-1",
    draft: { text: "hello", attachments },
  })
  assert.equal(held.saved, true)
  assert.ok(splitReads <= attachments.length, `expected <= ${attachments.length} attachment byte reads in splitDraft (O(A)), got ${splitReads}`)

  const recoveryStorage = objectStorage()
  let recoverReads = 0
  for (let i = 0; i < 40; i += 1) {
    const attachment = countedAttachment(i, () => { recoverReads += 1 })
    holdUnsentPrompt(recoveryStorage, "user-1", {
      sendId: `s-${i}`,
      draftId: "d-rec",
      draft: { text: `part ${i}`, attachments: [attachment] },
    })
  }
  recoverReads = 0
  const remaining = recoverUnsentPrompts(recoveryStorage, "user-1")
  assert.deepEqual(remaining, [])
  assert.ok(recoverReads <= 40, `expected <= 40 attachment byte reads in recoverUnsentPrompts (O(P + A)), got ${recoverReads}`)
})
