import assert from "node:assert/strict"
import test from "node:test"

import {
  cloneSessionHistoryPromptAttachments,
  mergeSessionHistoryPromptAttachments,
} from "./session-history-attachments.js"

test("session history attachment clone preserves values without reusing objects", () => {
  const attachments = [attachment("image-1", { preview_url: "data:image/png;base64,aW1hZ2U=" })]
  const cloned = cloneSessionHistoryPromptAttachments(attachments)

  assert.deepEqual(cloned, attachments)
  assert.notEqual(cloned[0], attachments[0])
})

test("session history attachment merge upgrades matching placeholder attachments", () => {
  const merged = mergeSessionHistoryPromptAttachments([
    attachment("image-1", { preview_url: null }),
  ], [
    attachment("image-1", { preview_url: "data:image/png;base64,aW1hZ2U=" }),
  ])

  assert.deepEqual(merged, [
    attachment("image-1", { preview_url: "data:image/png;base64,aW1hZ2U=" }),
  ])
})

test("session history attachment merge preserves extra chips while upgrading matches", () => {
  const merged = mergeSessionHistoryPromptAttachments([
    attachment("image-1", { preview_url: null }),
    attachment("notes", {
      mime: "text/plain",
      filename: "notes.txt",
      preview_url: null,
    }),
  ], [
    attachment("image-1", { preview_url: "data:image/png;base64,aW1hZ2U=" }),
  ])

  assert.deepEqual(merged, [
    attachment("image-1", { preview_url: "data:image/png;base64,aW1hZ2U=" }),
    attachment("notes", {
      mime: "text/plain",
      filename: "notes.txt",
      preview_url: null,
    }),
  ])
})

test("session history attachment merge chooses richer non-overlapping set", () => {
  assert.deepEqual(mergeSessionHistoryPromptAttachments([
    attachment("placeholder", {
      filename: "attachment",
      preview_url: null,
    }),
  ], [
    attachment("image-1", {
      filename: "Screenshot.png",
      preview_url: "data:image/png;base64,aW1hZ2U=",
    }),
  ]), [
    attachment("image-1", {
      filename: "Screenshot.png",
      preview_url: "data:image/png;base64,aW1hZ2U=",
    }),
  ])
})

function attachment(
  id: string,
  overrides: Partial<{
    mime: string
    filename: string | null
    preview_url: string | null
  }> = {},
) {
  return {
    url: `chariox-terminal://prompt-attachment/attachment-1/${id}`,
    mime: "image/png",
    filename: `${id}.png`,
    preview_url: null,
    ...overrides,
  }
}


test("history merging keeps byte size when the alternate adds an image preview", () => {
  const result = mergeSessionHistoryPromptAttachments([
    { url: "file:///image.png", mime: "image/png", size_bytes: 3_000_000 },
  ], [
    { url: "file:///image.png", mime: "image/png", preview_url: "data:image/png;base64,aGk=" },
  ])
  assert.equal(result[0]?.size_bytes, 3_000_000)
  assert.equal(result[0]?.preview_url, "data:image/png;base64,aGk=")
})

test("session history attachment merge deduplicates URLs and keeps the richer duplicate", () => {
  const merged = mergeSessionHistoryPromptAttachments([
    attachment("shared", { preview_url: null }),
    attachment("extra-base"),
    attachment("extra-base-2"),
    attachment("extra-base-3"),
    attachment("extra-base-4"),
  ], [
    attachment("shared", { preview_url: "data:image/png;base64,aGk=", filename: "photo.png" }),
    attachment("shared", { preview_url: null, filename: "attachment" }),
    attachment("dup-secondary", { preview_url: "data:image/png;base64,b2s=", filename: "second.png" }),
    attachment("dup-secondary", { preview_url: null, filename: "attachment" }),
  ])

  assert.equal(merged.filter((item) => item.url.endsWith("/dup-secondary")).length, 1)
  const dupSecondary = merged.find((item) => item.url.endsWith("/dup-secondary"))
  assert.equal(dupSecondary?.preview_url, "data:image/png;base64,b2s=")
  const shared = merged.find((item) => item.url.endsWith("/shared"))
  assert.equal(shared?.preview_url, "data:image/png;base64,aGk=")
  assert.equal(shared?.filename, "photo.png")
})
